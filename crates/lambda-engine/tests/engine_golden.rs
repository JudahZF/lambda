//! Golden render of the reference show through the offline runner.
//!
//! The reference show is the shape of a small live show: 32 mono and 4
//! stereo channels with the template inserts (HPF, gate, 4-band EQ,
//! compressor), 8 aux buses, 2 groups into main, a reverb return and a
//! delay return into main, a matrix fed by main, and the cue bus with two
//! soloed strips. The test proves two things:
//!
//! - The output is bit-identical with 1, 2 and 8 workers (architecture
//!   section 5).
//! - The output does not change unless a change means it to: its hash
//!   equals [`GOLDEN`].
//! - Meters for effect views (FX detail, cue, outputs, four spectrum taps)
//!   do not change the output, with any worker count.
//!
//! # Update the golden hash
//!
//! Only when a DSP, compiler or routing change is meant to change the
//! output: run this test, copy the `actual` hash from the failure message
//! into [`GOLDEN`] for that platform, and say why in the commit message.
//! Kernels call the platform maths library, so each OS and architecture has
//! its own hash. A platform with no entry checks only the worker counts and
//! prints its hash.

use std::num::NonZeroU16;

use lambda_dsp::{FxKind, ParamId, SampleRate, Width};
use lambda_engine::control::ClientId;
use lambda_engine::offline::{Offline, OfflineConfig};
use lambda_engine::plan::{BlockFrames, IoChannels, Planar};
use lambda_model::{
    Bus, BusId, BusPreset, BusProfile, BusSend, Channel, ChannelId, ChannelTemplate, ClockSource,
    CueId, CueSource, FxId, FxInstance, InputPatch, IoChannel, LoudnessTap, OutputPatch,
    OutputSource, ParamValues, Show, ShowId, Solo, SourceSide, StripRef, Tap, TemplateFx,
    TemplateId,
};
use lambda_protocol::{EngineMessage, MeterTap, Request, SpectrumTap, Subscribe};

/// The hash of the reference render, per `(target_os, target_arch)`.
/// (Refresh the `macos`/`aarch64` hash on Apple Silicon after DSP spec updates.)
const GOLDEN: &[(&str, &str, u64)] = &[("linux", "x86_64", 0x2bc0_b683_87c7_5432)];

const MONO_CHANNELS: u16 = 32;
const STEREO_CHANNELS: u16 = 4;
const AUXES: u16 = 8;
const INPUTS: u16 = MONO_CHANNELS + 2 * STEREO_CHANNELS;
/// Main (2), the auxes (1 each), the matrix (2), the cue bus (2).
const OUTPUTS: u16 = 2 + AUXES + 2 + 2;
const BLOCK: u16 = 64;
/// About 0.34 s at 48 kHz: long enough for the gates, compressors and the
/// delay return to act.
const FRAMES: usize = 16_384;

/// The template of every channel: HPF at 100 Hz, gate, 4-band EQ with a
/// boost and a cut, compressor that acts on the test signal.
fn template() -> ChannelTemplate {
    let fx = |kind: FxKind, values: &[(u16, f32)]| {
        let mut params = ParamValues::defaults(kind);
        params
            .0
            .extend(values.iter().map(|&(id, value)| (ParamId(id), value)));
        Some(TemplateFx {
            kind,
            params,
            bypass: false,
            disabled: false,
            uncompensated: false,
        })
    };
    ChannelTemplate {
        id: TemplateId::generate(),
        name: "Vocal".into(),
        inserts: vec![
            fx(FxKind::HpLp, &[(3, 100.0)]),
            fx(FxKind::Gate, &[(1, -50.0)]),
            // Band 2 gain +3 dB, band 4 gain -4 dB.
            fx(FxKind::Eq4, &[(2 * 16 + 3, 3.0), (4 * 16 + 3, -4.0)]),
            fx(FxKind::Compressor, &[(1, -24.0), (6, 4.0)]),
        ],
    }
}

