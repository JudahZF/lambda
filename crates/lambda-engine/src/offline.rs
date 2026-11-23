//! The offline runner: drives a whole engine with a simulated clock over
//! input buffers (owner: store-offline).
//!
//! It runs the same parts as a live engine, on the calling thread: per
//! block, [`IoSide::process`](crate::runtime::IoSide::process), then
//! [`Lead::step`](crate::runtime::Lead::step), then
//! [`EngineControl::tick`] at the simulated time. So the output is one
//! block late, as live. DSP cost is free ([`CostModel::free`]); model and
//! I/O limits still apply. It runs every worker of its pool
//! ([`WorkerChoice::All`]); one worker means
//! no helper threads. Tests, golden renders and a later `render` command
//! use it.
//!
//! [`Offline::with_racks`] runs plug-in racks with a [`RackConfig`]; the
//! in-process [`FakeRacks`](crate::rack::fake::FakeRacks) host makes those
//! runs deterministic.
//!
//! [`Offline::client`] handles a request from a client that the caller
//! names, and [`Offline::take_messages`] gives the messages that the engine
//! sends to clients, such as meter frames. So tests read every meter
//! without a network.

use std::num::NonZeroU16;
use std::time::{Duration, Instant};

use lambda_model::Show;
use lambda_protocol::{EngineId, Reason, Request, Response};

use crate::control::{ClientId, Origin, Outgoing};
use crate::cost::{BudgetPercent, CostModel, Policy, WorkerChoice};
use crate::plan::{BlockFrames, IoChannels, PlanConfig, Planar};
use crate::rack::RackConfig;
use crate::{DEFAULT_HISTORY, Engine, EngineConfig, EngineControl, FxKinds, StartError};

/// How to run a show offline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OfflineConfig {
    /// The block size.
    pub block: BlockFrames,
    /// The I/O channel counts.
    pub io: IoChannels,
    /// The worker count, with the calling thread. Every one runs.
    pub workers: NonZeroU16,
    /// Enabled kernels, as in [`EngineConfig::fx`]. The default is every kind.
    pub fx: FxKinds,
}

/// An engine driven by a simulated clock.
pub struct Offline {
    engine: Engine,
    io: IoChannels,
    /// The simulated time of the next block.
    now: Instant,
    period: Duration,
    /// Messages for the clients of [`Offline::client`].
    out: Vec<Outgoing>,
}

impl Offline {
    /// Starts an offline engine for `show` at the show's rate, with no
    /// plug-in racks: plug-ins are placeholders.
    ///
    /// # Errors
    ///
    /// As [`crate::start_strict`]. DSP cost is free, but model and I/O limits
    /// still apply. Pool creation can also fail.
    pub fn new(show: Show, config: OfflineConfig) -> Result<Self, StartError> {
        Self::with_racks(show, config, None)
    }

    /// Starts an offline engine for `show` that runs plug-in racks with
    /// `racks` (if [`OfflineConfig::fx`] has [`lambda_dsp::FxKind::Plugin`]).
    ///
    /// # Errors
    ///
    /// As [`Offline::new`], and the rack limits of `racks`.
    pub fn with_racks(
        show: Show,
        config: OfflineConfig,
        racks: Option<RackConfig>,
    ) -> Result<Self, StartError> {
        let plan = PlanConfig {
            rate: show.rate,
            block: config.block,
            io: config.io,
        };
        let engine = crate::start_strict(
            EngineConfig {
                engine: EngineId(show.id.0),
                plan,
                fx: config.fx,
                aes67: true,
                policy: Policy {
                    pool: config.workers,
                    workers: WorkerChoice::All,
                    budget: BudgetPercent::DEFAULT,
                },
                realtime: None,
                costs: CostModel::free(plan.rate, plan.block),
                backends: Vec::new(),
                store: None,
                history: DEFAULT_HISTORY,
                racks,
            },
            show,
            (),
        )?;
        Ok(Self {
            engine,
            io: config.io,
            now: Instant::now(),
            period: plan.period(),
            out: Vec::new(),
        })
    }

    /// The engine control, to read the show, revision and latency.
    pub fn control(&self) -> &EngineControl {
        &self.engine.control
    }

