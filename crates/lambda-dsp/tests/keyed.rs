//! The side-chain key of the dynamics and band kinds (`spec/dsp/dynamics.md`,
//! "External key"): the detector reads the key, the gain acts on the audio,
//! and without a key every kernel is bit-identical to `process`.

#![allow(
    clippy::cast_precision_loss,
    clippy::float_cmp,
    reason = "tests use bounded frame counts and check exact replay"
)]

use lambda_dsp::{
    Fx, FxKind, KernelConfig, MAX_BLOCK_FRAMES, MAX_METERS, ParamId, SampleRate, Width, db_to_gain,
    gain_to_db,
};

fn fx(kind: FxKind, width: Width, values: &[(u16, f32)]) -> Fx {
    let config = KernelConfig::new(SampleRate::Hz48000, width, MAX_BLOCK_FRAMES).unwrap();
    let mut fx = Fx::new(kind, &config).unwrap();
    for &(id, value) in values {
        fx.set_param(ParamId(id), value);
    }
    fx.reset();
    fx
}

/// A deterministic noise of peak 0.5.
fn noise(frames: usize, mut seed: u32) -> Vec<f32> {
    (0..frames)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed >> 8) as f32 / (1 << 24) as f32 - 0.5
        })
        .collect()
}

/// Runs mono `audio` through `fx` keyed from mono `key`, in blocks of
/// `block` frames, and returns the audio and the listen output.
fn keyed(fx: &mut Fx, audio: &[f32], key: Option<&[f32]>, block: usize) -> (Vec<f32>, Vec<f32>) {
    let mut output = audio.to_vec();
    let mut listen = vec![0.0; audio.len()];
    let mut right = vec![0.0; block];
    for (start, chunk) in (0..).step_by(block).zip(output.chunks_mut(block)) {
        let frames = chunk.len();
        let key = key.map(|key| [&key[start..start + frames]]);
        let (left, _) = listen[start..].split_at_mut(frames);
        let mut sides = [left, &mut right[..frames]];
        fx.process_keyed(
            &mut [chunk],
            key.as_ref().map(<[&[f32]; 1]>::as_slice),
            Some(&mut sides),
        );
    }
    (output, listen)
}

/// Spec "Keyed static curve": a quiet signal under a loud key is reduced by
/// the curve at the key level, and the detector meter reads the key.
#[test]
fn a_loud_key_compresses_a_quiet_signal_by_the_curve_at_the_key_level() {
    let values = [(1, -20.0), (2, 4.0), (3, 1.0), (4, 10.0), (5, 0.0)];
    let frames = 48_000;
    let audio = vec![db_to_gain(-40.0); frames];
    for (key_db, reduction_db) in [(-10.0, 7.5), (-40.0, 0.0)] {
        let mut compressor = fx(FxKind::Compressor, Width::Mono, &values);
        let key = vec![db_to_gain(key_db); frames];
        let (output, _) = keyed(&mut compressor, &audio, Some(&key), MAX_BLOCK_FRAMES);
        let gain_db = gain_to_db(output[frames - 1] / audio[frames - 1]);
        assert!(
            (gain_db + reduction_db).abs() < 0.02,
            "{key_db} dB key: {gain_db} dB"
        );
        let mut meters = [0.0; MAX_METERS];
        compressor.meters(&mut meters);
        assert!((meters[0] - key_db).abs() < 0.001, "detector {}", meters[0]);
    }
}

/// Spec "Unkeyed identity": with no key, every kind gives the bits of
/// `process`, with or without a listen output.
#[test]
fn without_a_key_every_kind_is_bit_identical_to_process() {
    for kind in FxKind::KERNELS {
        for width in Width::ALL {
            let mut plain = fx(kind, width, &[]);
            let mut keyed = fx(kind, width, &[]);
            let mut listened = fx(kind, width, &[]);
            for block in 0..4 {
                let left = noise(MAX_BLOCK_FRAMES, 7 + block);
                let right = noise(MAX_BLOCK_FRAMES, 70 + block);
                let run = |fx: &mut Fx, listen: bool| {
                    let (mut l, mut r) = (left.clone(), right.clone());
                    let mut out = [vec![0.0; MAX_BLOCK_FRAMES], vec![0.0; MAX_BLOCK_FRAMES]];
                    let [a, b] = &mut out;
                    let mut sides = [a.as_mut_slice(), b.as_mut_slice()];
                    let mut audio = [l.as_mut_slice(), r.as_mut_slice()];
                    let audio = &mut audio[..width.channels()];
                    if listen {
                        fx.process_keyed(audio, None, Some(&mut sides));
                    } else {
                        fx.process_keyed(audio, None, None);
                    }
                    (l, r)
                };
                let (mut l, mut r) = (left.clone(), right.clone());
                plain.process(&mut [l.as_mut_slice(), r.as_mut_slice()][..width.channels()]);
                assert_eq!(run(&mut keyed, false), (l.clone(), r.clone()), "{kind:?}");
                assert_eq!(run(&mut listened, true), (l, r), "{kind:?} with listen");
            }
        }
    }
}

