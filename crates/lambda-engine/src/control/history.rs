//! The bounded delta history for reconnects.

use std::collections::VecDeque;

use lambda_protocol::{Delta, Revision};

/// The last committed deltas of this run, oldest first.
#[derive(Debug)]
pub(super) struct History {
    capacity: usize,
    deltas: VecDeque<Delta>,
    newest: Revision,
}

impl History {
    /// Makes an empty history at revision zero.
    pub(super) fn new(capacity: usize) -> Self {
        Self {
            capacity,
            deltas: VecDeque::with_capacity(capacity),
            newest: Revision::default(),
        }
    }

    /// Adds a commit and drops the oldest delta when full.
    pub(super) fn push(&mut self, delta: Delta) {
        debug_assert_eq!(delta.revision, self.newest.next());
        self.newest = delta.revision;
        if self.capacity != 0 {
            if self.deltas.len() == self.capacity {
                self.deltas.pop_front();
            }
            self.deltas.push_back(delta);
        }
    }

    /// Returns exactly the missing deltas, or `None` for a gap or future revision.
    pub(super) fn since(&self, revision: Revision) -> Option<Vec<Delta>> {
        if revision > self.newest {
            return None;
        }
        if revision == self.newest {
            return Some(Vec::new());
        }
        let first = self.deltas.front()?;
        if revision.next() < first.revision {
            return None;
        }
        Some(
            self.deltas
                .iter()
                .filter(|delta| delta.revision > revision)
                .cloned()
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use lambda_model::Change;

    use super::*;

    #[test]
    fn history_bounds_replay_and_handles_zero_capacity() {
        for capacity in [0, 2] {
            let mut history = History::new(capacity);
            assert_eq!(history.since(Revision(0)), Some(vec![]));
            for revision in 1..=3 {
                history.push(Delta {
                    revision: Revision(revision),
                    change: Change::Sets(vec![]),
                    recall: None,
                });
            }
            assert!(history.since(Revision(0)).is_none());
            assert!(history.since(Revision(4)).is_none());
            assert_eq!(history.since(Revision(3)), Some(vec![]));
            if capacity == 2 {
                let replay = history.since(Revision(1)).unwrap();
                assert_eq!(
                    replay.iter().map(|d| d.revision).collect::<Vec<_>>(),
                    vec![Revision(2), Revision(3)]
                );
            } else {
                assert!(history.since(Revision(2)).is_none());
            }
        }
    }
}
