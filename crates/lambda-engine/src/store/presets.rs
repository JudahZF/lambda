//! The preset store: user presets in files, factory presets from the
//! program.
//!
//! A list does not decode a file that it decoded before: the store keeps
//! each file's entry with the file's length and modified time, and a file
//! whose length or time changed is read again. A write of this store
//! (save, rename, import, delete) updates its own entries at once. The
//! cache is shared by every clone of the store, so the control thread and
//! the storage thread see the same entries.

use std::collections::HashMap;
use std::fs::{self, File, Metadata};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::SystemTime;

use lambda_model::{Preset, PresetFile, PresetId, cbor, factory_preset, factory_presets};
use lambda_protocol::{
    MAX_PRESET_FILE_BYTES, MAX_PRESET_PAGE, PresetEntry, PresetFilter, PresetPage,
};

use super::StoreError;
use super::library::write_atomic;

/// The engine's presets. User presets are files in one directory,
/// `<preset-id>.preset`, each one preset document with `factory` absent.
/// Factory presets come from the program and are read-only. A store with
/// no directory ([`PresetStore::default`]) has the factory presets only.
#[derive(Clone, Debug, Default)]
pub struct PresetStore {
    dir: Option<PathBuf>,
    /// The list entry of each file that a list read, by path.
    entries: Arc<Mutex<HashMap<PathBuf, Cached>>>,
}

/// Two stores are the same if they keep the same directory.
impl PartialEq for PresetStore {
    fn eq(&self, other: &Self) -> bool {
        self.dir == other.dir
    }
}

impl Eq for PresetStore {}

/// What a list knows of one file: its stamp when it was read, and its
/// entry, or `None` if it is not a valid user preset under its own ID.
#[derive(Clone, Debug)]
struct Cached {
    stamp: Stamp,
    entry: Option<PresetEntry>,
}

/// When the file system gives no modified time, each list reads the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stamp {
    len: u64,
    modified: Option<SystemTime>,
}

impl Stamp {
    fn of(metadata: &Metadata) -> Self {
        Self {
            len: metadata.len(),
            modified: metadata.modified().ok(),
        }
    }
}

/// The list entries of the factory presets, in program order, made once.
fn factory_entries() -> &'static [PresetEntry] {
    static ENTRIES: OnceLock<Vec<PresetEntry>> = OnceLock::new();
    ENTRIES.get_or_init(|| {
        factory_presets()
            .map(|preset| PresetEntry::of(&preset))
            .collect()
    })
}

/// Preset store work that the control thread gives to the storage thread
/// ([`super::Job::Preset`]), or runs itself where no storage thread runs.
#[derive(Debug)]
pub enum PresetJob {
    /// [`PresetStore::list`].
    List {
        /// Which presets.
        filter: PresetFilter,
        /// The first entry of the page.
        offset: u32,
    },
    /// [`PresetStore::get`].
    Get(PresetId),
    /// [`PresetStore::save`]: the preset with its states' bytes.
    Save(Box<Preset>),
    /// [`PresetStore::rename`].
    Rename {
        /// The preset.
        id: PresetId,
        /// The new name.
        name: String,
    },
    /// [`PresetStore::delete`].
    Delete(PresetId),
    /// [`PresetStore::export`].
    Export(Option<PresetId>),
    /// [`PresetStore::import`] of a whole uploaded file.
    Import(Vec<u8>),
}

/// What a [`PresetJob`] gave.
#[derive(Debug)]
pub enum PresetResult {
    /// A page of the list.
    List(Result<PresetPage, StoreError>),
    /// A preset, with its states' bytes.
    Get(Result<Box<Preset>, StoreError>),
    /// A save, rename, delete or import ended.
    Done(Result<(), StoreError>),
    /// A preset file.
    Export(Result<Vec<u8>, StoreError>),
}

impl PresetJob {
    /// Runs the job on `presets`.
    pub fn run(self, presets: &PresetStore) -> PresetResult {
        match self {
            Self::List { filter, offset } => PresetResult::List(presets.list(filter, offset)),
            Self::Get(id) => PresetResult::Get(presets.get(id).map(Box::new)),
            Self::Save(preset) => PresetResult::Done(presets.save(&preset)),
            Self::Rename { id, name } => PresetResult::Done(presets.rename(id, &name)),
            Self::Delete(id) => PresetResult::Done(presets.delete(id)),
            Self::Export(id) => PresetResult::Export(presets.export(id)),
            Self::Import(bytes) => PresetResult::Done(presets.import(&bytes).map(|_| ())),
        }
    }
}

