//! An installer on its way to the host's Windows plug-in VM
//! (`HostRequest::VmInstall`). The operator drops the file on the VM
//! section of Setup; the session sends it to the engine in chunks
//! ([`Upload`]), and the host runs it in the VM, where its windows show on
//! the VM screen. The UI has no file dialog: it also runs in a browser.

use std::io;
use std::sync::Arc;

use lambda_protocol::{Chunk, HostRequest, MAX_CHUNK, MAX_INSTALLER_BYTES, Request, RequestId};

/// Where the bytes of a dropped file are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallSource {
    /// In memory: a browser gives a dropped file so.
    Bytes(Arc<[u8]>),
    /// A file on this machine.
    #[cfg(not(target_arch = "wasm32"))]
    Path(std::path::PathBuf),
}

/// A file to run in the VM.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installer {
    /// The file name, without a folder.
    pub name: String,
    /// Its bytes.
    pub source: InstallSource,
}

/// How far an upload is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Progress {
    /// The file name.
    pub name: String,
    /// The bytes sent.
    pub sent: u64,
    /// The file size in bytes.
    pub total: u64,
}

enum Reader {
    Bytes(Arc<[u8]>),
    #[cfg(not(target_arch = "wasm32"))]
    File(std::fs::File),
}

/// A file that the session sends, chunk by chunk.
pub(crate) struct Upload {
    reader: Reader,
    pub(crate) progress: Progress,
    /// The request of the last chunk sent: the next ones wait for its
    /// answer.
    pub(crate) asked: Option<RequestId>,
}

impl Upload {
    /// Opens the file of `installer`.
    ///
    /// # Errors
    ///
    /// The file cannot be read.
    pub(crate) fn open(installer: Installer) -> io::Result<Self> {
        let (reader, total) = match installer.source {
            InstallSource::Bytes(bytes) => {
                let total = bytes.len() as u64;
                (Reader::Bytes(bytes), total)
            }
            #[cfg(not(target_arch = "wasm32"))]
            InstallSource::Path(path) => {
                let file = std::fs::File::open(path)?;
                let total = file.metadata()?.len();
                (Reader::File(file), total)
            }
        };
        if total > MAX_INSTALLER_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("the file is larger than {} GiB", MAX_INSTALLER_BYTES >> 30),
            ));
        }
        Ok(Self {
            reader,
            progress: Progress {
                name: installer.name,
                sent: 0,
                total,
            },
            asked: None,
        })
    }

    /// True when every chunk went.
    pub(crate) fn done(&self) -> bool {
        self.progress.sent >= self.progress.total && self.asked.is_some()
    }

    /// The request with the next chunk. An empty file is one empty chunk.
    ///
    /// # Errors
    ///
    /// The file cannot be read, or it is shorter than when it was opened.
    pub(crate) fn next(&mut self) -> io::Result<Request> {
        let Progress { name, sent, total } = &mut self.progress;
        let length = usize::try_from(*total - *sent).map_or(MAX_CHUNK, |left| left.min(MAX_CHUNK));
        let data = match &mut self.reader {
            Reader::Bytes(bytes) => {
                let start = usize::try_from(*sent).unwrap_or(usize::MAX);
                (bytes.get(start..start + length))
                    .ok_or(io::ErrorKind::UnexpectedEof)?
                    .to_vec()
            }
            #[cfg(not(target_arch = "wasm32"))]
            Reader::File(file) => {
                let mut data = vec![0; length];
                io::Read::read_exact(file, &mut data)?;
                data
            }
        };
        let chunk = Chunk {
            offset: *sent,
            total: *total,
            data,
        };
        *sent += length as u64;
        Ok(Request::Host(HostRequest::VmInstall {
            name: name.clone(),
            chunk,
        }))
    }
}
