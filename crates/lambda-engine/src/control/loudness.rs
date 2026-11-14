//! The control side of the metered taps (architecture section 5.2,
//! "Metered taps"): the meters of each slot, fed from its ring.
//!
//! The state lives here, not in a plan or a client: it survives a plan
//! swap and a client that subscribes again, and it runs with no client.
//! Slots are keyed by tap. A tap keeps its slot while the show meters it.

use lambda_dsp::correlation::Correlation;
use lambda_dsp::loudness::Loudness;
use lambda_dsp::true_peak::TruePeak;
use lambda_dsp::{SampleRate, Width, gain_to_db};
use lambda_model::{LoudnessTap, Show};
use lambda_protocol::{GONIOMETER_PAIRS, Goniometer, LoudnessAction, LoudnessMeter};

use crate::plan::{METER_TAPS, MeterRx};

/// Frames that one drain step deinterleaves at a time.
const CHUNK: usize = 4_096;

/// The meters of one metered tap.
struct Slot {
    tap: LoudnessTap,
    stereo: bool,
    loudness: Loudness,
    peaks: [TruePeak; 2],
    correlation: Correlation,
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
    fn new(tap: LoudnessTap, stereo: bool, rate: SampleRate, dropped_from: u64) -> Self {
        let frames_per_meter_frame = rate.hz() as usize * 33 / 1_000;
        Self {
            tap,
            stereo,
            loudness: Loudness::new(rate, if stereo { 2 } else { 1 }),
            peaks: [TruePeak::new(rate), TruePeak::new(rate)],
            correlation: Correlation::new(rate),
            dropped_from,
            dropped: 0,
            pairs: vec![0; 2 * GONIOMETER_PAIRS],
            next: 0,
            thin: (frames_per_meter_frame / GONIOMETER_PAIRS).max(1),
            skipped: 0,
        }
    }

    fn process(&mut self, left: &[f32], right: &[f32]) {
        let right = if self.stereo { right } else { left };
        self.loudness.process(left, right);
        self.peaks[0].process(left.iter().copied());
        if self.stereo {
            self.peaks[1].process(right.iter().copied());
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
            running: self.loudness.running(),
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
    left: Vec<f32>,
    right: Vec<f32>,
}

impl Metered {
    pub(super) fn new(rate: SampleRate) -> Self {
        Self {
            rate,
            slots: Default::default(),
            left: vec![0.0; CHUNK],
            right: vec![0.0; CHUNK],
        }
    }

    /// The tap of each slot.
    pub(super) fn tap(&self, slot: usize) -> Option<LoudnessTap> {
        self.slots.get(slot)?.as_ref().map(|slot| slot.tap)
    }

    /// Matches the slots to the metered taps of `show`: a tap that the show
    /// keeps keeps its slot and its values; a new tap takes a free slot
    /// with new meters, after its ring is emptied. Returns true if a slot
    /// changed its tap, so the plans need new requests.
    pub(super) fn sync(&mut self, show: &Show, rings: &mut MeterRx) -> bool {
        let taps = &show.loudness.taps;
        let mut changed = false;
        for slot in &mut self.slots {
            if slot.as_ref().is_some_and(|slot| !taps.contains(&slot.tap)) {
                *slot = None;
                changed = true;
            }
        }
        for &tap in taps {
            let stereo = show
                .strip(tap.strip)
                .is_ok_and(|strip| strip.width() == Width::Stereo);
            if let Some(slot) = self.slots.iter_mut().flatten().find(|slot| slot.tap == tap) {
                if slot.stereo != stereo {
                    slot.stereo = stereo;
                    slot.loudness.set_channels(if stereo { 2 } else { 1 });
                    slot.correlation = Correlation::new(self.rate);
                }
                continue;
            }
            let Some(index) = self.slots.iter().position(Option::is_none) else {
                continue;
            };
            if let Some(ring) = rings.ring(index) {
                let _ = ring
                    .read_chunk(ring.slots())
                    .map(rtrb::chunks::ReadChunk::commit_all);
            }
            self.slots[index] = Some(Slot::new(tap, stereo, self.rate, rings.dropped(index)));
            changed = true;
        }
        changed
    }

    /// Feeds each slot the frames in its ring. A ring of a free slot is
    /// emptied. Control thread, every tick.
    pub(super) fn drain(&mut self, rings: &mut MeterRx) {
        for (index, slot) in self.slots.iter_mut().enumerate() {
            let dropped = rings.dropped(index);
            let Some(ring) = rings.ring(index) else {
                continue;
            };
            let Some(slot) = slot else {
                let _ = ring
                    .read_chunk(ring.slots())
                    .map(rtrb::chunks::ReadChunk::commit_all);
                continue;
            };
            slot.dropped = dropped.saturating_sub(slot.dropped_from);
            loop {
                let available = (ring.slots() / 2).min(CHUNK);
                if available == 0 {
                    break;
                }
                let Ok(chunk) = ring.read_chunk(2 * available) else {
                    break;
                };
                let (first, second) = chunk.as_slices();
                let frames = first.chunks_exact(2).chain(second.chunks_exact(2));
                for ((pair, l), r) in frames.zip(&mut self.left).zip(&mut self.right) {
                    *l = pair[0];
                    *r = pair[1];
                }
                chunk.commit_all();
                slot.process(&self.left[..available], &self.right[..available]);
            }
        }
    }

    /// Starts, stops or resets the meters of `tap`. False if no slot
    /// meters it.
    pub(super) fn act(&mut self, tap: LoudnessTap, action: LoudnessAction) -> bool {
        let Some(slot) = self.slots.iter_mut().flatten().find(|slot| slot.tap == tap) else {
            return false;
        };
        match action {
            LoudnessAction::Start => slot.loudness.set_running(true),
            LoudnessAction::Stop => slot.loudness.set_running(false),
            LoudnessAction::Reset => {
                slot.loudness.reset();
                slot.peaks.iter_mut().for_each(TruePeak::reset_max);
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
