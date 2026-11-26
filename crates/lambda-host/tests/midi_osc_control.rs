//! Input transport tests with a small protocol control loop, without an audio device.

#![allow(
    clippy::float_cmp,
    reason = "control values must arrive exactly, without DSP arithmetic"
)]

use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use lambda_dsp::{SampleRate, Width};
use lambda_host::clients::{Hub, Inbound, Inbox};
use lambda_host::osc::{MAX_PACKET_BYTES, MAX_SUBSCRIBERS, OscServer, every_value};
use lambda_model::{
    Bus, BusId, BusPreset, BusProfile, BusSend, Change, Channel, ChannelId, ChannelParam,
    ClockSource, ParamRef, ParamSet, ParamValue, Ramp, RecallScope, SceneId, Show, ShowId, Tap,
};
use lambda_protocol::{
    ClientMessage, Delta, EngineHello, EngineId, EngineMessage, PROTOCOL_VERSION, Request,
    RequestId, Response, Revision, RunId, SceneRequest, Subscribed,
};
use rosc::{OscMessage, OscPacket, OscType};

const WAIT: Duration = Duration::from_secs(3);

struct Control {
    hub: Hub,
    commits: Receiver<Show>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Control {
    fn new(mut show: Show) -> Self {
        let (hub, mut inbox) = Inbox::new();
        let (send, commits) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let worker = thread::spawn(move || {
            let hello = EngineHello {
                version: PROTOCOL_VERSION,
                engine: EngineId(uuid::Uuid::nil()),
                run: RunId::generate(),
            };
            let mut revision = Revision(0);
            let mut subscribers = Vec::new();
            while !stopping.load(Ordering::Relaxed) {
                for event in inbox.wait(Duration::from_millis(5)) {
                    match event {
                        Inbound::Message(client, ClientMessage::Hello(_)) => {
                            inbox.send(client, EngineMessage::Hello(hello));
                        }
                        Inbound::Message(
                            client,
                            ClientMessage::Request(id, Request::Subscribe(_)),
                        ) => {
                            if !subscribers.contains(&client) {
                                subscribers.push(client);
                            }
                            inbox.send(
                                client,
                                EngineMessage::Response(
                                    id,
                                    Box::new(Response::Subscribed(Subscribed {
                                        revision,
                                        snapshot: Some(Box::new(show.clone())),
                                        recall: None,
                                    })),
                                ),
                            );
                        }
                        Inbound::Message(_, ClientMessage::Ping) => {}
                        Inbound::Message(client, ClientMessage::Request(id, request)) => {
                            let sets = match request {
                                Request::Set(sets) => sets,
                                Request::Scene(SceneRequest::Recall(scene)) => {
                                    let scene = show.scene(scene).unwrap();
                                    let content = show.scene_content(scene).unwrap();
                                    let recall = show.plan_recall(scene, &content);
                                    assert_eq!(scene.ramp, Ramp::ZERO);
                                    recall.start.into_iter().chain(recall.end).collect()
                                }
                                _ => panic!("unexpected input request"),
                            };
                            show.apply_sets(&sets).unwrap();
                            revision.0 += 1;
                            inbox.send(
                                client,
                                EngineMessage::Response(
                                    id,
                                    Box::new(Response::Committed(revision)),
                                ),
                            );
                            for subscriber in &subscribers {
                                inbox.send(
                                    *subscriber,
                                    EngineMessage::Delta(Delta {
                                        revision,
                                        change: Change::Sets(sets.clone()),
                                        recall: None,
                                    }),
                                );
                            }
                            if send.send(show.clone()).is_err() {
                                return;
                            }
                        }
                        Inbound::Detached(client) => subscribers.retain(|id| *id != client),
                    }
                }
            }
        });
        Self {
            hub,
            commits,
            stop,
            worker: Some(worker),
        }
    }

    fn committed(&self) -> Show {
        self.commits.recv_timeout(WAIT).unwrap()
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            worker.join().unwrap();
        }
    }
}

