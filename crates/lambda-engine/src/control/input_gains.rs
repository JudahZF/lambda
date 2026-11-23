//! Input gains from the host: the gain compensation of each engine input
//! (architecture section 8.10). The host keeps the offsets; the engine
//! carries each record to the lead, in order for each input.
//!
//! The lead has one slot per input for a record of a later block. So that
//! the slot is free when a record of that input arrives, the control side
//! holds the next record of an input while the lead may still hold one of
//! its future records. Records of other inputs pass. Records that wait and
//! are due already fold into one ([`InputGains::push`]); the queue of one
//! input is bounded.

use std::collections::{HashMap, VecDeque};
use std::time::Duration;

use lambda_model::IoChannel;

use super::EngineControl;
use crate::runtime::{GainAt, InputGain, RuntimeCounters};

/// A record for a frame more than this far ahead of the lead applies from
/// the next block: a media time so far ahead is wrong.
const MAX_AHEAD: Duration = Duration::from_secs(2);

/// The records of one input that may wait. A new record past this folds
/// every waiting record of its input into one, from the next block.
const MAX_WAITING: usize = 8;

/// The input gain records that wait for the lead.
#[derive(Debug, Default)]
pub(super) struct InputGains {
    /// The records that wait, in order.
    waiting: VecDeque<InputGain>,
    /// For each input: the frame of the last record of a later block that
    /// went to the lead. The lead may hold it until that frame has run.
    ahead: HashMap<IoChannel, u64>,
    /// Records that folded into a later one, so did not apply at their
    /// own frame.
    folded: u64,
    /// The most frames by which a folded record was late.
    folded_frames: u64,
}

impl InputGains {
    /// Queues `gain`, given that the lead took `taken` frames. A due record
    /// (from the next block, or late) replaces a due record of its input
    /// that still waits, as the later record holds the input's whole
    /// offset. A record past [`MAX_WAITING`] of its input takes the place of
    /// all of them, from the next block.
    fn push(&mut self, mut gain: InputGain, taken: u64) {
        let due = |record: &InputGain| match record.at {
            GainAt::Next => true,
            GainAt::Frame(frame) => frame < taken,
        };
        let input = gain.input;
        let mut count = 0;
        let mut last = None;
        for (index, record) in self.waiting.iter().enumerate() {
            if record.input == input {
                count += 1;
                last = Some(index);
            }
        }
        if count >= MAX_WAITING {
            let before = self.waiting.len();
            self.waiting.retain(|record| record.input != input);
            self.folded += (before - self.waiting.len()) as u64;
            gain.at = GainAt::Next;
        } else if let Some(index) = last
            && due(&self.waiting[index])
            && due(&gain)
        {
            if let GainAt::Frame(frame) = self.waiting[index].at {
                self.folded_frames = self.folded_frames.max(taken - frame);
            }
            self.folded += 1;
            self.waiting.remove(index);
        }
        self.waiting.push_back(gain);
    }
}

impl EngineControl {
    /// Queues an input gain record for the lead and sends the queued
    /// records that may go now; the rest go at a later tick. A record for
    /// a frame more than [`MAX_AHEAD`] after the frames that the lead took
    /// applies from the next block.
    ///
    /// # Errors
    ///
    /// The gain is not finite or is outside ±72 dB
    /// ([`InputGain::is_sane`]): the record comes back and nothing changes.
    pub fn set_input_gain(&mut self, mut gain: InputGain) -> Result<(), InputGain> {
        if !gain.is_sane() {
            return Err(gain);
        }
        let taken = self.link.counters().blocks * self.plan_config.block.frames() as u64;
        if let GainAt::Frame(frame) = gain.at {
            let ahead = MAX_AHEAD.as_secs() * u64::from(self.plan_config.rate.hz());
            if frame > taken + ahead {
                gain.at = GainAt::Next;
            }
        }
        self.gains.push(gain, taken);
        self.send_input_gains();
        Ok(())
    }

    /// The runtime counters: blocks, the late input gain records (with
    /// those that folded into a later record), the I/O faults.
    pub fn runtime_counters(&self) -> RuntimeCounters {
        let mut counters = self.link.counters();
        counters.late_gains += self.gains.folded;
        counters.late_frames = counters.late_frames.max(self.gains.folded_frames);
        counters
    }

    /// Sends each waiting record that may go: in order for each input, and
    /// only while the lead holds no record of a later block for its input.
    pub(super) fn send_input_gains(&mut self) {
        let taken = self.link.counters().blocks * self.plan_config.block.frames() as u64;
        let gains = &mut self.gains;
        gains.ahead.retain(|_, frame| *frame >= taken);
        // The inputs that keep a record waiting at this pass: a later record
        // of the same input must wait behind it.
        let mut held: Vec<IoChannel> = Vec::new();
        let mut index = 0;
        while index < gains.waiting.len() {
            let record = gains.waiting[index];
            if held.contains(&record.input) || gains.ahead.contains_key(&record.input) {
                if !held.contains(&record.input) {
                    held.push(record.input);
                }
                index += 1;
                continue;
            }
            if self.link.send_input_gain(record).is_err() {
                return;
            }
            gains.waiting.remove(index);
            if let GainAt::Frame(frame) = record.at
                && frame >= taken
            {
                gains.ahead.insert(record.input, frame);
            }
        }
    }
}
