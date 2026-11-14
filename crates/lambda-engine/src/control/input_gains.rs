//! Input gains from the host: the gain compensation of each engine input
//! (architecture section 8.10). The host keeps the offsets; the engine
//! only carries each record to the lead, in order.

use std::time::Duration;

use super::EngineControl;
use crate::runtime::{GainAt, InputGain, RuntimeCounters};

/// A record for a frame more than this far ahead of the lead applies from
/// the next block: a media time so far ahead is wrong, and the record would
/// hold every record behind it.
const MAX_AHEAD: Duration = Duration::from_secs(2);

impl EngineControl {
    /// Queues an input gain record for the lead and sends the queued
    /// records that fit in the ring; the rest go at the next tick, in
    /// order. A record for a frame more than [`MAX_AHEAD`] after the
    /// frames that the lead took applies from the next block.
    pub fn set_input_gain(&mut self, mut gain: InputGain) {
        if let GainAt::Frame(frame) = gain.at {
            let taken = self.link.counters().blocks * self.plan_config.block.frames() as u64;
            let ahead = MAX_AHEAD.as_secs() * u64::from(self.plan_config.rate.hz());
            if frame > taken + ahead {
                gain.at = GainAt::Next;
            }
        }
        self.gains.push_back(gain);
        self.send_input_gains();
    }

    /// The runtime counters: blocks, the late input gain records, the
    /// I/O faults.
    pub fn runtime_counters(&self) -> RuntimeCounters {
        self.link.counters()
    }

    pub(super) fn send_input_gains(&mut self) {
        while let Some(gain) = self.gains.pop_front() {
            if let Err(gain) = self.link.send_input_gain(gain) {
                self.gains.push_front(gain);
                break;
            }
        }
    }
}
