//! Tap tempo: a tempo from the time between presses, and the sets that put
//! the Delays of a show on it.
//!
//! No engine times taps. A surface (the UI soft key bar, a Mackie soft
//! key, a Delay editor) keeps one [`TapEstimator`], gives it the time of
//! each press, and sends the sets of [`Show::tempo_sets`] or [`tempo_set`]
//! as one request.

use std::ops::RangeInclusive;

use lambda_catalogue::{FxKind, ParamId};

use crate::id::FxId;
use crate::param::{ParamRef, ParamSet, ParamValue};
use crate::show::Show;

/// The Delay's `tempo_bpm` parameter (`spec/dsp/delay.md`).
pub const DELAY_TEMPO: ParamId = ParamId(6);

/// The tempo range of a tap, in BPM: the range of [`DELAY_TEMPO`].
pub const TEMPO_BPM: RangeInclusive<f32> = 30.0..=300.0;

/// The longest gap between two taps of one count, in seconds. After a
/// longer gap a tap starts a new count.
pub const TAP_TIMEOUT: f64 = 2.5;

/// The shortest gap between two taps, in seconds. A nearer tap is a
/// bounce of the key: it does not count.
pub const TAP_DEBOUNCE: f64 = 0.15;

/// The most gaps that the tempo averages.
const TAP_GAPS: usize = 4;

/// A tempo from taps. It keeps the time of the last tap and at most the
/// last four gaps of the count. No allocation.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TapEstimator {
    last: Option<f64>,
    gaps: [f64; TAP_GAPS],
    len: u8,
}

impl TapEstimator {
    /// Takes a tap at `at` seconds, on any clock that does not go back.
    /// Returns the tempo once the count has two taps: the mean of the last
    /// four gaps at most, in BPM to 0.1, clamped to [`TEMPO_BPM`]. A
    /// bounce gives `None` and changes nothing. A tap after
    /// [`TAP_TIMEOUT`], or earlier than the last tap, starts a new count.
    pub fn tap(&mut self, at: f64) -> Option<f32> {
        let gap = self.last.map(|last| at - last);
        match gap {
            Some(gap) if (0.0..TAP_DEBOUNCE).contains(&gap) => return None,
            Some(gap) if (TAP_DEBOUNCE..=TAP_TIMEOUT).contains(&gap) => {
                if usize::from(self.len) == TAP_GAPS {
                    self.gaps.rotate_left(1);
                    self.len -= 1;
                }
                self.gaps[usize::from(self.len)] = gap;
                self.len += 1;
            }
            _ => self.len = 0,
        }
        self.last = Some(at);
        let gaps = &self.gaps[..usize::from(self.len)];
        if gaps.is_empty() {
            return None;
        }
        let mean = gaps.iter().sum::<f64>() / f64::from(self.len);
        let bpm = (600.0 / mean).round() / 10.0;
        #[allow(clippy::cast_possible_truncation, reason = "a tempo in BPM")]
        let bpm = bpm as f32;
        Some(bpm.clamp(*TEMPO_BPM.start(), *TEMPO_BPM.end()))
    }

    /// True while a count goes on at `now`: the last tap is at most
    /// [`TAP_TIMEOUT`] before it.
    pub fn counting(&self, now: f64) -> bool {
        self.last
            .is_some_and(|last| (0.0..=TAP_TIMEOUT).contains(&(now - last)))
    }
}

/// The set that puts the Delay `fx` on `bpm`, clamped to [`TEMPO_BPM`].
/// A Delay editor's Tap button sends it.
pub fn tempo_set(fx: FxId, bpm: f32) -> ParamSet {
    ParamSet {
        target: ParamRef::Fx(fx, DELAY_TEMPO),
        value: ParamValue::Number(bpm.clamp(*TEMPO_BPM.start(), *TEMPO_BPM.end())),
        ramp: None,
    }
}

impl Show {
    /// The sets that put every Delay of the show on `bpm`, for one
    /// request: the Tap tempo soft key sends them. Empty when the show
    /// has no Delay.
    pub fn tempo_sets(&self, bpm: f32) -> Vec<ParamSet> {
        (self.fx.iter())
            .filter(|fx| fx.kind == FxKind::Delay)
            .map(|fx| tempo_set(fx.id, bpm))
            .collect()
    }