    /// The engine control, to change what no request changes, such as the
    /// input gains of the host ([`EngineControl::set_input_gain`]). A
    /// record reaches the audio at the next block.
    pub fn control_mut(&mut self) -> &mut EngineControl {
        &mut self.engine.control
    }

    /// The simulated time of the next block.
    pub fn now(&self) -> Instant {
        self.now
    }

    /// Handles a request as [`Origin::Local`] at the simulated time. A set
    /// reaches the audio at the next block.
    pub fn request(&mut self, request: Request) -> Response {
        self.engine
            .control
            .handle(Origin::Local, request, self.now, &mut self.out)
    }

    /// Handles a request from `client` at the simulated time, for example
    /// a subscription. The client exists from its first request.
    pub fn client(&mut self, client: ClientId, request: Request) -> Response {
        self.engine
            .control
            .handle(Origin::Client(client), request, self.now, &mut self.out)
    }

    /// Takes the messages that the engine sent to clients since the last
    /// call, in order. A client with meter subscriptions gets a meter frame
    /// about every 33 ms of simulated time; take them while a long render
    /// runs.
    pub fn take_messages(&mut self) -> Vec<Outgoing> {
        std::mem::take(&mut self.out)
    }

    /// Recompiles the running show at the simulated time, so that new rack
    /// runtimes apply ([`EngineControl::recompile_racks`]).
    ///
    /// # Errors
    ///
    /// All failing limits; the running plan stays.
    pub fn recompile_racks(&mut self) -> Result<(), Vec<Reason>> {
        let result = self.engine.control.recompile_racks(self.now, &mut self.out);
        self.out.clear();
        result
    }

    /// Runs one block. `input` and `output` are planar slices of one block,
    /// one per I/O channel. `output` gets the block before `input` (silence
    /// at the first call). The clock then advances by one block period.
    pub fn render_block(&mut self, input: &[&[f32]], output: &mut [&mut [f32]]) {
        self.engine.io.process_planar(input, output);
        self.engine.lead.step();
        self.engine.control.tick(self.now, &mut self.out);
        self.now += self.period;
    }

    /// Renders `input` and returns the same frame count with the configured
    /// output channel count. Missing inputs and the last partial block are
    /// padded with silence; extra inputs are ignored. Output is late by
    /// [`EngineControl::latency`] frames. The tail is not drained.
    /// Calls continue the same engine state; a partial block advances time
    /// by a full block period.
    pub fn render(&mut self, input: &Planar) -> Planar {
        let frames = self.engine.io.frames();
        let mut output = Planar::new(usize::from(self.io.outputs), input.frames());
        let mut padded = Planar::new(usize::from(self.io.inputs), frames);
        let mut block_output = Planar::new(usize::from(self.io.outputs), frames);
        let mut output_slices: Vec<_> = block_output.iter_mut().collect();
        for start in (0..input.frames()).step_by(frames) {
            let count = frames.min(input.frames() - start);
            padded.fill(0.0);
            for (source, destination) in input.iter().zip(padded.iter_mut()) {
                destination[..count].copy_from_slice(&source[start..start + count]);
            }
            let input_slices: Vec<_> = padded.iter().collect();
            self.render_block(&input_slices, &mut output_slices);
            for (source, destination) in output_slices.iter().zip(output.iter_mut()) {
                destination[start..start + count].copy_from_slice(&source[..count]);
            }
        }
        output
    }
}

#[cfg(test)]
mod tests {
    use lambda_dsp::{SampleRate, Width};
    use lambda_model::{
        Bus, BusId, BusPreset, BusProfile, BusSend, Channel, ChannelId, ClockSource, InputPatch,
        IoChannel, OutputPatch, OutputSource, ShowId, SourceSide, Tap,
    };

    use super::*;

