//! The DSP state of a plan and the block steps that tasks share. Every
//! constructor allocates (control thread); every other function is
//! real-time safe.

use std::mem;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::{AtomicBool, AtomicU32};

use atomic_refcell::AtomicRefCell;
use std::ops::Range;

use lambda_dsp::base::{
    AlignmentDelay, COMPENSATION_STAGE_MS, GainStage, MAX_ALIGNMENT_MS, MAX_BUS_DELAY_MS, Mute,
    Pan, Polarity, Send, StereoImage, delay_samples, sum_into,
};
use lambda_dsp::preamp_model::PreampModel;
use lambda_dsp::surround::{SurroundPan, fold};
use lambda_dsp::{
    BusFormat, Crossfade, Fx, KernelConfig, MAX_BUS_CHANNELS, ParamId, SUBNORMAL_FLOOR, SampleRate,
    Width, flush_subnormal,
};
use lambda_model::{
    Bus, BusSend, Channel, ChannelParam, CueBus, CueParam, FxInstance, ParamValue, Position, Show,
    Solo, SourceSide, StripRef, Tap,
};

use super::Planar;
use super::layout::SourcePlan;
use super::mix::{InPlace, SendTap, Settled, TapHistory};

/// The tap buffers of one strip. The strip's task writes them; tasks of
/// later layers read them.
#[derive(Debug)]
pub(super) struct Taps {
    /// Before the inserts: after trim, polarity and alignment of a channel,
    /// after the sum of a bus. Only for a direct output or a bus with the
    /// pre-insert point.
    pub(super) pre_insert: Option<Planar>,
    /// After the inserts, before mute: the pre-fader (PFL) tap, at the strip
    /// width. The strip task processes in place here up to this tap.
    pub(super) pre: Planar,
    /// After mute and fader, before pan, at the strip width.
    pub(super) post: Planar,
    /// After pan (mono) or balance (stereo): the post-fader (AFL) tap.
    /// Stereo; empty on a surround bus, which has no pan stage.
    pub(super) panned: Planar,
    /// The mute gain of the block, for the sends that read a tap before
    /// the mute.
    pub(super) mute: MuteGains,
    /// True if no sample of `pre_insert` and `pre` needs a flush, so that a
    /// send can read them in place.
    pub(super) flushed: bool,
}

impl Taps {
    /// The taps of a strip. Only a strip with a send keeps the mute gain of
    /// each frame.
    pub(super) fn new(channels: usize, frames: usize, pre_insert: bool, sends: bool) -> Self {
        Self {
            pre_insert: pre_insert.then(|| Planar::new(channels, frames)),
            pre: Planar::new(channels, frames),
            post: Planar::new(channels, frames),
            panned: Planar::new(if channels > 2 { 0 } else { 2 }, frames),
            mute: MuteGains {
                settled: Some(1.0),
                frames: vec![0.0; if sends { frames } else { 0 }].into_boxed_slice(),
            },
            flushed: true,
        }
    }

    /// Copies the signal before the inserts into the pre-insert tap, if
    /// the strip keeps one.
    pub(super) fn keep_pre_insert(&mut self) {
        if let Some(pre_insert) = &mut self.pre_insert {
            for (destination, source) in pre_insert.iter_mut().zip(&self.pre) {
                destination.copy_from_slice(source);
            }
        }
    }

    /// Notes whether a send can read the taps before the mute in place: a
    /// flush changes no value of theirs. The strip calls it once both are
    /// final.
    pub(super) fn note_flushed(&mut self) {
        self.flushed = (self.pre_insert.iter().flatten())
            .chain(&self.pre)
            .all(is_flushed);
    }

    /// The signal that a bus sends to outputs and to the cue bus idle path:
    /// the panned signal of a stereo bus, the post-fader signal of a mono
    /// or surround bus.
    pub(super) fn output(&self) -> &Planar {
        if self.pre.channels() == 2 {
            &self.panned
        } else {
            &self.post
        }
    }
}

/// The mute gain of a strip in one block (`spec/dsp/base.md`, "Engine
/// signal widths"): a send that reads a tap before the mute applies it, so
/// the mute stops every send.
#[derive(Debug)]
pub(super) struct MuteGains {
    /// The gain of every frame of the block while the mute is settled.
    /// `None` during a ramp.
    settled: Option<f32>,
    /// The gain of each frame during a ramp. Empty for a strip with no send:
    /// no source reads it.
    frames: Box<[f32]>,
}

impl MuteGains {
    /// Applies `mute` to `post` for one block, and keeps its gains.
    pub(super) fn record(&mut self, mute: &mut Mute, post: &mut Planar) {
        self.settled = mute.settled();
        if self.settled.is_some() || self.frames.is_empty() {
            stage_gain(post, self.settled, |gains| mute.next_gains(gains));
            return;
        }
        let mut kept = self.frames.iter_mut();
        linked_gain(post, |gains| {
            mute.next_gains(gains);
            // `gains` first: a zip must not take a slot that it does not fill.
            for (gain, kept) in gains.iter().zip(kept.by_ref()) {
                *kept = *gain;
            }
        });
    }

    /// Keeps the gain of a block that the mute is settled for: the caller
    /// applies it.
    pub(super) fn settle(&mut self, gain: f32) {
        self.settled = Some(gain);
    }

    /// True if the strip has a send, so that it keeps the gains.
    pub(super) fn is_kept(&self) -> bool {
        !self.frames.is_empty()
    }

    /// True if the mute is settled at unity: a tap before the mute passes
    /// as it is.
    pub(super) fn is_unity(&self) -> bool {
        (self.settled).is_some_and(|gain| gain.to_bits() == 1.0_f32.to_bits())
    }

    /// Applies the block's gains from frame `start` on to those frames of
    /// one side of a tap: nothing while the mute is settled at unity.
    pub(super) fn apply(&self, start: usize, side: &mut [f32]) {
        match self.settled {
            Some(gain) if gain.to_bits() == 1.0_f32.to_bits() => {}
            Some(gain) => {
                for sample in side {
                    *sample = flush_subnormal(*sample * gain);
                }
            }
            None => {
                for (sample, gain) in side.iter_mut().zip(self.frames.iter().skip(start)) {
                    *sample = flush_subnormal(*sample * gain);
                }
            }
        }
    }
}

/// True if [`flush_subnormal`] changes no value of `samples`. A loop with no
/// early exit, so that it vectorizes.
pub(super) fn is_flushed(samples: &[f32]) -> bool {
    let changed = |sample: &f32| u32::from(sample.abs() < SUBNORMAL_FLOOR && *sample != 0.0);
    samples.iter().map(changed).fold(0, |a, b| a | b) == 0
}

/// The input stage of a strip: trim, polarity, and a delay per side. A
/// polarity change crossfades over 5 ms (`spec/dsp/base.md`, "Engine
/// switches"), so the sign passes through zero and does not step. A
/// channel's delay is its alignment, before the inserts (up to 340 ms).
/// A bus's delay is after the inserts (up to 680 ms). Both are the
/// operator's offset, not compensated.
#[derive(Debug)]
pub(super) struct InputStage {
    pub(super) trim: GainStage,
    pub(super) polarity: [Crossfade<Polarity>; 2],
    /// The preamp model of a channel, after polarity and before the stereo
    /// image. `None` while its model is off, and for a bus.
    pub(super) preamp: Option<PreampModel>,
    /// The stereo mode and width of a stereo channel, after polarity and
    /// before the delay. `None` for a mono channel and a bus.
    pub(super) image: Option<StereoImage>,
    /// One delay per side.
    pub(super) delay: Box<[AlignmentDelay]>,
}

impl InputStage {
    /// The stage at `width`, settled. The delay memory for `max_ms` exists
    /// from now on, so a change of delay needs no new plan.
    fn new(
        rate: SampleRate,
        channels: usize,
        trim_db: f32,
        invert: [bool; 2],
        delay_ms: f32,
        max_ms: f32,
    ) -> Self {
        let samples = delay_samples(rate, delay_ms, max_ms);
        Self {
            trim: GainStage::new(rate, trim_db),
            polarity: invert.map(|invert| Crossfade::new(polarity(invert), rate)),
            preamp: None,
            image: None,
            delay: (0..channels)
                .map(|_| {
                    let mut delay = AlignmentDelay::new(rate, max_ms);
                    delay.set_delay_samples(samples);
                    delay.reset();
                    delay
                })
                .collect(),
        }
    }

    /// Applies the linked trim, then the polarity of each side, in place.
    /// A surround bus has one polarity for every channel: the left one.
    pub(super) fn trim(&mut self, signal: &mut Planar) {
        stage_gain(signal, self.trim.settled(), |gains| {
            self.trim.next_gains(gains);
        });
        self.polarity(signal);
    }

    /// Applies the polarity of each side, in place, as
    /// [`InputStage::trim`] does after the trim.
    pub(super) fn polarity(&mut self, signal: &mut Planar) {
        let normal = |side: &Crossfade<Polarity>| side.settled() == Some(Polarity::Normal);
        if self.polarity.iter().all(normal) {
            return;
        }
        let shared = signal.channels() > 2;
        let side_of = |index: usize| if shared { 0 } else { index.min(1) };
        for (side, switch) in self.polarity.iter_mut().enumerate() {
            if let Some(polarity) = switch.settled() {
                for (index, channel) in signal.iter_mut().enumerate() {
                    if side_of(index) == side {
                        polarity.process(channel);
                    }
                }
                continue;
            }
            for frame in 0..signal.frames() {
                let blend = switch.advance();
                for (index, channel) in signal.iter_mut().enumerate() {
                    if side_of(index) == side {
                        let sample = channel[frame];
                        channel[frame] = blend.mix(|polarity| match polarity {
                            Polarity::Normal => sample,
                            Polarity::Inverted => -sample,
                        });
                    }
                }
            }
        }
    }

    /// Applies the preamp model of a channel, in place.
    pub(super) fn preamp(&mut self, signal: &mut Planar) {
        let Some(preamp) = &mut self.preamp else {
            return;
        };
        let mut sides = signal.iter_mut();
        match (sides.next(), sides.next()) {
            (Some(left), Some(right)) => preamp.process_stereo(left, right),
            (Some(mono), None) => preamp.process_mono(mono),
            _ => {}
        }
    }

    /// Applies the stereo mode and width of a stereo channel, in place.
    pub(super) fn image(&mut self, signal: &mut Planar) {
        let Some(image) = &mut self.image else { return };
        let mut sides = signal.iter_mut();
        if let (Some(left), Some(right)) = (sides.next(), sides.next()) {
            image.process(left, right);
        }
    }

    /// Applies the delay of each side, in place.
    pub(super) fn delay(&mut self, signal: &mut Planar) {
        for (channel, delay) in signal.iter_mut().zip(&mut self.delay) {
            delay.process(channel);
        }
    }
}

/// The state of one channel or bus strip. It carries over to the next plan
/// by strip ID.
#[derive(Debug)]
pub(super) struct StripState {
    /// The source side of a channel. A change crossfades the old input
    /// into the new one over 5 ms; an unpatched side is silence. A bus
    /// keeps A.
    pub(super) source: Crossfade<SourceSide>,
    pub(super) input: InputStage,
    pub(super) mute: Mute,
    pub(super) fader: GainStage,
    pub(super) pan: Pan,
    /// True if the post-fader sources of a stereo bus follow the sending
    /// strip's pan. A channel and a mono bus keep true. Each source dips
    /// for a change ([`Source::mix`]).
    pub(super) follow_pan: bool,
    pub(super) fade: StripFade,
}

