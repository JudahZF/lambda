//! The show store: the running show, autosave, the show library and the
//! user presets (owner: store-offline).
//!
//! Layout of the store directory:
//!
//! - `running.show`: the running show, written by [`Autosave`].
//! - `shows/<show-id>.show`: the show library.
//! - `presets/<preset-id>.preset`: the user presets ([`PresetStore`]).
//!
//! Each show file is one show document, and each preset file one preset
//! document (`lambda_model::cbor::encode`). Every write is atomic: a temp
//! file in the same directory, fsync, rename, fsync of the directory.
//! Control thread or storage thread; never real-time.

mod autosave;

mod library;

mod presets;

mod states;

#[cfg(test)]
pub(crate) mod test_support;

pub use autosave::{AUTOSAVE_DELAY, Autosave};
pub use library::{ShowStore, StoreError, Upload};
pub use presets::PresetStore;
pub use states::{RECENT_STATE_BYTES, States};
