use super::*;
use lambda_engine::{
    control::ClientId,
    offline::{Offline, OfflineConfig},
    plan::{BlockFrames, IoChannels, Planar},
};
use lambda_model::{ClockSource, SampleRate, Starter};
use std::num::NonZeroU16;

fn engine() -> Offline {
    let mut show = Show::new(
        ShowId::generate(),
        "Sound check",
        SampleRate::Hz48000,
        ClockSource::Tunnel,
    );
    show.apply(&Starter::FrontOfHouse.edits(2, 2).unwrap())
        .unwrap();
    Offline::new(
        show,
        OfflineConfig {
            fx: lambda_engine::FxKinds::default(),
            block: BlockFrames::new(64).unwrap(),
            io: IoChannels {
                inputs: 2,
                outputs: 2,
            },
            workers: NonZeroU16::MIN,
        },
    )
    .unwrap()
}

fn deliver(mirror: &mut Mirror, message: &EngineMessage) -> Value {
    let bytes = cbor::encode(message);
    serde_json::from_str(&mirror.feed(&bytes).unwrap()).unwrap()
}

fn exchange(engine: &mut Offline, mirror: &mut Mirror, client: u64, bytes: &[u8]) -> Value {
    let ClientMessage::Request(id, request) = cbor::decode(bytes).unwrap() else {
        panic!("expected a request");
    };
    let response = engine.client(ClientId(client), request);
    deliver(mirror, &EngineMessage::Response(id, Box::new(response)))
}

fn connect(engine: &mut Offline, mirror: &mut Mirror, client: u64) -> Value {
    let bytes = mirror.hello(&[], true).unwrap();
    let ClientMessage::Hello(hello) = cbor::decode(&bytes).unwrap() else {
        panic!("expected a hello");
    };
    let accepted = engine.control().accept_hello(hello, true).unwrap();
    deliver(mirror, &EngineMessage::Hello(accepted));
    let bytes = mirror.subscribe(1).unwrap();
    exchange(engine, mirror, client, &bytes)
}

fn render(engine: &mut Offline) -> f32 {
    let mut input = Planar::new(2, 4096);
    input.iter_mut().next().unwrap().fill(0.5);
    let output = engine.render(&input);
    output.iter().next().unwrap()[4095]
}

#[test]
fn two_clients_follow_the_audio_and_a_thousand_commits() {
    let mut engine = engine();
    let mut clients = [Mirror::new(), Mirror::new()];
    for (id, mirror) in [0, 1].into_iter().zip(&mut clients) {
        assert_eq!(connect(&mut engine, mirror, id)["kind"], "ready");
        let bytes = mirror.subscribe(2).unwrap();
        assert_eq!(exchange(&mut engine, mirror, id, &bytes)["kind"], "ready");
    }
    let strip = engine.control().show().channels[0].id.0.to_string();
    assert!(render(&mut engine).abs() < 1e-6);
    let mut heard_meter = false;
    let mut seed = 123_u32;
    for index in 0_u16..1000 {
        let who = index % 2;
        let mirror = &mut clients[usize::from(who)];
        match index {
            0 => mirror.fader(&strip, 0.).unwrap(),
            1 => mirror.fader(&strip, -6.).unwrap(),
            2 => mirror.mute(&strip, true).unwrap(),
            3 => mirror.fader(&strip, f32::NEG_INFINITY).unwrap(),
            4 => mirror.mute(&strip, false).unwrap(),
            _ => {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let db = -f32::from(u16::try_from(seed % 6000).unwrap()) / 100.;
                mirror.fader(&strip, -20.).unwrap();
                mirror.fader(&strip, db).unwrap();
            }
        }
        let bytes = mirror.flush(3).unwrap();
        let ClientMessage::Request(_, Request::Set(sets)) = cbor::decode(&bytes).unwrap() else {
            panic!("invalid set");
        };
        assert_eq!(sets.len(), 1);
        assert_eq!(
            exchange(&mut engine, mirror, u64::from(who), &bytes)["kind"],
            "done"
        );
        if index < 5 {
            let expected = [0.353_553, 0.177_196, 0., 0., 0.][usize::from(index)];
            let sample = render(&mut engine);
            assert!((sample - expected).abs() < 1e-4, "{index}: {sample}");
        } else {
            engine.render_block(&[&[0.; 64][..]; 2], &mut [&mut [0.; 64], &mut [0.; 64]]);
        }
        for outgoing in engine.take_messages() {
            let mirror = &mut clients[usize::try_from(outgoing.to.0).unwrap()];
            let event = deliver(mirror, &outgoing.message);
            if let Some(peaks) = event["peaks"].as_array() {
                heard_meter |= peaks
                    .iter()
                    .any(|p| p[0] == strip && p[1].as_f64().unwrap() > -10.);
            }
        }
        for mirror in &clients {
            assert_eq!(mirror.current().unwrap(), engine.control().show());
            assert_eq!(mirror.revision, engine.control().revision());
        }
    }
    assert!(heard_meter);
}