impl PresetStore {
    /// The store of the directory `dir`, which exists.
    pub(super) fn at(dir: PathBuf) -> Self {
        Self {
            dir: Some(dir),
            entries: Arc::default(),
        }
    }

    fn cache(&self) -> MutexGuard<'_, HashMap<PathBuf, Cached>> {
        // The cache holds no invariant that a panic can break.
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// One page of the presets that match `filter`, from `offset`.
    /// Factory presets come first, in program order, then user presets by
    /// name, then ID. A file that is not a valid preset under its own ID
    /// is left out, as in the show library; so are temporary files. Only a
    /// file that is new or changed since the last list is read.
    ///
    /// # Errors
    ///
    /// [`StoreError::Io`] if the directory cannot be read.
    pub fn list(&self, filter: PresetFilter, offset: u32) -> Result<PresetPage, StoreError> {
        let user = self.user_entries()?;
        let all: Vec<&PresetEntry> = factory_entries()
            .iter()
            .chain(&user)
            .filter(|entry| filter.matches(entry.kind))
            .collect();
        Ok(PresetPage {
            offset,
            total: u32::try_from(all.len()).unwrap_or(u32::MAX),
            entries: all
                .into_iter()
                .skip(usize::try_from(offset).unwrap_or(usize::MAX))
                .take(MAX_PRESET_PAGE)
                .cloned()
                .collect(),
        })
    }