    fn reference_show() -> Show {
        let mut show = Show::new(
            ShowId::generate(),
            "Offline",
            SampleRate::Hz48000,
            ClockSource::Tunnel,
        );
        let main = Bus::new(
            BusId::generate(),
            BusPreset::Main,
            Width::Mono,
            BusProfile::In32,
        );
        // Three channel tasks exercise the layer scheduler with every pool size.
        for index in 0..17 {
            let mut channel =
                Channel::new(ChannelId::generate(), format!("Input {index}"), Width::Mono);
            channel.sends.push(BusSend::new(main.id, Tap::PreFader));
            show.patch.inputs.push(InputPatch {
                channel: channel.id,
                side: SourceSide::A,
                input: IoChannel(index),
            });
            show.channels.push(channel);
        }
        show.patch.outputs.push(OutputPatch {
            source: OutputSource::Bus(main.id),
            output: IoChannel(0),
            group: None,
        });
        show.buses.push(main);
        show
    }

    fn config(workers: u16) -> OfflineConfig {
        OfflineConfig {
            block: BlockFrames::new(32).unwrap(),
            io: IoChannels {
                inputs: 17,
                outputs: 1,
            },
            workers: NonZeroU16::new(workers).unwrap(),
            fx: FxKinds::default(),
        }
    }

    #[test]
    fn reference_mix_is_bit_identical_with_one_two_and_eight_workers() {
        let show = reference_show();
        let mut input = Planar::new(17, 32 * 16 + 7);
        for (channel_index, channel) in input.iter_mut().enumerate() {
            for (frame, sample) in channel.iter_mut().enumerate() {
                let step = u8::try_from((frame + channel_index * 3) % 31).unwrap();
                *sample = (f32::from(step) - 15.0) / 512.0;
            }
        }
        let mut renders = Vec::new();
        for workers in [1, 2, 8] {
            let mut runner = Offline::new(show.clone(), config(workers)).unwrap();
            let start = runner.now();
            assert_eq!(runner.control().latency(), 32);
            let output = runner.render(&input);
            let periods = u32::try_from(input.frames().div_ceil(32)).unwrap();
            assert_eq!(runner.now() - start, runner.period * periods);
            assert_eq!(output.channels(), 1);
            assert_eq!(output.frames(), input.frames());
            assert!(
                output.channel(0)[..32]
                    .iter()
                    .all(|sample| sample.to_bits() == 0)
            );
            assert!(output.channel(0)[32..].iter().any(|sample| *sample != 0.0));
            renders.push(
                output
                    .channel(0)
                    .iter()
                    .map(|sample| sample.to_bits())
                    .collect::<Vec<_>>(),
            );
        }
        assert_eq!(renders[0], renders[1]);
        assert_eq!(renders[0], renders[2]);
    }

    #[test]
    fn render_pads_a_partial_block_and_keeps_the_pipeline_tail() {
        let show = reference_show();
        let mut bulk = Offline::new(show.clone(), config(1)).unwrap();
        let mut blocks = Offline::new(show, config(1)).unwrap();
        // Missing configured input channels must be silent, not stale.
        let mut input = Planar::new(1, 71);
        input.channel_mut(0).fill(0.25);
        let rendered = bulk.render(&input);
        let mut expected = Vec::new();
        for start in (0..input.frames()).step_by(32) {
            let count = 32.min(input.frames() - start);
            let mut padded = [0.0; 32];
            padded[..count].copy_from_slice(&input.channel(0)[start..start + count]);
            let mut output = [0.0; 32];
            blocks.render_block(&[&padded], &mut [&mut output]);
            expected.extend_from_slice(&output[..count]);
        }
        assert_eq!(rendered.channel(0), expected);
        let mut bulk_tail = [0.0; 32];
        let mut block_tail = [0.0; 32];
        bulk.render_block(&[], &mut [&mut bulk_tail]);
        blocks.render_block(&[], &mut [&mut block_tail]);
        assert_eq!(bulk_tail.map(f32::to_bits), block_tail.map(f32::to_bits));
        assert!(bulk_tail.iter().any(|sample| *sample != 0.0));
    }

    fn placeholder_show() -> (Show, FxKinds) {
        use lambda_dsp::{FxKind, ParamId};
        use lambda_model::{FxId, FxInstance};
        let mut show = reference_show();
        let mut reverb = FxInstance::new(FxId::generate(), FxKind::Reverb, Width::Mono);
        reverb.params.0.insert(ParamId(1), 1.0);
        let mut saturation = FxInstance::new(FxId::generate(), FxKind::ToneSaturation, Width::Mono);
        saturation.params.0.insert(ParamId(1), 12.0);
        saturation.bypass = true;
        show.channels[0].inserts[0] = Some(reverb.id);
        show.channels[0].inserts[1] = Some(saturation.id);
        show.fx.extend([reverb, saturation]);
        let supported = FxKinds::default()
            .with(FxKind::Reverb, false)
            .with(FxKind::ToneSaturation, false);
        (show, supported)
    }

