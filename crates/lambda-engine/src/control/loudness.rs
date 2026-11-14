//! The control side of the metered taps (architecture section 5.2,
//! "Metered taps"): the meters of each slot, fed from its ring.
//!
//! The state lives here, not in a plan or a client: it survives a plan
//! swap and a client that subscribes again, and it runs with no client.
//! Slots are keyed by tap. A tap keeps its slot while the show meters it.
//!
//! Each block in a ring carries the mark of the request that the lead
//! latched for it ([`METER_HEADER`]): the slot's generation and its running
//! bit. A new tap in a slot and a reset start a new generation, so the slot
//! knows the blocks that belong to an earlier tap (dropped) and those from
//! before a reset (measured as before it). A block also carries the width
//! that the task copied, and is measured at that width.

use lambda_dsp::correlation::Correlation;
use lambda_dsp::loudness::Loudness;
use lambda_dsp::true_peak::TruePeak;
use lambda_dsp::{MAX_BLOCK_FRAMES, SampleRate, Width, gain_to_db};
use lambda_model::{LoudnessTap, Show};
use lambda_protocol::{GONIOMETER_PAIRS, Goniometer, LoudnessAction, LoudnessMeter};
use rtrb::Consumer;

use crate::plan::{METER_HEADER, METER_TAPS, MeterRx};

/// The most frames that one slot measures in one tick, plus at most one
/// DSP block: 8.5 times the audio of a 5 ms tick at 96 kHz, so a slot
/// catches up a full ring in about 25 ticks.
pub(super) const TICK_FRAMES: usize = 4_096;

/// The meters of one metered tap.
struct Slot {
    tap: LoudnessTap,
    /// The width of the frames that the slot measures now.
    stereo: bool,
    loudness: Loudness,
    peaks: [TruePeak; 2],
    correlation: Correlation,
    /// The generation of the slot's tap: a block with an older one belongs
    /// to an earlier tap.
    first: u32,
    /// The generation of the last reset (or of the tap): a block with an
    /// older one is from before the reset.
    generation: u32,
    /// The running state that the slot asks for. A block carries the state
    /// that the lead latched with it.
    running: bool,
    /// The ring's drop count when the slot started.
    dropped_from: u64,
    dropped: u64,
    /// The goniometer ring: (left, right) bytes; `next` is the oldest pair.
    pairs: Vec<u8>,
    next: usize,
    /// The goniometer keeps every `thin`-th frame; `skipped` counts up to it.
    thin: usize,
    skipped: usize,
}

impl Slot {
    fn new(
        tap: LoudnessTap,
        stereo: bool,
        rate: SampleRate,
        generation: u32,
        dropped_from: u64,
    ) -> Self {
        let frames_per_meter_frame = rate.hz() as usize * 33 / 1_000;
        Self {
            tap,
            stereo,
            loudness: Loudness::new(rate, if stereo { 2 } else { 1 }),
            peaks: [TruePeak::new(rate), TruePeak::new(rate)],
            correlation: Correlation::new(rate),
            first: generation,
            generation,
            running: true,
            dropped_from,
            dropped: 0,
            pairs: vec![0; 2 * GONIOMETER_PAIRS],
            next: 0,
            thin: (frames_per_meter_frame / GONIOMETER_PAIRS).max(1),
            skipped: 0,
        }
    }

    /// The mark of the slot's request: its generation and running bit.
    fn mark(&self) -> u32 {
        (self.generation << 1) | u32::from(self.running)
    }

    /// Measures one block from the ring with its `mark` and `width` (0:
    /// silence that no task wrote, at the slot's width). A block of an
    /// earlier tap is dropped. A block from before the last reset reaches
    /// momentary and short-term loudness, the correlation and the
    /// goniometer, and only the history of the true peak.
    fn block(&mut self, mark: u32, width: u32, left: &[f32], right: &[f32], rate: SampleRate) {
        let generation = mark >> 1;
        if generation < self.first {
            return;
        }
        let stereo = match width {
            0 => self.stereo,
            width => width == 2,
        };
        if stereo != self.stereo {
            self.stereo = stereo;
            self.loudness.set_channels(if stereo { 2 } else { 1 });
            self.correlation = Correlation::new(rate);
            self.peaks[1] = TruePeak::new(rate);
        }
        let right = if stereo { right } else { left };
        let current = generation >= self.generation;
        self.loudness.set_running(current && mark & 1 == 1);
        self.loudness.process(left, right);
        let sides = if stereo { 2 } else { 1 };
        for (peak, side) in self.peaks.iter_mut().zip([left, right]).take(sides) {
            if current {
                peak.process(side.iter().copied());
            } else {
                peak.warm(side.iter().copied());
            }
        }
        if stereo {
            self.correlation.process(left, right);
        }
        for (&l, &r) in left.iter().zip(right) {
            self.skipped += 1;
            if self.skipped < self.thin {
                continue;
            }
            self.skipped = 0;
            self.pairs[2 * self.next] = byte(l);
            self.pairs[2 * self.next + 1] = byte(r);
            self.next = (self.next + 1) % GONIOMETER_PAIRS;
        }
    }