/// The strip fade (`spec/dsp/base.md`, "Structure changes"): the 5 ms mute
/// ramp, after the inserts and the delay of a bus, before the pre-fader
/// tap. So every send, direct output, key and solo of the strip follows it.
/// Before a new plan changes the strip's path, the old plan fades the strip
/// to zero; the new plan holds it at zero until the new path's empty delays
/// fill, then fades it up. It does nothing while settled at unity.
#[derive(Debug)]
pub(super) struct StripFade {
    ramp: Mute,
    /// Frames to stay at zero before the ramp up starts.
    wait: u32,
    /// True while the pre-insert tap follows the fade too: the path before
    /// the inserts changes (a new strip, a width change, or a delay that
    /// reads that tap and starts empty).
    pre_insert: bool,
}

impl StripFade {
    /// Settled at unity, or with `rise` at zero: it fades up after that
    /// many frames.
    fn new(rate: SampleRate, rise: Option<u32>) -> Self {
        let mut fade = Self {
            ramp: Mute::new(rate),
            wait: 0,
            pre_insert: rise.is_some(),
        };
        if let Some(wait) = rise {
            fade.ramp.set_muted(true);
            fade.ramp.reset();
            fade.up(wait);
        }
        fade
    }

    /// Starts the ramp to zero. With `pre_insert`, the pre-insert tap
    /// follows it.
    pub(super) fn down(&mut self, pre_insert: bool) {
        self.ramp.set_muted(true);
        self.wait = 0;
        self.pre_insert |= pre_insert;
    }

    /// Starts the ramp to unity after `wait` frames.
    pub(super) fn up(&mut self, wait: u32) {
        self.wait = wait;
        if wait == 0 {
            self.ramp.set_muted(false);
        }
    }

    /// Keeps a strip that waits to rise at zero for at least `frames` more
    /// frames: a rack of the strip switches its slots. No effect on a strip
    /// that does not wait to rise.
    pub(super) fn hold(&mut self, frames: u32) {
        if self.wait > 0 {
            self.wait = self.wait.max(frames);
        }
    }

    /// Applies one block of the fade to the pre-fader signal and, while it
    /// follows, to the pre-insert tap, with the same gain on each frame.
    /// `listens` (the key listens of instances of the strip, one per cue
    /// bus) follow it too.
    pub(super) fn apply(&mut self, taps: &mut Taps, mut listens: [Option<&mut Planar>; 2]) {
        if (self.ramp.settled()).is_some_and(|gain| gain.to_bits() == 1.0_f32.to_bits()) {
            self.pre_insert = false;
            return;
        }
        let Taps {
            pre, pre_insert, ..
        } = taps;
        let mut tap = pre_insert.as_mut().filter(|_| self.pre_insert);
        let Self { ramp, wait, .. } = self;
        let mut start = 0;
        linked_gain(pre, |gains| {
            held_gains(ramp, wait, gains);
            let [first, second] = &mut listens;
            for follower in [
                tap.as_deref_mut(),
                first.as_deref_mut(),
                second.as_deref_mut(),
            ]
            .into_iter()
            .flatten()
            {
                for side in follower.iter_mut() {
                    let samples = &mut side[start..start + gains.len()];
                    for (sample, gain) in samples.iter_mut().zip(&*gains) {
                        *sample = flush_subnormal(*sample * gain);
                    }
                }
            }
            start += gains.len();
        });
    }
}

/// The fader dB and the mute that act on a strip: its own values with its
/// DCA and mute groups folded in ([`Show::acting_fader_db`],
/// [`Show::acting_mute`]).
#[derive(Clone, Copy, Debug)]
struct Acting {
    fader_db: f32,
    muted: bool,
}

impl Acting {
    fn of(show: &Show, strip: StripRef) -> Self {
        Self {
            fader_db: show.acting_fader_db(strip).unwrap_or(f32::NEG_INFINITY),
            muted: show.acting_mute(strip),
        }
    }
}

impl StripState {
    /// The state of `channel`, settled at its show values and the acting
    /// fader and mute. With `fade` (a new path in a running engine: the
    /// strip's insert latency), the fader ramps up from off, and the strip
    /// fade after the alignment and the inserts fill.
    pub(super) fn channel(
        rate: SampleRate,
        channel: &Channel,
        show: &Show,
        fade: Option<u32>,
    ) -> Self {
        let acting = Acting::of(show, StripRef::Channel(channel.id));
        let mut input = InputStage::new(
            rate,
            channel.width.channels(),
            channel.trim_db,
            channel.invert,
            channel.align_ms,
            MAX_ALIGNMENT_MS,
        );
        if channel.preamp_model_on() {
            let mut preamp = PreampModel::new(rate, channel.width.channels());
            for desc in &lambda_model::PREAMP_PARAMS {
                preamp.set_param(desc.id.0, channel.preamp.value(desc));
            }
            preamp.reset();
            input.preamp = Some(preamp);
        }
        if channel.width == Width::Stereo {
            let mut image = StereoImage::new(rate);
            image.set_mode(channel.stereo_mode);
            image.set_width(channel.stereo_width / 100.0);
            image.reset();
            input.image = Some(image);
        }
        let align = delay_samples(rate, channel.align_ms, MAX_ALIGNMENT_MS);
        let mut state = Self::base(rate, input, acting, channel.pan, rise(fade, align));
        state.source = Crossfade::new(channel.source, rate);
        state
    }

    /// The state of `bus`, settled at its show values and the acting fader
    /// and mute. With `fade` (a new path in a running engine: the strip's
    /// insert latency), the fader ramps up from off, and the strip fade
    /// after the inserts and the bus delay fill.
    pub(super) fn bus(rate: SampleRate, bus: &Bus, show: &Show, fade: Option<u32>) -> Self {
        let acting = Acting::of(show, StripRef::Bus(bus.id));
        let input = InputStage::new(
            rate,
            bus.format.channels(),
            bus.trim_db,
            bus.invert,
            bus.delay_ms,
            MAX_BUS_DELAY_MS,
        );
        let delay = delay_samples(rate, bus.delay_ms, MAX_BUS_DELAY_MS);
        let mut state = Self::base(rate, input, acting, bus.pan, rise(fade, delay));
        state.follow_pan = bus.follow_pan;
        state
    }

    /// With `rise`, the fader fades in and the strip fade rises after that
    /// many frames.
    fn base(
        rate: SampleRate,
        input: InputStage,
        acting: Acting,
        pan: f32,
        rise: Option<u32>,
    ) -> Self {
        let mut mute = Mute::new(rate);
        mute.set_muted(acting.muted);
        mute.reset();
        let mut panner = Pan::new(rate);
        panner.set_position(pan / 100.0);
        panner.reset();
        Self {
            source: Crossfade::new(SourceSide::A, rate),
            input,
            mute,
            fader: faded_gain(rate, acting.fader_db, rise.is_some()),
            pan: panner,
            follow_pan: true,
            fade: StripFade::new(rate, rise),
        }
    }
}

/// One insert: an FX instance, its bypass switch, and the delay that keeps
/// its latency while it is bypassed. It carries over by FX ID. On a surround
/// bus the instance runs as one kernel per channel group (`spec/dsp/base.md`,
/// "Bus formats"), with one wet share for every group.
#[derive(Debug)]
pub(super) struct Insert {
    /// The kernel, or on a surround bus the kernel of the first group.
    /// Boxed: a kernel is kilobytes, and an install swaps inserts.
    pub(super) fx: Option<Box<Fx>>,
    /// The kernels of the other groups of a surround bus, in group order.
    more: Box<[Fx]>,
    /// The channel groups of a surround bus, in channel order; empty on a
    /// mono or stereo strip.
    groups: Box<[Range<usize>]>,
    /// The fold to stereo of the input: the common key of every group of a
    /// keyed kind on a surround bus without an external key.
    fold: Option<Planar>,
    pub(super) bypass: bool,
    /// The wet share of the output (`spec/dsp/base.md`, "Insert bypass"):
    /// 1 plays the kernel, 0 the delayed dry path. A linear 10 ms ramp, the
    /// gain ramp; a bypass change crossfades.
    wet: GainStage,
    /// True once the next plan has no place for the instance: it crosses
    /// to dry, whatever the bypass.
    leaving: bool,
    /// Last applied targets, by [`ParamId`] number; `None` for a number that
    /// the kind does not have. They carry with the kernel and do not
    /// restart equal ramps.
    params: Box<[Option<f32>]>,
    /// One per channel; empty for a kind with no latency.
    hold: Box<[Compensation]>,
    dry: Planar,
}

