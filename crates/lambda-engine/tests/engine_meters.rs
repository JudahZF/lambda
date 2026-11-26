//! Meters for effect views through the offline runner (architecture section
//! 5.2): FX detail meters, the cue and output meters, and the spectrum.
//!
//! - Detail meters arrive only when a client asks for them, and the peaks
//!   around an insert, the cue meter and the output meters agree with the
//!   rendered audio.
//! - A sine of a known level reads that level in its spectrum band.
//! - A fifth different spectrum tap is refused until a slot frees.
//! - A metered tap's integrated loudness runs on through a plan swap and a
//!   client that subscribes again; reset and the requests act on it.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "test signals use small frame counts"
)]

use std::num::NonZeroU16;

use lambda_dsp::{FxKind, ParamId, SampleRate, Width, db_to_gain, gain_to_db};
use lambda_engine::control::{ClientId, Outgoing};
use lambda_engine::offline::{Offline, OfflineConfig};
use lambda_engine::plan::{BlockFrames, IoChannels, Planar};
use lambda_model::{
    Bus, BusId, BusPreset, BusProfile, BusSend, Channel, ChannelId, ClockSource, CueId, CueSource,
    FxId, FxInstance, InputPatch, IoChannel, LoudnessTap, OutputPatch, OutputSource, Show, ShowId,
    SourceSide, StripRef, Tap,
};
use lambda_protocol::{
    EngineMessage, Failure, FxMeters, FxSide, LoudnessAction, LoudnessMeter, LoudnessRequest,
    MeterFrame, MeterTap, Request, Response, SPECTRUM_BANDS, SpectrumTap, Subscribe, TapLimit,
    Transaction,
};

const BLOCK: u16 = 64;
/// The sine level in dBFS (peak): 10 dB over the compressor threshold.
const LEVEL_DB: f32 = -6.0;
const THRESHOLD_DB: f32 = -16.0;

/// Input 0 → `vox` (compressor) → main → output 0. The cue bus plays main
/// on outputs 1 and 2.
struct Fixture {
    show: Show,
    vox: ChannelId,
    main: BusId,
    comp: FxId,
}

impl Fixture {
    fn new() -> Self {
        let mut show = Show::new(
            ShowId::generate(),
            "Meters",
            SampleRate::Hz48000,
            ClockSource::Tunnel,
        );
        let main = Bus::new(
            BusId::generate(),
            BusPreset::Main,
            Width::Mono,
            BusProfile::In32,
        );
        let mut vox = Channel::new(ChannelId::generate(), "vox", Width::Mono);
        vox.sends.push(BusSend::new(main.id, Tap::PostFader));
        let mut comp = FxInstance::new(FxId::generate(), FxKind::Compressor, Width::Mono);
        comp.params.0.insert(ParamId(1), THRESHOLD_DB);
        vox.inserts[0] = Some(comp.id);
        show.patch.inputs.push(InputPatch {
            channel: vox.id,
            side: SourceSide::A,
            input: IoChannel(0),
        });
        show.patch.outputs.extend([
            OutputPatch {
                source: OutputSource::Bus(main.id),
                output: IoChannel(0),
                group: None,
            },
            OutputPatch {
                source: OutputSource::Cue(CueId::A),
                output: IoChannel(1),
                group: None,
            },
        ]);
        show.cue.idle = CueSource::Bus(main.id);
        let (vox_id, main_id, comp_id) = (vox.id, main.id, comp.id);
        show.fx.push(comp);
        show.channels.push(vox);
        show.buses.push(main);
        show.validate().expect("the fixture show is valid");
        Self {
            show,
            vox: vox_id,
            main: main_id,
            comp: comp_id,
        }
    }

    fn offline(&self) -> Offline {
        let config = OfflineConfig {
            block: BlockFrames::new(BLOCK).expect("a valid block size"),
            io: IoChannels {
                inputs: 1,
                outputs: 3,
            },
            workers: NonZeroU16::new(2).expect("two workers"),
            fx: lambda_engine::FxKinds::default(),
        };
        Offline::new(self.show.clone(), config).expect("the fixture starts")
    }
}

