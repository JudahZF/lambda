//! The DSP state of a plan and the block steps that tasks share. Every
//! constructor allocates (control thread); every other function is
//! real-time safe.

use std::sync::atomic::AtomicU32;
use std::sync::atomic::Ordering::Relaxed;

use atomic_refcell::AtomicRefCell;
use std::ops::Range;

use lambda_dsp::base::{
    AlignmentDelay, COMPENSATION_STAGE_MS, GainStage, MAX_ALIGNMENT_MS, MAX_BUS_DELAY_MS, Mute,
    Pan, Polarity, Send, StereoImage, delay_samples, sum_into,
};
use lambda_dsp::surround::{SurroundPan, fold};
use lambda_dsp::{
    BusFormat, Fx, KernelConfig, MAX_BUS_CHANNELS, ParamId, SampleRate, Width, flush_subnormal,
};
use lambda_model::{
    Bus, BusSend, Channel, ChannelParam, CueBus, FxInstance, Position, Show, Solo, SourceSide,
    StripRef, Tap,
};

use super::Planar;
use super::layout::SourcePlan;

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
            linked_gain(post, || mute.next_gain());
            return;
        }
        let mut frames = self.frames.iter_mut();
        linked_gain(post, || {
            let gain = mute.next_gain();
            if let Some(frame) = frames.next() {
                *frame = gain;
            }
            gain
        });
    }

    /// Applies the block's gains to one side of a tap: nothing while the
    /// mute is settled at unity.
    fn apply(&self, side: &mut [f32]) {
        match self.settled {
            Some(gain) if gain.to_bits() == 1.0_f32.to_bits() => {}
            Some(gain) => {
                for sample in side {
                    *sample = flush_subnormal(*sample * gain);
                }
            }
            None => {
                for (sample, gain) in side.iter_mut().zip(&self.frames) {
                    *sample = flush_subnormal(*sample * gain);
                }
            }
        }
    }
}