    /// Placeholders retain settings and control slots across recompiles, but
    /// have no audio, latency or FX cost. Live and offline use the same compiler.
    #[test]
    fn configured_fx_placeholders_keep_settings_and_pass_audio_bit_exactly() {
        use crate::cost::Op;
        use crate::plan::Layout;
        use lambda_dsp::{FxKind, ParamId};
        use lambda_model::{Edit, ParamRef, ParamSet, ParamValue};
        use lambda_protocol::Transaction;

        let (show, supported) = placeholder_show();
        let reverb_id = show.fx[0].id;
        let saturation_id = show.fx[1].id;
        let plan = PlanConfig {
            rate: show.rate,
            block: config(1).block,
            io: config(1).io,
        };
        let layout = Layout::new(&show, plan, supported);
        assert_eq!(layout.latency(), 0);
        assert!(
            layout
                .costs()
                .iter()
                .flatten()
                .flat_map(|task| &task.ops)
                .all(|op| !matches!(op.op, Op::Fx(..)))
        );
        let mut offline = config(2);
        offline.fx = supported;
        let mut placeholder = Offline::new(show.clone(), offline).unwrap();
        assert_eq!(placeholder.control().show(), &show);
        assert_eq!(placeholder.control().latency(), 32, "one block only");
        let capabilities = placeholder.control().capabilities();
        assert!(
            capabilities
                .fx
                .iter()
                .all(|fx| fx.kind != FxKind::Reverb && fx.kind != FxKind::ToneSaturation)
        );
        let response = placeholder.request(Request::Set(vec![
            ParamSet {
                target: ParamRef::Fx(reverb_id, ParamId(1)),
                value: ParamValue::Number(2.0),
                ramp: None,
            },
            ParamSet {
                target: ParamRef::Fx(saturation_id, ParamId(1)),
                value: ParamValue::Number(6.0),
                ramp: None,
            },
            ParamSet {
                target: ParamRef::FxBypass(saturation_id),
                value: ParamValue::Switch(false),
                ramp: None,
            },
        ]));
        assert!(matches!(response, Response::Committed(_)));
        assert_eq!(
            placeholder.control().show().fx(reverb_id).unwrap().params.0[&ParamId(1)].to_bits(),
            2.0_f32.to_bits()
        );
        let saturation = placeholder.control().show().fx(saturation_id).unwrap();
        assert_eq!(
            saturation.params.0[&ParamId(1)].to_bits(),
            6.0_f32.to_bits()
        );
        assert!(!saturation.bypass);
        let mut expected = Offline::new(reference_show(), config(2)).unwrap();
        let mut input = Planar::new(17, 32 * 8);
        for (i, sample) in input.iter_mut().flatten().enumerate() {
            *sample = f32::from(u8::try_from(i % 31).unwrap()) / 512.0 - 0.025;
        }
        let bits = |signal: &Planar| {
            signal
                .iter()
                .flatten()
                .map(|sample| sample.to_bits())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            bits(&placeholder.render(&input)),
            bits(&expected.render(&input))
        );
        // A graph change must retain the configured set, not rebuild disabled kernels.
        let response = placeholder.request(Request::Transaction(Transaction {
            base: placeholder.control().revision(),
            edits: vec![Edit::AddBus {
                bus: Bus::new(
                    BusId::generate(),
                    BusPreset::Group,
                    Width::Mono,
                    BusProfile::In32,
                ),
                at: 1,
            }],
        }));
        assert!(matches!(response, Response::Accepted(_)));
        assert_eq!(
            bits(&placeholder.render(&input)),
            bits(&expected.render(&input))
        );
        assert_eq!(
            placeholder.control().show().fx(reverb_id).unwrap().params.0[&ParamId(1)].to_bits(),
            2.0_f32.to_bits()
        );
    }
}