fn bus(preset: BusPreset, width: Width, profile: BusProfile) -> Bus {
    Bus::new(BusId::generate(), preset, width, profile)
}

/// The buses that the channels of the reference show send to.
struct Routing {
    main: BusId,
    groups: [BusId; 2],
    auxes: Vec<BusId>,
    /// The FX returns and the send level of each channel to them.
    returns: [(BusId, f32); 2],
}

/// Adds the buses, their FX and the output patch. Outputs: main 0–1, aux
/// `a` at `2 + a`, matrix 10–11, cue 12–13.
fn add_buses(show: &mut Show) -> Routing {
    let mut main = bus(BusPreset::Main, Width::Stereo, BusProfile::In32);
    let mut groups = [
        bus(BusPreset::Group, Width::Stereo, BusProfile::In32),
        bus(BusPreset::Group, Width::Stereo, BusProfile::In32),
    ];
    let auxes: Vec<_> = (0..AUXES)
        .map(|_| bus(BusPreset::Aux, Width::Mono, BusProfile::In64))
        .collect();
    let mut reverb = bus(BusPreset::FxReturn, Width::Stereo, BusProfile::In64);
    let mut delay = bus(BusPreset::FxReturn, Width::Stereo, BusProfile::In64);
    let mut matrix = bus(BusPreset::Matrix, Width::Stereo, BusProfile::In32);
    let routing = Routing {
        main: main.id,
        groups: [groups[0].id, groups[1].id],
        auxes: auxes.iter().map(|aux| aux.id).collect(),
        returns: [(reverb.id, -12.0), (delay.id, -18.0)],
    };

    for group in &mut groups {
        group.sends.push(BusSend::new(routing.main, Tap::PostFader));
    }
    for (strip, kind) in [(&mut reverb, FxKind::Reverb), (&mut delay, FxKind::Delay)] {
        let fx = FxInstance::new(FxId::generate(), kind, Width::Stereo);
        strip.inserts[0] = Some(fx.id);
        strip.sends.push(BusSend::new(routing.main, Tap::PostFader));
        show.fx.push(fx);
    }
    main.sends.push(BusSend::new(matrix.id, Tap::PostFader));
    matrix.fader_db = -6.0;
    let mut outputs = vec![OutputSource::Bus(routing.main)];
    outputs.extend(routing.auxes.iter().map(|&aux| OutputSource::Bus(aux)));
    outputs.extend([OutputSource::Bus(matrix.id), OutputSource::Cue(CueId::A)]);
    let mut output = 0;
    for source in outputs {
        show.patch.outputs.push(OutputPatch {
            source,
            output: IoChannel(output),
            group: None,
        });
        output += match source {
            OutputSource::Bus(id) if routing.auxes.contains(&id) => 1,
            _ => 2,
        };
    }
    show.cue.idle = CueSource::Bus(routing.main);
    show.buses.push(main);
    show.buses.extend(groups);
    show.buses.extend(auxes);
    show.buses.extend([reverb, delay, matrix]);
    routing
}

/// Channel `index` of the reference show, with its sends and values but no
/// inserts. Mono up to 31, then stereo.
fn channel(index: u16, routing: &Routing) -> Channel {
    let width = if index < MONO_CHANNELS {
        Width::Mono
    } else {
        Width::Stereo
    };
    let mut channel = Channel::new(ChannelId::generate(), format!("Ch {index}"), width);
    let step = f32::from(index);
    channel.pan = -90.0 + step * 5.0;
    channel.fader_db = -3.0 - f32::from(index % 5);
    channel.trim_db = f32::from(index % 3);
    channel.invert[0] = index == 7;
    channel.align_ms = if index == 9 { 2.5 } else { 0.0 };
    channel.mute = index == 30;
    channel.solo = match index {
        5 => Solo::Pfl,
        33 => Solo::Afl,
        _ => Solo::Off,
    };
    // Channels 0–15 feed main; 16–31 group 1; the stereo channels group 2.
    let direct = match index {
        0..16 => routing.main,
        16..32 => routing.groups[0],
        _ => routing.groups[1],
    };
    channel.sends.push(BusSend::new(direct, Tap::PostFader));
    for (number, &aux) in (0u16..).zip(&routing.auxes) {
        let mut send = BusSend::new(aux, Tap::PreFader);
        send.level_db = -6.0 - f32::from((number + index) % 12);
        channel.sends.push(send);
    }
    for (target, level_db) in routing.returns {
        let mut send = BusSend::new(target, Tap::PostFader);
        send.level_db = level_db;
        send.pan = step * 4.0 - 70.0;
        channel.sends.push(send);
    }
    channel
}