/// The input stage of a strip: trim, polarity, and a delay per side. A
/// channel's delay is its alignment, before the inserts (up to 10 ms); a
/// bus's delay is after the inserts (up to 680 ms). Both are the
/// operator's offset, not compensated.
#[derive(Debug)]
pub(super) struct InputStage {
    pub(super) trim: GainStage,
    pub(super) polarity: [Polarity; 2],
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
            polarity: invert.map(polarity),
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
        linked_gain(signal, || self.trim.next_gain());
        let shared = signal.channels() > 2;
        for (index, channel) in signal.iter_mut().enumerate() {
            let side = if shared { 0 } else { index.min(1) };
            self.polarity[side].process(channel);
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
    /// The active source of a channel. A bus keeps A.
    pub(super) source: SourceSide,
    pub(super) input: InputStage,
    pub(super) mute: Mute,
    pub(super) fader: GainStage,
    pub(super) pan: Pan,
    /// True if the post-fader sources of a stereo bus follow the sending
    /// strip's pan. A channel and a mono bus keep true.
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
    /// `listen` (the key listen of an instance of the strip) follows it
    /// too.
    pub(super) fn apply(&mut self, taps: &mut Taps, mut listen: Option<&mut Planar>) {
        if (self.ramp.settled()).is_some_and(|gain| gain.to_bits() == 1.0_f32.to_bits()) {
            self.pre_insert = false;
            return;
        }
        let Taps {
            pre, pre_insert, ..
        } = taps;
        let mut tap = pre_insert.as_mut().filter(|_| self.pre_insert);
        let Self { ramp, wait, .. } = self;
        let mut frame = 0;
        linked_gain(pre, || {
            let gain = ramp.next_gain();
            if *wait > 0 {
                *wait -= 1;
                if *wait == 0 {
                    ramp.set_muted(false);
                }
            }
            for follower in [tap.as_deref_mut(), listen.as_deref_mut()]
                .into_iter()
                .flatten()
            {
                for side in follower.iter_mut() {
                    side[frame] = flush_subnormal(side[frame] * gain);
                }
            }
            frame += 1;
            gain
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
        if channel.width == Width::Stereo {
            let mut image = StereoImage::new(rate);
            image.set_mode(channel.stereo_mode);
            image.set_width(channel.stereo_width / 100.0);
            image.reset();
            input.image = Some(image);
        }
        let align = delay_samples(rate, channel.align_ms, MAX_ALIGNMENT_MS);
        let mut state = Self::base(rate, input, acting, channel.pan, rise(fade, align));
        state.source = channel.source;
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
            source: SourceSide::A,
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
    pub(super) fx: Option<Fx>,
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
    /// Last applied targets. They carry with the kernel and do not restart equal ramps.
    params: Box<[(ParamId, f32)]>,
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
        Self {
            fx: Some(fx),
            more,
            groups,
            fold: keyed.then(|| Planar::new(2, frames)),
            bypass: instance.bypass,
            wet,
            leaving: false,
            params: instance
                .kind
                .params()
                .iter()
                .map(|desc| (desc.id, instance.params.value(desc)))
                .collect(),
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
        if let Some((_, applied)) = self.params.iter_mut().find(|(id, _)| *id == param)
            && applied.to_bits() != value.to_bits()
        {
            for fx in self.fx.iter_mut().chain(self.more.iter_mut()) {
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
        let Self {
            fx,
            more,
            groups,
            fold: folded,
            dry,
            hold,
            ..
        } = self;
        let Some(fx) = fx else { return };
        for (dry, input) in dry.iter_mut().zip(signal.iter()) {
            dry.copy_from_slice(input);
        }
        for (channel, hold) in dry.iter_mut().zip(hold.iter_mut()) {
            hold.process(channel);
        }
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
                .zip(std::iter::once(&mut *fx).chain(more.iter_mut()))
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
        let mix =
            |wet: f32, dry: f32, share: f32| flush_subnormal(wet * share + dry * (1.0 - share));
        for frame in 0..signal.frames() {
            let share = self.wet.next_gain();
            for (output, dry) in signal.iter_mut().zip(self.dry.iter()) {
                output[frame] = mix(output[frame], dry[frame], share);
            }
            if let Some(sides) = &mut listen {
                for side in sides.iter_mut() {
                    side[frame] = flush_subnormal(side[frame] * share);
                }
            }
        }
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

/// Key listen of a plan: the instance whose filtered key the cue bus plays
/// in place of the solos.
#[derive(Debug)]
pub(super) struct Listen {
    /// The FX index plus one that the control thread asks for; 0 is none.
    requested: AtomicU32,
    /// The FX index plus one that the lead latched for the running block.
    running: AtomicU32,
    /// The filtered key of the block, stereo. The task of the instance's
    /// strip writes it; the cue task reads it in the last layer.
    pub(super) key: AtomicRefCell<Planar>,
}

impl Listen {
    pub(super) fn new(frames: usize) -> Self {
        Self {
            requested: AtomicU32::new(0),
            running: AtomicU32::new(0),
            key: AtomicRefCell::new(Planar::new(2, frames)),
        }
    }

    /// Asks for the instance `fx` (an FX index), or for none. The lead
    /// uses it from the next block. No allocation.
    pub(super) fn request(&self, fx: Option<usize>) {
        let code = fx.and_then(|fx| u32::try_from(fx + 1).ok()).unwrap_or(0);
        self.requested.store(code, Relaxed);
    }

    /// Latches the request for the next block. The lead calls it.
    pub(super) fn latch(&self) {
        self.running.store(self.requested.load(Relaxed), Relaxed);
    }

    /// The FX index that the running block listens to.
    pub(super) fn running(&self) -> Option<usize> {
        let code = self.running.load(Relaxed);
        (code > 0).then(|| usize::try_from(code - 1).unwrap_or(usize::MAX))
    }
}

/// One source of a bus: the send state and the compensation delay. It
/// carries over by (sending strip and its format, bus and its format).
#[derive(Debug)]
pub(super) struct Source {
    pub(super) send: Send,
    tap: Tap,
    /// The send's on/off gate, after the delay.
    mute: Mute,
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
    /// Width of the previous tapped signal, for its right-side history.
    channels: Option<usize>,
    /// One per channel of the tapped signal, at least two.
    delay: Box<[Compensation]>,
    /// The rules of a source into a surround bus, or of a surround source.
    /// `None` between mono and stereo strips.
    wide: Option<Box<Wide>>,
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
    /// its pan and position (follow pan), and `to` the bus format. With
    /// `fade`, the level ramps up from off, and the input of the delay
    /// fades up over 5 ms.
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
            tap: send.tap,
            mute,
            rise: rising(rate, fade),
            leaving: false,
            pre_insert: plan.pre_insert,
            delays: [plan.delay, plan.pre_delay],
            channels: None,
            delay: (0..from.channels().max(2))
                .map(|_| Compensation::new(rate, plan.capacity()))
                .collect(),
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

    /// Sets the tap without clearing the common delay history. If the two
    /// taps have different compensation, the delay crossfades.
    pub(super) fn set_tap(&mut self, tap: Tap) {
        self.tap = tap;
        self.select_delay();
    }

    fn select_delay(&mut self) {
        let frames = self.delays[usize::from(self.tap == Tap::PreFader)];
        for delay in &mut self.delay {
            delay.set(frames);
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

    /// Adds the source to `bus` (the bus width), through `scratch` (at
    /// least two channels, and at least the source's). Off sends add
    /// nothing. A pre-fader tap (after or before the inserts) takes the
    /// strip's mute gain before the compensation delay.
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
    pub(super) fn mix(
        &mut self,
        from: &Taps,
        follow_pan: bool,
        scratch: &mut Planar,
        bus: &mut Planar,
    ) {
        let stereo_bus = bus.channels() == 2;
        let signal = match (self.tap, stereo_bus) {
            (Tap::PreFader, _) => match &from.pre_insert {
                Some(pre_insert) if self.pre_insert => pre_insert,
                _ => &from.pre,
            },
            (Tap::PostFader, true) if follow_pan && from.panned.channels() == 2 => &from.panned,
            (Tap::PostFader, _) => &from.post,
        };
        let channels = signal.channels();
        if self.channels.is_some_and(|previous| previous != channels) {
            self.delay[1].reset();
        }
        self.channels = Some(channels);
        let mono_signal = channels == 1;
        let before_mute = self.tap == Tap::PreFader;
        scratch.fill(0.0);
        for (side, source) in scratch.iter_mut().zip(signal) {
            side.copy_from_slice(source);
            if before_mute {
                from.mute.apply(side);
            }
        }
        if (self.rise.settled()).is_none_or(|gain| gain.to_bits() != 1.0_f32.to_bits()) {
            linked_gain(scratch, || self.rise.next_gain());
        }
        for (side, delay) in scratch.iter_mut().zip(self.delay.iter_mut()).take(channels) {
            delay.process(side);
        }
        // Keep the delay filled while off, and mix the complete fade-out.
        let mut audible = false;
        linked_gain(scratch, || {
            let gain = self.mute.next_gain();
            audible |= gain > 0.0;
            gain
        });
        if !audible {
            return;
        }
        if let Some(wide) = &mut self.wide {
            let follows = self.tap == Tap::PostFader && follow_pan && wide.channel;
            wide.mix(&mut self.send, scratch, channels, follows, bus);
            return;
        }
        let mut sides = scratch.iter_mut();
        let (Some(left), Some(right)) = (sides.next(), sides.next()) else {
            return;
        };
        let mut outputs = bus.iter_mut();
        match (outputs.next(), outputs.next()) {
            (Some(bus_left), Some(bus_right)) if mono_signal => {
                self.send.add_mono(left, bus_left, bus_right);
            }
            (Some(bus_left), Some(bus_right)) => {
                self.send.add_stereo(left, right, bus_left, bus_right);
            }
            (Some(bus), None) if mono_signal => {
                self.send.gain.process(left);
                sum_into(left, 1.0, bus);
            }
            (Some(bus), None) => {
                sum_into(right, 1.0, left);
                self.send.gain.process(left);
                sum_into(left, 0.5, bus);
            }
            (None, _) => {}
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
            if !other.settled(stereo) {
                other.next_gains(stereo);
            }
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
                        let panned = flush_subnormal(sample * gains[side][k]) * gain;
                        out[frame] += balance.get(k).map_or(panned, |b| panned * b);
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

/// The cue bus: the solo state of every strip, the monitor stages, the bus
/// and the compensation of each cue source.
#[derive(Debug)]
pub(super) struct Cue {
    /// By strip index.
    pub(super) solos: Box<[Solo]>,
    pub(super) level: GainStage,
    pub(super) monitor: Monitor,
    /// Stereo.
    pub(super) bus: Planar,
    /// Stereo work buffer for one delayed source.
    pub(super) scratch: Planar,
    /// The solo compensation of each strip, by strip index. It runs only
    /// while the strip is soloed.
    pub(super) delays: Box<[CueDelay]>,
    /// The compensation of the idle source. It runs every block, so its
    /// history is ready when the last solo ends.
    pub(super) idle: CueDelay,
    /// The gain of the solos and the idle source: zero at once while key
    /// listen plays, and a 5 ms ramp up when it ends. It carries over, so
    /// a listen that ends because its instance goes (faded with its strip)
    /// fades back and does not cut.
    pub(super) normal: Mute,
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
            for gain in self.pfl_gains.iter_mut().take(frames) {
                *gain = self.pfl_trim.next_gain();
            }
        }
    }

    /// Applies the PFL trim of the block to one PFL source (stereo), in
    /// place: nothing while it is settled at unity.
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
        linked_gain(bus, || self.dim.next_gain());
    }
}

/// The stereo compensation delay of one cue source.
#[derive(Debug)]
pub(super) struct CueDelay([Compensation; 2]);

impl CueDelay {
    /// A delay of `frames`, settled. Allocates.
    pub(super) fn new(rate: SampleRate, frames: u32) -> Self {
        Self([
            Compensation::new(rate, frames),
            Compensation::new(rate, frames),
        ])
    }

    /// Sets the delay. A change crossfades.
    pub(super) fn set(&mut self, frames: u32) {
        self.0.iter_mut().for_each(|side| side.set(frames));
    }

    /// Clears the delay lines.
    pub(super) fn reset(&mut self) {
        self.0.iter_mut().for_each(Compensation::reset);
    }

    /// Writes `signal` into `scratch` (stereo), delayed. A mono signal
    /// feeds both sides; a surround signal its fold to stereo.
    pub(super) fn process(&mut self, signal: &Planar, scratch: &mut Planar) {
        if signal.channels() > 2 {
            // A surround bus plays its fold to stereo.
            fold_into(signal, scratch);
            for (out, delay) in scratch.iter_mut().zip(&mut self.0) {
                delay.process(out);
            }
            return;
        }
        let mut sides = signal.iter();
        let Some(left) = sides.next() else {
            scratch.fill(0.0);
            return;
        };
        let right = sides.next().unwrap_or(left);
        for ((out, side), delay) in scratch.iter_mut().zip([left, right]).zip(&mut self.0) {
            out.copy_from_slice(side);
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

    /// Clears the delay lines and ends any crossfade.
    pub(super) fn reset(&mut self) {
        self.stages.iter_mut().for_each(AlignmentDelay::reset);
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

/// Applies one gain per frame from `next` to every side of `signal` in
/// place: a stereo-linked trim, mute, fader or cue level.
pub(super) fn linked_gain(signal: &mut Planar, mut next: impl FnMut() -> f32) {
    if signal.channels() > 2 {
        for frame in 0..signal.frames() {
            let gain = next();
            for side in signal.iter_mut() {
                side[frame] = flush_subnormal(side[frame] * gain);
            }
        }
        return;
    }
    let mut sides = signal.iter_mut();
    match (sides.next(), sides.next()) {
        (Some(left), Some(right)) => {
            for (left, right) in left.iter_mut().zip(right) {
                let gain = next();
                *left = flush_subnormal(*left * gain);
                *right = flush_subnormal(*right * gain);
            }
        }
        (Some(mono), None) => {
            for sample in mono {
                *sample = flush_subnormal(*sample * next());
            }
        }
        _ => {}
    }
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
            let frames = left.iter().zip(right).zip(out_left).zip(out_right);
            for (((left, right), out_left), out_right) in frames {
                let [left_gain, right_gain] = pan.next_gains(Width::Stereo);
                *out_left = flush_subnormal(left * left_gain);
                *out_right = flush_subnormal(right * right_gain);
            }
        }
        (Some(mono), None) => {
            for ((sample, out_left), out_right) in mono.iter().zip(out_left).zip(out_right) {
                let [left_gain, right_gain] = pan.next_gains(Width::Mono);
                *out_left = flush_subnormal(sample * left_gain);
                *out_right = flush_subnormal(sample * right_gain);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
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

    /// A tap change retains the common delay; on/off follows the 5 ms mute ramp.
    #[test]
    fn send_switches_keep_delay_history_and_ramp_on_off() {
        let rate = SampleRate::Hz48000;
        let mut send = Source::new(
            rate,
            64,
            &BusSend::new(BusId::generate(), Tap::PreFader),
            &plan(32),
            false,
            BusFormat::Mono,
            None,
            BusFormat::Stereo,
        );
        let mut taps = Taps::new(1, 64, false, true);
        taps.pre.fill(1.0);
        taps.post.fill(1.0);
        let mut scratch = Planar::new(2, 64);
        let mut bus = Planar::new(1, 64);
        send.mix(&taps, true, &mut scratch, &mut bus);
        assert_eq!(bus.channel(0)[0].to_bits(), 0.0_f32.to_bits());
        send.set_tap(Tap::PostFader);
        bus.fill(0.0);
        send.mix(&taps, true, &mut scratch, &mut bus);
        assert!(
            bus.channel(0)
                .iter()
                .all(|sample| sample.to_bits() == 1.0_f32.to_bits())
        );
        send.set_on(false);
        let mut fade = Vec::new();
        for _ in 0..4 {
            bus.fill(0.0);
            send.mix(&taps, true, &mut scratch, &mut bus);
            fade.extend_from_slice(bus.channel(0));
        }
        assert!(fade[0] > 0.99 && fade[0] < 1.0);
        assert!(fade.windows(2).all(|pair| pair[0] >= pair[1]));
        assert_eq!(fade[239].to_bits(), 0.0_f32.to_bits());
        // Inputs remain in the delay while off. Turning on must not add 32 frames of silence.
        send.set_on(true);
        bus.fill(0.0);
        send.mix(&taps, true, &mut scratch, &mut bus);
        assert!(bus.channel(0)[0] > 0.0 && bus.channel(0)[0] < 0.01);
        assert!(bus.channel(0).windows(2).all(|pair| pair[0] < pair[1]));
    }

    /// Mono pre-fader to stereo post-fader clears only the new right-side history.
    #[test]
    fn tap_width_changes_keep_the_left_delay() {
        let rate = SampleRate::Hz48000;
        let mut send = Source::new(
            rate,
            64,
            &BusSend::new(BusId::generate(), Tap::PreFader),
            &plan(32),
            false,
            BusFormat::Mono,
            None,
            BusFormat::Stereo,
        );
        let mut taps = Taps::new(1, 64, false, true);
        taps.pre.fill(1.0);
        taps.panned.fill(1.0);
        let mut scratch = Planar::new(2, 64);
        let mut bus = Planar::new(2, 64);
        send.mix(&taps, true, &mut scratch, &mut bus);
        send.set_tap(Tap::PostFader);
        bus.fill(0.0);
        send.mix(&taps, true, &mut scratch, &mut bus);
        assert_eq!(bus.channel(0)[0].to_bits(), 1.0_f32.to_bits());
        assert_eq!(bus.channel(1)[0].to_bits(), 0.0_f32.to_bits());
        assert_eq!(bus.channel(1)[32].to_bits(), 1.0_f32.to_bits());
    }
}
