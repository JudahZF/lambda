//! The show store directory: the running show, its autosave generations
//! and the show library.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use lambda_model::cbor::CborError;
use lambda_model::{
    FORMAT_VERSION, LoadError, MAX_TEXT_BYTES, ModelError, PresetError, PresetId, SceneContent,
    SceneId, SceneReader, SceneStore, Show, ShowId, StateHash, StateRef, body_targets, cbor,
    load_show,
};
use lambda_protocol::{AutosaveEntry, Chunk, Failure, MAX_CHUNK, ShowEntry};

use super::{PresetStore, States};

/// The bytes at the start of a show file that hold its list entry: the
/// format version, the ID and the name, which has at most
/// [`MAX_TEXT_BYTES`].
const ENTRY_BYTES: usize = MAX_TEXT_BYTES + 64;

/// The autosave generations that the store keeps besides `running.show`:
/// `autosave/1.show` (the newest) to `autosave/3.show`.
pub const GENERATIONS: u8 = 3;

/// The running show of the last run did not load
/// ([`ShowStore::recover_running`]).
#[derive(Debug)]
pub struct Recovery {
    /// Why `running.show` did not load, or [`StoreError::RunningMissing`].
    pub error: StoreError,
    /// Where each file that did not load is now, `running.show` first.
    pub moved: Vec<PathBuf>,
    /// The autosave generation that runs in its place. `None`: the
    /// running show of the last run, repaired, when `lost_scenes` has
    /// scenes; else a new show.
    pub generation: Option<u8>,
    /// The scenes whose body or target table was missing or damaged: they
    /// run with an empty body, so they recall nothing.
    pub lost_scenes: Vec<SceneId>,
}

/// A file that a recovery read and could not load whole: its generation
/// (`None`: a running show) and its bytes, for the repair.
struct Candidate {
    generation: Option<u8>,
    bytes: Vec<u8>,
}

