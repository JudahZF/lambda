//! Real-time rule: FX and base controls, processing, meters and reset do not
//! allocate or free. Instances and buffers are made outside the allocation guard.

use std::hint::black_box;

use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use lambda_dsp::base::{
    AlignmentDelay, Base, GainStage, MAX_ALIGNMENT_MS, MAX_BUS_DELAY_MS, Mute, Pan, PeakMeter,
    Polarity, Send, StereoImage, StereoMode, balance_gains, delay_samples, pan_gains, sum_into,
};
use lambda_dsp::fx::batch::{batches, process_batch};
use lambda_dsp::generator::Generator;
use lambda_dsp::preamp_model::{self, PreampModel};
use lambda_dsp::{
    Fx, FxKind, Kernel, KernelConfig, MAX_BLOCK_FRAMES, MAX_METERS, ParamDesc, ParamId, Response,
    SampleRate, Transfer, Width,
};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

const BLOCK_SIZES: [usize; 4] = [1, 12, 64, MAX_BLOCK_FRAMES];

fn check_parameters(params: &[ParamDesc], mut run: impl FnMut(ParamId, f32, usize)) {
    for param in params {
        for value in [param.min, param.max, param.default] {
            for frames in BLOCK_SIZES {
                assert_no_alloc(|| run(param.id, value, frames));
            }
        }
    }
}

/// A view builds the curves of each visible effect and draws about 200
/// points of each per frame: building and evaluating do not allocate.
#[test]
fn curves_build_and_evaluate_without_allocation() {
    let params = [
        (ParamId(18), 2_000.0),
        (ParamId(19), 6.0),
        (ParamId(2), 4.0),
    ];
    let points = || (0..200_u16).map(|n| 20.0 * 1_000.0_f32.powf(f32::from(n) / 199.0));
    for kind in FxKind::ALL {
        for rate in SampleRate::ALL {
            assert_no_alloc(|| {
                let responses = [
                    Response::new(kind, params, rate),
                    Response::full_range(kind, params, rate),
                ];
                for response in responses.iter().flatten() {
                    for freq_hz in points() {
                        black_box(response.db(freq_hz));
                        for band in 0..response.band_count() {
                            black_box(response.band_db(band, freq_hz));
                            black_box(response.band_hz(band));
                        }
                    }
                }
                if let Some(transfer) = Transfer::new(kind, params, rate) {
                    for level in points() {
                        for band in 0..transfer.band_count() {
                            black_box(transfer.output_db(band, -100.0 + level / 200.0));
                        }
                    }
                    black_box(transfer.crossovers_hz());
                }
            });
        }
    }
}

#[test]
fn every_fx_control_process_and_reset_is_allocation_free() {
    for kind in FxKind::KERNELS {
        for rate in SampleRate::ALL {
            for width in Width::ALL {
                let config = KernelConfig::new(rate, width, MAX_BLOCK_FRAMES).unwrap();
                let mut fx = Fx::new(kind, &config).unwrap();
                let mut left = [0.0; MAX_BLOCK_FRAMES];
                let mut right = [0.0; MAX_BLOCK_FRAMES];
                let key = [0.5; MAX_BLOCK_FRAMES];
                let mut listen_left = [0.0; MAX_BLOCK_FRAMES];
                let mut listen_right = [0.0; MAX_BLOCK_FRAMES];
                let mut meters = [0.0; MAX_METERS];
                check_parameters(kind.params(), |id, value, frames| {
                    fx.set_param(id, value);
                    left[..frames].fill(0.25);
                    right[..frames].fill(-0.125);
                    let mut channels = [&mut left[..frames], &mut right[..frames]];
                    fx.process(&mut channels[..width.channels()]);
                    black_box(fx.gain_reduction_db());
                    // The keyed call with a listen output, for the kinds that
                    // take a key and for the default of the others.
                    let mut channels = [&mut left[..frames], &mut right[..frames]];
                    let mut sides = [&mut listen_left[..frames], &mut listen_right[..frames]];
                    fx.process_keyed(
                        &mut channels[..width.channels()],
                        Some(&[&key[..frames]]),
                        Some(&mut sides),
                    );
                    fx.meters(&mut meters);
                    black_box(&meters);
                    black_box(&channels);
                });
                assert_no_alloc(|| {
                    fx.reset();
                    black_box(fx.latency());
                });
            }
        }
    }
}

