//! A small RFB client (VNC, RFC 6143) for the VM screen: QEMU serves the guest's screen on
//! the Unix socket `vnc.sock`, without a password, because only the engine's user can open
//! the socket.
//!
//! The client asks for raw pixels as red, green, blue and one unused byte, so a rectangle
//! goes into an RGBA picture as it is. It takes the `DesktopSize` pseudo-encoding: Windows
//! changes the screen size while it boots.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use lambda_protocol::{EditorButton, EditorInput};

/// How long the server may take for one step of the handshake.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a write to the server may take. QEMU reads its socket all the time.
const WRITE_TIMEOUT: Duration = Duration::from_millis(200);
/// The largest screen edge that the client takes, in pixels.
pub(super) const MAX_EDGE: u16 = 4096;
/// The most bytes of typed text that one input types (as the window stream).
const MAX_TEXT_BYTES: usize = 256;

const RAW: i32 = 0;
const DESKTOP_SIZE: i32 = -223;

/// What the server sent.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Update {
    /// New pixels of a rectangle: rows of `width × 4` bytes (red, green, blue, unused).
    Pixels {
        x: u16,
        y: u16,
        width: u16,
        height: u16,
        rgbx: Vec<u8>,
    },
    /// The screen has a new size. Its pixels come with the next full update.
    Size { width: u16, height: u16 },
    /// One framebuffer update ended: the client can ask for the next one.
    Done,
}

/// The write side of a connection: update requests and input.
#[derive(Debug)]
pub(super) struct Rfb {
    stream: UnixStream,
    /// The pointer buttons that are down, as the RFB button mask.
    buttons: u8,
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_owned())
}