/// A store operation failed.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// A file operation failed.
    #[error("show store I/O failed: {0}")]
    Io(#[from] io::Error),
    /// No stored show has the ID.
    #[error("no stored show has ID {0}")]
    NotFound(ShowId),
    /// A document is not a show of a supported format version.
    #[error("not a show document: {0}")]
    Document(#[from] LoadError),
    /// A document decodes but breaks a model rule.
    #[error("the show is not valid: {0}")]
    Invalid(#[from] ModelError),
    /// A transfer has an invalid size, total or offset.
    #[error("chunk out of order")]
    ChunkOrder,
    /// No preset has the ID.
    #[error("no preset has ID {0}")]
    PresetNotFound(PresetId),
    /// The request would change a factory preset.
    #[error("preset {0} is a factory preset")]
    ReadOnly(PresetId),
    /// A preset file is not a preset document.
    #[error("not a preset document: {0}")]
    PresetDocument(#[from] CborError),
    /// A preset breaks a preset rule.
    #[error("the preset is not valid: {0}")]
    Preset(#[from] PresetError),
    /// The engine has no store directory.
    #[error("the engine has no store")]
    NoStore,
    /// An uploaded document names a plug-in state by reference that the
    /// engine does not have.
    #[error("the document names state {0:?}, which the engine does not have")]
    StateNotFound(StateRef),
    /// The store has no autosave generation with this number.
    #[error("no autosave generation {0}")]
    NoAutosave(u8),
    /// No autosave generation has the file hash that a load names.
    #[error("no autosave generation has the content that the load names")]
    AutosaveGone,
    /// The running show file is gone, but autosaves or damaged files show
    /// that the store held a show.
    #[error("the running show file is missing")]
    RunningMissing,
    /// An imported preset file does not load.
    #[error("not a preset file this engine reads: {0}")]
    PresetFile(#[from] lambda_model::PresetFileError),
    /// An export is larger than a transfer takes.
    #[error("the export has {0} bytes, more than a transfer takes")]
    TooLarge(usize),
}

impl StoreError {
    /// The protocol failure to report for this error.
    pub fn failure(&self) -> Failure {
        match self {
            Self::Io(_) | Self::NoStore => Failure::Storage,
            Self::NotFound(_) | Self::NoAutosave(_) | Self::RunningMissing => Failure::ShowNotFound,
            Self::AutosaveGone => Failure::AutosaveGone,
            Self::Document(_)
            | Self::Invalid(_)
            | Self::PresetDocument(_)
            | Self::Preset(_)
            | Self::PresetFile(_) => Failure::BadDocument,
            Self::TooLarge(_) => Failure::TooLarge,
            Self::ChunkOrder => Failure::ChunkOrder,
            Self::PresetNotFound(_) => Failure::PresetNotFound,
            Self::ReadOnly(_) => Failure::ReadOnly,
            Self::StateNotFound(_) => Failure::StateNotFound,
        }
    }
}

/// A show store directory. Cheap to clone: the autosave thread keeps a clone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShowStore {
    dir: PathBuf,
    /// The preset store of `presets/`: every clone shares its list cache.
    presets: PresetStore,
    /// A slow disk, for tests: each library write waits this long first.
    #[cfg(test)]
    pub(crate) slow: Option<std::time::Duration>,
}

impl ShowStore {
    /// Opens the store at `dir` and creates its directories if needed.
    ///
    /// # Errors
    ///
    /// [`StoreError::Io`].
    pub fn open(dir: impl Into<PathBuf>) -> Result<Self, StoreError> {
        let dir = dir.into();
        fs::create_dir_all(dir.join("shows"))?;
        fs::create_dir_all(dir.join("presets"))?;
        fs::create_dir_all(dir.join("scenes"))?;
        Ok(Self {
            presets: PresetStore::at(dir.join("presets")),
            dir,
            #[cfg(test)]
            slow: None,
        })
    }

    /// The preset store of this directory: `presets/`. Every store of one
    /// [`ShowStore`] and its clones shares one list cache.
    pub fn presets(&self) -> PresetStore {
        self.presets.clone()
    }

    /// The running show of the last run, or `None` if there is none.
    ///
    /// # Errors
    ///
    /// The file exists but cannot be read, decoded or validated.
    pub fn load_running(&self) -> Result<Option<Show>, StoreError> {
        match fs::read(self.dir.join("running.show")) {
            Ok(document) => self.read_linked(&document).map(Some),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// The running show of the last run, and a recovery if it did not
    /// load. Nothing is deleted, so a later autosave cannot replace a file
    /// that did not load. The rule:
    ///
    /// 1. `running.show` loads whole: it runs, with no recovery.
    /// 2. No `running.show`, no autosave generation and no damaged file: a
    ///    new data directory. `None`, with no recovery: the host makes a new
    ///    show. (A new show of the operator is written as `running.show`, so
    ///    it never looks like this.)
    /// 3. Else `running.show` did not load or is gone (a start that stopped
    ///    in the middle of a recovery leaves it so). It moves aside to
    ///    `damaged/`, and the newest generation that loads whole runs; a
    ///    generation that does not load moves aside too.
    /// 4. When none loads whole, the newest file that decodes runs (the
    ///    running show, else the newest damaged running show, else a
    ///    generation), with an empty body for each scene whose body or
    ///    target table is missing or does not match its hash.
    /// 5. When none decodes, `None`: the host makes a new show.
    ///
    /// After a recovery the host writes the show that it runs as
    /// `running.show`, so the next start is case 1.
    pub fn recover_running(&self) -> (Option<Show>, Option<Recovery>) {
        let running = self.dir.join("running.show");
        let mut candidates = Vec::new();
        let mut moved = Vec::new();
        let error = match fs::read(&running) {
            Ok(bytes) => match self.read_linked(&bytes) {
                Ok(show) => return (Some(show), None),
                Err(error) => {
                    moved.extend(self.move_aside(&running, "running"));
                    candidates.push(Candidate {
                        generation: None,
                        bytes,
                    });
                    error
                }
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let damaged = self.newest_damaged_running();
                let history = damaged.is_some()
                    || (1..=GENERATIONS)
                        .any(|generation| self.generation_path(generation).exists());
                if !history {
                    return (None, None);
                }
                candidates.extend((damaged.and_then(|path| fs::read(path).ok())).map(|bytes| {
                    Candidate {
                        generation: None,
                        bytes,
                    }
                }));
                StoreError::RunningMissing
            }
            Err(error) => {
                moved.extend(self.move_aside(&running, "running"));
                error.into()
            }
        };
        let mut recovery = Recovery {
            error,
            moved,
            generation: None,
            lost_scenes: Vec::new(),
        };
        for generation in 1..=GENERATIONS {
            let path = self.generation_path(generation);
            let Ok(bytes) = fs::read(&path) else {
                continue;
            };
            if let Ok(show) = self.read_linked(&bytes) {
                recovery.generation = Some(generation);
                return (Some(show), Some(recovery));
            }
            recovery
                .moved
                .extend(self.move_aside(&path, &format!("autosave-{generation}")));
            candidates.push(Candidate {
                generation: Some(generation),
                bytes,
            });
        }
        for candidate in candidates {
            if let Ok((show, lost)) = self.read_repaired(&candidate.bytes) {
                recovery.generation = candidate.generation;
                recovery.lost_scenes = lost;
                return (Some(show), Some(recovery));
            }
        }
        (None, Some(recovery))
    }

    /// The newest `damaged/running-*.show`, by name: the Unix seconds of
    /// its move are in it.
    fn newest_damaged_running(&self) -> Option<PathBuf> {
        let entries = fs::read_dir(self.dir.join("damaged")).ok()?;
        (entries.flatten().map(|entry| entry.path()))
            .filter(|path| {
                (path.file_name().and_then(|name| name.to_str()))
                    .is_some_and(|name| name.starts_with("running-"))
            })
            .max_by_key(|path| {
                let stem = path.file_stem().and_then(|stem| stem.to_str());
                let seconds = stem.and_then(|stem| stem.split('-').nth(1));
                seconds.and_then(|seconds| seconds.parse::<u64>().ok())
            })
    }

    /// Moves `path` to `damaged/<label>-<Unix seconds>.show` (with a count
    /// after the time if that name is taken). `None` if it could not.
    fn move_aside(&self, path: &Path, label: &str) -> Option<PathBuf> {
        let damaged = self.dir.join("damaged");
        fs::create_dir_all(&damaged).ok()?;
        let seconds =
            (SystemTime::now().duration_since(UNIX_EPOCH)).map_or(0, |time| time.as_secs());
        let destination = (0..u32::MAX)
            .map(|count| match count {
                0 => damaged.join(format!("{label}-{seconds}.show")),
                count => damaged.join(format!("{label}-{seconds}-{count}.show")),
            })
            .find(|destination| !destination.exists())?;
        fs::rename(path, &destination).ok()?;
        File::open(&damaged)
            .and_then(|directory| directory.sync_all())
            .ok()?;
        Some(destination)
    }

    /// Writes an encoded show as the running show, atomically.
    ///
    /// # Errors
    ///
    /// [`StoreError::Io`]. A failure before rename leaves the old file intact.
    /// A directory sync failure after rename leaves the new file in place.
    pub fn write_running(&self, document: &[u8]) -> Result<(), StoreError> {
        write_atomic(&self.dir, &self.dir.join("running.show"), document)?;
        Ok(())
    }

    /// Writes the show document `show` as the running show, in the linked
    /// form: each scene body and target table goes to `scenes/` once, by
    /// hash, and the file holds the rest. `written` holds the items that
    /// are on disk already; the storage thread keeps it. With
    /// `generation`, the file also becomes autosave generation 1, and the
    /// older generations move one down; the oldest of [`GENERATIONS`] goes.
    ///
    /// # Errors
    ///
    /// [`StoreError::Io`]. The items are on disk before the file that
    /// names them, and the generations move only after the new one is on
    /// disk.
    pub fn write_autosave(
        &self,
        show: &Show,
        generation: bool,
        written: &mut HashSet<StateRef>,
    ) -> Result<(), StoreError> {
        let mut linked = show.clone();
        let data = linked.scene_data.take();
        let scenes = self.dir.join("scenes");
        let mut new = false;
        for (reference, bytes) in &data {
            if written.contains(reference) {
                continue;
            }
            let path = scene_path(&scenes, reference);
            if !path.exists() {
                let staged = TemporaryDocument::stage(&scenes, bytes)?;
                fs::rename(&staged.path, &path)?;
                new = true;
            }
            written.insert(*reference);
        }
        if new {
            File::open(&scenes)?.sync_all()?;
        }
        let document = cbor::encode(&linked);
        self.write_running(&document)?;
        if generation {
            let autosave = self.dir.join("autosave");
            fs::create_dir_all(&autosave)?;
            let directory = File::open(&autosave)?;
            let staged = TemporaryDocument::stage(&autosave, &document)?;
            for older in (1..GENERATIONS).rev() {
                match fs::rename(self.generation_path(older), self.generation_path(older + 1)) {
                    Err(error) if error.kind() != io::ErrorKind::NotFound => {
                        return Err(error.into());
                    }
                    _ => {}
                }
            }
            fs::rename(&staged.path, self.generation_path(1))?;
            directory.sync_all()?;
        }
        Ok(())
    }

    fn generation_path(&self, generation: u8) -> PathBuf {
        self.dir.join("autosave").join(format!("{generation}.show"))
    }

    /// The autosave generations, newest first, each with the hash of its
    /// file: its identity while the generations move. A file whose start is
    /// not a show is skipped. The storage thread calls it: it reads every
    /// generation whole.
    ///
    /// # Errors
    ///
    /// [`StoreError::Io`] if a generation cannot be read.
    pub fn autosaves(&self) -> Result<Vec<AutosaveEntry>, StoreError> {
        let mut entries = Vec::new();
        for generation in 1..=GENERATIONS {
            let path = self.generation_path(generation);
            let bytes = match fs::read(&path) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            };
            let saved = (fs::metadata(&path)?.modified().ok())
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |time| time.as_secs());
            if let Some(entry) = read_entry(&bytes[..bytes.len().min(ENTRY_BYTES)]) {
                entries.push(AutosaveEntry {
                    generation,
                    name: entry.name,
                    saved,
                    hash: StateRef::of(&bytes).hash,
                });
            }
        }
        Ok(entries)
    }

    /// Reads the autosave generation whose file has `hash`, migrates it and
    /// validates it. It looks at every generation, so a rotation since the
    /// list does not load another show.
    ///
    /// # Errors
    ///
    /// [`StoreError::AutosaveGone`] when no generation has `hash`,
    /// [`StoreError::Document`], [`StoreError::Invalid`] or
    /// [`StoreError::Io`].
    pub fn load_autosave(&self, hash: &StateHash) -> Result<Show, StoreError> {
        for generation in 1..=GENERATIONS {
            match fs::read(self.generation_path(generation)) {
                Ok(bytes) if StateRef::of(&bytes).hash == *hash => {
                    return self.read_linked(&bytes);
                }
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        Err(StoreError::AutosaveGone)
    }

    /// The stored shows, sorted by name, then ID. Each entry comes from
    /// the start of its file only ([`ENTRY_BYTES`]): a list reads no
    /// plug-in state. A file whose start is not a show of this format
    /// version under its own ID, and temporary files, are skipped; a load
    /// checks the whole document.
    ///
    /// # Errors
    ///
    /// [`StoreError::Io`] if the library or a show file cannot be read.
    pub fn list(&self) -> Result<Vec<ShowEntry>, StoreError> {
        let mut shows = Vec::new();
        for entry in fs::read_dir(self.dir.join("shows"))? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().is_none_or(|extension| extension != "show")
                || !entry.file_type()?.is_file()
            {
                continue;
            }
            let mut head = Vec::with_capacity(ENTRY_BYTES);
            File::open(&path)?
                .take(ENTRY_BYTES as u64)
                .read_to_end(&mut head)?;
            if let Some(show) = read_entry(&head)
                && path == self.dir.join("shows").join(format!("{}.show", show.id))
            {
                shows.push(show);
            }
        }
        shows.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        Ok(shows)
    }

    /// Stores `show` in the library under its ID, atomically.
    /// Replaces a stored show with the same ID.
    ///
    /// # Errors
    ///
    /// [`StoreError::Invalid`] or [`StoreError::Io`].
    pub fn save(&self, show: &Show) -> Result<(), StoreError> {
        #[cfg(test)]
        if let Some(slow) = self.slow {
            std::thread::sleep(slow);
        }
        show.validate()?;
        let library = self.dir.join("shows");
        write_atomic(
            &library,
            &library.join(format!("{}.show", show.id)),
            &cbor::encode(show),
        )?;
        Ok(())
    }

    /// Reads the stored show with `id`, migrates it and validates it.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`], [`StoreError::Document`],
    /// [`StoreError::Invalid`] or [`StoreError::Io`].
    pub fn load(&self, id: ShowId) -> Result<Show, StoreError> {
        let path = self.dir.join("shows").join(format!("{id}.show"));
        let document = fs::read(path).map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => StoreError::NotFound(id),
            _ => StoreError::Io(error),
        })?;
        let show = load_document(&document)?;
        if show.id != id {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "stored show ID differs from filename",
            )
            .into());
        }
        Ok(show)
    }

    /// Removes the stored show with `id`. The removal is atomic: the file
    /// is there or it is not.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`] or [`StoreError::Io`].
    pub fn delete(&self, id: ShowId) -> Result<(), StoreError> {
        let library = self.dir.join("shows");
        let directory = File::open(&library)?;
        fs::remove_file(library.join(format!("{id}.show"))).map_err(|error| {
            match error.kind() {
                io::ErrorKind::NotFound => StoreError::NotFound(id),
                _ => StoreError::Io(error),
            }
        })?;
        directory.sync_all()?;
        Ok(())
    }

    /// Renames the stored show with `id`, atomically.
    ///
    /// # Errors
    ///
    /// As [`ShowStore::load`] and [`ShowStore::save`].
    pub fn rename(&self, id: ShowId, name: &str) -> Result<(), StoreError> {
        let mut show = self.load(id)?;
        name.clone_into(&mut show.name);
        self.save(&show)
    }

    /// Validates an uploaded document and stores it in the current format.
    /// A state by reference gets its bytes from `states`, so the stored
    /// file is complete. Returns its ID.
    ///
    /// # Errors
    ///
    /// [`StoreError::Document`], [`StoreError::Invalid`],
    /// [`StoreError::StateNotFound`] for a state by reference that
    /// `states` does not have, or [`StoreError::Io`].
    pub fn store_document(&self, document: &[u8], states: &States) -> Result<ShowId, StoreError> {
        let mut show = load_document(document)?;
        for state in show.states_mut() {
            if let Some(reference) = state.reference()
                && !states.attach(state)
            {
                return Err(StoreError::StateNotFound(reference));
            }
        }
        self.save(&show)?;
        Ok(show.id)
    }

    /// Reads at most [`MAX_CHUNK`] bytes at `offset` from stored show `id`.
    /// An offset equal to the file size gives an empty chunk.
    ///
    /// # Errors
    ///
    /// [`StoreError::NotFound`], [`StoreError::ChunkOrder`] for an offset
    /// past the end, or [`StoreError::Io`].
    pub fn chunk(&self, id: ShowId, offset: u64) -> Result<Chunk, StoreError> {
        let path = self.dir.join("shows").join(format!("{id}.show"));
        let mut file = File::open(path).map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => StoreError::NotFound(id),
            _ => StoreError::Io(error),
        })?;
        let total = file.metadata()?.len();
        let remaining = total.checked_sub(offset).ok_or(StoreError::ChunkOrder)?;
        let size =
            usize::try_from(remaining.min(MAX_CHUNK as u64)).map_err(|_| StoreError::ChunkOrder)?;
        let mut data = vec![0; size];
        file.seek(SeekFrom::Start(offset))?;
        file.read_exact(&mut data)?;
        Ok(Chunk {
            offset,
            total,
            data,
        })
    }
}

