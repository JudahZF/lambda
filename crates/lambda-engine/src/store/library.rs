//! The show store directory: the running show and the show library.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use lambda_model::cbor::CborError;
use lambda_model::{
    FORMAT_VERSION, LoadError, MAX_TEXT_BYTES, ModelError, PresetError, PresetId, Show, ShowId,
    StateRef, cbor, load_show,
};
use lambda_protocol::{Chunk, Failure, MAX_CHUNK, ShowEntry};

use super::{PresetStore, States};

/// The bytes at the start of a show file that hold its list entry: the
/// format version, the ID and the name, which has at most
/// [`MAX_TEXT_BYTES`].
const ENTRY_BYTES: usize = MAX_TEXT_BYTES + 64;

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
}

impl StoreError {
    /// The protocol failure to report for this error.
    pub fn failure(&self) -> Failure {
        match self {
            Self::Io(_) | Self::NoStore => Failure::Storage,
            Self::NotFound(_) => Failure::ShowNotFound,
            Self::Document(_) | Self::Invalid(_) | Self::PresetDocument(_) | Self::Preset(_) => {
                Failure::BadDocument
            }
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
        Ok(Self { dir })
    }

    /// The preset store of this directory: `presets/`.
    pub fn presets(&self) -> PresetStore {
        PresetStore::at(self.dir.join("presets"))
    }

    /// The running show of the last run, or `None` if there is none.
    ///
    /// # Errors
    ///
    /// The file exists but cannot be read, decoded or validated.
    pub fn load_running(&self) -> Result<Option<Show>, StoreError> {
        match fs::read(self.dir.join("running.show")) {
            Ok(document) => decode_show(&document).map(Some),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// Writes an encoded show as the running show, atomically.
    /// The storage thread calls it.
    ///
    /// # Errors
    ///
    /// [`StoreError::Io`]. A failure before rename leaves the old file intact.
    /// A directory sync failure after rename leaves the new file in place.
    pub fn write_running(&self, document: &[u8]) -> Result<(), StoreError> {
        write_atomic(&self.dir, &self.dir.join("running.show"), document)?;
        Ok(())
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
        let show = decode_show(&document)?;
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
        let mut show = decode_show(document)?;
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

/// The list entry at the start of a show document: a map whose first keys
/// are the format version (0), the ID (1) and the name (2).
fn read_entry(head: &[u8]) -> Option<ShowEntry> {
    let mut d = minicbor::Decoder::new(head);
    d.map().ok()?;
    (d.u8().ok()? == 0).then_some(())?;
    (d.u16().ok()? == FORMAT_VERSION).then_some(())?;
    (d.u8().ok()? == 1).then_some(())?;
    let id: ShowId = d.decode().ok()?;
    (d.u8().ok()? == 2).then_some(())?;
    let name = d.str().ok()?.to_owned();
    Some(ShowEntry { id, name })
}

fn decode_show(document: &[u8]) -> Result<Show, StoreError> {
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
        // running.show, shows/ and presets/.
        assert_eq!(fs::read_dir(&test.directory).unwrap().count(), 3);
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
