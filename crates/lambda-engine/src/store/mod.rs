//! The show store: the running show, autosave, the show library and the
//! user presets (owner: store-offline).
//!
//! Layout of the store directory:
//!
//! - `running.show`: the running show, written by [`Autosave`].
//! - `autosave/<n>.show`: the last [`GENERATIONS`] autosave generations,
//!   1 the newest, at least [`GENERATION_INTERVAL`] apart.
//! - `damaged/<name>-<seconds>.show`: running show files and generations
//!   that did not load at a start ([`ShowStore::recover_running`]). The
//!   store never deletes them.
//! - `shows/<show-id>.show`: the show library.
//! - `presets/<preset-id>.preset`: the user presets ([`PresetStore`]).
//! - `scenes/<hash>-<size>.scene`: the scene bodies and target tables that
//!   `running.show`, the generations and the damaged files name. Those
//!   files are in the linked form: a show document without these items.
//!
//! Each library show file is one whole show document, and each preset file
//! one preset document (`lambda_model::cbor::encode`). Every write is atomic: a temp
//! file in the same directory, fsync, rename, fsync of the directory.
//! Control thread or storage thread; never real-time.

mod autosave;

mod library;

mod presets;

mod states;

#[cfg(test)]
pub(crate) mod test_support;

pub use autosave::{AUTOSAVE_DELAY, Autosave, GENERATION_INTERVAL, Job, JobResult, Ticket};
pub use library::{GENERATIONS, Recovery, ShowStore, StoreError, Upload};
pub use presets::{PresetJob, PresetResult, PresetStore};
pub use states::{RECENT_STATE_BYTES, States};
