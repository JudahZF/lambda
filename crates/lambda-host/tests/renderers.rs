//! The object sender on loopback (plan E2): a test socket on 127.0.0.1 is
//! the renderer. A small control loop stands in for the engine: it
//! commits sets, edits, ramped recalls (as the engine does: the target
//! values with their ramp in one delta) and restarts, and broadcasts each
//! delta to its subscribers.

#![allow(
    clippy::float_cmp,
    reason = "positions arrive exactly, without DSP arithmetic"
)]

use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::num::NonZeroU16;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use lambda_dsp::{SampleRate, Width};
use lambda_host::clients::{Hub, Inbound, Inbox};
use lambda_host::osc::INTERVAL;
use lambda_host::renderers::Renderers;
use lambda_model::{
    Change, Channel, ChannelId, ChannelObject, ChannelParam, ClockSource, Edit, ParamRef, ParamSet,
    ParamValue, Ramp, Renderer, RendererId, RendererProtocol, Show, ShowId,
};
use lambda_protocol::{
    ClientMessage, Delta, EngineHello, EngineId, EngineMessage, PROTOCOL_VERSION, Request,
    Response, Revision, RunId, Subscribed,
};
use rosc::{OscPacket, OscType};

/// What the test asks the stand-in engine to commit.
enum Command {
    Sets(Vec<ParamSet>),
    Edits(Vec<Edit>),
    /// A new engine run: every client gets a new hello and subscribes again.
    Restart,
}

struct Engine {
    hub: Hub,
    commands: Sender<Command>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Engine {
    fn new(mut show: Show) -> Self {
        let (hub, mut inbox) = Inbox::new();
        let (commands, orders) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let worker = thread::spawn(move || {
            let hello = || EngineHello {
                version: PROTOCOL_VERSION,
                engine: EngineId(uuid::Uuid::nil()),
                run: RunId::generate(),
            };
            let mut revision = Revision(0);
            let mut clients = Vec::new();
            let mut subscribers = Vec::new();
            while !stopping.load(Ordering::Relaxed) {
                for event in inbox.wait(Duration::from_millis(2)) {
                    match event {
                        Inbound::Message(client, ClientMessage::Hello(_)) => {
                            clients.push(client);
                            inbox.send(client, EngineMessage::Hello(hello()));
                        }
                        Inbound::Message(
                            client,
                            ClientMessage::Request(id, Request::Subscribe(_)),
                        ) => {
                            subscribers.retain(|known| *known != client);
                            subscribers.push(client);
                            let state = Subscribed {
                                revision,
                                snapshot: Some(Box::new(show.clone())),
                                recall: None,
                            };
                            let response = Box::new(Response::Subscribed(state));
                            inbox.send(client, EngineMessage::Response(id, response));
                        }
                        Inbound::Message(_, message) => panic!("unexpected {message:?}"),
                        Inbound::Detached(client) => subscribers.retain(|id| *id != client),
                    }
                }
                for command in orders.try_iter() {
                    let change = match command {
                        Command::Sets(sets) => {
                            show.apply_sets(&sets).unwrap();
                            Change::Sets(sets)
                        }
                        Command::Edits(edits) => {
                            show.apply(&edits).unwrap();
                            Change::Edits(edits)
                        }
                        Command::Restart => {
                            revision = Revision(0);
                            subscribers.clear();
                            for client in &clients {
                                inbox.send(*client, EngineMessage::Hello(hello()));
                            }
                            continue;
                        }
                    };
                    revision.0 += 1;
                    for subscriber in &subscribers {
                        let delta = Delta {
                            revision,
                            change: change.clone(),
                            recall: None,
                        };
                        inbox.send(*subscriber, EngineMessage::Delta(delta));
                    }
                }
            }
        });
        Self {
            hub,
            commands,
            stop,
            worker: Some(worker),
        }
    }

    fn send(&self, command: Command) {
        self.commands.send(command).unwrap();
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            worker.join().unwrap();
        }
    }
}

/// A test renderer: a loopback socket.
fn receiver() -> UdpSocket {
    let socket = UdpSocket::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_millis(400)))
        .unwrap();
    socket
}

fn renderer(id: RendererId, socket: &UdpSocket) -> Renderer {
    Renderer {
        id,
        name: "Loopback".into(),
        protocol: RendererProtocol::AdmOsc,
        address: IpAddr::V4(Ipv4Addr::LOCALHOST),
        port: NonZeroU16::new(socket.local_addr().unwrap().port()).unwrap(),
    }
}

fn object(renderer: RendererId, number: u16) -> ChannelObject {
    ChannelObject::new(renderer, NonZeroU16::new(number).unwrap())
}

/// A show with two mono channels and no renderer.
fn show() -> Show {
    let mut show = Show::new(
        ShowId::generate(),
        "Objects",
        SampleRate::Hz48000,
        ClockSource::Local(String::new()),
    );
    for name in ["Lead", "Choir"] {
        show.channels
            .push(Channel::new(ChannelId::generate(), name, Width::Mono));
    }
    show
}