fn show() -> Show {
    let mut show = Show::new(
        ShowId::generate(),
        "Inputs",
        SampleRate::Hz48000,
        ClockSource::Local(String::new()),
    );
    show.channels
        .push(Channel::new(ChannelId::generate(), "One", Width::Mono));
    let bus = Bus::new(
        BusId::generate(),
        BusPreset::Aux,
        Width::Stereo,
        BusProfile::In32,
    );
    show.channels[0]
        .sends
        .push(BusSend::new(bus.id, Tap::PostFader));
    show.buses.push(bus);
    let scope = RecallScope::everything();
    let start = (show.capture_scene(SceneId::generate(), 42, "Start", Ramp::ZERO, scope)).unwrap();
    show.scenes.push(start);
    show
}

fn packet(address: &str, arg: OscType) -> Vec<u8> {
    packet_with(address, vec![arg])
}

fn packet_with(address: &str, args: Vec<OscType>) -> Vec<u8> {
    rosc::encoder::encode(&OscPacket::Message(OscMessage {
        addr: address.into(),
        args,
    }))
    .unwrap()
}

/// A loopback socket that waits at most `timeout` for a datagram.
fn socket(timeout: Duration) -> UdpSocket {
    let socket = UdpSocket::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).unwrap();
    socket.set_read_timeout(Some(timeout)).unwrap();
    socket
}

/// The next OSC message on `socket`, or `None` after its timeout.
fn receive(socket: &UdpSocket) -> Option<OscMessage> {
    let mut buffer = [0_u8; MAX_PACKET_BYTES];
    let (size, _) = socket.recv_from(&mut buffer).ok()?;
    match rosc::decoder::decode_udp(&buffer[..size]).unwrap().1 {
        OscPacket::Message(message) => Some(message),
        OscPacket::Bundle(_) => panic!("feedback is never a bundle"),
    }
}

/// Sends parameter sets as another hub client: the UI, for example.
fn set_from_another_client(control: &Control, sets: Vec<ParamSet>) -> Show {
    let client = control.hub.attach();
    client
        .send(ClientMessage::Request(RequestId(1), Request::Set(sets)))
        .unwrap();
    control.committed()
}

#[test]
fn osc_udp_changes_fader_recalls_scene_and_counts_invalid_datagrams() {
    let control = Control::new(show());
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
    let server = OscServer::bind(address, &control.hub).unwrap();
    let bound = server.local_addr();
    let socket = UdpSocket::bind(address).unwrap();
    socket
        .send_to(
            &packet("/lambda/channel/1/fader", OscType::Float(-6.0)),
            bound,
        )
        .unwrap();
    assert_eq!(control.committed().channels[0].fader_db, -6.0);
    socket
        .send_to(&packet("/lambda/scene/recall", OscType::Int(42)), bound)
        .unwrap();
    assert_eq!(control.committed().channels[0].fader_db, 0.0);

    for bytes in [
        packet("/lambda/channel/2/fader", OscType::Float(0.0)),
        packet("/lambda/channel/1/pan", OscType::Float(2.0)),
        packet("/lambda/channel/1/mute", OscType::Int(2)),
        vec![1, 2, 3],
        vec![b'/'; MAX_PACKET_BYTES + 20],
    ] {
        socket.send_to(&bytes, bound).unwrap();
    }
    let deadline = Instant::now() + WAIT;
    while server.stats().ignored < 5 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }
    let stats = server.stats();
    assert_eq!(stats.received, 7);
    assert_eq!(stats.sent, 2);
    assert_eq!(stats.ignored, 5);
    assert_eq!(stats.rejected, 0);
    server.stop().unwrap();
    // Stop must release the listener, not only signal its thread.
    let _reopened = UdpSocket::bind(bound).unwrap();
}