    fn meter(&mut self) -> LoudnessMeter {
        let reading = self.loudness.read();
        let sides = if self.stereo { 2 } else { 1 };
        let peaks = &mut self.peaks[..sides];
        LoudnessMeter {
            tap: self.tap,
            momentary: reading.momentary,
            short_term: reading.short_term,
            integrated: reading.integrated,
            range: reading.range,
            true_peak: peaks
                .iter_mut()
                .map(|peak| gain_to_db(peak.read()))
                .collect(),
            true_peak_max: peaks.iter().map(|peak| gain_to_db(peak.max())).collect(),
            correlation: self.stereo.then(|| self.correlation.read()),
            running: self.running,
            dropped: self.dropped,
        }
    }
}

/// `round(127 * clamp(x, -1, 1))` as a two's complement byte.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the value is clamped to -127..=127 and kept as its byte"
)]
fn byte(x: f32) -> u8 {
    (127.0 * x.clamp(-1.0, 1.0)).round() as i8 as u8
}

/// The metered taps: up to [`METER_TAPS`] slots.
pub(super) struct Metered {
    rate: SampleRate,
    slots: [Option<Slot>; METER_TAPS],
    /// The last generation of each slot index, so that a new tap or a
    /// reset never reuses one.
    generations: [u32; METER_TAPS],
    left: Vec<f32>,
    right: Vec<f32>,
}

impl Metered {
    pub(super) fn new(rate: SampleRate) -> Self {
        Self {
            rate,
            slots: Default::default(),
            generations: [0; METER_TAPS],
            left: vec![0.0; MAX_BLOCK_FRAMES],
            right: vec![0.0; MAX_BLOCK_FRAMES],
        }
    }

    /// The tap of each slot.
    pub(super) fn tap(&self, slot: usize) -> Option<LoudnessTap> {
        self.slots.get(slot)?.as_ref().map(|slot| slot.tap)
    }

    /// The mark that the requests of `slot` carry: 0 for a free slot.
    pub(super) fn mark(&self, slot: usize) -> u32 {
        (self.slots.get(slot))
            .and_then(Option::as_ref)
            .map_or(0, Slot::mark)
    }

    /// Matches the slots to the metered taps of `show`: a tap that the show
    /// keeps keeps its slot and its values; a new tap takes a free slot
    /// with new meters and a new generation. Returns true if a slot changed
    /// its tap, so the plans need new requests. A width change needs no
    /// action: each block says the width that it was copied at.
    pub(super) fn sync(&mut self, show: &Show, rings: &MeterRx) -> bool {
        let taps = &show.loudness.taps;
        let mut changed = false;
        for slot in &mut self.slots {
            if slot.as_ref().is_some_and(|slot| !taps.contains(&slot.tap)) {
                *slot = None;
                changed = true;
            }
        }
        for &tap in taps {
            if self.slots.iter().flatten().any(|slot| slot.tap == tap) {
                continue;
            }
            let Some(index) = self.slots.iter().position(Option::is_none) else {
                continue;
            };
            let stereo = show
                .strip(tap.strip)
                .is_ok_and(|strip| strip.width() == Width::Stereo);
            self.generations[index] += 1;
            self.slots[index] = Some(Slot::new(
                tap,
                stereo,
                self.rate,
                self.generations[index],
                rings.dropped(index),
            ));
            changed = true;
        }
        changed
    }