    /// The paths of the user preset files: regular files named
    /// `*.preset`, with their metadata.
    fn files(dir: &Path) -> Result<Vec<(PathBuf, Metadata)>, StoreError> {
        let mut files = Vec::new();
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if path
                .extension()
                .is_none_or(|extension| extension != "preset")
            {
                continue;
            }
            let metadata = entry.metadata()?;
            if metadata.is_file() {
                files.push((path, metadata));
            }
        }
        Ok(files)
    }

    /// The entries of the user presets by name, then ID, from the cache
    /// where a file did not change. The cache forgets files that are gone.
    fn user_entries(&self) -> Result<Vec<PresetEntry>, StoreError> {
        let Some(dir) = &self.dir else {
            return Ok(Vec::new());
        };
        let files = Self::files(dir)?;
        let mut cache = self.cache();
        let mut next = HashMap::with_capacity(files.len());
        for (path, metadata) in files {
            let stamp = Stamp::of(&metadata);
            let cached = match cache.remove(&path) {
                Some(cached) if stamp.modified.is_some() && cached.stamp == stamp => cached,
                _ => Cached {
                    stamp,
                    entry: user_preset(dir, &path).map(|preset| PresetEntry::of(&preset)),
                },
            };
            next.insert(path, cached);
        }
        let mut user: Vec<PresetEntry> = next
            .values()
            .filter_map(|cached| cached.entry.clone())
            .collect();
        *cache = next;
        user.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        Ok(user)
    }

    /// The user presets by name, then ID, read whole. A file that is not
    /// a valid preset under its own ID is left out, as in the show
    /// library; so are temporary files.
    fn user(&self) -> Result<Vec<Preset>, StoreError> {
        let mut user = Vec::new();
        if let Some(dir) = &self.dir {
            for (path, _) in Self::files(dir)? {
                user.extend(user_preset(dir, &path));
            }
        }
        user.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        Ok(user)
    }

    /// Notes the entry of `preset`, just written to `path`, so that the
    /// next list does not read the file again. If the file's stamp cannot
    /// be read, the next list reads it.
    fn remember(&self, path: &Path, preset: &Preset) {
        let mut cache = self.cache();
        match fs::metadata(path) {
            Ok(metadata) => {
                let cached = Cached {
                    stamp: Stamp::of(&metadata),
                    entry: Some(PresetEntry::of(preset)),
                };
                cache.insert(path.to_path_buf(), cached);
            }
            Err(_) => {
                cache.remove(path);
            }
        }
    }

    /// The preset with `id`, factory or user.
    ///
    /// # Errors
    ///
    /// [`StoreError::PresetNotFound`], [`StoreError::PresetDocument`] or
    /// [`StoreError::Preset`] for a file that is not a valid preset, or
    /// [`StoreError::Io`].
    pub fn get(&self, id: PresetId) -> Result<Preset, StoreError> {
        if id.is_factory() {
            return factory_preset(id).ok_or(StoreError::PresetNotFound(id));
        }
        let dir = self.dir.as_ref().ok_or(StoreError::PresetNotFound(id))?;
        let preset = read(&file(dir, id)).map_err(|error| match error {
            StoreError::Io(error) if error.kind() == io::ErrorKind::NotFound => {
                StoreError::PresetNotFound(id)
            }
            other => other,
        })?;
        if preset.id != id {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "stored preset ID differs from filename",
            )
            .into());
        }
        Ok(preset)
    }

    /// Stores the user preset `preset` under its ID, atomically. Replaces
    /// a stored preset with the same ID.
    ///
    /// # Errors
    ///
    /// [`StoreError::ReadOnly`] for a factory ID or a preset marked as
    /// factory, [`StoreError::Preset`], [`StoreError::NoStore`] or
    /// [`StoreError::Io`].
    pub fn save(&self, preset: &Preset) -> Result<(), StoreError> {
        if preset.factory || preset.id.is_factory() {
            return Err(StoreError::ReadOnly(preset.id));
        }
        preset.validate()?;
        let dir = self.dir.as_ref().ok_or(StoreError::NoStore)?;
        let path = file(dir, preset.id);
        write_atomic(dir, &path, &cbor::encode(preset))?;
        self.remember(&path, preset);
        Ok(())
    }

    /// The preset file of user preset `id`, or with `None` of every user
    /// preset by name: each with its plug-in states' bytes, as the store
    /// keeps them.
    ///
    /// # Errors
    ///
    /// [`StoreError::ReadOnly`] for a factory ID, [`StoreError::TooLarge`]
    /// past [`MAX_PRESET_FILE_BYTES`], or the errors of [`Self::get`].
    pub fn export(&self, id: Option<PresetId>) -> Result<Vec<u8>, StoreError> {
        let presets = match id {
            Some(id) if id.is_factory() => return Err(StoreError::ReadOnly(id)),
            Some(id) => vec![self.get(id)?],
            None => self.user()?,
        };
        let bytes = cbor::encode(&PresetFile::new(presets));
        if bytes.len() as u64 > MAX_PRESET_FILE_BYTES {
            return Err(StoreError::TooLarge(bytes.len()));
        }
        Ok(bytes)
    }

    /// Stores every preset of the preset file `bytes`, each in place of one
    /// with the same ID, and returns how many. A file that does not load
    /// stores none.
    ///
    /// # Errors
    ///
    /// [`StoreError::PresetFile`], or the errors of [`Self::save`].
    pub fn import(&self, bytes: &[u8]) -> Result<usize, StoreError> {
        let presets = PresetFile::load(bytes)?;
        for preset in &presets {
            self.save(preset)?;
        }
        Ok(presets.len())
    }

    /// Renames the user preset with `id`, atomically.
    ///
    /// # Errors
    ///
    /// As [`PresetStore::get`] and [`PresetStore::save`].
    pub fn rename(&self, id: PresetId, name: &str) -> Result<(), StoreError> {
        if id.is_factory() {
            return Err(StoreError::ReadOnly(id));
        }
        let mut preset = self.get(id)?;
        name.clone_into(&mut preset.name);
        self.save(&preset)
    }

    /// Removes the user preset with `id`: one file removal, then a sync of
    /// the directory.
    ///
    /// # Errors
    ///
    /// [`StoreError::ReadOnly`], [`StoreError::PresetNotFound`] or
    /// [`StoreError::Io`].
    pub fn delete(&self, id: PresetId) -> Result<(), StoreError> {
        if id.is_factory() {
            return Err(StoreError::ReadOnly(id));
        }
        let dir = self.dir.as_ref().ok_or(StoreError::PresetNotFound(id))?;
        let directory = File::open(dir)?;
        let path = file(dir, id);
        let removed = fs::remove_file(&path);
        self.cache().remove(&path);
        removed.map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => StoreError::PresetNotFound(id),
            _ => StoreError::Io(error),
        })?;
        directory.sync_all()?;
        Ok(())
    }
}

fn file(dir: &Path, id: PresetId) -> PathBuf {
    dir.join(format!("{id}.preset"))
}

/// The user preset in `path`, or `None` if it is not a valid user preset
/// under its own ID.
fn user_preset(dir: &Path, path: &Path) -> Option<Preset> {
    read(path)
        .ok()
        .filter(|preset| path == file(dir, preset.id) && !preset.id.is_factory())
}

