//! Installers for the VM (`HostRequest::VmInstall`): the host keeps the file that a client
//! sends in chunks, then the supervisor copies it to the guest and runs it there
//! ([`super::VmHost::install`]).

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use lambda_protocol::{Chunk, Failure, MAX_INSTALLER_BYTES};

/// The longest file name, in bytes.
const MAX_NAME: usize = 128;

/// The file that a client sends, while its chunks come.
#[derive(Debug)]
pub(crate) struct Spool {
    name: String,
    path: PathBuf,
    file: File,
    written: u64,
    total: u64,
}

impl Spool {
    /// Takes the next chunk of the file `name` into the directory `dir`. Offset 0 starts a
    /// new file in place of one that did not end. Returns the path of the whole file after
    /// its last chunk.
    ///
    /// # Errors
    ///
    /// [`Failure::ChunkOrder`] for a chunk out of order, a name that is not a plain file
    /// name, or a file that is too large; [`Failure::Storage`] if a write failed. The file
    /// that did not end is gone then.
    pub(crate) fn push(
        spool: &mut Option<Self>,
        dir: &Path,
        name: &str,
        chunk: &Chunk,
    ) -> Result<Option<PathBuf>, Failure> {
        if chunk.offset == 0 {
            Self::discard(spool);
            let plain = !name.is_empty()
                && name.len() <= MAX_NAME
                && !matches!(name, "." | "..")
                && !name.contains(['/', '\\', ':']);
            if !plain || chunk.total > MAX_INSTALLER_BYTES {
                return Err(Failure::ChunkOrder);
            }
            let path = dir.join(name);
            let file = std::fs::create_dir_all(dir)
                .and_then(|()| File::create(&path))
                .map_err(|_| Failure::Storage)?;
            *spool = Some(Self {
                name: name.to_owned(),
                path,
                file,
                written: 0,
                total: chunk.total,
            });
        }
        let length = chunk.data.len() as u64;
        let fits = spool.as_ref().is_some_and(|spool| {
            spool.name == name
                && spool.written == chunk.offset
                && spool.total == chunk.total
                && spool.written + length <= spool.total
        });
        let Some(open) = spool.as_mut().filter(|_| fits) else {
            Self::discard(spool);
            return Err(Failure::ChunkOrder);
        };
        if open.file.write_all(&chunk.data).is_err() {
            Self::discard(spool);
            return Err(Failure::Storage);
        }
        open.written += length;
        if open.written < open.total {
            return Ok(None);
        }
        Ok(spool.take().map(|whole| whole.path))
    }

    /// Ends a file that did not get all its chunks.
    fn discard(spool: &mut Option<Self>) {
        if let Some(spool) = spool.take() {
            let _ = std::fs::remove_file(spool.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(offset: u64, total: u64, data: &[u8]) -> Chunk {
        Chunk {
            offset,
            total,
            data: data.to_vec(),
        }
    }

    /// The chunks of a file make the file; a chunk out of order, a name with a folder and
    /// a file that is too large are refused, and what came before them is deleted.
    #[test]
    fn chunks_in_order_make_the_file_and_a_wrong_chunk_ends_it() {
        let dir = std::env::temp_dir().join(format!("lambda-spool-{}", uuid::Uuid::now_v7()));
        let mut spool = None;
        let push = |spool: &mut Option<Spool>, name: &str, chunk: Chunk| {
            Spool::push(spool, &dir, name, &chunk)
        };

        assert_eq!(push(&mut spool, "Setup.exe", chunk(0, 5, b"abc")), Ok(None));
        let whole = push(&mut spool, "Setup.exe", chunk(3, 5, b"de")).unwrap();
        let whole = whole.expect("the last chunk ends the file");
        assert_eq!(std::fs::read(&whole).unwrap(), b"abcde");
        assert!(spool.is_none());

        // A gap: the file that did not end is gone, and the next chunk has no file.
        assert_eq!(push(&mut spool, "Other.exe", chunk(0, 9, b"abc")), Ok(None));
        let refused = Err(Failure::ChunkOrder);
        assert_eq!(push(&mut spool, "Other.exe", chunk(4, 9, b"de")), refused);
        assert!(!dir.join("Other.exe").exists());
        assert_eq!(push(&mut spool, "Other.exe", chunk(3, 9, b"de")), refused);

        assert_eq!(push(&mut spool, "../Setup.exe", chunk(0, 1, b"a")), refused);
        assert_eq!(push(&mut spool, "C:Setup.exe", chunk(0, 1, b"a")), refused);
        let large = chunk(0, MAX_INSTALLER_BYTES + 1, b"a");
        assert_eq!(push(&mut spool, "Setup.exe", large), refused);
        // More bytes than the file's size.
        assert_eq!(push(&mut spool, "Setup.exe", chunk(0, 2, b"abc")), refused);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
