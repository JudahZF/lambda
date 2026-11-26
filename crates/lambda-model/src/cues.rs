//! Cue lists: named, ordered lists of cues, each a reference to a stored
//! scene, and the scene pointers that follow the active list.
//!
//! A scene can be in several lists and more than once in one. One list
//! at a time is active (`ScenePointers::list`): then Go recalls the scene
//! of the next cue (`ScenePointers::cue`) and moves to the cue after it,
//! and Next and Previous move along the list. With no active list they
//! follow scene numbers. `ScenePointers::next` is always the scene that Go
//! recalls, so every surface that shows it needs no list.

use minicbor::{Decode, Encode};

use crate::error::ModelError;
use crate::id::{CueListId, ListCueId, ObjectRef, SceneId};
use crate::scene::ScenePointers;
use crate::show::Show;

/// The most cue lists of one show.
pub const MAX_CUE_LISTS: usize = 16;

/// The most cues of one list.
pub const MAX_CUES: usize = 1000;

/// A named, ordered list of cues. CDDL `cue-list`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct CueList {
    /// Key 0: the ID.
    #[n(0)]
    pub id: CueListId,
    /// Key 1: the operator name.
    #[n(1)]
    pub name: String,
    /// Key 2: the cues, in show order. At most [`MAX_CUES`].
    #[n(2)]
    pub cues: Vec<ListCue>,
}

/// One cue of a list: a scene, with an optional cue number and name.
/// CDDL `list-cue`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct ListCue {
    /// Key 0: the ID, unique in the show.
    #[n(0)]
    pub id: ListCueId,
    /// Key 1: the scene that the cue recalls.
    #[n(1)]
    pub scene: SceneId,
    /// Key 2: the cue number as the operator writes it, such as `12.5`.
    /// Absent while empty.
    #[cbor(n(2), default, skip_if = "String::is_empty")]
    pub number: String,
    /// Key 3: the cue name. Absent while empty: the scene's name shows.
    #[cbor(n(3), default, skip_if = "String::is_empty")]
    pub name: String,
}

impl CueList {
    /// The index of the cue `id`.
    pub fn position(&self, id: ListCueId) -> Option<usize> {
        self.cues.iter().position(|cue| cue.id == id)
    }

    /// The cue `id`.
    pub fn cue(&self, id: ListCueId) -> Option<&ListCue> {
        self.cues.iter().find(|cue| cue.id == id)
    }

    /// The cue after `cue`, the first cue for `None`; `None` after the last.
    pub fn after(&self, cue: Option<ListCueId>) -> Option<&ListCue> {
        let at = cue.and_then(|id| self.position(id)).map_or(0, |at| at + 1);
        self.cues.get(at)
    }

    /// The first cue of `scene` after `cue`, else the first cue of
    /// `scene` in the list.
    fn find(&self, scene: SceneId, cue: Option<ListCueId>) -> Option<&ListCue> {
        let from = cue.and_then(|id| self.position(id)).map_or(0, |at| at + 1);
        (self.cues[from.min(self.cues.len())..].iter())
            .chain(&self.cues)
            .find(|listed| listed.scene == scene)
    }
}

impl Show {
    /// The cue list with `id`.
    ///
    /// # Errors
    ///
    /// [`ModelError::NotFound`].
    pub fn cue_list(&self, id: CueListId) -> Result<&CueList, ModelError> {
        (self.cue_lists.iter())
            .find(|list| list.id == id)
            .ok_or(ModelError::NotFound(ObjectRef::CueList(id)))
    }

    /// The scene that Go recalls: with an active list the scene of its
    /// next cue (none without one), else the next scene. Validation keeps
    /// `ScenePointers::next` equal to it.
    pub fn next_scene(&self) -> Option<SceneId> {
        match self.active_list() {
            Some(list) => (self.pointers.cue)
                .and_then(|cue| list.cue(cue))
                .map(|cue| cue.scene),
            None => self.pointers.next,
        }
    }

    /// The active cue list, if any.
    pub fn active_list(&self) -> Option<&CueList> {
        self.pointers.list.and_then(|id| self.cue_list(id).ok())
    }