impl Insert {
    /// An instance of `instance` on a strip of `format`, settled at its show
    /// values. With `fade` (a new instance on a strip that does not fade), a
    /// kind with no latency starts dry and crosses to wet, so it needs no
    /// strip fade.
    pub(super) fn new(
        rate: SampleRate,
        frames: usize,
        instance: &FxInstance,
        format: BusFormat,
        fade: bool,
    ) -> Self {
        let kernel = |width: Width| {
            #[allow(
                clippy::expect_used,
                reason = "the plan holds a BlockFrames, which is in 1..=MAX_BLOCK_FRAMES"
            )]
            let config = KernelConfig::new(rate, width, frames)
                .expect("BlockFrames is in 1..=MAX_BLOCK_FRAMES");
            let mut fx = Fx::new(instance.kind, &config)?;
            for desc in instance.kind.params() {
                fx.set_param(desc.id, instance.params.value(desc));
            }
            fx.reset();
            Some(fx)
        };
        let groups: Box<[Range<usize>]> = if format.is_surround() {
            format.groups().collect()
        } else {
            Box::default()
        };
        let width = |group: &Range<usize>| {
            if group.len() == 2 {
                Width::Stereo
            } else {
                Width::Mono
            }
        };
        let first = match groups.first() {
            Some(group) => kernel(width(group)),
            None => kernel(instance.width),
        };
        let Some(fx) = first else {
            // A plug-in has no kernel: its rack runs it, and the insert
            // keeps only its bypass.
            return Self {
                bypass: instance.bypass,
                ..Self::placeholder(rate)
            };
        };
        let more = (groups.iter().skip(1))
            .filter_map(|group| kernel(width(group)))
            .collect();
        let channels = if groups.is_empty() {
            instance.width.channels()
        } else {
            format.channels()
        };
        let latency = fx.latency();
        let share = wet_db(instance.bypass);
        let mut wet = GainStage::new(rate, if fade && latency == 0 { OFF } else { share });
        wet.set_gain_db(share);
        let hold = if latency == 0 {
            Box::default()
        } else {
            (0..channels)
                .map(|_| Compensation::new(rate, latency))
                .collect()
        };
        let keyed = !groups.is_empty() && instance.kind.takes_key();
        let descs = instance.kind.params();
        let numbers = descs.iter().map(|desc| usize::from(desc.id.0) + 1).max();
        let mut params = vec![None; numbers.unwrap_or(0)].into_boxed_slice();
        for desc in descs {
            params[usize::from(desc.id.0)] = Some(instance.params.value(desc));
        }
        Self {
            fx: Some(Box::new(fx)),
            more,
            groups,
            fold: keyed.then(|| Planar::new(2, frames)),
            bypass: instance.bypass,
            wet,
            leaving: false,
            params,
            hold,
            dry: Planar::new(channels, frames),
        }
    }

    /// A pass-through insert with no kernel, buffers or compensation.
    pub(super) fn placeholder(rate: SampleRate) -> Self {
        Self {
            fx: None,
            more: Box::default(),
            groups: Box::default(),
            fold: None,
            bypass: false,
            wet: GainStage::new(rate, 0.0),
            leaving: false,
            params: Box::default(),
            hold: Box::default(),
            dry: Planar::new(0, 1),
        }
    }

    /// Sets a changed target without restarting an equal target's smoother.
    /// Every group of a surround bus takes it.
    pub(super) fn set_param(&mut self, param: ParamId, value: f32) {
        if let Some(Some(applied)) = self.params.get_mut(usize::from(param.0))
            && applied.to_bits() != value.to_bits()
        {
            for fx in self
                .fx
                .as_deref_mut()
                .into_iter()
                .chain(self.more.iter_mut())
            {
                fx.set_param(param, value);
            }
            *applied = value;
        }
    }

    /// Crossfades to the delayed dry path, or back, without resetting
    /// either path.
    pub(super) fn set_bypass(&mut self, bypass: bool) {
        self.bypass = bypass;
        if !self.leaving {
            self.wet.set_gain_db(wet_db(bypass));
        }
    }

    /// Every kernel (one, or one per channel group of a surround bus), the
    /// one with the largest gain reduction of the last block last. So the
    /// last gives the instance's gain reduction, and a meter that keeps
    /// its latest value reads the group that acts most.
    pub(super) fn metered(&self) -> impl Iterator<Item = &Fx> {
        let kernels = || {
            self.fx
                .as_deref()
                .into_iter()
                .chain(self.more.iter())
                .enumerate()
        };
        let worst = kernels()
            .max_by(|(_, a), (_, b)| a.gain_reduction_db().total_cmp(&b.gain_reduction_db()))
            .map(|(index, _)| index);
        let others = kernels().filter(move |&(index, _)| Some(index) != worst);
        let last = kernels().filter(move |&(index, _)| Some(index) == worst);
        others.chain(last).map(|(_, kernel)| kernel)
    }

    /// Crosses to dry before the next plan, which has no place for the
    /// instance, installs: so a reverb tail fades and is not cut.
    pub(super) fn leave(&mut self) {
        self.leaving = true;
        self.wet.set_gain_db(OFF);
    }

    /// Feeds both paths so their histories stay current through bypass.
    /// With `key`, the kernel's detector reads it; with `listen`, the
    /// kernel writes its filtered key there (stereo; a mono key is copied
    /// to both sides). On a surround bus every group reads the same key:
    /// `key`, or for a keyed kind without one the fold of the input; the
    /// first group writes the listen.
    pub(super) fn process(
        &mut self,
        signal: &mut Planar,
        key: Option<&Planar>,
        listen: Option<&mut Planar>,
    ) {
        if self.fx.is_none() {
            return;
        }
        self.keep_dry(signal);
        let Self {
            fx,
            more,
            groups,
            fold: folded,
            ..
        } = self;
        let Some(fx) = fx else { return };
        let key = match (key, folded) {
            (None, Some(folded)) => {
                fold_into(signal, folded);
                Some(&*folded)
            }
            (key, _) => key,
        };
        let mut key_sides: [&[f32]; 2] = [&[], &[]];
        let mut key_width = 0;
        if let Some(key) = key {
            for (side, channel) in key_sides.iter_mut().zip(key) {
                *side = channel;
            }
            key_width = key.channels().min(2);
        }
        let key = (key_width > 0).then_some(&key_sides[..key_width]);
        // The key in use: the external key, or the instance's own input.
        let used = if key_width > 0 {
            key_width
        } else {
            signal.channels()
        };
        let mut listen = listen.and_then(|listen| {
            let mut sides = listen.iter_mut();
            Some([sides.next()?, sides.next()?])
        });
        let outputs = listen.as_mut().map(<[&mut [f32]; 2]>::as_mut_slice);
        if groups.is_empty() {
            let mut sides = signal.iter_mut();
            match (sides.next(), sides.next()) {
                (Some(left), Some(right)) => fx.process_keyed(&mut [left, right], key, outputs),
                (Some(mono), None) => fx.process_keyed(&mut [mono], key, outputs),
                _ => {}
            }
        } else {
            let mut sides = signal.iter_mut();
            let mut outputs = outputs;
            for (group, kernel) in groups
                .iter()
                .zip(std::iter::once(&mut **fx).chain(more.iter_mut()))
            {
                let listen = outputs.take();
                match (group.len(), sides.next()) {
                    (2, Some(left)) => {
                        if let Some(right) = sides.next() {
                            kernel.process_keyed(&mut [left, right], key, listen);
                        }
                    }
                    (_, Some(mono)) => kernel.process_keyed(&mut [mono], key, listen),
                    _ => {}
                }
            }
        }
        // A mono key fills the left side; the cue bus plays both.
        if used == 1
            && let Some([left, right]) = &mut listen
        {
            right.copy_from_slice(left);
        }
        self.mix_dry(signal, listen);
    }

    /// Starts the block of an insert whose kernel runs in a batch, with no
    /// key and no listen: the kernel, or `None` for a placeholder. The
    /// caller runs the kernel on `signal`, then calls [`Self::mix_dry`].
    /// Only for a mono or stereo strip.
    pub(super) fn start_batched(&mut self, signal: &Planar) -> Option<&mut Fx> {
        if self.fx.is_some() {
            self.keep_dry(signal);
        }
        self.fx.as_deref_mut()
    }

    /// Keeps the input of the block for the dry path, delayed by the latency
    /// of the kernel.
    fn keep_dry(&mut self, signal: &Planar) {
        // A kind with no latency keeps no dry history: while the insert
        // plays wet, this block's dry copy is never read.
        let wet = (self.wet.settled()).is_some_and(|share| share.to_bits() == 1.0_f32.to_bits());
        if wet && self.hold.is_empty() {
            return;
        }
        for (dry, input) in self.dry.iter_mut().zip(signal.iter()) {
            dry.copy_from_slice(input);
        }
        for (channel, hold) in self.dry.iter_mut().zip(self.hold.iter_mut()) {
            hold.process(channel);
        }
    }

    /// Ends the block: `signal`, the output of the kernel, crosses to the dry
    /// path by the wet share. `listen` is the key listen, if one runs.
    pub(super) fn mix_dry(&mut self, signal: &mut Planar, listen: Option<[&mut [f32]; 2]>) {
        // A leaving instance fades its key listen with the wet share, so
        // that the listen ends with a fade when the instance goes.
        let leaving = self.leaving;
        let mut listen = listen.filter(|_| leaving);
        match self.wet.settled() {
            Some(share) if share.to_bits() == 1.0_f32.to_bits() => {}
            Some(_) => {
                for (output, dry) in signal.iter_mut().zip(&self.dry) {
                    output.copy_from_slice(dry);
                }
                if let Some([left, right]) = &mut listen {
                    left.fill(0.0);
                    right.fill(0.0);
                }
            }
            None => self.crossfade(signal, listen),
        }
    }

    /// One block of the bypass crossfade on `signal` (the kernel's output):
    /// `F(wet * g + dry * (1 - g))`, one share `g` per frame for every
    /// channel. `listen` takes `F(key * g)`.
    fn crossfade(&mut self, signal: &mut Planar, mut listen: Option<[&mut [f32]; 2]>) {
        let Self { wet, dry, .. } = self;
        gain_chunks(
            signal.frames(),
            |shares| wet.next_gains(shares),
            |frames, shares| {
                for (output, dry) in signal.iter_mut().zip(dry.iter()) {
                    let mixed = output[frames.clone()].iter_mut().zip(&dry[frames.clone()]);
                    for ((output, dry), share) in mixed.zip(shares) {
                        *output = flush_subnormal(*output * share + dry * (1.0 - share));
                    }
                }
                if let Some(sides) = &mut listen {
                    for side in sides.iter_mut() {
                        for (sample, share) in side[frames.clone()].iter_mut().zip(shares) {
                            *sample = flush_subnormal(*sample * share);
                        }
                    }
                }
            },
        );
    }
}

/// The wet share's gain stage is off: the insert plays dry.
const OFF: f32 = f32::NEG_INFINITY;

/// The wet share in dB for a bypass switch: 0 dB is unity.
const fn wet_db(bypass: bool) -> f32 {
    if bypass { OFF } else { 0.0 }
}

/// The side-chain key of one keyed instance: a copy of the key tap,
/// delayed to the audio at the instance. The keyed strip's task owns it.
/// It carries over with its instance when the key strip, tap, width and
/// delay stages are the same.
#[derive(Debug)]
pub(super) struct KeyFeed {
    pub(super) signal: Planar,
    delays: Box<[Compensation]>,
    /// Frames until the delay holds only key: a new key in a running
    /// engine starts empty. 0 once full, and for a key from the start.
    filling: u32,
    /// True if the last block of `signal` is all key. While it is not, the
    /// instance's detector reads its own input, as with no key, and not
    /// the silence of the empty delay.
    pub(super) full: bool,
}

impl KeyFeed {
    /// A key of `width` delayed by `delay` frames, silent. With `fill` (a
    /// new key in a running engine), the key is not full until the delay
    /// is. Allocates.
    pub(super) fn new(
        rate: SampleRate,
        frames: usize,
        width: Width,
        delay: u32,
        fill: bool,
    ) -> Self {
        Self {
            signal: Planar::new(width.channels(), frames),
            delays: (0..width.channels())
                .map(|_| Compensation::new(rate, delay))
                .collect(),
            filling: if fill { delay } else { 0 },
            full: true,
        }
    }

    /// Sets the delay. A change crossfades.
    pub(super) fn set(&mut self, delay: u32) {
        self.delays.iter_mut().for_each(|side| side.set(delay));
    }

    /// Copies the block of the key tap `tap` and delays it. Silence if the
    /// plan keeps no such tap.
    pub(super) fn feed(&mut self, tap: Option<&Planar>) {
        self.full = self.filling == 0;
        let frames = u32::try_from(self.signal.frames()).unwrap_or(u32::MAX);
        self.filling = self.filling.saturating_sub(frames);
        let Some(tap) = tap else {
            self.signal.fill(0.0);
            return;
        };
        if tap.channels() > 2 {
            // A key from a surround bus is its fold to stereo.
            fold_into(tap, &mut self.signal);
            for (out, delay) in self.signal.iter_mut().zip(&mut self.delays) {
                delay.process(out);
            }
            return;
        }
        for ((out, side), delay) in self.signal.iter_mut().zip(tap).zip(&mut self.delays) {
            out.copy_from_slice(side);
            delay.process(out);
        }
    }
}

/// The key listen of one cue bus of a plan: the instance whose filtered key
/// that cue bus plays in place of its solos. Each cue bus has its own, so
/// two operators on two cue buses listen at the same time. Its cue task
/// fades a listen in and out over 5 ms; the instance's strip writes the key
/// until its fade-out ends. A request is a code: the FX index plus one, 0
/// for none.
#[derive(Debug)]
pub(super) struct Listen {
    /// The code that the control thread asks for.
    requested: AtomicU32,
    /// The request that the lead latched for the running block.
    wanted: AtomicU32,
    /// The code whose strip writes its key in the running block. It takes
    /// `wanted` when the listen before has faded out.
    running: AtomicU32,
    /// True while the cue task holds the listen at zero, so that the lead
    /// can change `running`.
    quiet: AtomicBool,
    /// The filtered key of the block, stereo. The task of the instance's
    /// strip writes it; the cue task reads it in the last layer.
    pub(super) key: AtomicRefCell<Planar>,
}

impl Listen {
    pub(super) fn new(frames: usize) -> Self {
        Self {
            requested: AtomicU32::new(0),
            wanted: AtomicU32::new(0),
            running: AtomicU32::new(0),
            quiet: AtomicBool::new(true),
            key: AtomicRefCell::new(Planar::new(2, frames)),
        }
    }

    /// Asks for the instance `fx` (an FX index), or for none. The lead
    /// uses it from the next block. No allocation.
    pub(super) fn request(&self, fx: Option<usize>) {
        let code = fx.and_then(|fx| u32::try_from(fx + 1).ok()).unwrap_or(0);
        self.requested.store(code, Relaxed);
    }

    /// Latches the request for the next block. The instance that runs
    /// changes only while the listen is quiet. The lead calls it.
    pub(super) fn latch(&self) {
        let requested = self.requested.load(Relaxed);
        self.wanted.store(requested, Relaxed);
        if self.quiet.load(Relaxed) || self.running.load(Relaxed) == 0 {
            self.running.store(requested, Relaxed);
        }
    }

    /// The FX index whose strip writes its key in the running block.
    pub(super) fn running(&self) -> Option<usize> {
        fx_index(self.running.load(Relaxed))
    }