    /// Feeds each slot the blocks in its ring, at most [`TICK_FRAMES`]
    /// frames and one block more per slot; the rest waits for the next
    /// tick. The ring of a free slot is emptied. Control thread, every
    /// tick, after the parameters.
    pub(super) fn drain(&mut self, rings: &mut MeterRx) {
        for index in 0..METER_TAPS {
            let dropped = rings.dropped(index);
            if let Some(ring) = rings.ring(index) {
                self.drain_slot(index, ring, dropped);
            }
        }
    }

    /// Drains the ring of slot `index`; `dropped` is the ring's drop count.
    /// Returns the frames that it measured.
    fn drain_slot(&mut self, index: usize, ring: &mut Consumer<f32>, dropped: u64) -> usize {
        let Some(slot) = &mut self.slots[index] else {
            let _ = ring
                .read_chunk(ring.slots())
                .map(rtrb::chunks::ReadChunk::commit_all);
            return 0;
        };
        slot.dropped = dropped.saturating_sub(slot.dropped_from);
        let mut work = 0;
        while work < TICK_FRAMES {
            // The lead pushes whole blocks, so a header means a block.
            let (mark, width, frames) = {
                let Ok(header) = ring.read_chunk(METER_HEADER) else {
                    break;
                };
                let (first, second) = header.as_slices();
                let mut values = first.iter().chain(second).map(|value| value.to_bits());
                let mark = values.next().unwrap_or(0);
                let width = values.next().unwrap_or(0);
                (
                    mark,
                    width,
                    values.next().map_or(0, |frames| frames as usize),
                )
            };
            let Ok(chunk) = ring.read_chunk(METER_HEADER + 2 * frames) else {
                break;
            };
            if frames > self.left.len() {
                chunk.commit_all();
                continue;
            }
            let (first, second) = chunk.as_slices();
            let mut samples = first.iter().chain(second).skip(METER_HEADER).copied();
            for (l, r) in self.left.iter_mut().zip(&mut self.right).take(frames) {
                *l = samples.next().unwrap_or(0.0);
                *r = samples.next().unwrap_or(0.0);
            }
            chunk.commit_all();
            let (left, right) = (&self.left[..frames], &self.right[..frames]);
            slot.block(mark, width, left, right, self.rate);
            work += frames;
        }
        work
    }

    /// Starts, stops or resets the meters of `tap`, from the first block
    /// that the lead latches after the plans get the new mark; the blocks
    /// before it are measured as before the action. A reset clears the
    /// readings now. False if no slot meters it.
    pub(super) fn act(&mut self, tap: LoudnessTap, action: LoudnessAction) -> bool {
        let generations = &mut self.generations;
        let Some((index, slot)) = (self.slots.iter_mut().enumerate()).find_map(|(index, slot)| {
            slot.as_mut()
                .filter(|slot| slot.tap == tap)
                .map(|slot| (index, slot))
        }) else {
            return false;
        };
        match action {
            LoudnessAction::Start => slot.running = true,
            LoudnessAction::Stop => slot.running = false,
            LoudnessAction::Reset => {
                generations[index] += 1;
                slot.generation = generations[index];
                slot.loudness.reset();
                slot.peaks.iter_mut().for_each(TruePeak::reset);
            }
        }
        true
    }

    /// The meters of every slot, in the order of `taps`, the show's order.
    /// Reads the true peaks since the last call. Allocates.
    pub(super) fn meters(&mut self, taps: &[LoudnessTap]) -> Vec<LoudnessMeter> {
        let slots = &mut self.slots;
        taps.iter()
            .filter_map(|tap| {
                (slots.iter_mut().flatten())
                    .find(|slot| slot.tap == *tap)
                    .map(Slot::meter)
            })
            .collect()
    }

    /// The goniometer of `tap`, oldest pair first, if a slot meters it.
    /// Allocates.
    pub(super) fn goniometer(&self, tap: LoudnessTap) -> Option<Goniometer> {
        let slot = self.slots.iter().flatten().find(|slot| slot.tap == tap)?;
        let (newer, older) = slot.pairs.split_at(2 * slot.next);
        Some(Goniometer {
            tap,
            pairs: [older, newer].concat(),
        })
    }
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "test signals are short"
)]
mod tests {
    use lambda_model::{Bus, BusId, BusPreset, BusProfile, ClockSource, ShowId, StripRef};
    use lambda_protocol::MeterTap;
    use rtrb::{Producer, RingBuffer};