    /// The pointers after a recall of `scene`, with the undo flag set. With
    /// no active list: it is the last scene, and the scene after it in
    /// number order the next. With one: `go` recalls the next cue when it
    /// holds `scene`; else the recall finds the first cue of `scene` after
    /// the last cue (or from the top). The cue after the recalled one is
    /// next. A scene that the list does not hold leaves the next cue.
    pub fn recall_pointers(&self, scene: SceneId, go: bool) -> ScenePointers {
        let pointers = self.pointers;
        let Some(list) = self.active_list() else {
            return ScenePointers {
                last: Some(scene),
                next: self.scene_after(Some(scene)),
                undo: true,
                ..ScenePointers::default()
            };
        };
        let next_cue = pointers.cue.and_then(|id| list.cue(id));
        let recalled = match next_cue {
            Some(cue) if go && cue.scene == scene => Some(cue),
            _ => list.find(scene, pointers.last_cue),
        };
        let after = match recalled {
            Some(cue) => self.cue_pointers(list, Some(cue.id), list.after(Some(cue.id))),
            None => ScenePointers {
                last: Some(scene),
                last_cue: None,
                ..pointers
            },
        };
        ScenePointers {
            undo: true,
            ..after
        }
    }

    /// The pointers after Next: the next cue moves one down the active
    /// list (from none to the first; past the last to none), or the next
    /// scene one up in number order.
    pub fn next_pointers(&self) -> ScenePointers {
        let pointers = self.pointers;
        match self.active_list() {
            Some(list) => self.cue_pointers(list, pointers.last_cue, list.after(pointers.cue)),
            None => ScenePointers {
                next: self.scene_after(pointers.next),
                ..pointers
            },
        }
    }

    /// The pointers after Previous: the next cue moves one up the active
    /// list (from none to the last; it stays on the first), or the next
    /// scene one down in number order.
    pub fn previous_pointers(&self) -> ScenePointers {
        let pointers = self.pointers;
        match self.active_list() {
            Some(list) => {
                let at = pointers.cue.and_then(|id| list.position(id));
                let cue = match at {
                    Some(at) => list.cues.get(at.saturating_sub(1)),
                    None => list.cues.last(),
                };
                self.cue_pointers(list, pointers.last_cue, cue)
            }
            None => ScenePointers {
                next: self.scene_before(pointers.next).or(pointers.next),
                ..pointers
            },
        }
    }

    /// The pointers with `scene` next (`None`: no next scene). With an
    /// active list, the next cue is the first cue of `scene` after the
    /// last cue, else its first cue; `None` if the list does not hold it.
    pub fn set_next_pointers(&self, scene: Option<SceneId>) -> Option<ScenePointers> {
        let pointers = self.pointers;
        match (self.active_list(), scene) {
            (None, _) => Some(ScenePointers {
                next: scene,
                ..pointers
            }),
            (Some(list), None) => Some(self.cue_pointers(list, pointers.last_cue, None)),
            (Some(list), Some(scene)) => {
                let cue = list.find(scene, pointers.last_cue)?;
                Some(self.cue_pointers(list, pointers.last_cue, Some(cue)))
            }
        }
    }

    /// The pointers with the cue `cue` of the active list next. `None`
    /// with no active list or a cue that it does not hold.
    pub fn set_next_cue_pointers(&self, cue: ListCueId) -> Option<ScenePointers> {
        let list = self.active_list()?;
        let cue = list.cue(cue)?;
        Some(self.cue_pointers(list, self.pointers.last_cue, Some(cue)))
    }

    /// The pointers with `list` active and its first cue next, or with no
    /// active list and the scene after the last scene next.
    ///
    /// # Errors
    ///
    /// [`ModelError::NotFound`] for a list that does not exist.
    pub fn activate_pointers(&self, list: Option<CueListId>) -> Result<ScenePointers, ModelError> {
        let pointers = self.pointers;
        Ok(match list {
            Some(id) => {
                let list = self.cue_list(id)?;
                self.cue_pointers(list, None, list.cues.first())
            }
            None => ScenePointers {
                next: self.scene_after(pointers.last),
                list: None,
                cue: None,
                last_cue: None,
                ..pointers
            },
        })
    }