    /// The FX index that the running block asks to hear.
    pub(super) fn wanted(&self) -> Option<usize> {
        fx_index(self.wanted.load(Relaxed))
    }

    /// Tells the lead whether the listen is at zero. The cue task calls it
    /// after each block.
    pub(super) fn set_quiet(&self, quiet: bool) {
        self.quiet.store(quiet, Relaxed);
    }
}

/// The FX index of a listen code: the index plus one, 0 for none.
fn fx_index(code: u32) -> Option<usize> {
    (code > 0).then(|| usize::try_from(code - 1).unwrap_or(usize::MAX))
}

/// One source of a bus: the send state and the compensation delay. It
/// carries over by (sending strip and its format, bus and its format).
#[derive(Debug)]
pub(super) struct Source {
    pub(super) send: Send,
    /// The route in use: the tap, and true if a post-fader tap follows the
    /// sending strip's pan.
    route: (Tap, bool),
    /// The tap that the send asks for.
    tap: Tap,
    /// The send's on/off gate, after the delay.
    mute: Mute,
    /// The route gate, after the delay (`spec/dsp/base.md`, "Engine
    /// switches"). For a change of tap or follow pan it closes over 5 ms;
    /// then the route changes and the delay starts empty, and the gate
    /// opens over 5 ms once the delay is full.
    switch: Mute,
    /// Frames until the route gate opens: the delay of the new route.
    hold: u32,
    /// The fade-in of a new source, at the input of its delay: the delay
    /// fills with silence and then the ramp, so the first sample that
    /// leaves it does not step, whatever the delay. Settled at unity
    /// otherwise.
    rise: Mute,
    /// True once the next plan has no place for the source: the gate stays
    /// closed, whatever the send's on/off.
    leaving: bool,
    /// True if a pre-fader tap is the pre-insert tap.
    pre_insert: bool,
    /// The compensation of a post-fader and of a pre-fader tap, in frames.
    delays: [u32; 2],
    /// One per channel of the tapped signal, at least two. They rest while
    /// the source reads the history of its tap.
    delay: Box<[Compensation]>,
    /// The tap of the last block.
    read: SendTap,
    /// True while `delay` holds the source: a new source, a new route or a
    /// new tap, until the history of the tap holds the same samples.
    private: bool,
    /// Frames since the samples in `delay` last differed from those of the
    /// tap: while the source rises, and at a change of the tap.
    same: usize,
    /// The rules of a source into a surround bus, or of a surround source.
    /// `None` between mono and stereo strips.
    wide: Option<Box<Wide>>,
}

/// What [`Source::prepare`] gives.
#[derive(Clone, Copy, Debug)]
pub(super) enum Step {
    /// The source adds nothing, until something sets a value of it.
    Off,
    /// The source is settled, until something sets a value of it.
    Settled(Settled),
    /// The source is in motion.
    Moving(Moving),
}

/// The delayed samples of a source in motion, for [`Source::add`].
#[derive(Clone, Copy, Debug)]
pub(super) struct Moving {
    channels: usize,
    /// Where the samples are in the history of the tap. `None` if they are
    /// in the work buffer.
    in_place: Option<InPlace>,
}

/// The state of a source into an LCR or surround bus, or of a surround
/// bus into a stereo or mono bus (`spec/dsp/base.md`, "Sends to a surround
/// bus").
#[derive(Debug)]
struct Wide {
    /// The send's own pan and position.
    own: SurroundPan,
    /// The sending channel's pan and position, for follow pan: it takes
    /// the channel's targets, so it ramps as the channel's own pan does.
    follow: SurroundPan,
    /// True if the source is a channel: only a channel has a position to
    /// follow.
    channel: bool,
    /// The LFE level.
    lfe: GainStage,
    /// The fold of a surround source into a stereo or mono bus.
    fold: Planar,
}

impl Source {
    /// The state of `send` from `plan`, settled at its show values. `from`
    /// is the sending strip's format, `channel` true for a channel with
    /// its pan and position (follow pan), `to` the bus format and
    /// `follow_pan` the bus's switch. With `fade`, the level ramps up from
    /// off, and the input of the delay fades up over 5 ms.
    #[allow(clippy::too_many_arguments, reason = "the facts of one source")]
    pub(super) fn new(
        rate: SampleRate,
        frames: usize,
        send: &BusSend,
        plan: &SourcePlan,
        fade: bool,
        from: BusFormat,
        channel: Option<(f32, Position)>,
        to: BusFormat,
        follow_pan: bool,
    ) -> Self {
        let mut state = Send::new(rate);
        state.gain = faded_gain(rate, send.level_db, fade);
        state.pan.set_position(send.pan / 100.0);
        state.pan.reset();
        let mut mute = Mute::new(rate);
        mute.set_muted(!send.on);
        mute.reset();
        let wide = (from.is_surround() || to.is_surround()).then(|| {
            let panner = |pan: f32, position: Position| {
                let mut panner = SurroundPan::new(rate, to);
                panner.set_pan(pan / 100.0);
                for param in lambda_model::POSITION_PARAMS {
                    set_position(&mut panner, param, position);
                }
                panner.reset();
                panner
            };
            let (channel_pan, channel_position) = channel.unwrap_or((0.0, Position::DEFAULT));
            Box::new(Wide {
                own: panner(send.pan, send.position),
                follow: panner(channel_pan, channel_position),
                channel: channel.is_some(),
                lfe: GainStage::new(rate, send.lfe_db),
                fold: Planar::new(2, frames),
            })
        });
        let mut source = Self {
            send: state,
            route: route(send.tap, follow_pan),
            tap: send.tap,
            mute,
            switch: Mute::new(rate),
            hold: 0,
            rise: rising(rate, fade),
            leaving: false,
            pre_insert: plan.pre_insert,
            delays: [plan.delay, plan.pre_delay],
            delay: (0..from.channels().max(2))
                .map(|_| Compensation::new(rate, plan.capacity()))
                .collect(),
            read: SendTap::PreFader,
            private: true,
            same: 0,
            wide,
        };
        source.select_delay();
        source.delay.iter_mut().for_each(Compensation::reset);
        source
    }

    /// Takes the tap point and compensation of `plan`, for a carried
    /// source. A change of delay crossfades.
    pub(super) fn set_plan(&mut self, plan: &SourcePlan) {
        self.pre_insert = plan.pre_insert;
        self.delays = [plan.delay, plan.pre_delay];
        self.select_delay();
    }

    /// Asks for `tap`. The send dips to it at the next block
    /// ([`Source::mix`]).
    pub(super) fn set_tap(&mut self, tap: Tap) {
        self.tap = tap;
    }

    /// Sets the delay of the route in use. A change crossfades.
    fn select_delay(&mut self) {
        let frames = self.delays[usize::from(self.route.0 == Tap::PreFader)];
        for delay in &mut self.delay {
            delay.set(frames);
        }
    }

    /// Moves the route toward the tap that the send asks for and the bus's
    /// `follow_pan`, once per block: the route gate closes; once it is
    /// shut, the route changes, the delay starts empty, and the gate opens
    /// after the delay of the new route. So a change dips (5 ms down, the
    /// fill, 5 ms up) and does not step between two signals.
    fn follow_route(&mut self, follow_pan: bool) {
        let wanted = route(self.tap, follow_pan);
        if wanted == self.route {
            if self.hold == 0 {
                self.switch.set_muted(false);
            }
            return;
        }
        self.switch.set_muted(true);
        if self.switch.settled() == Some(0.0) {
            self.route = wanted;
            self.select_delay();
            self.delay.iter_mut().for_each(Compensation::reset);
            (self.private, self.same) = (true, 0);
            self.hold = self.delays[usize::from(self.route.0 == Tap::PreFader)];
            if self.hold == 0 {
                self.switch.set_muted(false);
            }
        }
    }

    /// Sets the send pan: the pan or balance of a stereo bus, the pan of
    /// an LCR bus.
    pub(super) fn set_pan(&mut self, pan: f32) {
        self.send.pan.set_position(pan / 100.0);
        if let Some(wide) = &mut self.wide {
            wide.own.set_pan(pan / 100.0);
        }
    }

    /// Sets a value of the send's own position (a position parameter).
    pub(super) fn set_position(&mut self, param: ChannelParam, value: f32) {
        if let Some(wide) = &mut self.wide {
            set_value(&mut wide.own, param, value);
        }
    }

    /// Sets the pan (`None` for `param`) or a position value of the
    /// sending channel, which follow pan reads.
    pub(super) fn follow(&mut self, param: Option<ChannelParam>, value: f32) {
        if let Some(wide) = &mut self.wide {
            match param {
                None => wide.follow.set_pan(value / 100.0),
                Some(param) => set_value(&mut wide.follow, param, value),
            }
        }
    }

    /// Sets the LFE level, in dB.
    pub(super) fn set_lfe(&mut self, db: f32) {
        if let Some(wide) = &mut self.wide {
            wide.lfe.set_gain_db(db);
        }
    }

    /// Turns the send on or off with a 5 ms mute ramp.
    pub(super) fn set_on(&mut self, on: bool) {
        if !self.leaving {
            self.mute.set_muted(!on);
        }
    }

    /// Fades the send out (the 5 ms gate, after the delay) before the next
    /// plan, which has no such source, installs.
    pub(super) fn leave(&mut self) {
        self.leaving = true;
        self.mute.set_muted(true);
    }

    /// Chooses between the delay of the source and the history of its tap
    /// for this block, with the same samples either way. A delay that starts
    /// to hold the source again takes the samples before from the history.
    fn choose_delay(&mut self, from: &TapHistory, tap: SendTap) {
        // A surround rule keeps its own delay.
        let Some(first) = self.delay.first().filter(|_| self.wide.is_none()) else {
            return;
        };
        let (capacity, shares) = (first.capacity(), first.plays_one_fade());
        let old = std::mem::replace(&mut self.read, tap);
        let moved = tap != old;
        if !self.private && (moved || !shares) {
            for (side, delay) in (0..from.channels(old)).zip(&mut self.delay) {
                delay.preload(|age, out| from.read(old, side, age, 0, out));
            }
            self.private = true;
        } else if self.private && !moved && shares && self.same >= capacity {
            self.private = false;
        }
        if moved || !shares {
            // The delay holds samples of the old tap, or of a crossfade.
            self.same = 0;
        }
    }