impl ShowStore {
    /// Reads a running show or an autosave generation: a show document
    /// whose scene bodies and tables may be in `scenes/` (the linked form
    /// of [`Self::write_autosave`]). Each item from there is checked by
    /// hash and size; then the show loads as [`load_show`] loads a
    /// document.
    fn read_linked(&self, document: &[u8]) -> Result<Show, StoreError> {
        let mut show = lambda_model::decode_show(document).map_err(StoreError::Document)?;
        let scenes = self.dir.join("scenes");
        let bodies: Vec<StateRef> = show.scenes.iter().map(|scene| scene.body).collect();
        for body in bodies {
            read_scene_file(&scenes, &mut show, body)?;
            let table = show.scene_data.scene_data(&body).and_then(body_targets);
            if let Some(table) = table {
                read_scene_file(&scenes, &mut show, table)?;
            }
        }
        show.check_scene_data()?;
        show.validate()?;
        Ok(show)
    }

    /// Reads a running show or a generation as [`Self::read_linked`] does,
    /// but gives each scene whose body or target table is missing or does
    /// not pass its check an empty body, so the rest of the show runs.
    /// Returns the show and those scenes.
    ///
    /// # Errors
    ///
    /// The document does not decode, or the show breaks another rule.
    fn read_repaired(&self, document: &[u8]) -> Result<(Show, Vec<SceneId>), StoreError> {
        let mut show = lambda_model::decode_show(document).map_err(StoreError::Document)?;
        let scenes = self.dir.join("scenes");
        let bodies: Vec<StateRef> = show.scenes.iter().map(|scene| scene.body).collect();
        for body in bodies {
            read_scene_file(&scenes, &mut show, body)?;
            let table = show.scene_data.scene_data(&body).and_then(body_targets);
            if let Some(table) = table {
                read_scene_file(&scenes, &mut show, table)?;
            }
        }
        let lost: Vec<SceneId> = {
            let mut reader = SceneReader::new(&show.scene_data);
            (show.scenes.iter())
                .filter(|scene| reader.checked(scene).is_err())
                .map(|scene| scene.id)
                .collect()
        };
        if !lost.is_empty() {
            let (body, counts) = SceneContent::default().write(&mut show.scene_data)?;
            for scene in &mut show.scenes {
                // Every part of the head that tells what the body holds:
                // the scope editor reads `stored`, lists the counts.
                if lost.contains(&scene.id) {
                    scene.body = body;
                    scene.counts = counts;
                    scene.stored = Some(lambda_model::Stored::default());
                }
            }
        }
        show.check_scene_data()?;
        show.validate()?;
        Ok((show, lost))
    }