/// A batch of 9 instances fills the lanes once and leaves one instance over;
/// after a parameter set, one instance runs beside the others.
#[test]
fn a_batch_is_allocation_free() {
    for kind in FxKind::KERNELS.into_iter().filter(|&kind| batches(kind)) {
        let config = KernelConfig::new(SampleRate::Hz48000, Width::Mono, 64).unwrap();
        let mut instances: Vec<Fx> = (0..9).map(|_| Fx::new(kind, &config).unwrap()).collect();
        let mut audio = vec![[0.25; 64]; 9];
        for param in kind.params() {
            assert_no_alloc(|| {
                instances[4].set_param(param.id, param.max);
                for _ in 0..40 {
                    let audio = audio.iter_mut().map(|plane| [plane.as_mut_slice()]);
                    process_batch(instances.iter_mut().zip(audio));
                }
            });
        }
        black_box(&audio);
    }
}

#[test]
fn base_strip_controls_process_and_reset_are_allocation_free() {
    for rate in SampleRate::ALL {
        for width in Width::ALL {
            let config = KernelConfig::new(rate, width, MAX_BLOCK_FRAMES).unwrap();
            let mut base = Base::new(&config);
            let input = [0.25; MAX_BLOCK_FRAMES];
            let mut left = [0.0; MAX_BLOCK_FRAMES];
            let mut right = [0.0; MAX_BLOCK_FRAMES];
            check_parameters(Base::PARAMS, |id, value, frames| {
                base.set_param(id, value);
                left[..frames].fill(0.25);
                right[..frames].fill(-0.125);
                let mut channels = [&mut left[..frames], &mut right[..frames]];
                base.process(&mut channels[..width.channels()]);
                black_box(&channels);
                if width == Width::Mono {
                    base.process_mono_to_stereo(
                        &input[..frames],
                        &mut left[..frames],
                        &mut right[..frames],
                    );
                }
                black_box(base.meter.read_and_reset());
            });
            assert_no_alloc(|| base.reset());
        }
    }
}

#[test]
fn direct_base_primitives_are_allocation_free_at_control_endpoints() {
    for rate in SampleRate::ALL {
        for width in Width::ALL {
            let mut gains = [GainStage::new(rate, 0.0), GainStage::new(rate, 0.0)];
            // A channel alignment ring and a bus delay ring.
            let mut delays = [
                AlignmentDelay::new(rate, MAX_ALIGNMENT_MS),
                AlignmentDelay::new(rate, MAX_BUS_DELAY_MS),
            ];
            let mut mutes = [Mute::new(rate), Mute::new(rate)];
            let mut pan = Pan::new(rate);
            let mut send = Send::new(rate);
            let mut meter = PeakMeter::new(width);
            let source_left = [0.25; MAX_BLOCK_FRAMES];
            let source_right = [-0.125; MAX_BLOCK_FRAMES];
            let mut left = [0.0; MAX_BLOCK_FRAMES];
            let mut right = [0.0; MAX_BLOCK_FRAMES];
            let mut sum_left = [0.0; MAX_BLOCK_FRAMES];
            let mut sum_right = [0.0; MAX_BLOCK_FRAMES];
            for (gain_db, delay_ms, position, polarity, muted, sum_gain) in [
                (f32::NEG_INFINITY, 0.0, -1.0, Polarity::Normal, false, 0.0),
                (24.0, MAX_BUS_DELAY_MS, 1.0, Polarity::Inverted, true, 1.0),
                (0.0, 0.0, 0.0, Polarity::Normal, false, 1.0),
            ] {
                for frames in BLOCK_SIZES {
                    assert_no_alloc(|| {
                        let delay_samples = delay_samples(rate, delay_ms, MAX_BUS_DELAY_MS);
                        for side in 0..width.channels() {
                            gains[side].set_gain_db(gain_db);
                            delays[side].set_delay_samples(delay_samples);
                            mutes[side].set_muted(muted);
                        }
                        pan.set_position(position);
                        send.gain.set_gain_db(gain_db);
                        send.pan.set_position(position);
                        black_box(pan_gains(position));
                        black_box(balance_gains(position));

                        left[..frames].copy_from_slice(&source_left[..frames]);
                        right[..frames].copy_from_slice(&source_right[..frames]);
                        let mut channels = [&mut left[..frames], &mut right[..frames]];
                        for (side, samples) in channels[..width.channels()].iter_mut().enumerate() {
                            gains[side].process(samples);
                            polarity.process(samples);
                            delays[side].process(samples);
                            mutes[side].process(samples);
                        }
                        let (left, right) = channels.split_at_mut(1);
                        for (left, right) in left[0].iter_mut().zip(right[0].iter_mut()) {
                            let [left_gain, right_gain] = pan.next_gains(width);
                            *left *= left_gain;
                            if width == Width::Stereo {
                                *right *= right_gain;
                            }
                        }
                        let taps = [&channels[0][..], &channels[1][..]];
                        meter.accumulate(&taps[..width.channels()]);
                        black_box(meter.read_and_reset());

                        sum_left[..frames].fill(0.0);
                        sum_right[..frames].fill(0.0);
                        if width == Width::Mono {
                            send.add_mono(
                                &source_left[..frames],
                                &mut sum_left[..frames],
                                &mut sum_right[..frames],
                            );
                        } else {
                            send.add_stereo(
                                &source_left[..frames],
                                &source_right[..frames],
                                &mut sum_left[..frames],
                                &mut sum_right[..frames],
                            );
                        }
                        sum_into(&source_left[..frames], sum_gain, &mut sum_left[..frames]);
                        sum_into(&source_right[..frames], sum_gain, &mut sum_right[..frames]);
                        black_box(&sum_left[..frames]);
                        black_box(&sum_right[..frames]);
                    });
                }
            }
            assert_no_alloc(|| {
                for side in 0..width.channels() {
                    gains[side].reset();
                    delays[side].reset();
                    mutes[side].reset();
                    black_box(delays[side].max_delay_samples());
                }
                pan.reset();
                send.reset();
                meter.reset();
            });
        }
    }
}

