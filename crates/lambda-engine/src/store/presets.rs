//! The preset store: user presets in files, factory presets from the
//! program.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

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
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PresetStore {
    dir: Option<PathBuf>,
}

impl PresetStore {
    /// The store of the directory `dir`, which exists.
    pub(super) fn at(dir: PathBuf) -> Self {
        Self { dir: Some(dir) }
    }

    /// One page of the presets that match `filter`, from `offset`.
    /// Factory presets come first, in program order, then user presets by
    /// name, then ID. A file that is not a valid preset under its own ID
    /// is left out, as in the show library; so are temporary files.
    ///
    /// # Errors
    ///
    /// [`StoreError::Io`] if the directory or a file cannot be read.
    pub fn list(&self, filter: PresetFilter, offset: u32) -> Result<PresetPage, StoreError> {
        let user = self.user()?;
        let all: Vec<PresetEntry> = factory_presets()
            .chain(user)
            .map(|preset| PresetEntry::of(&preset))
            .filter(|entry| filter.matches(entry.kind))
            .collect();
        Ok(PresetPage {
            offset,
            total: u32::try_from(all.len()).unwrap_or(u32::MAX),
            entries: all
                .into_iter()
                .skip(usize::try_from(offset).unwrap_or(usize::MAX))
                .take(MAX_PRESET_PAGE)
                .collect(),
        })
    }

    /// The user presets by name, then ID. A file that is not a valid
    /// preset under its own ID is left out, as in the show library; so are
    /// temporary files.
    fn user(&self) -> Result<Vec<Preset>, StoreError> {
        let mut user = Vec::new();
        if let Some(dir) = &self.dir {
            for entry in fs::read_dir(dir)? {
                let entry = entry?;
                let path = entry.path();
                if path
                    .extension()
                    .is_none_or(|extension| extension != "preset")
                    || !entry.file_type()?.is_file()
                {
                    continue;
                }
                if let Ok(preset) = read(&path)
                    && path == file(dir, preset.id)
                    && !preset.id.is_factory()
                {
                    user.push(preset);
                }
            }
        }
        user.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        Ok(user)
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
        write_atomic(dir, &file(dir, preset.id), &cbor::encode(preset))?;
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
        fs::remove_file(file(dir, id)).map_err(|error| match error.kind() {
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