    /// Removes each file in `scenes/` that no running show, autosave
    /// generation or damaged file names. The storage thread calls it once
    /// a run, after its first write. A file that does not decode names
    /// nothing; a damaged one keeps its items while it is there.
    pub(super) fn collect_scene_files(&self) -> Result<(), StoreError> {
        let scenes = self.dir.join("scenes");
        let mut files: Vec<PathBuf> = vec![self.dir.join("running.show")];
        files.extend((1..=GENERATIONS).map(|generation| self.generation_path(generation)));
        if let Ok(damaged) = fs::read_dir(self.dir.join("damaged")) {
            files.extend(damaged.flatten().map(|entry| entry.path()));
        }
        let mut named = HashSet::new();
        for file in files {
            let Some(show) =
                (fs::read(&file).ok()).and_then(|bytes| lambda_model::decode_show(&bytes).ok())
            else {
                continue;
            };
            for scene in &show.scenes {
                named.insert(scene_path(&scenes, &scene.body));
                let table = fs::read(scene_path(&scenes, &scene.body))
                    .ok()
                    .and_then(|bytes| body_targets(&bytes));
                named.extend(table.map(|table| scene_path(&scenes, &table)));
            }
        }
        let mut removed = false;
        for entry in fs::read_dir(&scenes)?.flatten() {
            let path = entry.path();
            if !named.contains(&path) {
                fs::remove_file(&path)?;
                removed = true;
            }
        }
        if removed {
            File::open(&scenes)?.sync_all()?;
        }
        Ok(())
    }
}