/// One received bundle: the object number, its ADM aed values and its
/// name, if the bundle had one.
#[derive(Debug, PartialEq)]
struct Bundle {
    number: u16,
    aed: [f32; 3],
    name: Option<String>,
}

fn receive(socket: &UdpSocket) -> Option<(Bundle, Instant)> {
    let mut buffer = [0_u8; 1536];
    let size = socket.recv(&mut buffer).ok()?;
    let at = Instant::now();
    let OscPacket::Bundle(bundle) = rosc::decoder::decode_udp(&buffer[..size]).unwrap().1 else {
        panic!("a renderer gets bundles");
    };
    let mut number = 0;
    let mut aed = None;
    let mut name = None;
    for packet in bundle.content {
        let OscPacket::Message(message) = packet else {
            panic!("no nested bundle");
        };
        let parts: Vec<&str> = message.addr.split('/').collect();
        let ["", "adm", "obj", n, key] = parts.as_slice() else {
            panic!("not an ADM object address: {}", message.addr);
        };
        number = n.parse().unwrap();
        match (*key, message.args.as_slice()) {
            ("aed", [OscType::Float(a), OscType::Float(e), OscType::Float(d)]) => {
                aed = Some([*a, *e, *d]);
            }
            ("name", [OscType::String(text)]) => name = Some(text.clone()),
            other => panic!("unexpected {other:?}"),
        }
    }
    let aed = aed.expect("every bundle has the position");
    Some((Bundle { number, aed, name }, at))
}

/// Every bundle until none comes for the socket's timeout.
fn receive_all(socket: &UdpSocket) -> Vec<(Bundle, Instant)> {
    std::iter::from_fn(|| receive(socket)).collect()
}

fn set(channel: ChannelId, param: ChannelParam, value: f32, ramp: Option<Ramp>) -> Command {
    Command::Sets(vec![ParamSet {
        target: ParamRef::Channel(channel, param),
        value: ParamValue::Number(value),
        ramp,
    }])
}

/// A placed channel's first bundle carries its present position and name.
/// A moved azimuth arrives with the ADM sign (positive to the left), and
/// elevation and distance arrive unchanged; a channel name change sends
/// the name again.
#[test]
fn a_moved_position_arrives_with_the_adm_address_and_sign() {
    let socket = receiver();
    let room = RendererId::generate();
    let mut show = show();
    let lead = show.channels[0].id;
    show.channels[0].position.azimuth = -45.0;
    show.renderers.push(renderer(room, &socket));
    show.channels[0].object = Some(object(room, 3));
    let engine = Engine::new(show);
    let _renderers = Renderers::start(&engine.hub).unwrap();

    let first = receive(&socket).expect("the present position").0;
    assert_eq!(
        first,
        Bundle {
            number: 3,
            aed: [45.0, 0.0, 1.0],
            name: Some("Lead".into()),
        }
    );
    engine.send(set(lead, ChannelParam::Azimuth, 30.0, None));
    assert_eq!(receive(&socket).unwrap().0.aed, [-30.0, 0.0, 1.0]);
    engine.send(set(lead, ChannelParam::Elevation, 20.0, None));
    assert_eq!(receive(&socket).unwrap().0.aed, [-30.0, 20.0, 1.0]);
    engine.send(set(lead, ChannelParam::Distance, 0.5, None));
    assert_eq!(receive(&socket).unwrap().0.aed, [-30.0, 20.0, 0.5]);
    engine.send(Command::Edits(vec![Edit::RenameStrip {
        strip: lambda_model::StripRef::Channel(lead),
        name: "Lead vocal".into(),
    }]));
    let renamed = receive(&socket).unwrap().0;
    assert_eq!(renamed.name.as_deref(), Some("Lead vocal"));
    assert_eq!(renamed.aed, [-30.0, 20.0, 0.5]);
    // A value that no position reads sends nothing.
    engine.send(set(lead, ChannelParam::Fader, -10.0, None));
    assert!(receive(&socket).is_none());
}

/// A recall with a 400 ms ramp (as the engine commits it: the target with
/// its ramp) moves the object: values between, at most one bundle each
/// 20 ms, and the exact final value last and once.
#[test]
fn a_ramped_recall_sends_paced_values_and_the_final_value_last() {
    let socket = receiver();
    let room = RendererId::generate();
    let mut show = show();
    let lead = show.channels[0].id;
    show.renderers.push(renderer(room, &socket));
    show.channels[0].object = Some(object(room, 1));
    let engine = Engine::new(show);
    let _renderers = Renderers::start(&engine.hub).unwrap();
    assert_eq!(receive(&socket).unwrap().0.aed, [0.0, 0.0, 1.0]);

    let start = Instant::now();
    engine.send(set(lead, ChannelParam::Azimuth, 90.0, Ramp::from_ms(400)));
    let received = receive_all(&socket);
    let azimuths: Vec<f32> = received.iter().map(|(b, _)| b.aed[0]).collect();
    assert!(azimuths.len() >= 5, "intermediate values: {azimuths:?}");
    assert!(
        azimuths.len() <= 400 / 20 + 2,
        "at most one bundle each 20 ms: {azimuths:?}"
    );
    assert!(
        azimuths.windows(2).all(|pair| pair[1] < pair[0]),
        "the object moves one way, to the right (ADM: down): {azimuths:?}"
    );
    assert!(azimuths[..azimuths.len() - 1].iter().all(|a| *a > -90.0));
    assert_eq!(azimuths.last(), Some(&-90.0), "the final value is last");
    let last = received.last().unwrap().1;
    assert!(
        last >= start + Duration::from_millis(400),
        "not before the end"
    );
    // The receive times keep the pace, less the scheduler's jitter.
    let gaps = received.windows(2).map(|pair| pair[1].1 - pair[0].1);
    assert!(gaps.min().unwrap() >= INTERVAL / 2);
}