fn array<const N: usize>(stream: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    stream.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn be16(stream: &mut impl Read) -> io::Result<u16> {
    array(stream).map(u16::from_be_bytes)
}

fn be32(stream: &mut impl Read) -> io::Result<u32> {
    array(stream).map(u32::from_be_bytes)
}

fn skip(stream: &mut impl Read, bytes: u64) -> io::Result<()> {
    let copied = io::copy(&mut stream.take(bytes), &mut io::sink())?;
    if copied == bytes {
        Ok(())
    } else {
        Err(io::ErrorKind::UnexpectedEof.into())
    }
}

impl Rfb {
    /// Connects to the server at `socket` and does the handshake. Returns the write side,
    /// the stream to read the updates from ([`read_update`]) and the screen size.
    ///
    /// # Errors
    ///
    /// The server is not there, wants a password, or does not speak RFB 3.8.
    pub(super) fn connect(socket: &Path) -> io::Result<(Self, UnixStream, (u16, u16))> {
        let mut stream = UnixStream::connect(socket)?;
        stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
        stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
        let version: [u8; 12] = array(&mut stream)?;
        if !version.starts_with(b"RFB 003.008") {
            return Err(invalid("the VNC server does not speak RFB 3.8"));
        }
        stream.write_all(b"RFB 003.008\n")?;
        let [types] = array(&mut stream)?;
        let mut offered = vec![0; usize::from(types)];
        stream.read_exact(&mut offered)?;
        // 1 is "None": no password.
        if !offered.contains(&1) {
            return Err(invalid("the VNC server wants a password"));
        }
        stream.write_all(&[1])?;
        if be32(&mut stream)? != 0 {
            return Err(invalid("the VNC server refused the connection"));
        }
        // Shared: another viewer of the socket stays connected.
        stream.write_all(&[1])?;
        let (width, height) = (be16(&mut stream)?, be16(&mut stream)?);
        skip(&mut stream, 16)?;
        let name = be32(&mut stream)?;
        skip(&mut stream, u64::from(name))?;

        // SetPixelFormat: 32 bits, depth 24, little-endian, true colour, 255 for each
        // of red, green and blue at the shifts 0, 8 and 16.
        let mut hello = vec![0, 0, 0, 0, 32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 0, 8, 16];
        hello.extend([0; 3]);
        // SetEncodings: raw and DesktopSize.
        hello.extend([2, 0, 0, 2]);
        hello.extend(RAW.to_be_bytes());
        hello.extend(DESKTOP_SIZE.to_be_bytes());
        stream.write_all(&hello)?;
        stream.set_read_timeout(None)?;
        let reader = stream.try_clone()?;
        let mut rfb = Self { stream, buttons: 0 };
        rfb.request(false, (width, height))?;
        Ok((rfb, reader, (width, height)))
    }

    /// Asks for the next update of the whole screen: only what changed, or every pixel.
    ///
    /// # Errors
    ///
    /// The connection is gone.
    pub(super) fn request(
        &mut self,
        incremental: bool,
        (width, height): (u16, u16),
    ) -> io::Result<()> {
        let mut message = vec![3, u8::from(incremental), 0, 0, 0, 0];
        message.extend(width.to_be_bytes());
        message.extend(height.to_be_bytes());
        self.stream.write_all(&message)
    }

    fn pointer(&mut self, x: i16, y: i16) -> io::Result<()> {
        let mut message = vec![5, self.buttons];
        message.extend(u16::try_from(x).unwrap_or(0).to_be_bytes());
        message.extend(u16::try_from(y).unwrap_or(0).to_be_bytes());
        self.stream.write_all(&message)
    }

    fn key(&mut self, keysym: u32, pressed: bool) -> io::Result<()> {
        let mut message = vec![4, u8::from(pressed), 0, 0];
        message.extend(keysym.to_be_bytes());
        self.stream.write_all(&message)
    }

    /// Sends `input` to the guest. A wheel notch is a click of button 4 to 7; typed text
    /// is a key press and release for each character.
    ///
    /// # Errors
    ///
    /// The connection is gone.
    pub(super) fn input(&mut self, input: EditorInput) -> io::Result<()> {
        match input {
            EditorInput::Move { x, y } => self.pointer(x, y),
            EditorInput::Button {
                x,
                y,
                button,
                pressed,
            } => {
                let bit = match button {
                    EditorButton::Left => 1,
                    EditorButton::Middle => 2,
                    EditorButton::Right => 4,
                };
                self.buttons = if pressed {
                    self.buttons | bit
                } else {
                    self.buttons & !bit
                };
                self.pointer(x, y)
            }
            EditorInput::Scroll { x, y, dx, dy } => {
                // Buttons 4 and 5 are up and down, 6 and 7 left and right.
                let notches = [
                    (dy.unsigned_abs(), if dy < 0 { 8 } else { 16 }),
                    (dx.unsigned_abs(), if dx < 0 { 32 } else { 64 }),
                ];
                for (count, bit) in notches {
                    for _ in 0..count.min(8) {
                        self.buttons |= bit;
                        self.pointer(x, y)?;
                        self.buttons &= !bit;
                        self.pointer(x, y)?;
                    }
                }
                Ok(())
            }
            EditorInput::Key { keysym: 0, .. } => Ok(()),
            EditorInput::Key { keysym, pressed } => self.key(keysym, pressed),
            EditorInput::Text(text) => {
                let end = (0..=MAX_TEXT_BYTES.min(text.len()))
                    .rev()
                    .find(|end| text.is_char_boundary(*end))
                    .unwrap_or(0);
                for character in text[..end].chars() {
                    // Latin-1 has its own keysyms; the rest is 0x0100_0000 + the code point.
                    let code = u32::from(character);
                    let keysym = match code {
                        0x20..=0x7e | 0xa0..=0xff => code,
                        0x0a | 0x0d => 0xff0d,
                        0x09 => 0xff09,
                        _ => 0x0100_0000 + code,
                    };
                    self.key(keysym, true)?;
                    self.key(keysym, false)?;
                }
                Ok(())
            }
        }
    }
}

impl Drop for Rfb {
    /// Closes the socket, so the thread that reads the updates ends.
    fn drop(&mut self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }
}

/// Reads one server message from `stream` and gives each part of it to `take`. It waits
/// for the message.
///
/// # Errors
///
/// The connection is gone, or the server sent what the client did not ask for.
pub(super) fn read_update(stream: &mut impl Read, mut take: impl FnMut(Update)) -> io::Result<()> {
    match array::<1>(stream)?[0] {
        0 => {
            skip(stream, 1)?;
            for _ in 0..be16(stream)? {
                let (x, y) = (be16(stream)?, be16(stream)?);
                let (width, height) = (be16(stream)?, be16(stream)?);
                let encoding = i32::from_be_bytes(array(stream)?);
                if width > MAX_EDGE || height > MAX_EDGE {
                    return Err(invalid("a VNC rectangle is too large"));
                }
                match encoding {
                    RAW => {
                        let mut rgbx = vec![0; usize::from(width) * usize::from(height) * 4];
                        stream.read_exact(&mut rgbx)?;
                        take(Update::Pixels {
                            x,
                            y,
                            width,
                            height,
                            rgbx,
                        });
                    }
                    DESKTOP_SIZE => take(Update::Size { width, height }),
                    _ => return Err(invalid("an unknown VNC encoding")),
                }
            }
            take(Update::Done);
            Ok(())
        }
        // SetColourMapEntries: the first colour, then 6 bytes for each colour.
        1 => {
            skip(stream, 3)?;
            let colours = be16(stream)?;
            skip(stream, u64::from(colours) * 6)
        }
        // Bell.
        2 => Ok(()),
        // ServerCutText: the guest's clipboard. Not used.
        3 => {
            skip(stream, 3)?;
            let length = be32(stream)?;
            skip(stream, u64::from(length))
        }
        _ => Err(invalid("an unknown VNC message")),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;

    use super::*;

    /// A VNC server of one connection, as QEMU's: the handshake for a `width` × `height`
    /// screen. Returns the connection after the client's first update request.
    pub(in crate::plugins::vm) fn serve(
        listener: &UnixListener,
        (width, height): (u16, u16),
    ) -> UnixStream {
        let (mut stream, _) = listener.accept().unwrap();
        stream.write_all(b"RFB 003.008\n").unwrap();
        assert_eq!(&array::<12>(&mut stream).unwrap(), b"RFB 003.008\n");
        stream.write_all(&[1, 1]).unwrap();
        assert_eq!(array::<1>(&mut stream).unwrap(), [1], "security: none");
        stream.write_all(&0_u32.to_be_bytes()).unwrap();
        assert_eq!(array::<1>(&mut stream).unwrap(), [1], "shared");
        let mut init = Vec::new();
        init.extend(width.to_be_bytes());
        init.extend(height.to_be_bytes());
        init.extend([0; 16]);
        init.extend(4_u32.to_be_bytes());
        init.extend(b"QEMU");
        stream.write_all(&init).unwrap();
        let format: [u8; 20] = array(&mut stream).unwrap();
        assert_eq!(
            format[4..8],
            [32, 24, 0, 1],
            "32 bits, little-endian, true colour"
        );
        assert_eq!(format[14..17], [0, 8, 16], "red first");
        let encodings: [u8; 12] = array(&mut stream).unwrap();
        assert_eq!(encodings[..4], [2, 0, 0, 2]);
        let mut first = vec![3, 0, 0, 0, 0, 0];
        first.extend(width.to_be_bytes());
        first.extend(height.to_be_bytes());
        assert_eq!(
            array::<10>(&mut stream).unwrap().as_slice(),
            first,
            "a full update"
        );
        stream
    }

    /// A framebuffer update of one raw rectangle of one colour.
    pub(in crate::plugins::vm) fn raw_update(
        (x, y, width, height): (u16, u16, u16, u16),
        rgb: [u8; 3],
    ) -> Vec<u8> {
        let mut update = vec![0, 0, 0, 1];
        for value in [x, y, width, height] {
            update.extend(value.to_be_bytes());
        }
        update.extend(RAW.to_be_bytes());
        for _ in 0..usize::from(width) * usize::from(height) {
            update.extend([rgb[0], rgb[1], rgb[2], 0]);
        }
        update
    }

    pub(in crate::plugins::vm) fn socket(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("lambda-{name}-{}.sock", uuid::Uuid::now_v7()))
    }

    /// The wire format against a server that checks every byte of the handshake: pixels
    /// and a new screen size come as updates, other server messages are skipped, and input
    /// goes out as RFB pointer and key events.
    #[test]
    fn the_client_reads_updates_and_sends_input_as_rfb() {
        let path = socket("rfb");
        let listener = UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            let mut stream = serve(&listener, (4, 2));
            // A bell and a clipboard text before the update: both are skipped.
            stream
                .write_all(&[2, 3, 0, 0, 0, 0, 0, 0, 2, b'h', b'i'])
                .unwrap();
            stream
                .write_all(&raw_update((1, 0, 2, 1), [9, 8, 7]))
                .unwrap();
            let mut resize = vec![0, 0, 0, 1, 0, 0, 0, 0];
            resize.extend(8_u16.to_be_bytes());
            resize.extend(6_u16.to_be_bytes());
            resize.extend(DESKTOP_SIZE.to_be_bytes());
            stream.write_all(&resize).unwrap();
            let mut input = Vec::new();
            stream.read_to_end(&mut input).unwrap();
            input
        });

        let (mut rfb, mut reader, size) = Rfb::connect(&path).unwrap();
        assert_eq!(size, (4, 2));
        let mut updates = Vec::new();
        while updates.len() < 4 {
            read_update(&mut reader, |update| updates.push(update)).unwrap();
        }
        assert_eq!(
            updates,
            [
                Update::Pixels {
                    x: 1,
                    y: 0,
                    width: 2,
                    height: 1,
                    rgbx: vec![9, 8, 7, 0, 9, 8, 7, 0],
                },
                Update::Done,
                Update::Size {
                    width: 8,
                    height: 6
                },
                Update::Done,
            ]
        );

        let button = |pressed| EditorInput::Button {
            x: 3,
            y: 1,
            button: EditorButton::Right,
            pressed,
        };
        rfb.input(button(true)).unwrap();
        rfb.input(EditorInput::Move { x: 300, y: -5 }).unwrap();
        rfb.input(button(false)).unwrap();
        let scroll = EditorInput::Scroll {
            x: 0,
            y: 0,
            dx: 0,
            dy: -1,
        };
        rfb.input(scroll).unwrap();
        rfb.input(EditorInput::Key {
            keysym: 0xffe1,
            pressed: true,
        })
        .unwrap();
        rfb.input(EditorInput::Text("é\n".into())).unwrap();
        drop(rfb);
        let pointer = |mask: u8, x: u16, y: u16| {
            let (x, y) = (x.to_be_bytes(), y.to_be_bytes());
            [5, mask, x[0], x[1], y[0], y[1]]
        };
        let key = |down: u8, keysym: u32| {
            let sym = keysym.to_be_bytes();
            [4, down, 0, 0, sym[0], sym[1], sym[2], sym[3]]
        };
        let mut expected = Vec::new();
        expected.extend(pointer(4, 3, 1));
        // The right button stays down in a move; a position left of or over the screen is 0.
        expected.extend(pointer(4, 300, 0));
        expected.extend(pointer(0, 3, 1));
        expected.extend(pointer(8, 0, 0));
        expected.extend(pointer(0, 0, 0));
        expected.extend(key(1, 0xffe1));
        for keysym in [0xe9, 0xff0d] {
            expected.extend(key(1, keysym));
            expected.extend(key(0, keysym));
        }
        assert_eq!(server.join().unwrap(), expected);
        std::fs::remove_file(path).unwrap();
    }
}