    /// The pointers of `list` active with `last_cue` and `cue` next; the
    /// next scene is the scene of `cue`.
    fn cue_pointers(
        &self,
        list: &CueList,
        last_cue: Option<ListCueId>,
        cue: Option<&ListCue>,
    ) -> ScenePointers {
        let last_scene = last_cue
            .and_then(|id| list.cue(id))
            .map_or(self.pointers.last, |cue| Some(cue.scene));
        ScenePointers {
            last: last_scene,
            next: cue.map(|cue| cue.scene),
            list: Some(list.id),
            cue: cue.map(|cue| cue.id),
            last_cue,
            undo: self.pointers.undo,
        }
    }

    /// After an edit of the cue lists or a removed scene, with `before`
    /// the active list before it: the pointers name only cues that the
    /// active list holds, and the next scene is the scene of the next cue.
    /// When the next cue went, the next cue is the first cue that followed
    /// it and is still there; after the last cue, or in a list that became
    /// empty, there is none (the list stays active, and Go recalls
    /// nothing). A last cue that went is none. When the active list went,
    /// scene numbers lead again, from the last scene, as `ActivateList`
    /// with none.
    pub(crate) fn fix_cue_pointers(&mut self, before: Option<&CueList>) {
        let pointers = self.pointers;
        let Some(id) = pointers.list else {
            return;
        };
        let Ok(list) = self.cue_list(id) else {
            self.pointers = ScenePointers {
                next: self.scene_after(pointers.last),
                list: None,
                cue: None,
                last_cue: None,
                ..pointers
            };
            return;
        };
        let held = |cue: &ListCueId| list.cue(*cue).is_some();
        let cue = pointers.cue.and_then(|next| {
            if held(&next) {
                return Some(next);
            }
            let old = before?;
            let at = old.position(next)?;
            (old.cues[at + 1..].iter()).map(|cue| cue.id).find(held)
        });
        self.pointers = ScenePointers {
            next: cue.and_then(|id| list.cue(id)).map(|cue| cue.scene),
            cue,
            last_cue: pointers.last_cue.filter(held),
            ..pointers
        };
    }

    /// The cue lists: at most [`MAX_CUE_LISTS`], each with at most
    /// [`MAX_CUES`] cues, each cue ID once in the show, each scene there,
    /// and texts within [`crate::MAX_TEXT_BYTES`]. The pointers name the
    /// active list and only its cues, and with an active list the next
    /// scene is the scene of the next cue ([`Show::next_scene`]).
    pub(crate) fn check_cue_lists(&self) -> Result<(), ModelError> {
        if self.cue_lists.len() > MAX_CUE_LISTS {
            return Err(ModelError::TooManyCueLists(
                u32::try_from(self.cue_lists.len()).unwrap_or(u32::MAX),
            ));
        }
        let mut ids = std::collections::HashSet::new();
        for list in &self.cue_lists {
            let from = ObjectRef::CueList(list.id);
            if list.cues.len() > MAX_CUES || !list.cues.iter().all(|cue| ids.insert(cue.id)) {
                return Err(ModelError::CueList(list.id));
            }
            for cue in &list.cues {
                self.scene(cue.scene).map_err(|_| ModelError::Dangling {
                    from,
                    to: ObjectRef::Scene(cue.scene),
                })?;
            }
            let texts = std::iter::once(&list.name)
                .chain(list.cues.iter().flat_map(|cue| [&cue.number, &cue.name]));
            if let Some(long) = texts
                .map(String::len)
                .max()
                .filter(|len| *len > crate::MAX_TEXT_BYTES)
            {
                return Err(ModelError::TextSize(
                    u32::try_from(long).unwrap_or(u32::MAX),
                ));
            }
        }
        let pointers = self.pointers;
        let cues = [pointers.cue, pointers.last_cue].into_iter().flatten();
        let held = match pointers.list {
            Some(id) => {
                let list = self.cue_list(id)?;
                { cues }.all(|cue| list.cue(cue).is_some()) && pointers.next == self.next_scene()
            }
            None => cues.count() == 0,
        };
        if held {
            Ok(())
        } else {
            Err(ModelError::CuePointers)
        }
    }
}
