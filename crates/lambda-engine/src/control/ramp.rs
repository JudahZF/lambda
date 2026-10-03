//! Control-thread ramps. The show holds targets; the DSP receives intermediate values.

use std::time::{Duration, Instant};

use lambda_model::ParamRef;

use super::RAMP_STEP;

/// One continuous value moving to a target.
#[derive(Debug)]
struct Active {
    target: ParamRef,
    from: f32,
    to: f32,
    start: Instant,
    length: Duration,
    sent: Instant,
}

impl Active {
    #[allow(
        clippy::float_cmp,
        clippy::cast_possible_truncation,
        reason = "Endpoints are exact f32 targets; interpolation uses f64 before conversion."
    )]
    fn value(&self, now: Instant) -> f32 {
        let elapsed = now.saturating_duration_since(self.start);
        if elapsed >= self.length {
            return self.to;
        }
        if elapsed.is_zero() || self.from == self.to {
            return self.from;
        }
        let fraction = elapsed.as_secs_f64() / self.length.as_secs_f64();
        if self.from == f32::NEG_INFINITY || self.to == f32::NEG_INFINITY {
            let gain = |db: f32| 10.0_f64.powf(f64::from(db) / 20.0);
            let linear = gain(self.from) * (1.0 - fraction) + gain(self.to) * fraction;
            (20.0 * linear.log10()) as f32
        } else {
            (f64::from(self.from) * (1.0 - fraction) + f64::from(self.to) * fraction) as f32
        }
    }
}

/// At most one ramp per parameter.
#[derive(Debug, Default)]
pub(super) struct Ramps {
    active: Vec<Active>,
}

impl Ramps {
    /// Replaces the target's ramp. Levels that touch `-inf` ramp in linear gain.
    pub(super) fn start(
        &mut self,
        target: ParamRef,
        from: f32,
        to: f32,
        length: Duration,
        now: Instant,
    ) {
        self.cancel(&target);
        self.active.push(Active {
            target,
            from,
            to,
            start: now,
            length,
            sent: now,
        });
    }

    /// Cancels a target when a later writer takes it over.
    pub(super) fn cancel(&mut self, target: &ParamRef) {
        self.active.retain(|ramp| &ramp.target != target);
    }

    /// The current value of a running ramp, including its exact endpoint.
    pub(super) fn value(&self, target: &ParamRef, now: Instant) -> Option<f32> {
        self.active
            .iter()
            .find(|ramp| &ramp.target == target)
            .map(|ramp| ramp.value(now))
    }

    /// Current values for a replacement plan or a later recall.
    pub(super) fn values(&self, now: Instant) -> impl Iterator<Item = (ParamRef, f32)> + '_ {
        self.active
            .iter()
            .map(move |ramp| (ramp.target, ramp.value(now)))
    }

    /// Sends at most one target per ramp per 10 ms. Sends each endpoint once.
    pub(super) fn step(&mut self, now: Instant, mut send: impl FnMut(ParamRef, f32)) {
        self.active.retain_mut(|ramp| {
            let finished = now.saturating_duration_since(ramp.start) >= ramp.length;
            if finished || now.saturating_duration_since(ramp.sent) >= RAMP_STEP {
                send(ramp.target, ramp.value(now));
                ramp.sent = now;
            }
            !finished
        });
    }
}

#[cfg(test)]
#[allow(
    clippy::float_cmp,
    reason = "Ramp endpoints and named binary fractions must be exact."
)]
mod tests {
    use super::*;

    #[test]
    fn ramps_have_a_cadence_exact_endpoints_and_last_writer_wins() {
        let now = Instant::now();
        let mut ramps = Ramps::default();
        let mut sent = vec![];
        ramps.start(ParamRef::CueLevel, -20.0, 0.0, Duration::from_secs(1), now);
        ramps.step(now + Duration::from_millis(5), |t, v| sent.push((t, v)));
        assert!(sent.is_empty());
        ramps.step(now + Duration::from_millis(500), |t, v| sent.push((t, v)));
        assert_eq!(sent[0].1, -10.0);
        ramps.start(
            ParamRef::CueLevel,
            -10.0,
            -30.0,
            Duration::from_secs(1),
            now + Duration::from_millis(500),
        );
        ramps.step(now + Duration::from_millis(1500), |t, v| sent.push((t, v)));
        assert_eq!(sent[1].1, -30.0);
        ramps.step(now + Duration::from_secs(2), |t, v| sent.push((t, v)));
        assert_eq!(sent.len(), 2);
    }

    #[test]
    fn silence_endpoints_ramp_in_linear_gain_without_nan() {
        let now = Instant::now();
        let mut ramps = Ramps::default();
        for (from, to) in [
            (f32::NEG_INFINITY, 0.0),
            (0.0, f32::NEG_INFINITY),
            (f32::NEG_INFINITY, f32::NEG_INFINITY),
        ] {
            ramps.start(ParamRef::CueLevel, from, to, Duration::from_secs(1), now);
            let middle = ramps
                .value(&ParamRef::CueLevel, now + Duration::from_millis(500))
                .unwrap();
            if from == to {
                assert_eq!(middle, f32::NEG_INFINITY);
            } else {
                assert!((middle + 6.0206).abs() < 0.0001);
            }
            assert_eq!(
                ramps.value(&ParamRef::CueLevel, now + Duration::from_secs(1)),
                Some(to)
            );
        }
    }
}
