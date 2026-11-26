//! The streamed plug-in editor: how an engine shows editors, the picture
//! of a plug-in's window, and the input for it (architecture section 8.9,
//! "Streamed editors").

use lambda_model::FxId;
use minicbor::decode::{Decoder, Error as DecodeError};
use minicbor::{Decode, Encode};

/// How an engine shows plug-in editors. CDDL `editor-mode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum EditorMode {
    /// The editor is a window on the engine's own screen (macOS, when the
    /// window stream did not start).
    #[n(0)]
    Screen,
    /// The engine sends the editor's picture to its clients, and takes their
    /// input for it ([`crate::PluginRequest::Picture`] and
    /// [`crate::PluginRequest::Input`]; Linux, and macOS with the window
    /// off the engine's desktop).
    #[n(1)]
    Stream,
}

/// The most pixel bytes in one [`Picture`]. With the keys, a picture stays
/// below the WebSocket message limit (1 MiB).
pub const MAX_PICTURE_BYTES: usize = 768 * 1024;

/// One window of an editor picture: the editor, or one of its pop-ups (a
/// menu, a drop-down). CDDL `picture-window`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct PictureWindow {
    /// Key 0: the engine's ID of the window.
    #[n(0)]
    pub id: u32,
    /// Key 1: the left edge, in pixels from the left edge of the editor
    /// window. 0 for the editor itself.
    #[n(1)]
    pub x: i16,
    /// Key 2: the top edge, in pixels from the top edge of the editor
    /// window. 0 for the editor itself.
    #[n(2)]
    pub y: i16,
    /// Key 3: the width, in pixels.
    #[n(3)]
    pub width: u16,
    /// Key 4: the height, in pixels.
    #[n(4)]
    pub height: u16,
}

/// New pixels of one rectangle of a window. CDDL `picture-rect`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct PictureRect {
    /// Key 0: the window ([`PictureWindow::id`]).
    #[n(0)]
    pub window: u32,
    /// Key 1: the left edge in the window, in pixels.
    #[n(1)]
    pub x: u16,
    /// Key 2: the top edge in the window, in pixels.
    #[n(2)]
    pub y: u16,
    /// Key 3: the width, in pixels.
    #[n(3)]
    pub width: u16,
    /// Key 4: the height, in pixels.
    #[n(4)]
    pub height: u16,
    /// Key 5: the pixels, rows top to bottom, 3 bytes each (red, green,
    /// blue), compressed with raw DEFLATE (RFC 1951). At most
    /// [`MAX_PICTURE_BYTES`].
    #[cbor(
        n(5),
        encode_with = "minicbor::bytes::encode",
        decode_with = "pixel_data"
    )]
    pub pixels: Vec<u8>,
}

/// Decodes pixel data of at most [`MAX_PICTURE_BYTES`] bytes.
fn pixel_data<Ctx>(d: &mut Decoder<'_>, _: &mut Ctx) -> Result<Vec<u8>, DecodeError> {
    let position = d.position();
    let bytes = d.bytes()?;
    if bytes.len() <= MAX_PICTURE_BYTES {
        Ok(bytes.to_vec())
    } else {
        Err(DecodeError::message("pixel data is larger than the maximum").at(position))
    }
}

/// The picture of a plug-in's editor since the client's last picture: the
/// answer to [`crate::PluginRequest::Picture`]. Also the picture of the
/// screen of the Windows plug-in VM, the answer to
/// [`crate::ScreenRequest::Picture`]: then the screen is its one window.
/// CDDL `picture`.
///
/// A window that is new to the client, or that has a new size, comes with
/// rectangles that cover it all; the client starts it black. A window that
/// is not in the list is gone.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Picture {
    /// Key 0: the plug-in instance. Absent: the screen of the VM.
    #[n(0)]
    pub fx: Option<FxId>,
    /// Key 1: the editor window first, then its pop-ups, bottom to top.
    #[n(1)]
    pub windows: Vec<PictureWindow>,
    /// Key 2: the new pixels. A large change can come in parts: then the
    /// next picture follows at once.
    #[cbor(n(2), default, skip_if = "Vec::is_empty")]
    pub rects: Vec<PictureRect>,
    /// Key 3: true if this client holds the window: only it may send input
    /// ([`crate::PluginRequest::Input`]).
    #[cbor(n(3), default, skip_if = "std::ops::Not::not")]
    pub control: bool,
}

/// A pointer button. CDDL `editor-button`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum EditorButton {
    /// The primary button.
    #[n(0)]
    Left,
    /// The middle button.
    #[n(1)]
    Middle,
    /// The secondary button.
    #[n(2)]
    Right,
}

/// Input for a plug-in's editor. Positions are pixels from the top-left
/// corner of the editor window ([`Picture::windows`], the first); a
/// position over a pop-up reaches the pop-up. During a drag a position can
/// be outside the window. CDDL `editor-input`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(flat)]
pub enum EditorInput {
    /// The pointer moves.
    #[n(0)]
    Move {
        /// Pixels from the left edge.
        #[n(0)]
        x: i16,
        /// Pixels from the top edge.
        #[n(1)]
        y: i16,
    },
    /// A button goes down or up at a position.
    #[n(1)]
    Button {
        /// Pixels from the left edge.
        #[n(0)]
        x: i16,
        /// Pixels from the top edge.
        #[n(1)]
        y: i16,
        /// The button.
        #[n(2)]
        button: EditorButton,
        /// True when it goes down.
        #[n(3)]
        pressed: bool,
    },
    /// The wheel turns at a position, in whole notches; positive is down
    /// and right.
    #[n(2)]
    Scroll {
        /// Pixels from the left edge.
        #[n(0)]
        x: i16,
        /// Pixels from the top edge.
        #[n(1)]
        y: i16,
        /// Notches to the right.
        #[n(2)]
        dx: i16,
        /// Notches down.
        #[n(3)]
        dy: i16,
    },
    /// A key goes down or up, by X keysym (modifiers are keys too, for
    /// example `Shift_L`, 0xffe1).
    #[n(3)]
    Key {
        /// The X keysym, not 0.
        #[n(0)]
        keysym: u32,
        /// True when it goes down.
        #[n(1)]
        pressed: bool,
    },
    /// Typed text, in place of the keys that made it. The engine types at
    /// most 256 bytes of it.
    #[n(4)]
    Text(#[n(0)] String),
}