/// Reads and validates one preset file.
fn read(path: &Path) -> Result<Preset, StoreError> {
    let preset: Preset = cbor::decode(&fs::read(path)?)?;
    preset.validate()?;
    Ok(preset)
}

#[cfg(test)]
mod tests {
    use lambda_model::{
        FxKind, ParamValues, PresetBody, PresetFx, PresetKind, StripPreset, factory_presets,
    };

    use super::*;
    use crate::store::library::TemporaryDocument;
    use crate::store::test_support::TestStore;

    fn preset(name: &str, body: PresetBody) -> Preset {
        Preset {
            id: PresetId::generate(),
            name: name.into(),
            factory: false,
            body,
        }
    }

    fn fx(kind: FxKind) -> PresetBody {
        PresetBody::Fx(PresetFx {
            kind,
            params: ParamValues::defaults(kind),
            bypass: false,
            plugin: None,
            disabled: false,
            uncompensated: false,
        })
    }

    fn strip() -> PresetBody {
        PresetBody::Strip(StripPreset {
            inserts: vec![
                None,
                Some(PresetFx::of(&lambda_model::FxInstance::new(
                    lambda_model::FxId::generate(),
                    FxKind::Gate,
                    lambda_model::Width::Mono,
                ))),
            ],
            input: None,
            label: None,
        })
    }

    fn user(page: &PresetPage) -> Vec<&str> {
        page.entries
            .iter()
            .filter(|entry| !entry.factory)
            .map(|entry| entry.name.as_str())
            .collect()
    }

    #[test]
    fn user_presets_save_list_read_rename_and_delete() {
        let test = TestStore::new();
        let presets = test.store.presets();
        let vocal = preset("Vocal comp", fx(FxKind::Compressor));
        let gate = preset("Kick gate", fx(FxKind::Gate));
        let channel = preset("Lead vocal", strip());
        for preset in [&vocal, &gate, &channel] {
            presets.save(preset).unwrap();
        }
        let factory = factory_presets().count();
        let all = presets.list(PresetFilter::All, 0).unwrap();
        assert_eq!(all.total as usize, factory + 3);
        assert_eq!(user(&all), ["Kick gate", "Lead vocal", "Vocal comp"]);
        assert!(all.entries[..factory].iter().all(|entry| entry.factory));
        let kind = presets
            .list(PresetFilter::Kind(FxKind::Compressor), 0)
            .unwrap();
        assert!(
            kind.entries
                .iter()
                .all(|entry| entry.kind == PresetKind::Fx(FxKind::Compressor))
        );
        assert_eq!(user(&kind), ["Vocal comp"]);
        let fx_only = presets.list(PresetFilter::Fx, 0).unwrap();
        assert_eq!(fx_only.total as usize, factory + 2);
        let strips = presets.list(PresetFilter::Strip, 0).unwrap();
        assert_eq!(strips.entries, [PresetEntry::of(&channel)]);

        assert_eq!(presets.get(channel.id).unwrap(), channel);
        presets.rename(vocal.id, "Lead comp").unwrap();
        assert_eq!(presets.get(vocal.id).unwrap().name, "Lead comp");
        assert!(matches!(
            presets.rename(vocal.id, ""),
            Err(StoreError::Preset(_))
        ));
        // Save in place of the one with the same ID.
        let mut changed = gate.clone();
        changed.name = "Tom gate".into();
        presets.save(&changed).unwrap();
        assert_eq!(presets.get(gate.id).unwrap(), changed);

        presets.delete(gate.id).unwrap();
        assert!(matches!(
            presets.get(gate.id),
            Err(StoreError::PresetNotFound(_))
        ));
        assert!(matches!(
            presets.delete(gate.id),
            Err(StoreError::PresetNotFound(_))
        ));
        assert_eq!(
            user(&presets.list(PresetFilter::All, 0).unwrap()),
            ["Lead comp", "Lead vocal"]
        );
    }