/// Spec "Keyed gate": a closed gate on quiet audio opens at the frame of
/// the key step, and stays at its range before it.
#[test]
fn a_keyed_gate_opens_at_the_key_step() {
    let values = [
        (1, -30.0),
        (2, 40.0),
        (3, 0.05),
        (4, 0.0),
        (5, 5.0),
        (6, 0.0),
    ];
    let mut gate = fx(FxKind::Gate, Width::Mono, &values);
    let step = 10_000;
    let audio = vec![0.01; 20_000];
    let key: Vec<f32> = (0..audio.len())
        .map(|n| db_to_gain(if n < step { -60.0 } else { -20.0 }))
        .collect();
    let (output, _) = keyed(&mut gate, &audio, Some(&key), 64);
    let closed = 0.01 * db_to_gain(-40.0);
    assert!(
        (output[step - 1] / closed - 1.0).abs() < 1e-4,
        "{}",
        output[step - 1]
    );
    assert!(
        output[step] > closed * 1.01,
        "opens at the step: {}",
        output[step]
    );
    assert!(
        (output[step + 2_000] - 0.01).abs() < 1e-5,
        "open: {}",
        output[step + 2_000]
    );
}

/// Spec "Key filter on the key": the gate's key high-pass filters the
/// external key: a low key keeps it closed, a high key opens it.
#[test]
fn the_key_filter_acts_on_the_external_key() {
    let values = [
        (1, -30.0),
        (2, 40.0),
        (4, 0.0),
        (6, 0.0),
        (7, 1.0),
        (8, 1_000.0),
    ];
    let frames = 24_000;
    let audio = vec![0.01; frames];
    for (hz, open) in [(100.0, false), (5_000.0, true)] {
        let mut gate = fx(FxKind::Gate, Width::Mono, &values);
        let key: Vec<f32> = (0..frames)
            .map(|n| 0.1 * (std::f32::consts::TAU * hz * n as f32 / 48_000.0).sin())
            .collect();
        let (output, _) = keyed(&mut gate, &audio, Some(&key), MAX_BLOCK_FRAMES);
        let gain_db = gain_to_db(output[frames - 1] / 0.01);
        let expected = if open { 0.0 } else { -40.0 };
        assert!(
            (gain_db - expected).abs() < 0.2,
            "{hz} Hz key: {gain_db} dB"
        );
    }
}

/// Spec "Mono key, stereo instance": a mono key gives both sides one gain,
/// the gain of a mono instance on the same key. A stereo key on a mono
/// instance reads its larger side.
#[test]
fn key_width_follows_the_stereo_link() {
    let values = [(1, -30.0), (2, 8.0), (3, 1.0), (4, 50.0)];
    let frames = 4_096;
    let key = noise(frames, 3);
    let quiet: Vec<f32> = key.iter().map(|x| x * 0.01).collect();
    let (left, right) = (noise(frames, 11), noise(frames, 12));

    let mut mono = fx(FxKind::Compressor, Width::Mono, &values);
    let (expected, _) = keyed(&mut mono, &left, Some(&key), 256);
    let mut stereo = fx(FxKind::Compressor, Width::Stereo, &values);
    let (mut l, mut r) = (left.clone(), right.clone());
    for start in (0..frames).step_by(256) {
        let range = start..start + 256;
        stereo.process_keyed(
            &mut [&mut l[range.clone()], &mut r[range.clone()]],
            Some(&[&key[range]]),
            None,
        );
    }
    assert_eq!(l, expected);
    for n in 0..frames {
        if right[n] != 0.0 && left[n] != 0.0 {
            assert!((r[n] / right[n] - l[n] / left[n]).abs() < 1e-6, "frame {n}");
        }
    }

    let mut linked = fx(FxKind::Compressor, Width::Mono, &values);
    let mut audio = left.clone();
    linked.process_keyed(&mut [&mut audio[..frames]], Some(&[&quiet, &key]), None);
    let mut single = fx(FxKind::Compressor, Width::Mono, &values);
    let (from_loud, _) = keyed(&mut single, &left, Some(&key), frames);
    assert_eq!(audio, from_loud);
}