    use super::*;
    use crate::plan::METER_RING;

    const RATE: SampleRate = SampleRate::Hz48000;
    /// The DSP block of the rings in these tests.
    const BLOCK: usize = 128;

    /// A 1 kHz sine of peak `db` dBFS, `seconds` long, from sample `start`.
    fn sine(db: f64, seconds: f64, start: usize) -> Vec<f32> {
        let fs = f64::from(RATE.hz());
        let amplitude = 10.0_f64.powf(db / 20.0);
        (start..start + (seconds * fs) as usize)
            .map(|n| (amplitude * (std::f64::consts::TAU * 1_000.0 * n as f64 / fs).sin()) as f32)
            .collect()
    }

    /// Pushes `left` and `right` as blocks of [`BLOCK`] frames, as the lead
    /// does: a header (`mark`, `width`, frames), then interleaved frames.
    fn push(ring: &mut Producer<f32>, mark: u32, width: u32, left: &[f32], right: &[f32]) {
        for (left, right) in left.chunks(BLOCK).zip(right.chunks(BLOCK)) {
            let mut block = vec![
                f32::from_bits(mark),
                f32::from_bits(width),
                f32::from_bits(left.len() as u32),
            ];
            block.extend(left.iter().zip(right).flat_map(|(&l, &r)| [l, r]));
            ring.push_entire_slice(&block).expect("room in the ring");
        }
    }

    fn tap() -> LoudnessTap {
        LoudnessTap {
            strip: StripRef::Bus(BusId::generate()),
            tap: MeterTap::PostFader,
        }
    }

    /// A meter set with `tap` in slot 0 at a new generation.
    fn assign(metered: &mut Metered, tap: LoudnessTap, stereo: bool) {
        metered.generations[0] += 1;
        metered.slots[0] = Some(Slot::new(tap, stereo, RATE, metered.generations[0], 0));
    }

    fn drain_all(metered: &mut Metered, ring: &mut rtrb::Consumer<f32>) {
        while metered.drain_slot(0, ring, 0) > 0 {}
    }

    fn meter(metered: &mut Metered, tap: LoudnessTap) -> LoudnessMeter {
        metered.meters(&[tap]).remove(0)
    }

    /// A block that the lead latched for the slot's earlier tap and pushed
    /// after the slot changed tap is dropped: tap B does not keep tap A's
    /// 0.9 transient (before the fix B read -0.92 dBTP).
    #[test]
    fn blocks_of_an_earlier_tap_are_dropped() {
        let (mut tx, mut rx) = RingBuffer::new(METER_RING);
        let mut metered = Metered::new(RATE);
        let (a, b) = (tap(), tap());
        assign(&mut metered, a, true);
        let a_mark = metered.mark(0);
        let mut transient = vec![0.0; BLOCK];
        transient[10] = 0.9;
        push(&mut tx, a_mark, 2, &transient, &transient);
        assign(&mut metered, b, true);
        push(&mut tx, metered.mark(0), 2, &[0.0; BLOCK], &[0.0; BLOCK]);
        drain_all(&mut metered, &mut rx);
        let b_meter = meter(&mut metered, b);
        assert_eq!(b_meter.true_peak_max, vec![f32::NEG_INFINITY; 2]);
    }

    /// Frames are measured at the width that they were copied at: one
    /// second of a mono tap queued when the strip turns stereo reads as
    /// mono (before the fix it counted twice, +3.01 LU), and the stereo
    /// frames after it switch the slot to stereo.
    #[test]
    fn queued_frames_keep_the_width_they_were_copied_at() {
        let mut show = Show::new(ShowId::generate(), "Width", RATE, ClockSource::Tunnel);
        let bus = Bus::new(
            BusId::generate(),
            BusPreset::Main,
            Width::Mono,
            BusProfile::In32,
        );
        let tap = LoudnessTap {
            strip: StripRef::Bus(bus.id),
            tap: MeterTap::PostFader,
        };
        show.buses.push(bus);
        show.loudness.taps.push(tap);
        let (_, rings) = crate::plan::meter_rings();
        let mut metered = Metered::new(RATE);
        assert!(metered.sync(&show, &rings));
        let (mut tx, mut rx) = RingBuffer::new(METER_RING);
        let mono = sine(-23.0, 1.0, 0);
        push(&mut tx, metered.mark(0), 1, &mono, &mono);
        show.buses[0].format = lambda_dsp::BusFormat::Stereo;
        assert!(
            !metered.sync(&show, &rings),
            "a width change keeps the slot"
        );
        drain_all(&mut metered, &mut rx);
        let reading = meter(&mut metered, tap);
        assert!(
            (reading.integrated + 26.01).abs() <= 0.1,
            "{}",
            reading.integrated
        );
        assert_eq!(reading.correlation, None);
        push(&mut tx, metered.mark(0), 2, &mono, &mono);
        drain_all(&mut metered, &mut rx);
        let reading = meter(&mut metered, tap);
        assert_eq!(reading.true_peak.len(), 2);
        assert!(reading.correlation.is_some());
    }