/// A subscriber gets every current value, then each change from any
/// client, at the port that it names, until it unsubscribes. A ninth
/// subscriber and a sender that never subscribed get nothing.
#[test]
fn osc_feedback_goes_only_to_subscribers() {
    let control = Control::new(show());
    let server = OscServer::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)), &control.hub).unwrap();
    let bound = server.local_addr();
    let quiet = Duration::from_millis(300);
    let bystander = socket(quiet);
    let tablet = socket(quiet);
    let reply = socket(WAIT);

    // New addresses set their parameters; the sender did not subscribe.
    bystander
        .send_to(
            &packet("/lambda/channel/1/send/1/on", OscType::Int(0)),
            bound,
        )
        .unwrap();
    assert!(!control.committed().channels[0].sends[0].on);
    bystander
        .send_to(&packet("/lambda/channel/1/solo", OscType::Int(2)), bound)
        .unwrap();
    let show = control.committed();
    assert_eq!(show.channels[0].solo, lambda_model::Solo::Afl);

    let port = i32::from(reply.local_addr().unwrap().port());
    tablet
        .send_to(&packet("/lambda/subscribe", OscType::Int(port)), bound)
        .unwrap();
    let expected = every_value(&show);
    let burst: Vec<_> = (0..expected.len()).map_while(|_| receive(&reply)).collect();
    assert_eq!(burst, expected, "the first burst holds every current value");

    let mute = ParamRef::Channel(show.channels[0].id, ChannelParam::Mute);
    let set = |value| ParamSet {
        target: mute,
        value: ParamValue::Switch(value),
        ramp: None,
    };
    set_from_another_client(&control, vec![set(true)]);
    assert_eq!(
        receive(&reply),
        Some(OscMessage {
            addr: "/lambda/channel/1/mute".into(),
            args: vec![OscType::Int(1)],
        })
    );

    // Eight more: the ninth subscriber is ignored.
    let others: Vec<_> = (0..MAX_SUBSCRIBERS).map(|_| socket(quiet)).collect();
    for other in &others {
        other
            .send_to(&packet_with("/lambda/subscribe", vec![]), bound)
            .unwrap();
    }
    tablet
        .send_to(&packet("/lambda/unsubscribe", OscType::Int(port)), bound)
        .unwrap();
    let deadline = Instant::now() + WAIT;
    let taken = |stats: lambda_host::osc::OscStats| stats.subscriptions + stats.ignored;
    while taken(server.stats()) < 1 + 8 + 1 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(server.stats().subscriptions, 1 + 7 + 1);
    assert_eq!(server.stats().ignored, 1);
    set_from_another_client(&control, vec![set(false)]);
    thread::sleep(quiet);
    assert!(receive(&reply).is_none(), "unsubscribe ends the feedback");
    let ninth = &others[MAX_SUBSCRIBERS - 1];
    assert!(
        receive(ninth).is_none(),
        "the ninth subscriber gets nothing"
    );
    for other in &others[..MAX_SUBSCRIBERS - 1] {
        // Each of the seven got its burst at its source port.
        assert!(receive(other).is_some());
    }
    assert!(receive(&bystander).is_none());
    assert!(
        receive(&tablet).is_none(),
        "feedback went to the named port"
    );
    server.stop().unwrap();
}

#[test]
fn disabled_osc_and_empty_midi_do_not_attach_clients() {
    let (hub, mut inbox) = Inbox::new();
    assert!(
        OscServer::start(lambda_model::OscSettings::default(), &hub)
            .unwrap()
            .is_none()
    );
    let midi = lambda_host::midi::MidiPorts::start(&[], &[], None, &hub, None).unwrap();
    assert!(!midi.is_running());
    assert!(inbox.drain().is_empty());
    assert_eq!(inbox.clients().count(), 0);
}