    /// The first half of a source's block: takes its tap through the strip's
    /// mute (a pre-fader tap, after or before the inserts) and the
    /// compensation delay. A source with nothing in motion stays as it is
    /// until something sets a value of it: it is off or settled, and the
    /// bus adds it with others in one pass. The delayed samples of any other
    /// source stay in place, or go into `scratch` (at least two channels,
    /// and at least the source's), for [`Source::add`].
    ///
    /// - Into a stereo bus: the pre-fader tap with the send pan (mono) or
    ///   balance (stereo); or, with `follow_pan`, the post-fader tap after
    ///   the strip's pan, with the send pan as balance; or, without it, the
    ///   post-fader tap before pan, as a pre-fader tap.
    /// - Into a mono bus: the tap before pan. A stereo source adds
    ///   `(left + right) / 2`; the send pan has no effect.
    /// - Into an LCR or surround bus, and from a surround bus: the tap
    ///   before pan, then the rules of `spec/dsp/base.md`, "Sends to a
    ///   surround bus".
    ///
    /// A change of tap or of `follow_pan` dips through the route gate.
    pub(super) fn prepare(
        &mut self,
        from: &TapHistory,
        follow_pan: bool,
        scratch: &mut Planar,
        bus_channels: usize,
    ) -> Step {
        self.follow_route(follow_pan);
        let (tap, follows) = self.route;
        let taps = from.now();
        let read = match (tap, bus_channels == 2) {
            (Tap::PreFader, _) if self.pre_insert && taps.pre_insert.is_some() => {
                SendTap::PreInsert
            }
            (Tap::PreFader, _) => SendTap::PreFader,
            (Tap::PostFader, true) if follows && taps.panned.channels() == 2 => SendTap::Panned,
            (Tap::PostFader, _) => SendTap::PostFader,
        };
        let channels = from.channels(read);
        let mono_signal = channels == 1;
        self.choose_delay(from, read);
        let copied = Step::Moving(Moving {
            channels,
            in_place: None,
        });
        if self.private {
            self.delay_private(taps, read, channels, scratch);
            return copied;
        }
        let Some(delay) = self.delay[0].settled() else {
            let sides = scratch.iter_mut().zip(&mut self.delay).take(channels);
            for (side, (out, delay)) in sides.enumerate() {
                delay.process_taps(out, |delay, at, out| from.read(read, side, delay, at, out));
            }
            return copied;
        };
        let gate = self.gate();
        if gate.is_some_and(|gain| gain.to_bits() == 0.0_f32.to_bits()) {
            return Step::Off;
        }
        // The send pan has no effect in a mono bus.
        let pan = match (bus_channels, mono_signal) {
            (1, _) => Some([0.0; 2]),
            (_, true) => self.send.pan.settled(Width::Mono),
            (_, false) => self.send.pan.settled(Width::Stereo),
        };
        if gate.is_some_and(|gain| gain.to_bits() == 1.0_f32.to_bits())
            && let Some(gain) = self.send.gain.settled()
            && let Some(pan) = pan
        {
            return Step::Settled(Settled {
                tap: read,
                stereo: channels == 2,
                delay,
                gain,
                pan,
            });
        }
        // A stereo source folds into a mono bus in the work buffer.
        let in_place = InPlace::new(from, read, delay).filter(|_| mono_signal || bus_channels == 2);
        if in_place.is_none() {
            for (side, out) in scratch.iter_mut().enumerate().take(channels) {
                from.read(read, side, delay, 0, out);
            }
        }
        Step::Moving(Moving { channels, in_place })
    }

    /// The gain of the on/off gate and the route gate on every frame while
    /// both are settled.
    fn gate(&self) -> Option<f32> {
        match (self.mute.settled(), self.switch.settled()) {
            _ if self.hold > 0 => None,
            (Some(on), Some(open)) => Some(on * open),
            _ => None,
        }
    }

    /// The second half of the block of a source in motion: adds the samples
    /// that [`Source::prepare`] gave for the taps `from` and `scratch` to
    /// `bus`, through the gates and the rule of the bus.
    pub(super) fn add(
        &mut self,
        moving: Moving,
        from: &TapHistory,
        scratch: &mut Planar,
        bus: &mut Planar,
    ) {
        let Moving { channels, in_place } = moving;
        let mut in_place = in_place.map(|place| place.signal(from));
        let mono_signal = channels == 1;
        let follows = self.route.1;
        // Keep the delay filled while off, and mix the complete fade-out.
        let gate = self.gate();
        let Self {
            mute, switch, hold, ..
        } = self;
        match gate {
            // A settled gate is the same gain on every frame, and its ramps
            // do not move: an off send adds nothing, and an on send leaves
            // the delayed samples as they are (the delay flushes them, so
            // `F(x * 1) == x`).
            Some(gain) if gain.to_bits() == 0.0_f32.to_bits() => return,
            Some(gain) if gain.to_bits() == 1.0_f32.to_bits() => {}
            _ => {
                if let Some(signal) = in_place.take() {
                    for (out, side) in scratch.iter_mut().zip(signal) {
                        out.copy_from_slice(side);
                    }
                }
                let mut audible = false;
                let mut route = [0.0; GAIN_CHUNK];
                linked_gain(scratch, |gains| {
                    let route = &mut route[..gains.len()];
                    mute.next_gains(gains);
                    held_gains(switch, hold, route);
                    for (gain, route) in gains.iter_mut().zip(route) {
                        *gain *= *route;
                        audible |= *gain > 0.0;
                    }
                });
                if !audible {
                    return;
                }
            }
        }
        if let Some(wide) = &mut self.wide {
            let follows = follows && wide.channel;
            wide.mix(&mut self.send, scratch, channels, follows, bus);
            return;
        }
        let mut sides = scratch.iter_mut();
        let (Some(left), Some(right)) = (sides.next(), sides.next()) else {
            return;
        };
        let (left_in, right_in) = match in_place {
            Some(signal) => (signal.channel(0), signal.channel(channels - 1)),
            None => (&*left, &*right),
        };
        let mut outputs = bus.iter_mut();
        match (outputs.next(), outputs.next()) {
            (Some(bus_left), Some(bus_right)) if mono_signal => {
                self.send.add_mono(left_in, bus_left, bus_right);
            }
            (Some(bus_left), Some(bus_right)) => {
                self.send.add_stereo(left_in, right_in, bus_left, bus_right);
            }
            (Some(bus), None) if mono_signal => self.send.gain.add(left_in, bus),
            (Some(bus), None) => {
                sum_into(right, 1.0, left);
                self.send.gain.process(left);
                sum_into(left, 0.5, bus);
            }
            (None, _) => {}
        }
    }
}

impl Source {
    /// Writes the block of tap `read` into the first `channels` of
    /// `scratch`, through the strip's mute for a tap before it, the rise of
    /// a new source, and the source's own delay.
    fn delay_private(&mut self, from: &Taps, read: SendTap, channels: usize, scratch: &mut Planar) {
        let signal = read.signal(from);
        let before_mute = read.before_mute();
        // The copy writes the first `channels`. Only a surround rule reads
        // more: there the rest of the shared scratch must not hold a wider
        // source of the bus before.
        if self.wide.is_some() {
            for side in scratch.iter_mut().skip(channels) {
                side.fill(0.0);
            }
        }
        let risen = (self.rise.settled()).is_some_and(|gain| gain.to_bits() == 1.0_f32.to_bits());
        self.same = if risen {
            self.same.saturating_add(signal.frames())
        } else {
            0
        };
        let sides = scratch.iter_mut().zip(signal).zip(self.delay.iter_mut());
        if risen && (!before_mute || from.mute.is_unity()) {
            // The common case: nothing acts on the tap before its delay, so
            // the delay reads the tap itself.
            for ((side, source), delay) in sides {
                delay.process_from(source, side);
            }
            return;
        }
        for ((side, source), _) in sides {
            side.copy_from_slice(source);
            if before_mute {
                from.mute.apply(0, side);
            }
        }
        if !risen {
            linked_gain(scratch, |gains| self.rise.next_gains(gains));
        }
        for (side, delay) in scratch.iter_mut().zip(self.delay.iter_mut()).take(channels) {
            delay.process(side);
        }
    }
}

impl Wide {
    /// Adds the first `channels` of `signal` (delayed and gated) to `bus`
    /// with the send gain of `send`: channel for channel into the same
    /// format, folded into a stereo or mono bus, or through the panner
    /// (with the sending channel's pan and position if `follows`) and the
    /// LFE level into an LCR or surround bus.
    ///
    /// Into an LCR bus with `follows`, the gains come in a stereo bus's
    /// order: the channel's pan (as its strip pan does), the send gain,
    /// then the send pan as balance on L and R. So at centre share 0, L and
    /// R are bit-identical to a stereo bus's.
    fn mix(
        &mut self,
        send: &mut Send,
        signal: &mut Planar,
        channels: usize,
        follows: bool,
        bus: &mut Planar,
    ) {
        let frames = signal.frames();
        if channels > 2 && channels == bus.channels() {
            // A settled gain: the same sum, a channel at a time.
            if let Some(gain) = send.gain.settled() {
                for (out, side) in bus.iter_mut().zip(signal.iter()) {
                    for (out, sample) in out.iter_mut().zip(side) {
                        *out += flush_subnormal(sample * gain);
                    }
                }
                return;
            }
            for frame in 0..frames {
                let gain = send.gain.next_gain();
                for (out, side) in bus.iter_mut().zip(signal.iter()) {
                    out[frame] += flush_subnormal(side[frame] * gain);
                }
            }
            return;
        }
        if channels > 2 {
            fold_into(signal, &mut self.fold);
            let mut sides = self.fold.iter_mut();
            let (Some(left), Some(right)) = (sides.next(), sides.next()) else {
                return;
            };
            let mut outputs = bus.iter_mut();
            match (outputs.next(), outputs.next()) {
                (Some(bus_left), Some(bus_right)) => {
                    send.add_stereo(left, right, bus_left, bus_right);
                }
                (Some(bus), None) => {
                    sum_into(right, 1.0, left);
                    send.gain.process(left);
                    sum_into(left, 0.5, bus);
                }
                (None, _) => {}
            }
            return;
        }
        let stereo = channels == 2;
        let (panner, other) = if follows {
            (&mut self.follow, &mut self.own)
        } else {
            (&mut self.own, &mut self.follow)
        };
        let lfe = panner.format().lfe();
        let balanced = follows && panner.format() == BusFormat::Lcr;
        let lfe_off = self
            .lfe
            .settled()
            .is_some_and(|gain| gain.to_bits() == 0.0_f32.to_bits());
        for frame in 0..frames {
            let gain = send.gain.next_gain();
            other.skip();
            let gains = panner.next_gains(stereo);
            let left = signal.channel(0)[frame];
            let right = if stereo {
                signal.channel(1)[frame]
            } else {
                0.0
            };
            let sides: &[(f32, usize)] = if stereo {
                &[(left, 0), (right, 1)]
            } else {
                &[(left, 0)]
            };
            if balanced {
                let balance = send.pan.next_gains(Width::Stereo);
                for &(sample, side) in sides {
                    for (k, out) in bus.iter_mut().enumerate() {
                        let share = flush_subnormal(sample * gains[side][k]) * gain;
                        out[frame] += balance.get(k).map_or(share, |b| share * b);
                    }
                }
            } else {
                for &(sample, side) in sides {
                    let scaled = sample * gain;
                    for (k, out) in bus.iter_mut().enumerate() {
                        if Some(k) != lfe {
                            out[frame] += scaled * gains[side][k];
                        }
                    }
                }
            }
            if let Some(lfe) = lfe.filter(|_| !lfe_off) {
                let mono = if stereo { 0.5 * (left + right) } else { left };
                let scaled = mono * gain;
                bus.channel_mut(lfe)[frame] += scaled * self.lfe.next_gain();
            }
        }
    }
}

/// The route of a send at `tap` into a bus with `follow_pan`: the tap, and
/// true if it is post-fader and follows the sending strip's pan.
fn route(tap: Tap, follow_pan: bool) -> (Tap, bool) {
    (tap, tap == Tap::PostFader && follow_pan)
}

/// Sets one position value (a position parameter, in model units) of
/// `panner`.
fn set_value(panner: &mut SurroundPan, param: ChannelParam, value: f32) {
    match param {
        ChannelParam::Azimuth => panner.set_azimuth(value),
        ChannelParam::Elevation => panner.set_elevation(value),
        ChannelParam::Divergence => panner.set_divergence(value / 100.0),
        ChannelParam::CentreShare => panner.set_centre(value / 100.0),
        ChannelParam::Spread => panner.set_spread(value),
        _ => {}
    }
}

/// Sets the value of `param` from `position` on `panner`.
fn set_position(panner: &mut SurroundPan, param: ChannelParam, position: Position) {
    let value = match param {
        ChannelParam::Azimuth => position.azimuth,
        ChannelParam::Elevation => position.elevation,
        ChannelParam::Divergence => position.divergence,
        ChannelParam::CentreShare => position.centre,
        ChannelParam::Spread => position.spread,
        _ => return,
    };
    set_value(panner, param, value);
}

