//! The engine's bytes by hash: plug-in states and scene data (architecture
//! section 6, "Plug-in states by reference" and "Scenes by reference").
//! The running show names them by reference; this store keeps their bytes.
//! Control thread.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use lambda_model::{PluginState, SceneStore, Show, StateHash, StateRef, body_targets};

/// The most bytes of the states that the store keeps for a while only:
/// 64 MiB. They are uploads that no edit named yet, the states of presets
/// that a client read, and states that an edit replaced, so a paste or a
/// preset recall can name them for a while.
pub const RECENT_STATE_BYTES: usize = 64 * 1024 * 1024;

/// Plug-in states, scene bodies and target tables, by hash. Each is a
/// *state* here.
///
/// A state is *kept* while the running show names it (a plug-in's state,
/// a scene's body, the target table of that body), or while a change that
/// names it is on its way (a show that loads, a new scene body, a change
/// that the engine that follows fetches states for): a kept state is never
/// dropped. Every other state is *recent*, oldest first, and the oldest go
/// above [`RECENT_STATE_BYTES`]. [`States::retain`] sorts them again after
/// each commit and after a change that did not commit.
#[derive(Debug, Default)]
pub struct States {
    kept: HashMap<StateHash, Arc<[u8]>>,
    recent: VecDeque<(StateHash, Arc<[u8]>)>,
}

impl States {
    /// The bytes of the state with `hash`.
    pub fn get(&self, hash: &StateHash) -> Option<&Arc<[u8]>> {
        self.kept.get(hash).or_else(|| {
            (self.recent.iter())
                .find(|(recent, _)| recent == hash)
                .map(|(_, bytes)| bytes)
        })
    }

    /// The bytes that `reference` names: the hash and the size match.
    pub fn bytes(&self, reference: &StateRef) -> Option<&Arc<[u8]>> {
        self.get(&reference.hash)
            .filter(|bytes| bytes.len() == reference.size as usize)
    }

    /// Keeps `bytes` for a while and returns their reference: they become
    /// the newest recent state, unless they are kept.
    pub fn put(&mut self, bytes: Arc<[u8]>) -> StateRef {
        let reference = StateRef::of(&bytes);
        if !self.kept.contains_key(&reference.hash) {
            self.recent.retain(|(hash, _)| *hash != reference.hash);
            self.recent.push_back((reference.hash, bytes));
            self.trim();
        }
        reference
    }

    /// Keeps `bytes` until the next [`States::retain`] at least: a change
    /// on its way names them.
    pub fn keep(&mut self, bytes: Arc<[u8]>) -> StateRef {
        let reference = StateRef::of(&bytes);
        self.recent.retain(|(hash, _)| *hash != reference.hash);
        self.kept.insert(reference.hash, bytes);
        reference
    }

    /// For a change on its way: keeps the attached bytes of `state`, or
    /// the stored bytes that it names, so they stay until the change
    /// commits or fails. `state` is in the wire form after it. True if the
    /// store has the bytes that the reference names, hash and size (also
    /// for no state).
    pub fn take(&mut self, state: &mut PluginState) -> bool {
        if let Some(bytes) = state.detach() {
            self.keep(bytes);
        }
        let Some(reference) = state.reference() else {
            return true;
        };
        match self.bytes(&reference).cloned() {
            Some(bytes) => {
                self.keep(bytes);
                true
            }
            None => false,
        }
    }

    /// Attaches the bytes of `state` from the store: the document form.
    /// False if the store does not have the bytes that it names and they
    /// are not attached yet.
    pub fn attach(&self, state: &mut PluginState) -> bool {
        if state.bytes().is_some() {
            return true;
        }
        match state.reference() {
            None => true,
            Some(reference) => match self.bytes(&reference) {
                Some(bytes) => {
                    state.attach(Arc::clone(bytes));
                    true
                }
                None => false,
            },
        }
    }

    /// A copy of `show` with the bytes of its states attached and its scene
    /// data filled: the show document.
    ///
    /// # Errors
    ///
    /// The first state whose bytes the store does not have. A show file
    /// without them would not load, so no caller writes one.
    pub fn document(&self, show: &Show) -> Result<Show, StateRef> {
        let mut document = show.clone();
        for state in document.states_mut() {
            if let Some(reference) = state.reference()
                && !self.attach(state)
            {
                return Err(reference);
            }
        }
        for reference in self.scene_names(show) {
            let bytes = self.bytes(&reference).ok_or(reference)?;
            document.scene_data.put(reference, Arc::clone(bytes));
        }
        Ok(document)
    }

    /// The scene bodies of `show` and the target table of each body that
    /// the store holds, each once.
    pub fn scene_names(&self, show: &Show) -> Vec<StateRef> {
        let mut names = Vec::new();
        let mut seen = HashSet::new();
        for scene in &show.scenes {
            let table = (self.bytes(&scene.body)).and_then(|bytes| body_targets(bytes));
            for reference in std::iter::once(scene.body).chain(table) {
                if seen.insert(reference) {
                    names.push(reference);
                }
            }
        }
        names
    }

    /// Sorts the states after a commit, or after a change that did not
    /// commit: the states that `show` names are kept, every other state
    /// becomes recent.
    pub fn retain(&mut self, show: &Show) {
        let names: HashSet<StateHash> = (show.states())
            .filter_map(PluginState::reference)
            .chain(self.scene_names(show))
            .map(|reference| reference.hash)
            .collect();
        let old: Vec<StateHash> = (self.kept.keys())
            .filter(|hash| !names.contains(hash))
            .copied()
            .collect();
        for hash in old {
            if let Some(bytes) = self.kept.remove(&hash) {
                self.recent.push_back((hash, bytes));
            }
        }
        for (hash, bytes) in std::mem::take(&mut self.recent) {
            if names.contains(&hash) {
                self.kept.insert(hash, bytes);
            } else {
                self.recent.push_back((hash, bytes));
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

impl SceneStore for States {
    fn scene_data(&self, reference: &StateRef) -> Option<&[u8]> {
        self.bytes(reference).map(AsRef::as_ref)
    }

    fn put_scene_data(&mut self, bytes: Vec<u8>) -> StateRef {
        self.keep(bytes.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A state that the show stops naming stays recent until newer recent
    /// states pass the bound; a kept state is never dropped.
    #[test]
    fn recent_states_are_bounded_and_kept_states_stay() {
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

        let mut document = states.document(&show).unwrap();
        assert_eq!(document.states().next().unwrap().bytes(), Some(&named));
        assert!(states.take(document.states_mut().next().unwrap()));
        assert_eq!(document, show, "the wire form again");
    }

    /// Review finding 3: a reference names bytes by hash and size. One with
    /// the right hash and another size names nothing.
    #[test]
    fn a_reference_with_another_size_names_nothing() {
        let mut states = States::default();
        let reference = states.put(vec![5; 4096].into());
        let wrong = StateRef {
            size: 1,
            ..reference
        };
        assert!(states.take(&mut PluginState::named(reference)));
        assert!(!states.take(&mut PluginState::named(wrong)));
        assert!(!states.attach(&mut PluginState::named(wrong)));
        assert!(states.bytes(&wrong).is_none());
    }
}
