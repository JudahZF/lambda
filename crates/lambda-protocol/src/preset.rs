//! Preset messages: list, get, save, rename and delete the engine's
//! presets, and export and import them as preset files.
//!
//! A preset is one CBOR document ([`lambda_model::Preset`]). In a message
//! its plug-in states are by reference; a preset file
//! ([`lambda_model::PresetFile`]) holds their bytes, so the engine builds
//! an export and reads an import, chunk by chunk as a show. A recall is not
//! a request: the client gets the preset and sends ordinary edits and
//! parameter sets.

use lambda_model::{FxKind, Preset, PresetId, PresetKind};
use minicbor::{Decode, Encode};

use crate::Chunk;

/// The largest preset file that the engine exports or imports: 32 MiB.
pub const MAX_PRESET_FILE_BYTES: u64 = 32 * 1024 * 1024;

/// The most entries in one [`PresetPage`]. With names of at most
/// [`lambda_model::MAX_PRESET_NAME_BYTES`], a page is far below the 1 MiB
/// message limit.
pub const MAX_PRESET_PAGE: usize = 512;

/// A request about the engine's presets. They do not change the running
/// show, so an engine that follows in a protected group answers them too.
/// CDDL `preset-request`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(flat)]
pub enum PresetRequest {
    /// Lists the presets that match `filter`, from `offset` in the sorted
    /// list. Answer: [`crate::Response::PresetList`].
    #[n(0)]
    List {
        /// Which presets.
        #[n(0)]
        filter: PresetFilter,
        /// The first entry of the page.
        #[n(1)]
        offset: u32,
    },
    /// Reads one preset: its export. Answer: [`crate::Response::Preset`].
    #[n(1)]
    Get(#[n(0)] PresetId),
    /// Stores a user preset under its ID, new or in place of the one with
    /// that ID: also the import. Answer: `Done`.
    #[n(2)]
    Save(#[n(0)] Box<Preset>),
    /// Renames a user preset. Answer: `Done`.
    #[n(3)]
    Rename {
        /// The preset.
        #[n(0)]
        preset: PresetId,
        /// The new name.
        #[n(1)]
        name: String,
    },
    /// Removes a user preset. Answer: `Done`.
    #[n(4)]
    Delete(#[n(0)] PresetId),
    /// Reads part of a preset file of one user preset, or with `None` of
    /// every user preset, from `offset`. Offset 0 builds the file again.
    /// Answer: [`crate::Response::PresetChunk`].
    #[n(5)]
    Export {
        /// The preset, or `None`: the whole user library.
        #[n(0)]
        preset: Option<PresetId>,
        /// The byte offset in the file.
        #[n(1)]
        offset: u64,
    },
    /// Takes the next chunk of a preset file, at most
    /// [`MAX_PRESET_FILE_BYTES`]. After the last chunk the engine stores
    /// every preset of the file, each in place of one with the same ID, or
    /// none if one is not valid. Answer: `Done`.
    #[n(6)]
    Import(#[n(0)] Chunk),
}

/// Which presets a list holds. CDDL `preset-filter`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(flat)]
pub enum PresetFilter {
    /// Every preset.
    #[default]
    #[n(0)]
    All,
    /// Every FX preset.
    #[n(1)]
    Fx,
    /// The FX presets of one kind: the library of one processing block.
    #[n(2)]
    Kind(#[cbor(n(0), with = "lambda_model::cbor::fx_kind")] FxKind),
    /// The strip presets.
    #[n(3)]
    Strip,
}

impl PresetFilter {
    /// True if a preset of `kind` is in the list.
    pub fn matches(self, kind: PresetKind) -> bool {
        match (self, kind) {
            (Self::All, _) | (Self::Fx, PresetKind::Fx(_)) | (Self::Strip, PresetKind::Strip) => {
                true
            }
            (Self::Kind(want), PresetKind::Fx(have)) => want == have,
            _ => false,
        }
    }
}

/// One preset in a list: what it is, not its content. CDDL
/// `preset-entry`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct PresetEntry {
    /// Key 0: the ID.
    #[n(0)]
    pub id: PresetId,
    /// Key 1: the name.
    #[n(1)]
    pub name: String,
    /// Key 2: what the preset is for.
    #[n(2)]
    pub kind: PresetKind,
    /// Key 3: true for a factory preset. Absent while false.
    #[cbor(n(3), default, skip_if = "std::ops::Not::not")]
    pub factory: bool,
}

impl PresetEntry {
    /// The entry of `preset`.
    pub fn of(preset: &Preset) -> Self {
        Self {
            id: preset.id,
            name: preset.name.clone(),
            kind: preset.kind(),
            factory: preset.factory,
        }
    }
}

/// One page of a preset list. The list is sorted: factory presets first,
/// in program order, then user presets by name, then ID. A client asks
/// again from `offset + entries.len()` until it reaches `total`. CDDL
/// `preset-page`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct PresetPage {
    /// Key 0: the position of the first entry in the list.
    #[n(0)]
    pub offset: u32,
    /// Key 1: the entries in the whole list.
    #[n(1)]
    pub total: u32,
    /// Key 2: at most [`MAX_PRESET_PAGE`] entries. Empty when `offset` is
    /// at or past `total`.
    #[n(2)]
    pub entries: Vec<PresetEntry>,
}