/// A cue bus: the solo source of every strip, the monitor stages, the bus,
/// the idle source, the external input and the output delay. Every switch
/// of it fades over 5 ms (`spec/dsp/base.md`, "Engine switches").
#[derive(Debug)]
pub(super) struct Cue {
    /// By strip index.
    pub(super) sources: Box<[CueSource]>,
    pub(super) level: GainStage,
    pub(super) monitor: Monitor,
    /// Stereo.
    pub(super) bus: Planar,
    /// Stereo work buffer for one delayed source.
    pub(super) scratch: Planar,
    /// The compensation of the idle source. It runs every block, so its
    /// history is ready when the last solo ends.
    pub(super) idle: CueDelay,
    /// The gain of the idle source, after its delay: down while a solo is
    /// on or `idle_hold` counts, up otherwise. So the idle source and the
    /// solos crossfade, and so does a change of the idle source.
    pub(super) idle_gate: Mute,
    /// Frames that the idle gate stays shut: while the plan before hands
    /// over to a plan with another idle source, and in that plan until the
    /// new source's delay is full.
    pub(super) idle_hold: usize,
    /// The gain of the solos and the idle source: down while key listen
    /// is asked for, up when it is not.
    pub(super) normal: Mute,
    /// The gain of the key listen: up while the listen that runs is asked
    /// for, down when it is not. With `normal`, a listen crossfades in and
    /// out. Both carry over, so a recompile does not restart them.
    pub(super) listen: Mute,
    pub(super) external: External,
    /// The output delay of each side: the operator's offset, 0 to 680 ms,
    /// that crossfades its taps over 5 ms on a change.
    pub(super) delay: [AlignmentDelay; 2],
}

impl Cue {
    /// Takes the ramps, gates, monitor stages, external input and output
    /// delay of `old`, the same cue bus in the plan before, so a recompile
    /// does not restart them. The sources and the idle delay carry by
    /// strip ([`Plan::install`](super::Plan::install)). No allocation.
    pub(super) fn take_over(&mut self, old: &mut Self) {
        mem::swap(&mut self.level, &mut old.level);
        mem::swap(&mut self.monitor, &mut old.monitor);
        mem::swap(&mut self.normal, &mut old.normal);
        mem::swap(&mut self.listen, &mut old.listen);
        mem::swap(&mut self.idle_gate, &mut old.idle_gate);
        mem::swap(&mut self.external, &mut old.external);
        mem::swap(&mut self.delay, &mut old.delay);
    }

    /// Sets one monitor value. A value of the wrong kind, and the values
    /// that act on the control side (solo in place, input priority), are
    /// ignored. No allocation.
    pub(super) fn set(&mut self, rate: SampleRate, param: CueParam, value: ParamValue) {
        let monitor = &mut self.monitor;
        match (param, value) {
            (CueParam::Dim, ParamValue::Switch(on)) => monitor.set_dim(on),
            (CueParam::DimLevel, ParamValue::Number(db)) => monitor.set_dim_db(db),
            (CueParam::Mono, ParamValue::Switch(on)) => monitor.set_mono(on),
            (CueParam::PflTrim, ParamValue::Number(db)) => monitor.set_pfl_trim(db),
            (CueParam::Delay, ParamValue::Number(ms)) => {
                let samples = delay_samples(rate, ms, MAX_BUS_DELAY_MS);
                for delay in &mut self.delay {
                    delay.set_delay_samples(samples);
                }
            }
            (CueParam::ExternalLevel, ParamValue::Number(db)) => self.external.gain.set_gain_db(db),
            (CueParam::ExternalOn, ParamValue::Switch(on)) => self.external.on.set_muted(!on),
            _ => {}
        }
    }
}

/// The external input of a cue bus (a second console's cue, a comms feed,
/// a reference player): two backend inputs through a level (the 10 ms gain
/// ramp) and an on gate (the 5 ms mute ramp), summed into the bus after the
/// key listen stage. Off, it costs one check.
#[derive(Debug)]
pub(super) struct External {
    gain: GainStage,
    on: Mute,
}

impl External {
    /// The stages of `cue`, settled.
    pub(super) fn new(rate: SampleRate, cue: &CueBus) -> Self {
        let mut on = Mute::new(rate);
        on.set_muted(!cue.external_on);
        on.reset();
        Self {
            gain: GainStage::new(rate, cue.external_db),
            on,
        }
    }

    /// Adds the inputs `first` and `first + 1` of `input` to `bus`
    /// (stereo), through `scratch`. No allocation.
    pub(super) fn mix(
        &mut self,
        input: &Planar,
        first: usize,
        scratch: &mut Planar,
        bus: &mut Planar,
    ) {
        if self.on.settled() == Some(0.0) {
            return;
        }
        for (side, to) in scratch.iter_mut().enumerate() {
            to.copy_from_slice(input.channel(first + side));
        }
        let mut on = [0.0; GAIN_CHUNK];
        linked_gain(scratch, |gains| {
            let on = &mut on[..gains.len()];
            self.gain.next_gains(gains);
            self.on.next_gains(on);
            for (gain, on) in gains.iter_mut().zip(on) {
                *gain *= *on;
            }
        });
        for (to, from) in bus.iter_mut().zip(scratch.iter()) {
            sum_into(from, 1.0, to);
        }
    }
}

/// The cue source of one strip: its solo, the 5 ms gate at the input of
/// its compensation delay, and the delay. A solo that starts clears the
/// delay and fades in, so the delay fills with silence and then the ramp.
/// A solo that ends fades out and runs until the delay holds only silence.
/// A change between PFL and AFL fades out, changes the tap, and fades in.
/// It carries over with its strip while its delay keeps its stages.
#[derive(Debug)]
pub(super) struct CueSource {
    /// The solo that the show asks for.
    pub(super) solo: Solo,
    /// The solo whose tap feeds the delay: `solo`, once a change has faded
    /// out.
    playing: Solo,
    gate: Mute,
    /// Frames fed with the gate shut since a solo ended.
    flushed: usize,
    delay: CueDelay,
}

impl CueSource {
    /// A source with `solo`, delayed by `frames`. With `fade`, a solo
    /// starts from zero; without it (an engine start), it plays at once.
    /// Allocates.
    pub(super) fn new(rate: SampleRate, frames: u32, solo: Solo, fade: bool) -> Self {
        Self {
            solo,
            playing: if fade { Solo::Off } else { solo },
            gate: Mute::new(rate),
            flushed: 0,
            delay: CueDelay::new(rate, frames),
        }
    }

    /// Sets the delay. A change crossfades.
    pub(super) fn set(&mut self, frames: u32) {
        self.delay.set(frames);
    }

    /// Moves toward `solo` at the start of a block of `frames`, and gives
    /// the solo whose tap this block feeds, or `None` if the strip plays
    /// nothing.
    pub(super) fn begin(&mut self, frames: usize) -> Option<Solo> {
        match (self.playing, self.solo) {
            (Solo::Off, Solo::Off) => return None,
            (Solo::Off, solo) => {
                // The history is stale: start empty, from zero.
                self.playing = solo;
                self.delay.reset();
                self.gate.set_muted(true);
                self.gate.reset();
                self.gate.set_muted(false);
                self.flushed = 0;
            }
            (playing, solo) if playing == solo => {
                self.gate.set_muted(false);
                self.flushed = 0;
            }
            (_, solo) => {
                self.gate.set_muted(true);
                if self.gate.settled() == Some(0.0) {
                    if solo != Solo::Off {
                        self.playing = solo;
                        self.gate.set_muted(false);
                    } else if self.flushed > self.delay.capacity() {
                        self.playing = Solo::Off;
                        return None;
                    } else {
                        self.flushed += frames;
                    }
                }
            }
        }
        Some(self.playing)
    }

    /// Writes one block of `signal`, the tap of the solo that
    /// [`CueSource::begin`] gave, into `scratch` (stereo): through the PFL
    /// trim for a PFL tap, the gate and the delay.
    pub(super) fn process(&mut self, signal: &Planar, monitor: &Monitor, scratch: &mut Planar) {
        let pfl = self.playing == Solo::Pfl;
        let gate = &mut self.gate;
        self.delay.process(signal, scratch, |input| {
            if pfl {
                monitor.trim_pfl(input);
            }
            if (gate.settled()).is_none_or(|gain| gain.to_bits() != 1.0_f32.to_bits()) {
                linked_gain(input, |gains| gate.next_gains(gains));
            }
        });
    }
}

/// The monitor stages of the cue bus (`spec/dsp/base.md`, "Engine signal
/// widths"): the PFL trim on each PFL source, then mono and dim on the bus
/// around the cue level. Each stage passes samples unchanged while settled
/// at its default. It carries over to the next plan.
#[derive(Debug)]
pub(super) struct Monitor {
    pfl_trim: GainStage,
    /// The PFL trim gain of each frame of the block, while it ramps.
    pfl_gains: Box<[f32]>,
    /// The PFL trim gain of the whole block while settled, `None` while it
    /// ramps.
    pfl_settled: Option<f32>,
    mono: StereoImage,
    dim: GainStage,
    dim_on: bool,
    dim_db: f32,
}

impl Monitor {
    /// The stages of `cue`, settled. Allocates.
    pub(super) fn new(rate: SampleRate, frames: usize, cue: &CueBus) -> Self {
        let mut mono = StereoImage::new(rate);
        mono.set_width(if cue.mono { 0.0 } else { 1.0 });
        mono.reset();
        Self {
            pfl_trim: GainStage::new(rate, cue.pfl_trim_db),
            pfl_gains: vec![1.0; frames].into_boxed_slice(),
            pfl_settled: Some(1.0),
            mono,
            dim: GainStage::new(rate, if cue.dim { cue.dim_db } else { 0.0 }),
            dim_on: cue.dim,
            dim_db: cue.dim_db,
        }
    }

    /// Turns dim on or off. The gain ramps over 10 ms.
    pub(super) fn set_dim(&mut self, on: bool) {
        self.dim_on = on;
        self.dim.set_gain_db(if on { self.dim_db } else { 0.0 });
    }

    /// Sets the dim level; it acts while dim is on.
    pub(super) fn set_dim_db(&mut self, db: f32) {
        self.dim_db = db;
        if self.dim_on {
            self.dim.set_gain_db(db);
        }
    }

    /// Turns mono on or off: the stereo width goes to 0 or 1 over 20 ms.
    pub(super) fn set_mono(&mut self, on: bool) {
        self.mono.set_width(if on { 0.0 } else { 1.0 });
    }

    /// Sets the PFL trim. The gain ramps over 10 ms.
    pub(super) fn set_pfl_trim(&mut self, db: f32) {
        self.pfl_trim.set_gain_db(db);
    }

    /// Advances the PFL trim over one block of `frames`, so the PFL
    /// sources of the block read its gains.
    pub(super) fn start_block(&mut self, frames: usize) {
        self.pfl_settled = self.pfl_trim.settled();
        if self.pfl_settled.is_none() {
            let frames = frames.min(self.pfl_gains.len());
            self.pfl_trim.next_gains(&mut self.pfl_gains[..frames]);
        }
    }

    /// Applies the PFL trim of the block to one PFL source (stereo), in
    /// place, before its cue delay: nothing while it is settled at unity.
    pub(super) fn trim_pfl(&self, source: &mut Planar) {
        for side in source.iter_mut() {
            match self.pfl_settled {
                Some(gain) if gain.to_bits() == 1.0_f32.to_bits() => {}
                Some(gain) => {
                    for sample in side {
                        *sample = flush_subnormal(*sample * gain);
                    }
                }
                None => {
                    for (sample, gain) in side.iter_mut().zip(&self.pfl_gains) {
                        *sample = flush_subnormal(*sample * gain);
                    }
                }
            }
        }
    }

    /// Mono, before the cue level, in place on the stereo `bus`.
    pub(super) fn mono(&mut self, bus: &mut Planar) {
        let mut sides = bus.iter_mut();
        if let (Some(left), Some(right)) = (sides.next(), sides.next()) {
            self.mono.process(left, right);
        }
    }

    /// Dim, after the cue level, in place: nothing while settled at unity.
    pub(super) fn dim(&mut self, bus: &mut Planar) {
        if self
            .dim
            .settled()
            .is_some_and(|gain| gain.to_bits() == 1.0_f32.to_bits())
        {
            return;
        }
        stage_gain(bus, self.dim.settled(), |gains| self.dim.next_gains(gains));
    }
}