/// The preamp model of a channel: every parameter value, process and
/// reset do not allocate.
#[test]
fn preamp_model_is_allocation_free() {
    for rate in SampleRate::ALL {
        for width in Width::ALL {
            let mut preamp = PreampModel::new(rate, width.channels());
            let mut left = [0.0; MAX_BLOCK_FRAMES];
            let mut right = [0.0; MAX_BLOCK_FRAMES];
            for model in 0..4_u8 {
                preamp.set_param(1, f32::from(model));
                check_parameters(&preamp_model::PARAMS, |id, value, frames| {
                    preamp.set_param(id.0, value);
                    left[..frames].fill(0.25);
                    right[..frames].fill(-0.125);
                    if width == Width::Mono {
                        preamp.process_mono(&mut left[..frames]);
                    } else {
                        preamp.process_stereo(&mut left[..frames], &mut right[..frames]);
                    }
                    black_box((&left, &right));
                });
            }
            assert_no_alloc(|| preamp.reset());
        }
    }
}

/// The stereo image of a channel: mode changes, width ramps and reset do
/// not allocate.
#[test]
fn stereo_image_is_allocation_free() {
    for rate in SampleRate::ALL {
        let mut image = StereoImage::new(rate);
        let mut left = [0.25; MAX_BLOCK_FRAMES];
        let mut right = [-0.125; MAX_BLOCK_FRAMES];
        for (index, mode) in StereoMode::ALL.into_iter().enumerate() {
            for frames in BLOCK_SIZES {
                assert_no_alloc(|| {
                    image.set_mode(mode);
                    image.set_width(if index % 2 == 0 { 0.0 } else { 1.0 });
                    image.process(&mut left[..frames], &mut right[..frames]);
                    black_box((&left, &right));
                });
            }
        }
        assert_no_alloc(|| image.reset());
    }
}

/// The signal generator: every parameter, each kind, rendering and the
/// silent check do not allocate.
#[test]
fn generator_is_allocation_free() {
    for rate in SampleRate::ALL {
        let mut generator = Generator::new(rate);
        let mut out = [0.0; MAX_BLOCK_FRAMES];
        generator.set_param(ParamId(4), 1.0);
        check_parameters(Generator::PARAMS, |id, value, frames| {
            generator.set_param(id, value);
            generator.render(&mut out[..frames]);
            black_box((&out, generator.is_silent()));
        });
        assert_no_alloc(|| generator.reset());
    }
}