/// The file of the scene body or table `reference` in `scenes/`: its hash
/// in hex, then its size.
fn scene_path(scenes: &Path, reference: &StateRef) -> PathBuf {
    let hex = (reference.hash.0.iter()).fold(String::new(), |mut hex, byte| {
        let _ = write!(hex, "{byte:02x}");
        hex
    });
    scenes.join(format!("{hex}-{}.scene", reference.size))
}

/// Adds the item `reference` from `scenes/` to the scene data of `show`,
/// unless the show holds it. A file with other bytes is not added, so the
/// show does not load.
fn read_scene_file(scenes: &Path, show: &mut Show, reference: StateRef) -> Result<(), StoreError> {
    if show.scene_data.scene_data(&reference).is_some() {
        return Ok(());
    }
    match fs::read(scene_path(scenes, &reference)) {
        Ok(bytes) if StateRef::of(&bytes) == reference => {
            show.scene_data.put(reference, bytes.into());
            Ok(())
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// The list entry at the start of a show document: a map whose first keys
/// are the format version (0), the ID (1) and the name (2). Every format
/// version that this build reads has them.
fn read_entry(head: &[u8]) -> Option<ShowEntry> {
    let mut d = minicbor::Decoder::new(head);
    d.map().ok()?;
    (d.u8().ok()? == 0).then_some(())?;
    (1..=FORMAT_VERSION)
        .contains(&d.u16().ok()?)
        .then_some(())?;
    (d.u8().ok()? == 1).then_some(())?;
    let id: ShowId = d.decode().ok()?;
    (d.u8().ok()? == 2).then_some(())?;
    let name = d.str().ok()?.to_owned();
    Some(ShowEntry { id, name })
}

pub(super) fn load_document(document: &[u8]) -> Result<Show, StoreError> {
    match load_show(document) {
        Ok(show) => Ok(show),
        Err(LoadError::Invalid(error)) => Err(StoreError::Invalid(error)),
        Err(error) => Err(StoreError::Document(error)),
    }
}

// The guard cleans up a failed write. A process crash may leave a temporary
// file; readers use only the destination name, never temporary files.
pub(super) struct TemporaryDocument {
    pub(super) path: PathBuf,
}

impl TemporaryDocument {
    pub(super) fn stage(directory: &Path, document: &[u8]) -> io::Result<Self> {
        let path = directory.join(format!(".{}.tmp", ShowId::generate()));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        let temporary = Self { path };
        file.write_all(document)?;
        file.sync_all()?;
        Ok(temporary)
    }
}

impl Drop for TemporaryDocument {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

pub(super) fn write_atomic(
    directory: &Path,
    destination: &Path,
    document: &[u8],
) -> io::Result<()> {
    let directory_file = File::open(directory)?;
    let temporary = TemporaryDocument::stage(directory, document)?;
    fs::rename(&temporary.path, destination)?;
    directory_file.sync_all()
}

/// One show or plug-in state upload in progress. The control thread keeps
/// one of each per client.
#[derive(Debug)]
pub struct Upload {
    document: Vec<u8>,
    total: Option<u64>,
    /// The largest total.
    limit: u64,
}

impl Default for Upload {
    /// A show upload: at most [`lambda_protocol::MAX_SHOW_BYTES`].
    fn default() -> Self {
        Self::with_limit(lambda_protocol::MAX_SHOW_BYTES)
    }
}

impl Upload {
    /// The total that the first chunk declared, while the upload runs.
    pub fn total(&self) -> Option<u64> {
        self.total
    }

    /// An upload of at most `limit` bytes.
    pub fn with_limit(limit: u64) -> Self {
        Self {
            document: Vec::new(),
            total: None,
            limit,
        }
    }

    /// Adds the next chunk and returns the document after the last chunk.
    /// The first chunk sets the total; later chunks must follow in order.
    /// An empty chunk is valid only at the end. Completion resets the upload.
    ///
    /// # Errors
    ///
    /// [`StoreError::ChunkOrder`] for an invalid size, total or offset.
    /// An error resets the upload; the next chunk must start at zero.
    /// [`StoreError::Io`] if the document buffer cannot grow.
    pub fn push(&mut self, chunk: Chunk) -> Result<Option<Vec<u8>>, StoreError> {
        let offset = self.document.len() as u64;
        let end = chunk.offset.checked_add(chunk.data.len() as u64);
        if chunk.offset != offset
            || self.total.is_some_and(|total| total != chunk.total)
            || chunk.total > self.limit
            || chunk.data.len() > MAX_CHUNK
            || end.is_none_or(|end| end > chunk.total)
            || usize::try_from(chunk.total).is_err()
            || (chunk.data.is_empty() && chunk.offset != chunk.total)
        {
            self.document.clear();
            self.total = None;
            return Err(StoreError::ChunkOrder);
        }
        if let Err(error) = self.document.try_reserve(chunk.data.len()) {
            self.document.clear();
            self.total = None;
            return Err(io::Error::other(error).into());
        }
        self.total = Some(chunk.total);
        self.document.extend(chunk.data);
        if self.document.len() as u64 == chunk.total {
            self.total = None;
            Ok(Some(std::mem::take(&mut self.document)))
        } else {
            Ok(None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::test_support::{TestStore, show};

    /// A show with one plug-in whose state has `bytes`, attached.
    fn show_with_state(bytes: Vec<u8>) -> Show {
        let mut show = show("Large");
        let mut channel = lambda_model::Channel::new(
            lambda_model::ChannelId::generate(),
            "Keys",
            lambda_dsp::Width::Mono,
        );
        let mut fx = lambda_model::FxInstance::plugin(
            lambda_model::FxId::generate(),
            lambda_dsp::Width::Mono,
            lambda_model::PluginRef {
                class_id: "565354416D7031746F6E650000000000".into(),
                name: "Sampler".into(),
                ..lambda_model::PluginRef::default()
            },
        );
        if let Some(data) = fx.plugin.as_deref_mut() {
            data.state = lambda_model::PluginState::new(bytes);
        }
        channel.inserts[0] = Some(fx.id);
        show.channels.push(channel);
        show.fx.push(fx);
        show
    }

    /// Review finding 11: an uploaded document holds its states' bytes, or
    /// names only states that the engine has; the stored file then holds
    /// the bytes. Else the upload is refused and nothing is stored.
    #[test]
    fn an_uploaded_show_without_its_state_bytes_is_refused() {
        let test = TestStore::new();
        let mut wire = show_with_state(vec![3; 1000]);
        let bytes = wire.states_mut().next().unwrap().detach().unwrap();
        let document = cbor::encode(&wire);
        let reference = StateRef::of(&bytes);
        assert!(matches!(
            test.store.store_document(&document, &States::default()),
            Err(StoreError::StateNotFound(missing)) if missing == reference
        ));
        assert!(test.store.list().unwrap().is_empty());
        let mut states = States::default();
        states.put(bytes.clone());
        assert_eq!(
            test.store.store_document(&document, &states).unwrap(),
            wire.id
        );
        let stored = test.store.load(wire.id).unwrap();
        assert_eq!(stored.states().next().unwrap().bytes(), Some(&bytes));
    }

    /// Review finding 10: a list reads only the start of each file, not its
    /// plug-in states, so a file whose states are damaged still lists (its
    /// load fails).
    #[test]
    fn a_list_reads_only_the_start_of_each_show_file() {
        let test = TestStore::new();
        let large = show_with_state(vec![9; 4 * 1024 * 1024]);
        test.store.save(&large).unwrap();
        let path = test.directory.join(format!("shows/{}.show", large.id));
        let file = OpenOptions::new().write(true).open(&path).unwrap();
        file.set_len(ENTRY_BYTES as u64 * 2).unwrap();
        assert_eq!(
            test.store.list().unwrap(),
            vec![ShowEntry {
                id: large.id,
                name: large.name.clone()
            }]
        );
        assert!(test.store.load(large.id).is_err());
    }

    #[test]
    fn interrupted_temp_write_keeps_previous_running_show() {
        let test = TestStore::new();
        let old = show("Before");
        assert!(test.store.load_running().unwrap().is_none());
        test.store.write_running(&cbor::encode(&old)).unwrap();
        let mut new = old.clone();
        new.name = "After".into();
        let temporary = TemporaryDocument::stage(&test.directory, &cbor::encode(&new)).unwrap();
        // Stop before rename. Even a torn temporary document is not loaded.
        fs::write(&temporary.path, [0xff]).unwrap();
        let reopened = ShowStore::open(&test.directory).unwrap();
        assert_eq!(reopened.load_running().unwrap(), Some(old));
        reopened.write_running(&cbor::encode(&new)).unwrap();
        assert_eq!(reopened.load_running().unwrap(), Some(new));
        drop(temporary);
        // running.show, shows/, presets/ and scenes/.
        assert_eq!(fs::read_dir(&test.directory).unwrap().count(), 4);
    }

    /// A show with one channel and one scene, its body in the show's own
    /// scene data (the document form). The channel fader is `fader_db`, so
    /// two shows have two bodies.
    fn show_with_scene(name: &str, fader_db: f32) -> Show {
        let mut show = show(name);
        let mut channel = lambda_model::Channel::new(
            lambda_model::ChannelId::generate(),
            "Vox",
            lambda_dsp::Width::Mono,
        );
        channel.fader_db = fader_db;
        show.channels.push(channel);
        let scene = show
            .capture_scene(
                SceneId::generate(),
                1,
                "Verse",
                lambda_model::Ramp::ZERO,
                lambda_model::RecallScope::everything(),
            )
            .unwrap();
        show.scenes.push(scene);
        show
    }

    /// Review finding (start): a running show that does not load moves
    /// aside, never deleted, and the newest autosave generation that loads
    /// runs in its place; a generation that does not load moves aside too.
    /// With none left, the host makes a new show.
    #[test]
    fn a_running_show_that_does_not_load_falls_back_to_an_autosave() {
        let test = TestStore::new();
        let (first, second) = (show("First"), show("Second"));
        let mut written = HashSet::new();
        test.store
            .write_autosave(&first, true, &mut written)
            .unwrap();
        test.store
            .write_autosave(&second, true, &mut written)
            .unwrap();
        fs::write(test.directory.join("running.show"), [0xff]).unwrap();
        fs::write(test.directory.join("autosave/1.show"), [0xfe]).unwrap();
        let (running, recovery) = test.store.recover_running();
        let recovery = recovery.unwrap();
        assert_eq!(running, Some(first));
        assert_eq!(recovery.generation, Some(2));
        assert!(matches!(recovery.error, StoreError::Document(_)));
        let kept: Vec<_> = (recovery.moved.iter())
            .map(|path| fs::read(path).unwrap())
            .collect();
        assert_eq!(kept, [vec![0xff], vec![0xfe]]);
        fs::write(test.directory.join("running.show"), [0xfd]).unwrap();
        fs::write(test.directory.join("autosave/2.show"), [0xfc]).unwrap();
        let (running, recovery) = test.store.recover_running();
        assert_eq!(running, None);
        assert_eq!(recovery.unwrap().generation, None);
        assert_eq!(
            fs::read_dir(test.directory.join("damaged"))
                .unwrap()
                .count(),
            4
        );
    }

    /// Review finding D1: a start that stopped after it moved the running
    /// show aside left no `running.show`; the next start skipped the
    /// autosaves and ran an empty show. A missing running show beside
    /// autosaves is a recovery; a new data directory is not.
    #[test]
    fn a_missing_running_show_beside_autosaves_is_recovered() {
        let test = TestStore::new();
        assert!(matches!(test.store.recover_running(), (None, None)));
        let saved = show("Saved");
        (test.store)
            .write_autosave(&saved, true, &mut HashSet::new())
            .unwrap();
        fs::remove_file(test.directory.join("running.show")).unwrap();
        let (running, recovery) = test.store.recover_running();
        let recovery = recovery.unwrap();
        assert_eq!(running, Some(saved));
        assert_eq!(recovery.generation, Some(1));
        assert!(matches!(recovery.error, StoreError::RunningMissing));
    }

    /// Review finding D2: the generations move while a client looks at
    /// their list. A load names the file by hash, so it loads the show the
    /// client picked, or fails when that file is gone.
    #[test]
    fn an_autosave_loads_by_its_hash_after_the_generations_move() {
        let test = TestStore::new();
        let mut written = HashSet::new();
        let first = show("First");
        (test.store)
            .write_autosave(&first, true, &mut written)
            .unwrap();
        let listed = test.store.autosaves().unwrap()[0].hash;
        (test.store)
            .write_autosave(&show("Second"), true, &mut written)
            .unwrap();
        assert_eq!(test.store.autosaves().unwrap()[1].hash, listed);
        assert_eq!(test.store.load_autosave(&listed).unwrap(), first);
        for _ in 0..GENERATIONS {
            (test.store)
                .write_autosave(&show("Newer"), true, &mut written)
                .unwrap();
        }
        assert!(matches!(
            test.store.load_autosave(&listed),
            Err(StoreError::AutosaveGone)
        ));
    }

    /// Review finding D3: a running show whose scene body is missing did
    /// not load, nor did a generation that names the same body, and the
    /// start ran an empty show. Now a generation with its own body loads
    /// (the cleanup of `scenes/` keeps the bodies that generations name);
    /// without one, the show runs with that scene emptied and named.
    #[test]
    fn a_missing_scene_body_falls_back_and_then_empties_that_scene() {
        let test = TestStore::new();
        let mut written = HashSet::new();
        let older = show_with_scene("Older", -10.0);
        (test.store)
            .write_autosave(&older, true, &mut written)
            .unwrap();
        let newer = show_with_scene("Newer", 0.0);
        (test.store)
            .write_autosave(&newer, false, &mut written)
            .unwrap();
        test.store.collect_scene_files().unwrap();
        let scenes = test.directory.join("scenes");
        fs::remove_file(scene_path(&scenes, &newer.scenes[0].body)).unwrap();
        let (running, recovery) = test.store.recover_running();
        assert_eq!(running.map(|show| show.name), Some("Older".to_owned()));
        assert_eq!(recovery.unwrap().generation, Some(1));

        // Now the running show and every generation lack the body.
        let test = TestStore::new();
        (test.store)
            .write_autosave(&newer, true, &mut HashSet::new())
            .unwrap();
        let scenes = test.directory.join("scenes");
        fs::remove_file(scene_path(&scenes, &newer.scenes[0].body)).unwrap();
        let (running, recovery) = test.store.recover_running();
        let (running, recovery) = (running.unwrap(), recovery.unwrap());
        assert_eq!(running.name, "Newer");
        assert_eq!(recovery.lost_scenes, [newer.scenes[0].id]);
        assert_eq!(running.scenes[0].counts.values, 0);
        // Review finding R10: the scope editor reads `stored`; it must
        // not show values that the empty body lacks.
        assert_eq!(
            running.scenes[0].stored,
            Some(lambda_model::Stored::default())
        );
        assert_eq!(running.channels, newer.channels);
    }

    #[test]
    fn chunked_documents_round_trip_and_library_skips_invalid_files() {
        let source = TestStore::new();
        let destination = TestStore::new();
        let mut large = show_with_state(vec![7; MAX_CHUNK * 2 + 17]);
        source.store.save(&large).unwrap();
        let mut upload = Upload::default();
        let mut offset = 0;
        let mut chunks = 0;
        loop {
            let chunk = source.store.chunk(large.id, offset).unwrap();
            assert!(chunk.data.len() <= MAX_CHUNK);
            offset += chunk.data.len() as u64;
            chunks += 1;
            if let Some(document) = upload.push(chunk).unwrap() {
                assert_eq!(document, cbor::encode(&large));
                assert_eq!(
                    destination
                        .store
                        .store_document(&document, &States::default())
                        .unwrap(),
                    large.id
                );
                break;
            }
        }
        assert_eq!(chunks, 3);
        assert!(
            source
                .store
                .chunk(large.id, offset)
                .unwrap()
                .data
                .is_empty()
        );
        assert!(matches!(
            source.store.chunk(large.id, offset + 1),
            Err(StoreError::ChunkOrder)
        ));
        assert_eq!(destination.store.load(large.id).unwrap(), large);
        large.name = "Zulu".into();
        destination.store.save(&large).unwrap();
        let alpha = show("Alpha");
        destination.store.save(&alpha).unwrap();
        fs::write(destination.directory.join("shows/broken.show"), [0xff]).unwrap();
        fs::write(
            destination.directory.join("shows/orphan.tmp"),
            cbor::encode(&large),
        )
        .unwrap();
        assert_eq!(
            destination.store.list().unwrap(),
            vec![
                ShowEntry {
                    id: alpha.id,
                    name: alpha.name
                },
                ShowEntry {
                    id: large.id,
                    name: large.name.clone()
                },
            ]
        );
        assert_eq!(destination.store.load(large.id).unwrap(), large);
        assert!(matches!(
            destination.store.load(ShowId::generate()),
            Err(StoreError::NotFound(_))
        ));
    }

    #[test]
    fn upload_rejects_bad_chunks_and_resets() {
        let first = Chunk {
            offset: 0,
            total: 2,
            data: vec![1],
        };
        let bad = [
            Chunk {
                offset: 0,
                total: 2,
                data: vec![2],
            },
            Chunk {
                offset: 2,
                total: 2,
                data: vec![2],
            },
            Chunk {
                offset: 1,
                total: 3,
                data: vec![2],
            },
            Chunk {
                offset: 1,
                total: 2,
                data: vec![2, 3],
            },
            Chunk {
                offset: 1,
                total: 2,
                data: vec![],
            },
            Chunk {
                offset: 1,
                total: MAX_CHUNK as u64 + 2,
                data: vec![2; MAX_CHUNK + 1],
            },
            Chunk {
                offset: u64::MAX,
                total: u64::MAX,
                data: vec![2],
            },
        ];
        for invalid in bad {
            let mut upload = Upload::default();
            assert!(upload.push(first.clone()).unwrap().is_none());
            assert!(matches!(upload.push(invalid), Err(StoreError::ChunkOrder)));
            let complete = Chunk {
                offset: 0,
                total: 1,
                data: vec![3],
            };
            assert_eq!(upload.push(complete.clone()).unwrap(), Some(vec![3]));
            assert_eq!(upload.push(complete).unwrap(), Some(vec![3]));
        }
        assert_eq!(
            Upload::default()
                .push(Chunk {
                    offset: 0,
                    total: 0,
                    data: Vec::new()
                })
                .unwrap(),
            Some(Vec::new())
        );
    }

    #[test]
    fn invalid_documents_do_not_replace_a_stored_show() {
        let test = TestStore::new();
        let valid = show("Valid");
        test.store.save(&valid).unwrap();
        assert!(matches!(
            test.store.store_document(&[0xff], &States::default()),
            Err(StoreError::Document(_))
        ));
        let mut invalid = valid.clone();
        let channel = lambda_model::Channel::new(
            lambda_model::ChannelId(valid.id.0),
            "Duplicate ID",
            lambda_dsp::Width::Mono,
        );
        invalid.channels.push(channel.clone());
        invalid.channels.push(channel);
        assert!(matches!(
            test.store
                .store_document(&cbor::encode(&invalid), &States::default()),
            Err(StoreError::Invalid(_))
        ));
        assert_eq!(test.store.load(valid.id).unwrap(), valid);
    }
    #[test]
    fn oversized_upload_is_rejected_and_resets_the_upload() {
        let mut upload = Upload::default();
        assert!(
            upload
                .push(Chunk {
                    offset: 0,
                    total: 2,
                    data: vec![1]
                })
                .unwrap()
                .is_none()
        );
        assert!(matches!(
            upload.push(Chunk {
                offset: 1,
                total: lambda_protocol::MAX_SHOW_BYTES + 1,
                data: vec![2]
            }),
            Err(StoreError::ChunkOrder)
        ));
        assert_eq!(
            upload
                .push(Chunk {
                    offset: 0,
                    total: 1,
                    data: vec![3]
                })
                .unwrap(),
            Some(vec![3])
        );
        assert!(matches!(
            upload.push(Chunk {
                offset: 0,
                total: lambda_protocol::MAX_SHOW_BYTES + 1,
                data: vec![1]
            }),
            Err(StoreError::ChunkOrder)
        ));
    }
}