#[test]
fn reconnect_replays_only_contiguous_history_and_drops_unsent_commands() {
    let mut engine = engine();
    let mut mirror = Mirror::new();
    connect(&mut engine, &mut mirror, 0);
    let strip = engine.control().show().channels[0].id.0.to_string();
    mirror.fader(&strip, -6.).unwrap();
    let bytes = mirror.flush(2).unwrap();
    exchange(&mut engine, &mut mirror, 0, &bytes);
    engine.take_messages();
    mirror.mute(&strip, true).unwrap();
    assert!(connect(&mut engine, &mut mirror, 0).is_null());
    assert!(mirror.flush(3).unwrap().is_empty());
    assert!(mirror.fader(&strip, 0.).is_err());
    for message in engine.take_messages() {
        deliver(&mut mirror, &message.message);
    }
    assert!(mirror.subscribed);
    assert_eq!(mirror.current().unwrap(), engine.control().show());
    for db in [-8., -12.] {
        mirror.fader(&strip, db).unwrap();
        let bytes = mirror.flush(4).unwrap();
        exchange(&mut engine, &mut mirror, 0, &bytes);
    }
    let last = engine.take_messages().pop().unwrap();
    assert_eq!(deliver(&mut mirror, &last.message)["kind"], "resync");
    assert!(mirror.view().is_err());
    let bytes = mirror.subscribe(5).unwrap();
    assert_eq!(
        exchange(&mut engine, &mut mirror, 0, &bytes)["kind"],
        "ready"
    );
    assert_eq!(mirror.current().unwrap(), engine.control().show());
}

#[test]
fn access_loss_rejections_and_offline_isolation() {
    let mut engine = engine();
    let mut mirror = Mirror::new();
    connect(&mut engine, &mut mirror, 0);
    let show = engine.control().show();
    let strip = show.channels[0].id.0.to_string();
    let bus = show.buses[0].id;
    let document = cbor::encode(show);
    assert!(mirror.document().is_err());
    assert!(mirror.open(&document).is_err());
    mirror.mute(&strip, true).unwrap();
    deliver(&mut mirror, &EngineMessage::Access(Access::Mix(vec![bus])));
    assert!(mirror.mute(&strip, true).is_err());
    assert!(mirror.flush(2).unwrap().is_empty());
    assert!(mirror.shows(3, "save").is_err());
    mirror.mute(&bus.0.to_string(), true).unwrap();
    let _ = mirror.flush(4).unwrap();
    let stale = EngineMessage::Response(RequestId(4), Box::new(Response::Stale(mirror.revision)));
    assert_eq!(deliver(&mut mirror, &stale)["kind"], "error");
    assert_eq!(mirror.current().unwrap(), show);
    let mut offline = Mirror::new();
    offline.open(&document).unwrap();
    assert!(offline.hello(&[], true).is_err());
    offline.fader(&strip, -6.).unwrap();
    assert!(offline.flush(1).unwrap().is_empty());
    let mut expected = show.clone();
    expected.channels[0].fader_db = -6.;
    assert_eq!(
        lambda_model::load_show(&offline.document().unwrap()).unwrap(),
        expected
    );
}