    /// The tempo of the first Delay of the show, in BPM, or `None` when the
    /// show has no Delay. A Tap tempo key shows it.
    pub fn delay_tempo(&self) -> Option<f32> {
        let fx = self.fx.iter().find(|fx| fx.kind == FxKind::Delay)?;
        match self.param(&ParamRef::Fx(fx.id, DELAY_TEMPO)).ok()?.0 {
            ParamValue::Number(bpm) => Some(bpm),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use lambda_catalogue::{SampleRate, Width};

    use super::*;
    use crate::fx::FxInstance;
    use crate::id::ShowId;
    use crate::show::ClockSource;

    /// Taps at `gap` seconds apart from 10 s, with the last result.
    fn taps(count: u32, gap: f64) -> (TapEstimator, Option<f32>) {
        let mut tap = TapEstimator::default();
        let mut bpm = None;
        for n in 0..count {
            bpm = tap.tap(10.0 + f64::from(n) * gap);
        }
        (tap, bpm)
    }

    /// The catalogue gives the tempo ID and range that the taps use.
    #[test]
    fn the_tempo_parameter_matches_the_delay_catalogue() {
        let desc = (FxKind::Delay.params().iter())
            .find(|desc| desc.id == DELAY_TEMPO)
            .expect("the tempo descriptor");
        assert_eq!(desc.key, "tempo_bpm");
        assert_eq!(desc.min..=desc.max, TEMPO_BPM);
    }

    /// One tap gives no tempo; steady taps 0.5 s apart give 120 BPM from
    /// the second tap on.
    #[test]
    fn steady_taps_give_their_tempo() {
        assert_eq!(taps(1, 0.5).1, None);
        assert_eq!(taps(2, 0.5).1, Some(120.0));
        assert_eq!(taps(8, 0.5).1, Some(120.0));
        // 0.4 s is 150 BPM; the result is to 0.1 BPM.
        assert_eq!(taps(5, 0.4).1, Some(150.0));
        assert_eq!(taps(3, 0.7).1, Some(85.7));
    }

    /// The tempo is the mean of the last four gaps: an old slow gap leaves
    /// the mean once four new gaps follow it.
    #[test]
    fn the_tempo_averages_the_last_four_gaps() {
        let mut tap = TapEstimator::default();
        let times = [0.0, 1.0, 1.5, 2.0, 2.5];
        let tempos: Vec<Option<f32>> = times.iter().map(|at| tap.tap(*at)).collect();
        // Gaps 1.0, 0.5, 0.5, 0.5: a mean of 0.625 s is 96 BPM.
        assert_eq!(
            tempos,
            [None, Some(60.0), Some(80.0), Some(90.0), Some(96.0)]
        );
        assert_eq!(tap.tap(3.0), Some(120.0));
    }

    /// A bounce of the key does not count and does not break the count.
    #[test]
    fn a_bounce_does_not_count() {
        let mut tap = TapEstimator::default();
        assert_eq!(tap.tap(0.0), None);
        assert_eq!(tap.tap(0.5), Some(120.0));
        assert_eq!(tap.tap(0.55), None);
        assert_eq!(tap.tap(1.0), Some(120.0));
    }

    /// A gap over the timeout starts a new count, and so does a clock that
    /// goes back.
    #[test]
    fn a_long_gap_starts_a_new_count() {
        let mut tap = TapEstimator::default();
        tap.tap(0.0);
        assert_eq!(tap.tap(1.0), Some(60.0));
        assert!(tap.counting(1.0 + TAP_TIMEOUT));
        assert!(!tap.counting(1.01 + TAP_TIMEOUT));
        assert_eq!(tap.tap(4.0), None);
        assert_eq!(tap.tap(4.5), Some(120.0));
        assert_eq!(tap.tap(2.0), None);
        assert_eq!(tap.tap(2.25), Some(240.0));
    }

    /// A tempo outside the Delay's range is clamped to it: a count can be
    /// as slow as 24 BPM and faster than 375 BPM.
    #[test]
    fn the_tempo_is_clamped_to_the_delay_range() {
        assert_eq!(taps(3, TAP_TIMEOUT).1, Some(30.0));
        assert_eq!(taps(3, 0.16).1, Some(300.0));
        assert_eq!(
            tempo_set(FxId::generate(), 500.0).value,
            ParamValue::Number(300.0)
        );
    }

    /// The sets name every Delay and nothing else, and the show takes them
    /// as one change.
    #[test]
    fn the_tempo_sets_put_every_delay_on_the_tempo() {
        let mut show = Show::new(
            ShowId::generate(),
            "Tap",
            SampleRate::Hz48000,
            ClockSource::Local(String::new()),
        );
        assert!(show.tempo_sets(100.0).is_empty());
        assert_eq!(show.delay_tempo(), None);
        let delays = [FxId::generate(), FxId::generate()];
        show.fx = vec![
            FxInstance::new(delays[0], FxKind::Delay, Width::Stereo),
            FxInstance::new(FxId::generate(), FxKind::Reverb, Width::Stereo),
            FxInstance::new(delays[1], FxKind::Delay, Width::Mono),
        ];
        assert_eq!(show.delay_tempo(), Some(120.0));
        let sets = show.tempo_sets(96.5);
        let targets: Vec<ParamRef> = sets.iter().map(|set| set.target).collect();
        assert_eq!(targets, delays.map(|fx| ParamRef::Fx(fx, DELAY_TEMPO)));
        show.apply_sets(&sets).expect("the tempo sets apply");
        for fx in delays {
            let value = show
                .param(&ParamRef::Fx(fx, DELAY_TEMPO))
                .map(|(value, _)| value);
            assert_eq!(value, Ok(ParamValue::Number(96.5)));
        }
        assert_eq!(show.delay_tempo(), Some(96.5));
    }
}
