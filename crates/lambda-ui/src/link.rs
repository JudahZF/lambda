//! The engine link: how the UI reaches an engine.
//!
//! The desktop app adapts a `lambda-host` client handle (in-process) or a
//! remote WebSocket connection to [`EngineLink`]. Both carry the same typed
//! messages. `lambda-ui` does not depend on the host or the engine.
//! [`FileLink`] reaches the operator's files in the same way, so the UI has
//! no platform code.

use lambda_protocol::{ClientMessage, EngineMessage};

use crate::connect::ConnectError;

/// The state of a link.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkState {
    /// The link is opening. Messages cannot go yet.
    Connecting,
    /// The link is open. The engine reads what the client sends.
    Connected,
    /// The link is closed. A remote link may open again later.
    Disconnected,
}

/// The link is not open, so the message did not go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkClosed;

impl std::fmt::Display for LinkClosed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the engine link is closed")
    }
}

impl std::error::Error for LinkClosed {}

/// A connection to one engine. The UI thread calls it once per frame; no
/// call may block.
///
/// When the state changes to [`LinkState::Connected`], the UI sends a
/// hello and subscribes again. So a link that reconnects needs no other
/// signal.
pub trait EngineLink {
    /// Sends a message to the engine.
    ///
    /// # Errors
    ///
    /// [`LinkClosed`] when the link is not connected.
    fn send(&mut self, message: ClientMessage) -> Result<(), LinkClosed>;

    /// Takes the next message from the engine, if one is waiting.
    fn poll(&mut self) -> Option<EngineMessage>;

    /// The current state.
    fn state(&self) -> LinkState;

    /// Why the link closed or did not open, if it failed. A link that
    /// cannot fail keeps the default.
    fn failure(&self) -> Option<ConnectError> {
        None
    }

    /// How many times the link opened. A change means a new link to say
    /// hello on, also when the state never left `Connected` between two
    /// calls. A link that does not reopen by itself keeps the default.
    fn opens(&self) -> u32 {
        0
    }

    /// True if this process hosts the engine, so the app can restart it.
    /// A remote link keeps the default.
    fn is_local(&self) -> bool {
        false
    }
}

/// What a [`FileLink`] did with the last open or save.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileAnswer {
    /// The operator chose a file to open: its name and bytes.
    Opened {
        /// The file name, without a folder.
        name: String,
        /// The bytes.
        bytes: Vec<u8>,
    },
    /// The file is saved; where, in words.
    Saved(String),
    /// The operator closed the dialog.
    Cancelled,
    /// The file could not be read or written, for this reason.
    Failed(String),
}

/// What a file of [`FileLink::open`] and [`FileLink::save`] holds: it sets
/// the dialog's title and file types.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    /// A show document (`.show`).
    Show,
    /// A preset file (`.presets`), or one preset of an engine's store
    /// (`.preset`).
    Presets,
}

impl FileKind {
    /// The file extensions, without the dot; a save uses the first.
    pub const fn extensions(self) -> &'static [&'static str] {
        match self {
            Self::Show => &["show"],
            Self::Presets => &["presets", "preset"],
        }
    }

    /// What the file holds, in words: `show`, `presets`.
    pub const fn noun(self) -> &'static str {
        match self {
            Self::Show => "show",
            Self::Presets => "presets",
        }
    }
}

/// Files on the operator's machine, for the export and import of shows and
/// presets. The desktop app uses the system file dialogs; the web app a
/// browser download and a file input. As [`EngineLink`], no call may
/// block: the answer comes in a later frame.
pub trait FileLink {
    /// Asks the operator for a file of `kind` to open. A new call replaces
    /// one that waits.
    fn open(&mut self, kind: FileKind);

    /// Gives `bytes` to the operator to keep as a file of `kind`, named
    /// `name` unless they choose another name.
    fn save(&mut self, kind: FileKind, name: &str, bytes: Vec<u8>);

    /// The answer to the last [`Self::open`] or [`Self::save`], once.
    fn poll(&mut self) -> Option<FileAnswer>;

    /// True if the link moves files in parts ([`Self::create`],
    /// [`Self::choose`]), for files too large to hold in memory. The
    /// default has no such transfers.
    fn transfers(&self) -> bool {
        false
    }

    /// The largest file that [`Self::create`] takes, if it holds the file
    /// in memory (a browser download). `None`: any size.
    fn create_limit(&self) -> Option<u64> {
        None
    }

    /// Asks the operator where to keep a file of `size` bytes, named
    /// `name` unless they choose another name, to write in parts with
    /// [`Self::append`]. Answer: [`TransferAnswer::Ready`]. A new transfer
    /// replaces the one that runs.
    fn create(&mut self, name: &str, size: u64) {
        let _ = (name, size);
    }

    /// Adds the next part to the file of [`Self::create`]. After its last
    /// byte the answer is [`TransferAnswer::Saved`].
    fn append(&mut self, bytes: Vec<u8>) {
        let _ = bytes;
    }

    /// Asks the operator for a file to send in parts, with one of
    /// `extensions`. Answer: [`TransferAnswer::Chosen`].
    fn choose(&mut self, extensions: &[&str]) {
        let _ = extensions;
    }

    /// Asks for at most `len` bytes of the chosen file from `offset`.
    /// Answer: [`TransferAnswer::Read`].
    fn read(&mut self, offset: u64, len: usize) {
        let _ = (offset, len);
    }

    /// Ends the transfer that runs. A file of [`Self::create`] that is not
    /// complete is removed.
    fn cancel(&mut self) {}

    /// The next answer of the transfer that runs, once.
    fn poll_transfer(&mut self) -> Option<TransferAnswer> {
        None
    }
}

/// What a [`FileLink`] did with a step of a transfer in parts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransferAnswer {
    /// The operator chose where to keep the file of `create`: its parts
    /// can come.
    Ready,
    /// The file of `create` has every byte; where it is, in words.
    Saved(String),
    /// The operator chose a file to send: its name and size in bytes.
    Chosen {
        /// The file name, without a folder.
        name: String,
        /// The size in bytes.
        size: u64,
    },
    /// The bytes that `read` asked for.
    Read(Vec<u8>),
    /// The operator closed the dialog.
    Cancelled,
    /// The file could not be read or written, for this reason.
    Failed(String),
}