/// `seconds` of a 1 kHz sine at [`LEVEL_DB`], from frame `start`.
fn sine(start: usize, seconds: f64) -> Planar {
    let frames = (48_000.0 * seconds) as usize;
    let mut input = Planar::new(1, frames);
    let amplitude = f64::from(db_to_gain(LEVEL_DB));
    for (n, sample) in (start..).zip(input.channel_mut(0)) {
        let phase = std::f64::consts::TAU * 1_000.0 * n as f64 / 48_000.0;
        *sample = (amplitude * phase.sin()) as f32;
    }
    input
}

/// The meter frames of `client`, in order.
fn frames(messages: Vec<Outgoing>, client: ClientId) -> Vec<MeterFrame> {
    messages
        .into_iter()
        .filter(|outgoing| outgoing.to == client)
        .filter_map(|outgoing| match outgoing.message {
            EngineMessage::Meters(frame) => Some(frame),
            _ => None,
        })
        .collect()
}

/// The sample peak of the last `frames` frames of `channel`, in dBFS.
fn tail_peak_db(output: &Planar, channel: usize, frames: usize) -> f32 {
    let samples = output.channel(channel);
    let peak = samples[samples.len() - frames..]
        .iter()
        .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
    gain_to_db(peak)
}

fn subscribe(offline: &mut Offline, client: ClientId, subscribe: Subscribe) {
    let response = offline.client(client, Request::Subscribe(subscribe));
    assert!(matches!(response, Response::Subscribed(_)), "{response:?}");
}

fn near(value: f32, expected: f32, tolerance: f32, what: &str) {
    assert!(
        (value - expected).abs() <= tolerance,
        "{what}: {value} dB, expected {expected} dB"
    );
}

#[test]
fn detail_meters_arrive_only_when_subscribed_and_agree_with_the_audio() {
    let fixture = Fixture::new();
    let mut offline = fixture.offline();
    let client = ClientId(1);
    let vox = StripRef::Channel(fixture.vox);
    subscribe(
        &mut offline,
        client,
        Subscribe {
            meters: vec![vox],
            ..Subscribe::default()
        },
    );
    offline.render(&sine(0, 0.2));
    let plain = frames(offline.take_messages(), client);
    assert!(plain.len() > 3, "{} frames", plain.len());
    for frame in &plain {
        assert_eq!(frame.strips.len(), 1);
        assert!(frame.fx.is_empty() && frame.cue.is_empty() && frame.outputs.is_empty());
        assert!(frame.spectra.is_empty());
    }

    let tap = SpectrumTap::Strip(vox, MeterTap::Input);
    let comp_out = SpectrumTap::Fx(fixture.comp, FxSide::Output);
    subscribe(
        &mut offline,
        client,
        Subscribe {
            meters: vec![vox],
            fx: vec![fixture.comp],
            cue: true,
            outputs: true,
            spectra: vec![tap, comp_out],
            ..Subscribe::default()
        },
    );
    let output = offline.render(&sine(9_600, 1.0));
    let frame = frames(offline.take_messages(), client)
        .pop()
        .expect("a meter frame");
    // The last frame covers at least the last 33 ms; the signal is steady.
    let window = 1_536;

    let [
        FxMeters {
            fx,
            input,
            output: after,
            values,
            ..
        },
    ] = frame.fx.as_slice()
    else {
        panic!("one FX detail entry: {:?}", frame.fx);
    };
    assert_eq!(*fx, fixture.comp);
    near(input[0], LEVEL_DB, 0.05, "peak before the compressor");
    // Main and output 0 play the compressor output at unity.
    let rendered = tail_peak_db(&output, 0, window);
    near(after[0], rendered, 0.02, "peak after the compressor");
    assert!(after[0] < LEVEL_DB - 6.0, "the compressor reduces the sine");
    assert_eq!(values.len(), 1);
    assert_eq!(values[0].id, 1, "the detector level");
    near(values[0].value, LEVEL_DB, 0.05, "detector level");

    for (channel, peak) in frame.outputs.iter().enumerate() {
        near(
            *peak,
            tail_peak_db(&output, channel, window),
            0.02,
            "output",
        );
    }
    assert_eq!(frame.outputs.len(), 3);
    assert_eq!(frame.cue.len(), 2);
    for (side, peak) in frame.cue.iter().enumerate() {
        near(*peak, tail_peak_db(&output, 1 + side, window), 0.02, "cue");
    }

    let [spectrum, after_comp] = frame.spectra.as_slice() else {
        panic!("two spectra: {:?}", frame.spectra);
    };
    // The tap out of the compressor reads the sine as it leaves it.
    assert_eq!(after_comp.tap, comp_out);
    near(after_comp.bands[34], after[0], 0.1, "1 kHz after");
    assert_eq!(spectrum.tap, tap);
    assert_eq!(spectrum.refused, None);
    assert_eq!(spectrum.bands.len(), SPECTRUM_BANDS);
    // A sine reads its peak level in its band (1 kHz is band 34).
    near(spectrum.bands[34], LEVEL_DB, 0.1, "the 1 kHz band");
    for (band, level) in spectrum.bands.iter().enumerate() {
        if band.abs_diff(34) >= 6 {
            assert!(*level < LEVEL_DB - 80.0, "band {band}: {level} dB");
        }
    }

    subscribe(
        &mut offline,
        client,
        Subscribe {
            meters: vec![vox],
            ..Subscribe::default()
        },
    );
    offline.render(&sine(57_600, 0.1));
    for frame in frames(offline.take_messages(), client) {
        assert!(frame.fx.is_empty() && frame.spectra.is_empty());
    }
}