/// Adding a renderer and placing two channels on it sends each present
/// position once; an edit that changes no object sends nothing; a new
/// engine run sends every position once again.
#[test]
fn adding_a_renderer_sends_the_present_positions_once() {
    let socket = receiver();
    let hall = RendererId::generate();
    let mut show = show();
    let [lead, choir] = [show.channels[0].id, show.channels[1].id];
    show.channels[1].position.azimuth = 60.0;
    let engine = Engine::new(show);
    let _renderers = Renderers::start(&engine.hub).unwrap();
    assert!(receive(&socket).is_none(), "no renderer, nothing sent");

    let place = |channel, number| Edit::SetChannelObject {
        channel,
        object: Some(object(hall, number)),
    };
    engine.send(Command::Edits(vec![
        Edit::AddRenderer(renderer(hall, &socket)),
        place(lead, 1),
        place(choir, 2),
    ]));
    let mut first: Vec<(u16, [f32; 3])> = receive_all(&socket)
        .into_iter()
        .map(|(b, _)| (b.number, b.aed))
        .collect();
    first.sort_by_key(|(number, _)| *number);
    assert_eq!(first, [(1, [0.0, 0.0, 1.0]), (2, [-60.0, 0.0, 1.0])]);

    engine.send(Command::Edits(vec![Edit::RenameShow("Night".into())]));
    assert!(receive(&socket).is_none(), "nothing moved");

    engine.send(Command::Restart);
    let again = receive_all(&socket);
    assert_eq!(again.len(), 2, "each object once after a restart");
}

/// A renderer on a closed loopback port: the sender counts each refused
/// datagram and keeps the last error in its report, and a second renderer
/// of the same show still gets every move. The control thread reads the
/// report only, which never waits for a send: each read returns within
/// 5 ms while the errors grow.
#[test]
fn an_unreachable_renderer_counts_errors_and_holds_nothing_up() {
    let socket = receiver();
    let closed = {
        let gone = receiver();
        renderer(RendererId::generate(), &gone)
    };
    let room = RendererId::generate();
    let mut show = show();
    let [lead, choir] = [show.channels[0].id, show.channels[1].id];
    show.renderers.push(closed.clone());
    show.renderers.push(renderer(room, &socket));
    show.channels[0].object = Some(object(closed.id, 1));
    show.channels[1].object = Some(object(room, 1));
    let engine = Engine::new(show);
    let renderers = Renderers::start(&engine.hub).unwrap();
    assert!(receive(&socket).is_some());

    let mut slowest = Duration::ZERO;
    for step in 1..=20_u8 {
        let azimuth = f32::from(step);
        engine.send(Command::Sets(
            [lead, choir]
                .map(|channel| ParamSet {
                    target: ParamRef::Channel(channel, ChannelParam::Azimuth),
                    value: ParamValue::Number(azimuth),
                    ramp: None,
                })
                .to_vec(),
        ));
        let (bundle, _) = receive(&socket).expect("the reachable renderer gets every move");
        assert_eq!(bundle.aed[0], -azimuth);
        let read = Instant::now();
        let _ = renderers.report();
        slowest = slowest.max(read.elapsed());
    }
    assert!(
        slowest < Duration::from_millis(5),
        "a report read took {slowest:?}"
    );
    // The worker writes the report when a counter changes, after it sends: wait for the
    // counts of both renderers.
    let deadline = Instant::now() + Duration::from_secs(2);
    let report = loop {
        let report = renderers.report();
        let settled = report.first().is_some_and(|r| r.errors >= 5)
            && report.get(1).is_some_and(|r| r.sent >= 21);
        if settled || Instant::now() > deadline {
            break report;
        }
        thread::sleep(Duration::from_millis(10));
    };
    let [unreachable, reachable] = report.as_slice() else {
        panic!("one report per renderer, in show order: {report:?}");
    };
    assert_eq!(unreachable.renderer, closed.id);
    assert!(unreachable.errors >= 5, "{unreachable:?}");
    assert!(unreachable.last_error.is_some());
    assert_eq!(reachable.renderer, room);
    assert_eq!(reachable.errors, 0);
    assert_eq!(reachable.sent, 21);
}
