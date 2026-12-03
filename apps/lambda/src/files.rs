//! Native file dialogs (`rfd`) for show/preset import and export on desktop.

use std::path::PathBuf;

/// Category of file chosen by the operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    /// A full Lambda show package.
    Show,
    /// A strip or plug-in preset file.
    Preset,
}

impl FileKind {
    const fn noun(self) -> &'static str {
        match self {
            Self::Show => "show",
            Self::Preset => "preset",
        }
    }

    const fn extensions(self) -> &'static [&'static str] {
        match self {
            Self::Show => &["lambda", "cbor"],
            Self::Preset => &["lambda-preset", "cbor"],
        }
    }
}

/// Result of a native file open or save dialog.
#[derive(Debug, PartialEq, Eq)]
pub enum FileAnswer {
    /// The operator cancelled the dialog.
    Cancelled,
    /// The file was read from disk.
    Opened {
        /// Base file name selected by the operator.
        name: String,
        /// Raw bytes of the file.
        bytes: Vec<u8>,
    },
    /// The file was written to this path.
    Saved(String),
    /// Reading or writing failed.
    Failed(String),
}

/// Opens a native file picker and reads the chosen show or preset file.
pub fn open_file(kind: FileKind) -> FileAnswer {
    let picked = pollster::block_on(
        rfd::AsyncFileDialog::new()
            .set_title(format!("Import {}", kind.noun()))
            .add_filter(format!("Lambda {}", kind.noun()), kind.extensions())
            .pick_file(),
    );
    let Some(file) = picked else {
        return FileAnswer::Cancelled;
    };
    let path: PathBuf = file.path().to_owned();
    match std::fs::read(&path) {
        Ok(bytes) => FileAnswer::Opened {
            name: file.file_name(),
            bytes,
        },
        Err(error) => FileAnswer::Failed(format!("{} cannot be read: {error}", path.display())),
    }
}

/// Opens a native save dialog and writes `bytes` to the chosen path.
pub fn save_file(kind: FileKind, name: &str, bytes: &[u8]) -> FileAnswer {
    let picked = pollster::block_on(
        rfd::AsyncFileDialog::new()
            .set_title(format!("Export {}", kind.noun()))
            .add_filter(format!("Lambda {}", kind.noun()), kind.extensions())
            .set_file_name(name)
            .save_file(),
    );
    let Some(file) = picked else {
        return FileAnswer::Cancelled;
    };
    let path: PathBuf = file.path().to_owned();
    match std::fs::write(&path, bytes) {
        Ok(()) => FileAnswer::Saved(path.display().to_string()),
        Err(error) => FileAnswer::Failed(format!("{} cannot be written: {error}", path.display())),
    }
}