#[test]
fn a_fifth_spectrum_tap_is_refused_until_a_slot_frees() {
    let fixture = Fixture::new();
    let mut offline = fixture.offline();
    let vox = StripRef::Channel(fixture.vox);
    let taps = [
        SpectrumTap::Strip(vox, MeterTap::Input),
        SpectrumTap::Strip(vox, MeterTap::PreFader),
        SpectrumTap::Strip(vox, MeterTap::PostFader),
        SpectrumTap::Strip(StripRef::Bus(fixture.main), MeterTap::PostFader),
        SpectrumTap::Cue,
    ];
    for (id, tap) in (1..).zip(taps) {
        subscribe(
            &mut offline,
            ClientId(id),
            Subscribe {
                spectra: vec![tap],
                ..Subscribe::default()
            },
        );
    }
    // A sixth client on a tap that has a slot shares it.
    subscribe(
        &mut offline,
        ClientId(6),
        Subscribe {
            spectra: vec![taps[0]],
            ..Subscribe::default()
        },
    );
    offline.render(&sine(0, 0.1));
    let messages = offline.take_messages();
    for (id, tap) in (1..).zip(taps).chain([(6, taps[0])]) {
        let frame = frames(messages.clone(), ClientId(id))
            .pop()
            .expect("a meter frame");
        let spectrum = frame.spectra.into_iter().next().expect("a spectrum entry");
        assert_eq!(spectrum.tap, tap);
        if id == 5 {
            assert_eq!(
                spectrum.refused,
                Some(TapLimit {
                    needed: 5,
                    available: 4
                })
            );
            assert!(spectrum.bands.is_empty());
        } else {
            assert_eq!(spectrum.refused, None, "client {id}");
            assert_eq!(spectrum.bands.len(), SPECTRUM_BANDS);
        }
    }

    // Client 1 leaves its tap, client 6 keeps it: still five taps. Then
    // client 6 leaves it too, and the cue tap gets the slot.
    subscribe(&mut offline, ClientId(1), Subscribe::default());
    offline.render(&sine(0, 0.05));
    let frame = frames(offline.take_messages(), ClientId(5)).pop();
    let refused = frame.and_then(|frame| frame.spectra.first()?.refused);
    assert!(refused.is_some(), "the shared tap keeps its slot");
    offline.client(ClientId(6), Request::Subscribe(Subscribe::default()));
    offline.render(&sine(0, 0.05));
    let frame = frames(offline.take_messages(), ClientId(5))
        .pop()
        .expect("a meter frame");
    let spectrum = frame.spectra.into_iter().next().expect("a spectrum entry");
    assert_eq!(spectrum.refused, None);
    assert_eq!(spectrum.bands.len(), SPECTRUM_BANDS);
}

