//! AES67 state for clients: PTP, the streams that SAP announces, and the
//! state and counters of the show's streams.
//!
//! The host report carries the state that changes on events
//! ([`Aes67Report`]). Telemetry carries the values that change all the time
//! ([`Aes67Telemetry`]), as it does for Tunnel.

use std::net::Ipv4Addr;

use lambda_model::{PtpDomain, StreamId};
use minicbor::decode::{self, Decoder};
use minicbor::encode::{self, Encoder, Write};
use minicbor::{Decode, Encode};

/// The state of the host's PTP port. CDDL `ptp-state`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum PtpState {
    /// No lock: the media clock does not run.
    #[n(0)]
    Unlocked,
    /// Locked to the network's grandmaster.
    #[n(1)]
    Following,
    /// The host is the grandmaster.
    #[n(2)]
    Master,
    /// The grandmaster is gone; the media clock runs on its last rate.
    #[n(3)]
    Holdover,
}

/// An IEEE 1588 clock identity. CDDL `clock-identity`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ClockIdentity(pub [u8; 8]);

impl<C> Encode<C> for ClockIdentity {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        _: &mut C,
    ) -> Result<(), encode::Error<W::Error>> {
        e.bytes(&self.0)?.ok()
    }
}

impl<'b, C> Decode<'b, C> for ClockIdentity {
    fn decode(d: &mut Decoder<'b>, _: &mut C) -> Result<Self, decode::Error> {
        let position = d.position();
        <[u8; 8]>::try_from(d.bytes()?)
            .map(Self)
            .map_err(|_| decode::Error::message("clock identity is not 8 bytes").at(position))
    }
}

/// The audio encoding of an announced stream. CDDL `stream-encoding`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum StreamEncoding {
    /// 16-bit linear PCM.
    #[n(0)]
    L16,
    /// 24-bit linear PCM.
    #[n(1)]
    L24,
    /// Another encoding. Lambda does not receive it.
    #[n(2)]
    Other,
}

/// The reference clock that an SDP names (`a=ts-refclk`). CDDL
/// `ref-clock`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(flat)]
pub enum RefClock {
    /// IEEE 1588-2008 PTP.
    #[n(0)]
    Ptp {
        /// The grandmaster.
        #[n(0)]
        grandmaster: ClockIdentity,
        /// The domain.
        #[n(1)]
        domain: PtpDomain,
    },
    /// PTP traceable to a time standard, with no grandmaster named.
    #[n(1)]
    Traceable,
    /// Another reference. Lambda does not receive the stream.
    #[n(2)]
    Other,
}

/// A stream that SAP announces on the network. A client patches one by
/// its session name. CDDL `found-stream`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct FoundStream {
    /// Key 0: the SDP session name (`s=`).
    #[n(0)]
    pub session: String,
    /// Key 1: the sender's address.
    #[n(1)]
    pub source: Ipv4Addr,
    /// Key 2: the destination group.
    #[n(2)]
    pub group: Ipv4Addr,
    /// Key 3: the UDP port.
    #[n(3)]
    pub port: u16,
    /// Key 4: the channel count.
    #[n(4)]
    pub channels: u16,
    /// Key 5: the sample rate, in hertz. Lambda receives only the show
    /// rate.
    #[n(5)]
    pub rate_hz: u32,
    /// Key 6: the encoding.
    #[n(6)]
    pub encoding: StreamEncoding,
    /// Key 7: the packet time, in frames per packet at the stream rate.
    #[n(7)]
    pub packet_frames: u16,
    /// Key 8: the reference clock.
    #[n(8)]
    pub refclk: RefClock,
}

/// The state of one of the show's AES67 streams. CDDL `stream-state`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(flat)]
pub enum StreamState {
    /// A receive that SAP does not announce yet, or a send that has not
    /// started.
    #[n(0)]
    Waiting,
    /// The stream runs.
    #[n(1)]
    Running,
    /// The host does not run the stream, for this reason. For example, a
    /// found receive passes the last AES67 input or runs at another rate.
    #[n(2)]
    Failed(#[n(0)] String),
}

/// The state of one of the show's AES67 streams. CDDL `stream-report`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct StreamReport {
    /// Key 0: the receive or send.
    #[n(0)]
    pub stream: StreamId,
    /// Key 1: its state.
    #[n(1)]
    pub state: StreamState,
}

/// The AES67 state of the host, in the host report. CDDL `aes67-report`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Aes67Report {
    /// Key 0: the PTP state.
    #[n(0)]
    pub ptp: PtpState,
    /// Key 1: the grandmaster. Absent while unlocked.
    #[n(1)]
    pub grandmaster: Option<ClockIdentity>,
    /// Key 2: the streams that SAP announces, without the host's own.
    #[n(2)]
    pub found: Vec<FoundStream>,
    /// Key 3: the state of each of the show's receives and sends.
    #[n(3)]
    pub streams: Vec<StreamReport>,
}

/// The packet counters of one receive since it started. CDDL
/// `stream-counters`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct StreamCounters {
    /// Key 0: the receive.
    #[n(0)]
    pub stream: StreamId,
    /// Key 1: packets received in time.
    #[n(1)]
    pub received: u64,
    /// Key 2: packets that never arrived.
    #[n(2)]
    pub lost: u64,
    /// Key 3: packets that arrived after their play time.
    #[n(3)]
    pub late: u64,
}

/// AES67 values that change all the time, in telemetry. CDDL
/// `aes67-telemetry`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Aes67Telemetry {
    /// Key 0: the offset of the host's clock from the grandmaster, in
    /// nanoseconds. Absent while unlocked or master.
    #[n(0)]
    pub offset_ns: Option<i64>,
    /// Key 1: the counters of each running receive.
    #[n(1)]
    pub receives: Vec<StreamCounters>,
}