/// Builds the reference show. Channel `c` reads input `c` (mono) or two
/// inputs from 32 (stereo). Each channel is added with the template.
fn reference_show() -> Show {
    let mut show = Show::new(
        ShowId::generate(),
        "Reference",
        SampleRate::Hz48000,
        ClockSource::Tunnel,
    );
    let routing = add_buses(&mut show);
    let template = template();
    let mut input = 0;
    for index in 0..MONO_CHANNELS + STEREO_CHANNELS {
        let channel = channel(index, &routing);
        let (id, width) = (channel.id, channel.width);
        let edits = template
            .edits(channel, u32::from(index), FxId::generate)
            .expect("the template fits");
        show.apply(&edits).expect("the template edits are valid");
        show.patch.inputs.push(InputPatch {
            channel: id,
            side: SourceSide::A,
            input: IoChannel(input),
        });
        input += lambda_model::channel_count(width);
    }
    show.validate().expect("the reference show is valid");
    show
}

/// A deterministic input: per channel a triangle wave plus noise, gated on
/// and off every 4096 frames on odd channels so that the gates act. Integer
/// arithmetic only, so it is the same on every platform.
fn reference_input() -> Planar {
    let mut input = Planar::new(usize::from(INPUTS), FRAMES);
    for (index, channel) in input.iter_mut().enumerate() {
        let period = 40 + 13 * index;
        let scale = f32::from(u16::try_from(period).unwrap_or(u16::MAX));
        let mut noise = 0x9e37_79b9_u32 ^ u32::try_from(index).unwrap_or(0);
        for (frame, sample) in channel.iter_mut().enumerate() {
            noise ^= noise << 13;
            noise ^= noise >> 17;
            noise ^= noise << 5;
            let phase = frame % period;
            let triangle = 2 * phase.min(period - phase);
            let triangle = f32::from(u16::try_from(triangle).unwrap_or(0)) / scale - 0.5;
            let hiss = f32::from((noise >> 16) as u16) / 65_536.0 - 0.5;
            let open = index % 2 == 0 || (frame / 4096) % 2 == 0;
            *sample = if open {
                0.4 * triangle + 0.05 * hiss
            } else {
                0.0
            };
        }
    }
    input
}

/// 64-bit FNV-1a over the bits of every sample, channel by channel.
fn fnv1a(output: &Planar) -> u64 {
    output
        .iter()
        .flatten()
        .flat_map(|sample| sample.to_bits().to_le_bytes())
        .fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
        })
}

fn offline(show: &Show, workers: u16) -> Offline {
    let config = OfflineConfig {
        fx: lambda_engine::FxKinds::default(),
        block: BlockFrames::new(BLOCK).expect("a valid block size"),
        io: IoChannels {
            inputs: INPUTS,
            outputs: OUTPUTS,
        },
        workers: NonZeroU16::new(workers).expect("at least one worker"),
    };
    Offline::new(show.clone(), config).expect("the reference show starts")
}

fn render(show: &Show, input: &Planar, workers: u16) -> Planar {
    offline(show, workers).render(input)
}

