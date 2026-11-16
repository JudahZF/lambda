//! The framing: a 4-byte big-endian length, then that many bytes of one
//! CBOR map, at most [`MAX_MESSAGE_BYTES`].

use std::fmt;
use std::io::{self, ErrorKind, Read, Write};

use crate::message::{MAX_MESSAGE_BYTES, Message, PROTOCOL};

/// An error of the framing or of a message.
#[derive(Debug)]
pub enum Error {
    /// The input closed, at a message boundary or inside a message.
    End,
    /// A message is longer than [`MAX_MESSAGE_BYTES`]: its length. The
    /// framing is lost.
    TooLong(u64),
    /// The bytes of a message are not one CBOR map with a kind. The reader
    /// stops.
    NotCbor,
    /// A message of a known kind does not match the schema. The framing
    /// holds: a reader drops the message.
    Invalid(String),
    /// An I/O error of the pipe.
    Io(io::Error),
    /// The driver's `make` failed: the reason.
    Start(String),
    /// The host's hello does not list this crate's protocol number: the
    /// numbers that it lists. The driver writes to no box.
    Protocol(Vec<u32>),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::End => write!(f, "the input closed"),
            Self::TooLong(len) => {
                write!(f, "a message of {len} bytes, more than {MAX_MESSAGE_BYTES}")
            }
            Self::NotCbor => write!(f, "a message that is not one CBOR map"),
            Self::Invalid(why) => write!(f, "a message that does not match the schema: {why}"),
            Self::Io(error) => write!(f, "{error}"),
            Self::Start(why) => write!(f, "the driver could not start: {why}"),
            Self::Protocol(theirs) => write!(
                f,
                "the host supports protocols {theirs:?}, and this driver speaks protocol {PROTOCOL}"
            ),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        if error.kind() == ErrorKind::UnexpectedEof {
            Self::End
        } else {
            Self::Io(error)
        }
    }
}

/// Reads the bytes of one message.
///
/// # Errors
///
/// [`Error::End`] when the input closes, [`Error::TooLong`] for a length
/// above the limit (the bytes are not read), and [`Error::Io`].
pub fn read_frame(reader: &mut impl Read) -> Result<Vec<u8>, Error> {
    let mut head = [0; 4];
    reader.read_exact(&mut head)?;
    let len = u32::from_be_bytes(head);
    let len = usize::try_from(len)
        .ok()
        .filter(|len| *len <= MAX_MESSAGE_BYTES)
        .ok_or(Error::TooLong(u64::from(len)))?;
    let mut bytes = vec![0; len];
    reader.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// Writes the bytes of one message with its length, in one write, and
/// flushes.
///
/// # Errors
///
/// [`Error::TooLong`] for more than [`MAX_MESSAGE_BYTES`] (nothing is
/// written), and [`Error::Io`].
pub fn write_frame(writer: &mut impl Write, bytes: &[u8]) -> Result<(), Error> {
    let len = u32::try_from(bytes.len())
        .ok()
        .filter(|_| bytes.len() <= MAX_MESSAGE_BYTES)
        .ok_or(Error::TooLong(bytes.len() as u64))?;
    let mut frame = Vec::with_capacity(bytes.len() + 4);
    frame.extend_from_slice(&len.to_be_bytes());
    frame.extend_from_slice(bytes);
    writer.write_all(&frame)?;
    writer.flush()?;
    Ok(())
}

/// Reads one message. `None`: a kind that is not known, which the reader
/// ignores.
///
/// # Errors
///
/// As [`read_frame`] and [`Message::decode`].
pub fn read_message<M: Message>(reader: &mut impl Read) -> Result<Option<M>, Error> {
    M::decode(&read_frame(reader)?)
}

/// Writes one message.
///
/// # Errors
///
/// As [`write_frame`].
pub fn write_message<M: Message>(writer: &mut impl Write, message: &M) -> Result<(), Error> {
    write_frame(writer, &message.encode())
}