/// Spec "Listen" and "Partition": for every kind that takes a key, the
/// listen output of an external key is the filtered key that the same
/// signal gives as the instance's own input, and the audio does not depend
/// on the block size.
#[test]
fn listen_is_the_filtered_key_and_blocks_do_not_matter() {
    let frames = 6_000;
    let key = noise(frames, 21);
    let audio = noise(frames, 22);
    // Key filters on, so listen is not the raw key.
    let filters: [(FxKind, &[(u16, f32)]); 8] = [
        (FxKind::Compressor, &[(8, 1.0), (9, 500.0)]),
        (FxKind::Gate, &[(7, 3.0), (8, 2_000.0)]),
        (FxKind::Expander, &[]),
        (FxKind::DeEsser, &[]),
        (FxKind::DynamicEq, &[]),
        (FxKind::Multiband, &[]),
        (FxKind::DualExpander, &[(9, 1.0), (11, 1.0)]),
        (FxKind::CharacterCompressor, &[(10, 1.0), (11, 300.0)]),
    ];
    for (kind, values) in filters {
        assert!(kind.takes_key());
        let (_, own) = keyed(&mut fx(kind, Width::Mono, values), &key, None, 64);
        let (big, listen) = keyed(
            &mut fx(kind, Width::Mono, values),
            &audio,
            Some(&key),
            1_024,
        );
        let (small, _) = keyed(&mut fx(kind, Width::Mono, values), &audio, Some(&key), 1);
        assert_eq!(listen, own, "{kind:?}");
        assert_eq!(big, small, "{kind:?}");
        // The band kinds filter the key in each band: listen is the raw key.
        if matches!(
            kind,
            FxKind::Expander | FxKind::DynamicEq | FxKind::Multiband
        ) {
            assert_eq!(listen, key, "{kind:?}");
        } else {
            assert_ne!(listen, key, "{kind:?} filters its key");
        }
    }
    assert_eq!(
        FxKind::ALL.iter().filter(|kind| kind.takes_key()).count(),
        filters.len()
    );
}

/// The settled reduction of `audio` in dB over its last 100 ms.
fn reduction_db(audio: &[f32], output: &[f32]) -> f32 {
    let rms = |samples: &[f32]| {
        let tail = &samples[samples.len() - 4_800..];
        (tail.iter().map(|x| x * x).sum::<f32>() / tail.len() as f32).sqrt()
    };
    gain_to_db(rms(audio)) - gain_to_db(rms(output))
}

fn sine(frames: usize, hz: f32, amplitude: f32) -> Vec<f32> {
    (0..frames)
        .map(|n| amplitude * (std::f32::consts::TAU * hz * n as f32 / 48_000.0).sin())
        .collect()
}

/// A band kind's case: kind, values, audio frequency (also the in-band
/// key) and an out-of-band key frequency.
type BandCase = (FxKind, &'static [(u16, f32)], f32, f32);

/// Spec "Band kinds": the de-esser, the dynamic EQ and the multiband
/// compressor detect the key in their bands. Audio that would trigger a
/// band on its own passes when the key is silent, a loud key in the band
/// cuts it, and a loud key outside the band does not.
#[test]
fn the_band_kinds_detect_the_key_in_their_bands() {
    let frames = 48_000;
    let cases: [BandCase; 3] = [
        (FxKind::DeEsser, &[(2, -40.0), (3, 12.0)], 6_500.0, 200.0),
        (
            FxKind::DynamicEq,
            &[
                (34, 1_000.0),
                (36, 4.0),
                (38, -30.0),
                (39, 20.0),
                (40, -12.0),
            ],
            1_000.0,
            10_000.0,
        ),
        (FxKind::Multiband, &[(49, -40.0), (50, 20.0)], 2_000.0, 60.0),
    ];
    for (kind, values, audio_hz, outside_hz) in cases {
        assert!(kind.takes_key(), "{kind:?}");
        let audio = sine(frames, audio_hz, 0.1);
        let run = |key: Option<&[f32]>| {
            let (output, _) = keyed(&mut fx(kind, Width::Mono, values), &audio, key, 256);
            reduction_db(&audio, &output)
        };
        let own = run(None);
        let silent = run(Some(&vec![0.0; frames]));
        let inside = run(Some(&sine(frames, audio_hz, 0.5)));
        let outside = run(Some(&sine(frames, outside_hz, 0.5)));
        assert!(own > 6.0, "{kind:?} unkeyed: {own} dB");
        assert!(silent.abs() < 0.1, "{kind:?} silent key: {silent} dB");
        assert!(inside > 6.0, "{kind:?} key in band: {inside} dB");
        assert!(outside.abs() < 1.0, "{kind:?} key outside: {outside} dB");
    }
}
