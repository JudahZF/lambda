//! The `ConMon` packet that carries a [`dt`](crate::dt) body over UDP.
//!
//! Provenance: **capture**. Read from a capture of DT Preamp Control and a DT168 (controller
//! firmware V1.4) on 29 November 2026; every packet of the session fits this layout.
//!
//! - A controller sends a request to the DT's UDP port [`REQUEST_PORT`].
//! - The DT sends the reply to the controller's UDP port [`REPLY_PORT`] (whatever the source
//!   port of the request was), and the same packet to [`REPLY_GROUP`] : [`REPLY_PORT`].
//! - No handshake comes first. The sequence of a request counts up from 0 for each
//!   controller; the DT's replies carry its own counter, so a reply is matched by its body.
//!
//! | Bytes | Field |
//! |---|---|
//! | 0..2 | `ff ff` |
//! | 2..4 | length of the whole packet, big-endian |
//! | 4..6 | sequence, big-endian |
//! | 6..8 | `00 00` |
//! | 8..14 | the sender's MAC address |
//! | 14..16 | `00 00` |
//! | 16..24 | the vendor ID, [`dt::VENDOR_ID`] |
//! | 24.. | the body |

use std::net::Ipv4Addr;

use crate::dt;
use crate::error::{Error, Result};

/// The DT's port for requests.
pub const REQUEST_PORT: u16 = 8700;
/// The controller's port for replies, and the port of [`REPLY_GROUP`].
pub const REPLY_PORT: u16 = 8702;
/// The multicast group that the DT sends every reply to as well.
pub const REPLY_GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 231);

const MAGIC: [u8; 2] = [0xff, 0xff];
const HEADER_LEN: usize = 24;

/// One `ConMon` packet with an A&H body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet {
    /// The sequence.
    pub sequence: u16,
    /// The sender's MAC address.
    pub mac: [u8; 6],
    /// The [`dt`] body.
    pub body: Vec<u8>,
}

impl Packet {
    /// The packet bytes. A DT body is at most 52 bytes; a body too long for the length
    /// field gets the length `0xffff`.
    pub fn encode(&self) -> Vec<u8> {
        let len = u16::try_from(HEADER_LEN + self.body.len()).unwrap_or(u16::MAX);
        let mut out = Vec::with_capacity(HEADER_LEN + self.body.len());
        out.extend(MAGIC);
        out.extend(len.to_be_bytes());
        out.extend(self.sequence.to_be_bytes());
        out.extend([0, 0]);
        out.extend(self.mac);
        out.extend([0, 0]);
        out.extend(dt::VENDOR_ID);
        out.extend(&self.body);
        out
    }

    /// Decodes a packet. Bytes after the length are ignored.
    ///
    /// # Errors
    ///
    /// [`Error::TooShort`], or [`Error::NotAllenHeath`] for a packet without the magic, with
    /// another vendor ID, or with a length that is not the packet's.
    pub fn decode(packet: &[u8]) -> Result<Self> {
        if packet.len() < HEADER_LEN {
            return Err(Error::TooShort {
                need: HEADER_LEN,
                got: packet.len(),
            });
        }
        let len = usize::from(u16::from_be_bytes([packet[2], packet[3]]));
        if packet[0..2] != MAGIC || packet[16..24] != dt::VENDOR_ID || len < HEADER_LEN {
            return Err(Error::NotAllenHeath);
        }
        let body = packet.get(HEADER_LEN..len).ok_or(Error::TooShort {
            need: len,
            got: packet.len(),
        })?;
        let mut mac = [0; 6];
        mac.copy_from_slice(&packet[8..14]);
        Ok(Self {
            sequence: u16::from_be_bytes([packet[4], packet[5]]),
            mac,
            body: body.to_vec(),
        })
    }
}
