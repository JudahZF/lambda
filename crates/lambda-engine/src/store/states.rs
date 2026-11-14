//! The engine's plug-in states by hash (architecture section 6, "Plug-in
//! states"). The running show names its states by reference; this store
//! keeps their bytes. Control thread.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use lambda_model::{PluginState, Show, StateHash, StateRef};

/// The most bytes of the states that the running show does not name:
/// 64 MiB. They are uploads that no edit named yet, the states of presets
/// that a client read, and states that an edit replaced, so a paste or a
/// preset recall can name them for a while.
pub const RECENT_STATE_BYTES: usize = 64 * 1024 * 1024;

/// Plug-in state bytes by hash. A state is in `named` while the running
/// show names it, else in `recent`, oldest first.
#[derive(Debug, Default)]
pub struct States {
    named: HashMap<StateHash, Arc<[u8]>>,
    recent: VecDeque<(StateHash, Arc<[u8]>)>,
}

impl States {
    /// The bytes of the state with `hash`.
    pub fn get(&self, hash: &StateHash) -> Option<&Arc<[u8]>> {
        self.named.get(hash).or_else(|| {
            (self.recent.iter())
                .find(|(recent, _)| recent == hash)
                .map(|(_, bytes)| bytes)
        })
    }

    /// Keeps `bytes` and returns their reference. A state that the show
    /// does not name becomes the newest recent state.
    pub fn put(&mut self, bytes: Arc<[u8]>) -> StateRef {
        let reference = StateRef::of(&bytes);
        if !self.named.contains_key(&reference.hash) {
            self.recent.retain(|(hash, _)| *hash != reference.hash);
            self.recent.push_back((reference.hash, bytes));
            self.trim();
        }
        reference
    }

    /// Moves the attached bytes of `state` into the store: `state` is in
    /// the wire form after it. True if the store has the state's bytes
    /// (also for no state).
    pub fn take(&mut self, state: &mut PluginState) -> bool {
        if let Some(bytes) = state.detach() {
            self.put(bytes);
        }
        state
            .reference()
            .is_none_or(|reference| self.get(&reference.hash).is_some())
    }

    /// Attaches the bytes of `state` from the store: the document form.
    /// False if the store does not have them.
    pub fn attach(&self, state: &mut PluginState) -> bool {
        match state.reference() {
            None => true,
            Some(reference) => match self.get(&reference.hash) {
                Some(bytes) => {
                    state.attach(Arc::clone(bytes));
                    true
                }
                None => false,
            },
        }
    }

    /// A copy of `show` with the bytes of its states attached: the show
    /// document.
    pub fn document(&self, show: &Show) -> Show {
        let mut document = show.clone();
        for state in document.states_mut() {
            self.attach(state);
        }
        document
    }

    /// Sorts the states after a commit: the states that `show` names are
    /// named, every other state becomes recent.
    pub fn retain(&mut self, show: &Show) {
        let names: Vec<StateHash> = (show.states())
            .filter_map(|state| state.reference().map(|reference| reference.hash))
            .collect();
        let old: Vec<StateHash> = (self.named.keys())
            .filter(|hash| !names.contains(hash))
            .copied()
            .collect();
        for hash in old {
            if let Some(bytes) = self.named.remove(&hash) {
                self.recent.push_back((hash, bytes));
            }
        }
        for hash in names {
            if let Some(at) = self.recent.iter().position(|(recent, _)| *recent == hash)
                && let Some((hash, bytes)) = self.recent.remove(at)
            {
                self.named.insert(hash, bytes);
            }
        }
        self.trim();
    }

    /// Drops the oldest recent states above [`RECENT_STATE_BYTES`].
    fn trim(&mut self) {
        let mut total: usize = self.recent.iter().map(|(_, bytes)| bytes.len()).sum();
        while total > RECENT_STATE_BYTES
            && let Some((_, bytes)) = self.recent.pop_front()
        {
            total -= bytes.len();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A state that the show stops naming stays recent until newer recent
    /// states pass the bound; a named state is never dropped.
    #[test]
    fn recent_states_are_bounded_and_named_states_stay() {
        let mut states = States::default();
        let mut show = crate::store::test_support::show("States");
        let named = Arc::<[u8]>::from(vec![1; 1024]);
        let reference = states.put(Arc::clone(&named));
        show.fx.push(lambda_model::FxInstance::plugin(
            lambda_model::FxId::generate(),
            lambda_dsp::Width::Mono,
            lambda_model::PluginRef::default(),
        ));
        if let Some(data) = show.fx[0].plugin.as_deref_mut() {
            data.state = PluginState::named(reference);
        }
        states.retain(&show);
        let old = states.put(vec![2; RECENT_STATE_BYTES / 2].into());
        states.put(vec![3; RECENT_STATE_BYTES / 2].into());
        assert!(states.get(&old.hash).is_some(), "within the bound");
        states.put(vec![4; 16].into());
        assert!(states.get(&old.hash).is_none(), "the oldest goes first");
        assert_eq!(states.get(&reference.hash), Some(&named));

        let mut document = states.document(&show);
        assert_eq!(document.states().next().unwrap().bytes(), Some(&named));
        assert!(states.take(document.states_mut().next().unwrap()));
        assert_eq!(document, show, "the wire form again");
    }
}