    /// Pages hold at most `MAX_PRESET_PAGE` entries and together the whole
    /// list; an offset past the end gives an empty page.
    #[test]
    fn a_long_list_comes_in_pages() {
        let test = TestStore::new();
        let presets = test.store.presets();
        for n in 0..MAX_PRESET_PAGE {
            presets
                .save(&preset(&format!("Strip {n:04}"), strip()))
                .unwrap();
        }
        let total = factory_presets().count() + MAX_PRESET_PAGE;
        let first = presets.list(PresetFilter::All, 0).unwrap();
        assert_eq!(first.entries.len(), MAX_PRESET_PAGE);
        assert_eq!(first.total as usize, total);
        let next = u32::try_from(MAX_PRESET_PAGE).unwrap();
        let second = presets.list(PresetFilter::All, next).unwrap();
        assert_eq!(second.offset, next);
        assert_eq!(second.entries.len(), total - MAX_PRESET_PAGE);
        assert_eq!(
            second.entries.last().map(|entry| entry.name.as_str()),
            Some("Strip 0511")
        );
        let past = presets.list(PresetFilter::All, u32::MAX).unwrap();
        assert!(past.entries.is_empty());
        let message = lambda_protocol::Response::PresetList(first);
        assert!(cbor::encode(&message).len() < 1024 * 1024);
    }

    #[test]
    fn factory_presets_are_listed_and_read_but_never_change() {
        let test = TestStore::new();
        for presets in [test.store.presets(), PresetStore::default()] {
            let mut factory = factory_presets().next().unwrap();
            let id = factory.id;
            let page = presets.list(PresetFilter::All, 0).unwrap();
            assert_eq!(page.entries[0], PresetEntry::of(&factory));
            assert_eq!(presets.get(id).unwrap(), factory);
            assert!(matches!(
                presets.save(&factory),
                Err(StoreError::ReadOnly(_))
            ));
            factory.factory = false;
            assert!(matches!(
                presets.save(&factory),
                Err(StoreError::ReadOnly(_))
            ));
            let mut marked = preset("Mine", fx(FxKind::Gate));
            marked.factory = true;
            assert!(matches!(
                presets.save(&marked),
                Err(StoreError::ReadOnly(_))
            ));
            assert!(matches!(
                presets.rename(id, "Mine"),
                Err(StoreError::ReadOnly(_))
            ));
            assert!(matches!(presets.delete(id), Err(StoreError::ReadOnly(_))));
            assert!(matches!(
                presets.get(PresetId::factory(0xffff)),
                Err(StoreError::PresetNotFound(_))
            ));
        }
        let none = PresetStore::default();
        assert!(matches!(
            none.save(&preset("Mine", fx(FxKind::Gate))),
            Err(StoreError::NoStore)
        ));
        assert!(matches!(
            none.get(PresetId::generate()),
            Err(StoreError::PresetNotFound(_))
        ));
    }

    /// A broken, misnamed or invalid file, or a temporary file, is left out
    /// of the list, and the other presets still list.
    #[test]
    fn a_corrupt_file_is_left_out_of_the_list() {
        let test = TestStore::new();
        let presets = test.store.presets();
        let good = preset("Good", fx(FxKind::Reverb));
        presets.save(&good).unwrap();
        let dir = test.directory.join("presets");
        fs::write(dir.join("broken.preset"), [0xff]).unwrap();
        let broken = PresetId::generate();
        fs::write(file(&dir, broken), [0xa0]).unwrap();
        let other = preset("Misnamed", fx(FxKind::Delay));
        fs::write(file(&dir, PresetId::generate()), cbor::encode(&other)).unwrap();
        let mut invalid = preset("Invalid", fx(FxKind::Delay));
        invalid.name.clear();
        fs::write(file(&dir, invalid.id), cbor::encode(&invalid)).unwrap();
        fs::write(dir.join("orphan.tmp"), cbor::encode(&other)).unwrap();
        let page = presets.list(PresetFilter::All, 0).unwrap();
        assert_eq!(user(&page), ["Good"]);
        assert!(matches!(
            presets.get(broken),
            Err(StoreError::PresetDocument(_))
        ));
        assert!(matches!(
            presets.get(invalid.id),
            Err(StoreError::Preset(_))
        ));
    }