    /// Start, Stop and Reset take effect at the first block latched with
    /// the new mark; queued blocks are measured as before the action.
    /// Before the fix a reset after a stall integrated the queued audio,
    /// a stop lost the queued audio that ran, and a start counted the
    /// queued audio from while stopped.
    #[test]
    fn an_action_takes_effect_at_its_point_in_the_frames() {
        let cases = [
            (LoudnessAction::Reset, -10.0, -40.0, -40.0),
            (LoudnessAction::Stop, -23.0, -40.0, -23.0),
            (LoudnessAction::Start, -10.0, -40.0, -40.0),
        ];
        for (action, before_db, after_db, expected) in cases {
            let (mut tx, mut rx) = RingBuffer::new(METER_RING);
            let mut metered = Metered::new(RATE);
            let tap = tap();
            assign(&mut metered, tap, true);
            if action == LoudnessAction::Start {
                metered.act(tap, LoudnessAction::Stop);
            }
            let before = sine(before_db, 0.9, 0);
            push(&mut tx, metered.mark(0), 2, &before, &before);
            assert!(metered.act(tap, action));
            let after = sine(after_db, 0.9, before.len());
            push(&mut tx, metered.mark(0), 2, &after, &after);
            drain_all(&mut metered, &mut rx);
            let reading = meter(&mut metered, tap);
            assert!(
                (reading.integrated - expected).abs() <= 0.1,
                "{action:?}: {}",
                reading.integrated
            );
            if action == LoudnessAction::Reset {
                let max = reading.true_peak_max[0];
                assert!((max - after_db as f32).abs() <= 0.1, "{max}");
            }
        }
    }

    /// A tick measures at most [`TICK_FRAMES`] frames and one block per
    /// slot, so four full rings (after a stall) take bounded time per tick
    /// and drain over later ticks. Prints the time of the worst tick.
    #[test]
    fn a_tick_measures_a_bounded_amount_per_slot() {
        let mut metered = Metered::new(SampleRate::Hz96000);
        let mut rings: Vec<_> = (0..METER_TAPS)
            .map(|_| RingBuffer::new(METER_RING))
            .collect();
        let signal = vec![0.25_f32; BLOCK];
        let blocks = METER_RING / (METER_HEADER + 2 * BLOCK);
        for (index, (tx, _)) in rings.iter_mut().enumerate() {
            metered.generations[index] += 1;
            metered.slots[index] = Some(Slot::new(tap(), true, SampleRate::Hz96000, 1, 0));
            for _ in 0..blocks {
                push(tx, metered.mark(index), 2, &signal, &signal);
            }
        }
        let start = std::time::Instant::now();
        let work: Vec<usize> = (rings.iter_mut().enumerate())
            .map(|(index, (_, rx))| metered.drain_slot(index, rx, 0))
            .collect();
        let elapsed = start.elapsed();
        println!(
            "one tick, 4 full rings of {} frames at 96 kHz: {work:?} frames in {elapsed:?}",
            blocks * BLOCK
        );
        for frames in work {
            assert!(
                (TICK_FRAMES..TICK_FRAMES + BLOCK).contains(&frames),
                "{frames}"
            );
        }
        let ticks = (blocks * BLOCK).div_ceil(TICK_FRAMES);
        for _ in 1..ticks {
            for (index, (_, rx)) in rings.iter_mut().enumerate() {
                metered.drain_slot(index, rx, 0);
            }
        }
        assert!(
            rings.iter().all(|(_, rx)| rx.is_empty()),
            "drained in {ticks} ticks"
        );
    }
}