/// A virtual ALSA port drives the map, and every message also reaches the
/// learn queue. The input reconnects when its port goes and comes back. A
/// second virtual port gets the feedback: every binding when it opens, then
/// each change.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires access to the ALSA sequencer (/dev/snd/seq)"]
#[allow(clippy::too_many_lines, reason = "one session of a virtual controller")]
fn alsa_virtual_input_scales_cc_preserves_note_toggles_and_reconnects() {
    use lambda_host::midi::{MidiError, MidiEvent, MidiPorts, input_ports, output_ports};
    use lambda_model::{
        MidiAction, MidiBinding, MidiChannel, MidiMessage, MidiPattern, StripRef, U7,
    };
    use midir::os::unix::{VirtualInput, VirtualOutput};
    use midir::{MidiInput, MidiOutput, MidiOutputConnection};

    // Like a missing jackd: no sequencer access is a skip, not a failure.
    if let Err(error) = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/snd/seq")
    {
        eprintln!("skipped: the ALSA sequencer /dev/snd/seq is not accessible: {error}");
        return;
    }
    let label = format!("lambda-test-{}", uuid::Uuid::now_v7());
    let source = || -> MidiOutputConnection {
        MidiOutput::new(&label)
            .unwrap()
            .create_virtual("source")
            .unwrap()
    };
    let mut output = source();
    let name = input_ports()
        .unwrap()
        .into_iter()
        .find(|name| name.contains(&label))
        .unwrap();
    let (feedback_tx, feedback) = mpsc::channel();
    let _sink = MidiInput::new(&label)
        .unwrap()
        .create_virtual(
            "sink",
            move |_, bytes, ()| {
                let _ = feedback_tx.send(bytes.to_vec());
            },
            (),
        )
        .unwrap();
    let sink = output_ports()
        .unwrap()
        .into_iter()
        .find(|name| name.contains(&label))
        .unwrap();
    let next = || feedback.recv_timeout(WAIT).unwrap();
    let mut show = show();
    let channel = show.channels[0].id;
    let pattern = |message| MidiPattern {
        channel: MidiChannel::new(0).unwrap(),
        message,
    };
    show.midi.0 = vec![
        MidiBinding {
            pattern: pattern(MidiMessage::ControlChange(U7::new(7).unwrap())),
            action: MidiAction::SetParam {
                target: ParamRef::Channel(channel, ChannelParam::Fader),
                min: -60.0,
                max: 10.0,
            },
        },
        MidiBinding {
            pattern: pattern(MidiMessage::Note(U7::new(60).unwrap())),
            action: MidiAction::ToggleMute(StripRef::Channel(channel)),
        },
        MidiBinding {
            pattern: pattern(MidiMessage::ProgramChange(U7::new(41).unwrap())),
            action: MidiAction::RecallScene(show.scenes[0].id),
        },
    ];
    let control = Control::new(show);
    let (learn_tx, learn) = mpsc::sync_channel(8);
    let mut midi = MidiPorts::start(&[name], &[sink], None, &control.hub, Some(learn_tx)).unwrap();
    let (inputs, outputs) = midi.reconnect();
    inputs.unwrap();
    outputs.unwrap();
    // The fader at 0 dB on -60 to +10 dB is data 109; the mute is off; a
    // recall shows nothing.
    assert_eq!(next(), [0xb0, 7, 109]);
    assert_eq!(next(), [0x80, 60, 0]);
    output.send(&[0xb0, 7, 127]).unwrap();
    assert_eq!(control.committed().channels[0].fader_db, 10.0);
    // The sink is not the source's controller (another name): no hold.
    assert_eq!(next(), [0xb0, 7, 127]);
    let learned = learn.recv_timeout(WAIT).unwrap();
    assert_eq!(
        learned.pattern(),
        pattern(MidiMessage::ControlChange(U7::new(7).unwrap()))
    );
    assert_eq!(learned.value(), 127);
    output.send(&[0x90, 60, 100]).unwrap();
    output.send(&[0x90, 60, 100]).unwrap();
    assert!(control.committed().channels[0].mute);
    assert!(!control.committed().channels[0].mute);
    assert_eq!(next(), [0x90, 60, 127]);
    assert_eq!(next(), [0x80, 60, 0]);
    output.send(&[0xc0, 41]).unwrap();
    assert_eq!(control.committed().channels[0].fader_db, 0.0);
    assert_eq!(next(), [0xb0, 7, 109], "a recall from any cause shows");
    assert_eq!(midi.stats().sent, 4);
    assert_eq!(midi.stats().feedback, 6);
    assert_eq!(learn.try_iter().count(), 3);

    drop(output);
    assert!(matches!(midi.reconnect().0, Err(MidiError::MissingPort(_))));
    let mut output = source();
    midi.reconnect().0.unwrap();
    output.send(&[0xb0, 7, 0]).unwrap();
    assert_eq!(control.committed().channels[0].fader_db, -60.0);
    assert!(matches!(
        learn.recv_timeout(WAIT).unwrap(),
        MidiEvent::ControlChange { .. }
    ));
    midi.stop().unwrap();
}