/// The latest meters of `tap` that `client` received.
fn last_loudness(offline: &mut Offline, client: ClientId, tap: LoudnessTap) -> LoudnessMeter {
    frames(offline.take_messages(), client)
        .into_iter()
        .flat_map(|frame| frame.loudness)
        .rev()
        .find(|meter| meter.tap == tap)
        .expect("loudness meters of the tap")
}

/// `seconds` of the fixture sine at `gain_db` from its level.
fn quieter(seconds: f64, gain_db: f32) -> Planar {
    let mut input = sine(0, seconds);
    for sample in input.channel_mut(0) {
        *sample *= db_to_gain(gain_db);
    }
    input
}

/// The state of a metered tap is the engine's: the integrated loudness of
/// the first part survives a plan swap and a client that subscribes again,
/// so after a quieter second part it reads the gated mean of both parts,
/// not the second part alone. Stop holds it, reset clears it, and a tap
/// that the show does not meter is refused.
#[test]
fn integrated_loudness_survives_a_plan_swap_and_a_new_subscription() {
    let mut fixture = Fixture::new();
    let main = LoudnessTap {
        strip: StripRef::Bus(fixture.main),
        tap: MeterTap::PostFader,
    };
    fixture.show.loudness.taps.push(main);
    // Without the compressor, the second part is 6 dB down at main too.
    fixture.show.fx[0].bypass = true;
    let mut offline = fixture.offline();
    let client = ClientId(1);
    let watch = Subscribe {
        loudness: true,
        ..Subscribe::default()
    };
    subscribe(&mut offline, client, watch.clone());
    offline.render(&sine(0, 5.0));
    let first = last_loudness(&mut offline, client, main);
    assert!(first.integrated.is_finite() && first.running, "{first:?}");
    assert_eq!(first.correlation, None, "a mono tap has no correlation");

    // A plan swap: a new channel. Then the client goes and comes back.
    let Response::Subscribed(subscribed) =
        offline.client(client, Request::Subscribe(Subscribe::default()))
    else {
        panic!("a subscription");
    };
    let added = Channel::new(ChannelId::generate(), "new", Width::Mono);
    let response = offline.request(Request::Transaction(Transaction {
        base: subscribed.revision,
        edits: vec![lambda_model::Edit::AddChannel {
            channel: added,
            at: 1,
        }],
    }));
    assert!(matches!(response, Response::Accepted(_)), "{response:?}");
    offline.render(&quieter(5.0, -6.0));
    offline.take_messages();
    subscribe(&mut offline, client, watch);
    offline.render(&quieter(0.1, -6.0));
    let second = last_loudness(&mut offline, client, main);
    let energy = |lufs: f32| 10.0_f64.powf(f64::from(lufs) / 10.0);
    let both = 10.0 * f64::midpoint(energy(first.integrated), energy(second.short_term)).log10();
    near(
        second.integrated,
        both as f32,
        0.2,
        "integrated over both parts",
    );
    assert!(
        second.integrated > second.short_term + 1.5,
        "not the second part alone: {second:?}"
    );

    let act = |offline: &mut Offline, tap, action| {
        offline.client(client, Request::Loudness(LoudnessRequest { tap, action }))
    };
    assert_eq!(
        act(&mut offline, main, LoudnessAction::Stop),
        Response::Done
    );
    offline.render(&quieter(2.0, -12.0));
    let stopped = last_loudness(&mut offline, client, main);
    assert!(!stopped.running);
    near(stopped.integrated, second.integrated, 0.05, "stop holds");
    assert_eq!(
        act(&mut offline, main, LoudnessAction::Reset),
        Response::Done
    );
    assert_eq!(
        act(&mut offline, main, LoudnessAction::Start),
        Response::Done
    );
    offline.render(&quieter(2.0, -12.0));
    let reset = last_loudness(&mut offline, client, main);
    near(
        reset.integrated,
        reset.short_term,
        0.2,
        "after a reset, only the new part",
    );
    let other = LoudnessTap {
        strip: StripRef::Channel(fixture.vox),
        tap: MeterTap::Input,
    };
    assert_eq!(
        act(&mut offline, other, LoudnessAction::Reset),
        Response::Failed(Failure::Unsupported)
    );
}