#[test]
fn reference_show_render_matches_the_golden_hash_with_one_two_and_eight_workers() {
    let show = reference_show();
    let input = reference_input();
    let output = render(&show, &input, 1);
    for (index, channel) in output.iter().enumerate() {
        assert!(
            channel.iter().all(|sample| sample.is_finite()),
            "output {index} is not finite"
        );
        assert!(
            channel.iter().any(|sample| *sample != 0.0),
            "output {index} is silent: the reference show does not route to it"
        );
    }
    let hash = fnv1a(&output);
    for workers in [2, 8] {
        assert_eq!(
            fnv1a(&render(&show, &input, workers)),
            hash,
            "{workers} workers changed the output"
        );
    }
    let platform = (std::env::consts::OS, std::env::consts::ARCH);
    match GOLDEN.iter().find(|(os, arch, _)| (*os, *arch) == platform) {
        Some(&(_, _, golden)) => assert_eq!(
            hash, golden,
            "the reference render changed: actual {hash:#018x}, golden {golden:#018x} \
             (see the module docs to update it)"
        ),
        None => eprintln!("no golden hash for {platform:?}; actual {hash:#018x}"),
    }
}

/// Architecture section 5 (determinism): FX detail meters on every insert,
/// the cue and output meters, four spectrum taps and four metered taps
/// (loudness, with a goniometer) leave the render bit-identical, with 1, 2
/// and 8 workers. The frames prove that every feature ran.
#[test]
fn meters_and_the_analyser_leave_the_render_bit_identical() {
    let mut show = reference_show();
    let input = reference_input();
    let plain = fnv1a(&render(&show, &input, 1));
    let channel = |index: usize| StripRef::Channel(show.channels[index].id);
    let metered: Vec<LoudnessTap> = [
        (StripRef::Bus(show.buses[0].id), MeterTap::PostFader),
        (channel(0), MeterTap::Input),
        (channel(33), MeterTap::PreFader),
        (StripRef::Bus(show.buses[1].id), MeterTap::PostFader),
    ]
    .into_iter()
    .map(|(strip, tap)| LoudnessTap { strip, tap })
    .collect();
    show.loudness.taps.clone_from(&metered);
    let taps = [
        SpectrumTap::Strip(channel(0), MeterTap::PreFader),
        SpectrumTap::Strip(channel(33), MeterTap::Input),
        SpectrumTap::Strip(StripRef::Bus(show.buses[0].id), MeterTap::PostFader),
        SpectrumTap::Cue,
    ];
    for workers in [1, 2, 8] {
        let mut engine = offline(&show, workers);
        for (id, tap) in (1..).zip(taps) {
            let all = id == 1;
            let subscribe = Subscribe {
                fx: if all {
                    show.fx.iter().map(|fx| fx.id).collect()
                } else {
                    Vec::new()
                },
                cue: all,
                outputs: all,
                spectra: vec![tap],
                loudness: all,
                goniometer: all.then_some(metered[0]),
                ..Subscribe::default()
            };
            engine.client(ClientId(id), Request::Subscribe(subscribe));
        }
        let output = engine.render(&input);
        assert_eq!(fnv1a(&output), plain, "{workers} workers with meters on");
        let frame = (engine.take_messages().into_iter().rev())
            .find_map(|outgoing| match outgoing.message {
                EngineMessage::Meters(frame) if outgoing.to == ClientId(1) => Some(frame),
                _ => None,
            })
            .expect("a meter frame");
        assert_eq!(frame.fx.len(), show.fx.len());
        assert!(frame.fx.iter().any(|fx| !fx.values.is_empty()));
        assert!(frame.cue.iter().all(|peak| peak.is_finite()));
        assert_eq!(frame.outputs.len(), usize::from(OUTPUTS));
        let spectrum = frame.spectra.first().expect("a spectrum");
        assert!(spectrum.bands.iter().any(|band| band.is_finite()));
        let taps: Vec<LoudnessTap> = frame.loudness.iter().map(|meter| meter.tap).collect();
        assert_eq!(taps, metered);
        assert!(
            frame
                .loudness
                .iter()
                .any(|meter| meter.momentary.is_finite())
        );
        let goniometer = frame.goniometer.expect("a goniometer");
        assert!(goniometer.pairs.iter().any(|&byte| byte != 0));
    }
}