/// The stereo compensation delay of one cue source.
#[derive(Debug)]
pub(super) struct CueDelay {
    lines: [Compensation; 2],
    /// The delay asked for last, in frames.
    frames: u32,
    /// True while the lines are as a reset leaves them: no block went in
    /// and the delay did not change since. A reset then has nothing to do,
    /// so a first solo does not clear every stage.
    clean: bool,
}

impl CueDelay {
    /// A delay of `frames`, settled. Allocates.
    pub(super) fn new(rate: SampleRate, frames: u32) -> Self {
        Self {
            lines: [
                Compensation::new(rate, frames),
                Compensation::new(rate, frames),
            ],
            frames,
            clean: true,
        }
    }

    /// Sets the delay. A change crossfades.
    pub(super) fn set(&mut self, frames: u32) {
        if frames != self.frames {
            self.frames = frames;
            self.clean = false;
        }
        self.lines.iter_mut().for_each(|side| side.set(frames));
    }

    /// Clears the delay lines and ends any crossfade.
    pub(super) fn reset(&mut self) {
        if !self.clean {
            self.lines.iter_mut().for_each(Compensation::reset);
            self.clean = true;
        }
    }

    /// The longest delay that the lines hold, in frames.
    fn capacity(&self) -> usize {
        self.lines[0].capacity()
    }

    /// Writes `signal` into `scratch` (stereo), passes it through `shape`,
    /// then delays it. A mono signal feeds both sides; a surround signal
    /// its fold to stereo.
    pub(super) fn process(
        &mut self,
        signal: &Planar,
        scratch: &mut Planar,
        shape: impl FnOnce(&mut Planar),
    ) {
        if signal.channels() > 2 {
            // A surround bus plays its fold to stereo.
            fold_into(signal, scratch);
        } else {
            let mut sides = signal.iter();
            let Some(left) = sides.next() else {
                scratch.fill(0.0);
                return;
            };
            let right = sides.next().unwrap_or(left);
            for (out, side) in scratch.iter_mut().zip([left, right]) {
                out.copy_from_slice(side);
            }
        }
        shape(scratch);
        self.clean = false;
        for (out, delay) in scratch.iter_mut().zip(&mut self.lines) {
            delay.process(out);
        }
    }
}

/// A whole-sample delay of any length: a chain of [`AlignmentDelay`]s,
/// each up to [`COMPENSATION_STAGE_MS`]. A change crossfades.
#[derive(Debug)]
pub(super) struct Compensation {
    stages: Box<[AlignmentDelay]>,
}

impl Compensation {
    /// A delay of `frames`, settled. Allocates.
    pub(super) fn new(rate: SampleRate, frames: u32) -> Self {
        let mut delay = Self {
            stages: (0..Self::stages(rate, frames))
                .map(|_| AlignmentDelay::new(rate, COMPENSATION_STAGE_MS))
                .collect(),
        };
        delay.set(frames);
        delay.reset();
        delay
    }

    /// The stage count for `frames`: at least 1.
    pub(super) fn stages(rate: SampleRate, frames: u32) -> usize {
        let frames = usize::try_from(frames).unwrap_or(usize::MAX);
        frames
            .div_ceil(delay_samples(
                rate,
                COMPENSATION_STAGE_MS,
                COMPENSATION_STAGE_MS,
            ))
            .max(1)
    }

    /// Sets the delay, up to the capacity of the stages.
    pub(super) fn set(&mut self, frames: u32) {
        let mut rest = usize::try_from(frames).unwrap_or(usize::MAX);
        for stage in &mut self.stages {
            let part = rest.min(stage.max_delay_samples());
            stage.set_delay_samples(part);
            rest -= part;
        }
    }

    pub(super) fn process(&mut self, samples: &mut [f32]) {
        for stage in &mut self.stages {
            stage.process(samples);
        }
    }

    /// [`Compensation::process`] from `input` into `output`: the first
    /// stage reads the input, so no copy comes before it.
    pub(super) fn process_from(&mut self, input: &[f32], output: &mut [f32]) {
        let mut stages = self.stages.iter_mut();
        match stages.next() {
            Some(first) => first.process_from(input, output),
            None => output.copy_from_slice(input),
        }
        for stage in stages {
            stage.process(output);
        }
    }

    /// Clears the delay lines and ends any crossfade.
    pub(super) fn reset(&mut self) {
        self.stages.iter_mut().for_each(AlignmentDelay::reset);
    }

    /// The longest delay that the stages hold, in frames.
    fn capacity(&self) -> usize {
        self.stages
            .iter()
            .map(AlignmentDelay::max_delay_samples)
            .sum()
    }

    /// The delay of every next frame while no new delay comes. `None` during
    /// a crossfade, and while one is due.
    fn settled(&self) -> Option<usize> {
        self.stages.iter().map(AlignmentDelay::settled).sum()
    }

    /// True if the delay plays one crossfade, or none, between two taps of
    /// its input ([`Compensation::process_taps`]). A chain of more stages
    /// does so only while it is settled: a stage holds the crossfades of the
    /// stages before it, which a tap of the input does not.
    fn plays_one_fade(&self) -> bool {
        self.stages.len() == 1 || self.settled().is_some()
    }

    /// Fills the stages as if [`Compensation::process`] had taken the
    /// frames before of a signal. `read` is that of
    /// [`AlignmentDelay::preload`]. No stage but the last may be in a
    /// crossfade.
    fn preload(&mut self, mut read: impl FnMut(usize, &mut [f32])) {
        let mut before = 0;
        for stage in &mut self.stages {
            stage.preload(|age, out| read(before + age, out));
            before += stage.tap();
        }
    }

    /// [`AlignmentDelay::process_taps`] for the chain, while it
    /// [plays one fade](Compensation::plays_one_fade).
    fn process_taps(&mut self, output: &mut [f32], mut read: impl FnMut(usize, usize, &mut [f32])) {
        let mut before = 0;
        for stage in &mut self.stages {
            let Some(delay) = stage.settled() else {
                stage.process_taps(output, |tap, at, out| read(before + tap, at, out));
                return;
            };
            before += delay;
        }
        read(before, 0, output);
    }

    /// The longest delay, in frames, of a delay built for `frames`.
    pub(super) fn capacity_for(rate: SampleRate, frames: u32) -> usize {
        Self::stages(rate, frames)
            * delay_samples(rate, COMPENSATION_STAGE_MS, COMPENSATION_STAGE_MS)
    }
}

/// The frames that a new strip waits at zero: its insert latency `fade`
/// plus its input delay, which both start empty.
fn rise(fade: Option<u32>, delay: usize) -> Option<u32> {
    fade.map(|latency| latency.saturating_add(u32::try_from(delay).unwrap_or(u32::MAX)))
}

/// A 5 ms mute ramp settled at unity, or with `fade`, rising from zero.
pub(super) fn rising(rate: SampleRate, fade: bool) -> Mute {
    let mut ramp = Mute::new(rate);
    if fade {
        ramp.set_muted(true);
        ramp.reset();
        ramp.set_muted(false);
    }
    ramp
}

/// A gain stage at `db`. With `fade`, it starts off and ramps to `db`.
fn faded_gain(rate: SampleRate, db: f32, fade: bool) -> GainStage {
    let mut gain = GainStage::new(rate, if fade { f32::NEG_INFINITY } else { db });
    gain.set_gain_db(db);
    gain
}

/// The polarity for an invert switch.
pub(super) const fn polarity(invert: bool) -> Polarity {
    if invert {
        Polarity::Inverted
    } else {
        Polarity::Normal
    }
}

/// The frames of one pass over the moving part of a block: the gains of
/// these frames fit a buffer on the stack.
pub(super) const GAIN_CHUNK: usize = 64;

/// [`linked_gain`] for a stage that may be `settled` at a gain: then the
/// same `F(x * gain)` on each sample, a channel at a time, so that the loop
/// vectorizes. A settled stage gives its settled gain on every frame and
/// does not move, so the result is bit-identical.
pub(super) fn stage_gain(signal: &mut Planar, settled: Option<f32>, fill: impl FnMut(&mut [f32])) {
    let Some(gain) = settled else {
        linked_gain(signal, fill);
        return;
    };
    for side in signal.iter_mut() {
        for sample in side {
            *sample = flush_subnormal(*sample * gain);
        }
    }
}

/// Applies one gain per frame to every side of `signal` in place: a
/// stereo-linked trim, mute, fader or cue level. `fill` writes the gains of
/// the next frames, as many as its slice holds; it gets the frames of the
/// block in order, a chunk at a time.
pub(super) fn linked_gain(signal: &mut Planar, fill: impl FnMut(&mut [f32])) {
    gain_chunks(signal.frames(), fill, |frames, gains| {
        for side in signal.iter_mut() {
            for (sample, gain) in side[frames.clone()].iter_mut().zip(gains) {
                *sample = flush_subnormal(*sample * gain);
            }
        }
    });
}

/// Calls `each` with each chunk of the `frames` of a block, in order, and
/// the gains that `fill` writes for the frames of that chunk.
pub(super) fn gain_chunks(
    frames: usize,
    mut fill: impl FnMut(&mut [f32]),
    mut each: impl FnMut(Range<usize>, &[f32]),
) {
    let mut gains = [0.0; GAIN_CHUNK];
    for start in (0..frames).step_by(GAIN_CHUNK) {
        let chunk = start..frames.min(start + GAIN_CHUNK);
        let gains = &mut gains[..chunk.len()];
        fill(gains);
        each(chunk, gains);
    }
}

/// Writes the next gains of `ramp`, which starts to open on the frame
/// after `hold` frames more: a strip or a route that waits at zero until a
/// delay is full.
pub(super) fn held_gains(ramp: &mut Mute, hold: &mut u32, gains: &mut [f32]) {
    let waits = (*hold).min(u32::try_from(gains.len()).unwrap_or(u32::MAX));
    let (waiting, rest) = gains.split_at_mut(waits as usize);
    ramp.next_gains(waiting);
    *hold -= waits;
    if waits > 0 && *hold == 0 {
        ramp.set_muted(false);
    }
    ramp.next_gains(rest);
}

/// Writes the fold to stereo of the surround `signal` into the first two
/// channels of `out` (`spec/dsp/base.md`, "Fold to stereo"). A signal of a
/// channel count that no format has writes silence.
pub(super) fn fold_into(signal: &Planar, out: &mut Planar) {
    let mut channels: [&[f32]; MAX_BUS_CHANNELS] = [&[]; MAX_BUS_CHANNELS];
    for (slot, channel) in channels.iter_mut().zip(signal.iter()) {
        *slot = channel;
    }
    let mut sides = out.iter_mut();
    let (Some(left), Some(right)) = (sides.next(), sides.next()) else {
        return;
    };
    if let Some(format) = BusFormat::from_channels(signal.channels()) {
        fold(format, &channels[..signal.channels()], left, right);
    } else {
        left.fill(0.0);
        right.fill(0.0);
    }
}

/// Writes `signal` after pan (mono) or balance (stereo) into `panned`
/// (stereo).
pub(super) fn pan_into(pan: &mut Pan, signal: &Planar, panned: &mut Planar) {
    let mut outputs = panned.iter_mut();
    let (Some(out_left), Some(out_right)) = (outputs.next(), outputs.next()) else {
        return;
    };
    let mut sides = signal.iter();
    match (sides.next(), sides.next()) {
        (Some(left), Some(right)) => {
            if let Some([left_gain, right_gain]) = pan.settled(Width::Stereo) {
                for (&sample, out) in left.iter().zip(out_left) {
                    *out = flush_subnormal(sample * left_gain);
                }
                for (&sample, out) in right.iter().zip(out_right) {
                    *out = flush_subnormal(sample * right_gain);
                }
            } else {
                pan_moving(pan, Width::Stereo, [left, right], [out_left, out_right]);
            }
        }
        (Some(mono), None) => {
            if let Some([left_gain, right_gain]) = pan.settled(Width::Mono) {
                for (&sample, out) in mono.iter().zip(out_left) {
                    *out = flush_subnormal(sample * left_gain);
                }
                for (&sample, out) in mono.iter().zip(out_right) {
                    *out = flush_subnormal(sample * right_gain);
                }
            } else {
                pan_moving(pan, Width::Mono, [mono, mono], [out_left, out_right]);
            }
        }
        _ => {}
    }
}