    /// Review finding: every list page read and decoded every preset
    /// file. Now a list reads only a file that is new or whose length or
    /// modified time changed; a file that another program changes, adds or
    /// removes is seen at the next list, and a store write is seen at once
    /// by every clone of the store.
    #[test]
    fn a_list_reads_only_new_or_changed_files() {
        let test = TestStore::new();
        let presets = test.store.presets();
        let dir = test.directory.join("presets");
        let kept = preset("Kept", fx(FxKind::Gate));
        presets.save(&kept).unwrap();
        assert_eq!(user(&presets.list(PresetFilter::All, 0).unwrap()), ["Kept"]);
        // Same length and time, other bytes: the list keeps its entry, so
        // it did not read the file.
        let path = file(&dir, kept.id);
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        let length = fs::read(&path).unwrap().len();
        fs::write(&path, vec![0xff; length]).unwrap();
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        assert_eq!(user(&presets.list(PresetFilter::All, 0).unwrap()), ["Kept"]);
        // Another length: read again, and left out as broken.
        fs::write(&path, [0xff]).unwrap();
        assert!(user(&presets.list(PresetFilter::All, 0).unwrap()).is_empty());
        // A file that another program adds, and one that it removes.
        let added = preset("Added", fx(FxKind::Delay));
        fs::write(file(&dir, added.id), cbor::encode(&added)).unwrap();
        fs::remove_file(&path).unwrap();
        assert_eq!(
            user(&presets.list(PresetFilter::All, 0).unwrap()),
            ["Added"]
        );
        // A write through another clone of the store.
        test.store.presets().rename(added.id, "Renamed").unwrap();
        assert_eq!(
            user(&presets.list(PresetFilter::All, 0).unwrap()),
            ["Renamed"]
        );
        test.store.presets().delete(added.id).unwrap();
        assert!(user(&presets.list(PresetFilter::All, 0).unwrap()).is_empty());
    }

    /// A save that stops before its rename leaves the old preset: the
    /// temporary file is never read, also when it is torn.
    #[test]
    fn an_interrupted_save_keeps_the_previous_preset() {
        let test = TestStore::new();
        let presets = test.store.presets();
        let old = preset("Before", fx(FxKind::Compressor));
        presets.save(&old).unwrap();
        let mut new = old.clone();
        new.name = "After".into();
        let dir = test.directory.join("presets");
        let temporary = TemporaryDocument::stage(&dir, &cbor::encode(&new)).unwrap();
        fs::write(&temporary.path, [0xff]).unwrap();
        let reopened = crate::store::ShowStore::open(&test.directory)
            .unwrap()
            .presets();
        assert_eq!(reopened.get(old.id).unwrap(), old);
        assert_eq!(
            user(&reopened.list(PresetFilter::All, 0).unwrap()),
            ["Before"]
        );
        reopened.save(&new).unwrap();
        assert_eq!(reopened.get(old.id).unwrap(), new);
        drop(temporary);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    }

    /// A user preset and the whole user library go out as preset files,
    /// a plug-in state with its bytes, and come back whole into another
    /// engine's store. A file of a newer format stores nothing.
    #[test]
    fn presets_export_and_import_as_files() {
        let plugin = lambda_model::PluginFx {
            plugin: lambda_model::PluginRef {
                class_id: "565354416D7031746F6E650000000000".into(),
                name: "Tone".into(),
                ..lambda_model::PluginRef::default()
            },
            state: lambda_model::PluginState::new(vec![7; 3000]),
            ..lambda_model::PluginFx::default()
        };
        let tone = preset(
            "Tone",
            PresetBody::Fx(PresetFx {
                kind: FxKind::Plugin,
                params: ParamValues::default(),
                bypass: false,
                plugin: Some(Box::new(plugin)),
                disabled: false,
                uncompensated: false,
            }),
        );
        let vocal = preset("Vocal comp", fx(FxKind::Compressor));
        let from = TestStore::new();
        let presets = from.store.presets();
        presets.save(&tone).unwrap();
        presets.save(&vocal).unwrap();
        let to = TestStore::new();
        let other = to.store.presets();
        assert_eq!(
            other
                .import(&presets.export(Some(tone.id)).unwrap())
                .unwrap(),
            1
        );
        assert_eq!(other.get(tone.id).unwrap(), tone);
        assert_eq!(other.import(&presets.export(None).unwrap()).unwrap(), 2);
        assert_eq!(other.get(vocal.id).unwrap(), vocal);
        assert_eq!(
            user(&other.list(PresetFilter::All, 0).unwrap()),
            ["Tone", "Vocal comp"]
        );
        let mut newer = PresetFile::new(vec![preset("Later", fx(FxKind::Gate))]);
        newer.format += 1;
        assert!(matches!(
            other.import(&cbor::encode(&newer)),
            Err(StoreError::PresetFile(
                lambda_model::PresetFileError::Newer(_)
            ))
        ));
        assert_eq!(
            other.list(PresetFilter::All, 0).unwrap().total,
            presets.list(PresetFilter::All, 0).unwrap().total
        );
    }
}