/// Writes each side of `signal` times its pan gain of each frame into
/// `panned`, while `pan` moves. A mono strip gives its one side twice.
fn pan_moving(pan: &mut Pan, width: Width, signal: [&[f32]; 2], panned: [&mut [f32]; 2]) {
    let [left, right] = signal;
    let [out_left, out_right] = panned;
    let (mut left_gains, mut right_gains) = ([0.0; GAIN_CHUNK], [0.0; GAIN_CHUNK]);
    for start in (0..left.len()).step_by(GAIN_CHUNK) {
        let frames = start..left.len().min(start + GAIN_CHUNK);
        let left_gains = &mut left_gains[..frames.len()];
        let right_gains = &mut right_gains[..frames.len()];
        pan.next_gains_block(width, left_gains, right_gains);
        let sides = [
            (left, &mut *out_left, &*left_gains),
            (right, &mut *out_right, &*right_gains),
        ];
        for (side, out, gains) in sides {
            let samples = out[frames.clone()].iter_mut().zip(&side[frames.clone()]);
            for ((out, sample), gain) in samples.zip(gains) {
                *out = flush_subnormal(sample * gain);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::mix::{COPIES, Lane, TapPlace, add_pass};
    use super::*;
    use lambda_model::BusId;

    /// A source with `delay` frames of compensation for either tap.
    fn plan(delay: u32) -> SourcePlan {
        SourcePlan {
            from: 0,
            bus: BusId::generate(),
            to: 1,
            delay,
            pre_delay: delay,
            pre_insert: false,
            before_inserts: false,
        }
    }

    /// The largest step between two adjacent samples.
    fn max_step(samples: &[f32]) -> f32 {
        samples
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0, f32::max)
    }

    /// A send of `tap` from a mono strip into a bus of `to`, with 32 frames
    /// of compensation, into a bus with `follow_pan`.
    fn send(tap: Tap, to: BusFormat, follow_pan: bool) -> Source {
        Source::new(
            SampleRate::Hz48000,
            64,
            &BusSend::new(BusId::generate(), tap),
            &plan(32),
            false,
            BusFormat::Mono,
            None,
            to,
            follow_pan,
        )
    }

    /// The history of a mono strip with a send, with `fill` in every block.
    fn history(fill: impl Fn(&mut Taps)) -> TapHistory {
        TapHistory::new(64, 480, || {
            let mut taps = Taps::new(1, 64, false, true);
            fill(&mut taps);
            taps
        })
    }

    /// One block of `send` into a silent bus of `channels`.
    fn mix(send: &mut Source, taps: &TapHistory, follow_pan: bool, channels: usize) -> Planar {
        let mut scratch = Planar::new(2, 64);
        let mut bus = Planar::new(channels, 64);
        match send.prepare(taps, follow_pan, &mut scratch, channels) {
            Step::Off => {}
            Step::Settled(source) => {
                let lane = Lane::new(TapPlace::default(), source, 64);
                let mut copies = Planar::new(COPIES, 64);
                add_pass([taps], &[lane], &mut copies, &mut bus);
            }
            Step::Moving(moving) => send.add(moving, taps, &mut scratch, &mut bus),
        }
        bus
    }

    /// `blocks` blocks of `send` from `taps` into a bus of `channels`, by
    /// channel.
    fn run(
        send: &mut Source,
        taps: &mut TapHistory,
        follow_pan: bool,
        channels: usize,
        blocks: usize,
    ) -> Vec<Vec<f32>> {
        let mut out = vec![Vec::new(); channels];
        for _ in 0..blocks {
            taps.advance();
            let bus = mix(send, taps, follow_pan, channels);
            for (out, side) in out.iter_mut().zip(bus.iter()) {
                out.extend_from_slice(side);
            }
        }
        out
    }

    /// A source that reads the history of its tap gives the bits of one that
    /// feeds its own delay on every block, over random changes of level,
    /// pan, on/off, tap, strip mute, and of the delay and the pre-fader
    /// point by a new plan, for delays of one and of two stages. Some
    /// samples are below the flush floor.
    #[test]
    fn a_source_reads_the_same_samples_from_the_history() {
        let mut seed = 0x9e37_79b9_u32;
        let mut below = |count: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed % count
        };
        for (channels, format, stages) in [
            (1, BusFormat::Mono, 0),
            (1, BusFormat::Stereo, 0),
            (2, BusFormat::Mono, 1),
            (2, BusFormat::Stereo, 1),
        ] {
            let width = if channels == 1 {
                BusFormat::Mono
            } else {
                BusFormat::Stereo
            };
            let base = stages * 480;
            let mut plan = plan(base + 32);
            let bus_send = BusSend::new(plan.bus, Tap::PreFader);
            let rate = SampleRate::Hz48000;
            let mut sources = [(); 2]
                .map(|()| Source::new(rate, 64, &bus_send, &plan, true, width, None, format, true));
            let mut taps = TapHistory::new(64, 960, || Taps::new(channels, 64, true, true));
            let mut mute = Mute::new(rate);
            let mut panner = Pan::new(rate);
            let mut resting = 0;
            for block in 0..6_000 {
                match below(60) {
                    // Often again before a crossfade ends, and deeper.
                    0 | 7..15 if block % 256 < 64 => {
                        let longest = [20, 480][below(2) as usize];
                        plan.delay = base + 1 + below(longest);
                        plan.pre_delay = plan.delay + below(base + 481 - plan.delay);
                        if below(3) < stages {
                            // The first of two stages moves too.
                            plan.delay = 1 + below(480);
                        }
                        plan.pre_insert ^= below(4) == 0;
                        for source in &mut sources {
                            source.set_plan(&plan);
                        }
                    }
                    2 => {
                        let tap = [Tap::PreFader, Tap::PostFader][below(2) as usize];
                        for source in &mut sources {
                            source.set_tap(tap);
                        }
                    }
                    3 => {
                        let on = below(3) > 0;
                        for source in &mut sources {
                            source.set_on(on);
                        }
                    }
                    4 => {
                        let db = [-6.0, 0.0, 9.0][below(3) as usize];
                        for source in &mut sources {
                            source.send.gain.set_gain_db(db);
                        }
                    }
                    5 => {
                        let to = [-40.0, 0.0, 75.0][below(3) as usize];
                        for source in &mut sources {
                            source.set_pan(to);
                        }
                    }
                    6 => mute.set_muted(below(2) == 0),
                    _ => {}
                }
                let now = taps.advance();
                let scale = [1.0, 1.0, 1.0, 1e-20][below(4) as usize];
                for side in &mut now.pre {
                    for sample in side {
                        *sample = (f32::from(u16::try_from(below(65_536)).unwrap()) / 32_768.0
                            - 1.0)
                            * scale;
                    }
                }
                now.keep_pre_insert();
                for side in &mut now.pre {
                    side.reverse();
                }
                now.note_flushed();
                now.post = now.pre.clone();
                now.mute.record(&mut mute, &mut now.post);
                pan_into(&mut panner, &now.post, &mut now.panned);
                let [reader, own] = &mut sources;
                own.same = 0;
                let outputs = [reader, &mut *own].map(|source| {
                    let bus = mix(source, &taps, true, format.channels());
                    let bits: Vec<u32> = bus.iter().flatten().map(|x| x.to_bits()).collect();
                    bits
                });
                assert!(own.private);
                resting += usize::from(!sources[0].private);
                assert_eq!(outputs[0], outputs[1], "{format:?} block {block}");
            }
            assert!(resting > 1_000, "the source used the history: {resting}");
        }
    }

    /// A tap change dips the send: it falls over 5 ms (240 frames), waits
    /// for its delay to fill with the new tap and rises over 5 ms, with no
    /// step between the two levels. On/off follows the 5 ms mute ramp and
    /// keeps the delay filled while off.
    #[test]
    fn a_tap_change_dips_and_on_off_ramps() {
        let mut send = send(Tap::PreFader, BusFormat::Mono, true);
        let mut taps = history(|taps| {
            taps.pre.fill(1.0);
            taps.post.fill(0.5);
        });
        let settled = run(&mut send, &mut taps, true, 1, 2);
        assert_eq!(settled[0][127].to_bits(), 1.0_f32.to_bits());
        send.set_tap(Tap::PostFader);
        let dip = &run(&mut send, &mut taps, true, 1, 12)[0];
        assert!(max_step(dip) <= 1.0 / 240.0 + 1e-6, "{}", max_step(dip));
        assert!(dip.contains(&0.0), "the send passes through silence");
        assert_eq!(dip[dip.len() - 1].to_bits(), 0.5_f32.to_bits());

        send.set_on(false);
        let fade = &run(&mut send, &mut taps, true, 1, 4)[0];
        assert!(fade[0] > 0.495 && fade[0] < 0.5);
        assert!(fade.windows(2).all(|pair| pair[0] >= pair[1]));
        assert_eq!(fade[239].to_bits(), 0.0_f32.to_bits());
        // Inputs remain in the delay while off. Turning on must not add 32 frames of silence.
        send.set_on(true);
        let rise = &run(&mut send, &mut taps, true, 1, 1)[0];
        assert!(rise[0] > 0.0 && rise[0] < 0.01);
        assert!(rise.windows(2).all(|pair| pair[0] < pair[1]));
    }

    /// On a 5.1 bus a limiter runs one kernel per channel group. Heavy
    /// limiting on the centre alone gives the instance's gain reduction,
    /// though the first group (L/R) is silent.
    #[test]
    fn surround_gain_reduction_reads_every_group() {
        let mut limiter = FxInstance::new(
            lambda_model::FxId::generate(),
            lambda_dsp::FxKind::Limiter,
            Width::Stereo,
        );
        limiter.params.0.insert(ParamId(1), 12.0);
        let mut insert = Insert::new(
            SampleRate::Hz48000,
            64,
            &limiter,
            BusFormat::Surround51,
            false,
        );
        let mut signal = Planar::new(6, 64);
        for _ in 0..8 {
            signal.fill(0.0);
            signal.channel_mut(2).fill(0.9);
            insert.process(&mut signal, None, None);
        }
        let first = insert.fx.as_deref().map(Fx::gain_reduction_db);
        assert_eq!(first, Some(0.0), "L and R are silent");
        let reduction = insert.metered().last().map(Fx::gain_reduction_db);
        assert!(reduction.is_some_and(|db| db > 6.0), "{reduction:?}");
    }

    /// A follow pan change on a stereo bus dips the post-fader send of a
    /// mono strip from the panned tap (hard left) to the tap before pan
    /// with the send's centre pan, with no step on either side.
    #[test]
    fn a_follow_pan_change_dips_the_send() {
        let mut send = send(Tap::PostFader, BusFormat::Stereo, true);
        let mut taps = history(|taps| {
            taps.post.fill(1.0);
            taps.panned.channel_mut(0).fill(1.0);
        });
        let settled = run(&mut send, &mut taps, true, 2, 2);
        assert_eq!(settled[0][127].to_bits(), 1.0_f32.to_bits());
        assert_eq!(settled[1][127].to_bits(), 0.0_f32.to_bits());
        let dip = run(&mut send, &mut taps, false, 2, 12);
        let centre = lambda_dsp::base::pan_gains(0.0)[0];
        for side in &dip {
            assert!(max_step(side) <= 1.0 / 240.0 + 1e-6, "{}", max_step(side));
            assert_eq!(side[side.len() - 1].to_bits(), centre.to_bits());
        }
    }
}
