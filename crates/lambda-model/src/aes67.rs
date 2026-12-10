//! AES67 streams: receives into the engine's AES67 inputs and sends from its
//! AES67 outputs.
//!
//! The streams run only when the show clock is [`ClockSource::Aes67`]. A show
//! with another clock keeps them, so a clock change does not lose them. The
//! engine has [`AES67_CHANNELS`] AES67 inputs and as many outputs. With the
//! AES67 clock, the patch uses them as its I/O channels, as it uses the
//! Tunnel endpoints with the Tunnel clock.
//!
//! [`ClockSource::Aes67`]: crate::ClockSource::Aes67

use std::net::Ipv4Addr;
use std::num::NonZeroU8;

use lambda_catalogue::SampleRate;
use minicbor::decode::{self, Decoder};
use minicbor::encode::{self, Encoder, Write};
use minicbor::{Decode, Encode};

use crate::control::bounded_u8;
use crate::id::StreamId;
use crate::patch::IoChannel;

/// The AES67 inputs of the engine, and also its AES67 outputs. The same
/// size as the Tunnel endpoints.
pub const AES67_CHANNELS: u16 = 128;

/// The largest RTP payload of a sent packet, in bytes. It keeps a packet in
/// one 1500-byte Ethernet frame.
pub const MAX_PAYLOAD_BYTES: u16 = 1440;

/// The most channels in one sent stream, at any packet time.
pub const MAX_STREAM_CHANNELS: u8 = 64;

/// The bytes of one L24 sample.
const L24_BYTES: u16 = 3;

bounded_u8!(
    /// A PTP domain number, 0 to 127. The default is 0. CDDL `ptp-domain`.
    PtpDomain,
    127
);

/// The packet time of a sent stream. CDDL `packet-time`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum PacketTime {
    /// 1 ms, the AES67 default.
    #[default]
    #[n(0)]
    Ms1,
    /// 125 µs.
    #[n(1)]
    Us125,
}

impl PacketTime {
    /// Every packet time, longest first.
    pub const ALL: [Self; 2] = [Self::Ms1, Self::Us125];

    /// The frames in one packet at `rate`.
    pub const fn frames(self, rate: SampleRate) -> u16 {
        match (self, rate) {
            (Self::Ms1, SampleRate::Hz48000) => 48,
            (Self::Ms1, SampleRate::Hz96000) => 96,
            (Self::Us125, SampleRate::Hz48000) => 6,
            (Self::Us125, SampleRate::Hz96000) => 12,
        }
    }

    /// The most channels of a sent L24 stream at `rate`: the payload stays
    /// within [`MAX_PAYLOAD_BYTES`], and the count within
    /// [`MAX_STREAM_CHANNELS`]. 48 kHz: 10 at 1 ms, 64 at 125 µs. 96 kHz: 5
    /// at 1 ms, 40 at 125 µs.
    pub fn max_channels(self, rate: SampleRate) -> u8 {
        let fit = MAX_PAYLOAD_BYTES / (L24_BYTES * self.frames(rate));
        u8::try_from(fit).map_or(MAX_STREAM_CHANNELS, |fit| fit.min(MAX_STREAM_CHANNELS))
    }
}

/// An IPv4 multicast group. CDDL `ip4`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MulticastGroup(Ipv4Addr);

impl MulticastGroup {
    /// The group `address`, or `None` if it is not a multicast address.
    pub const fn new(address: Ipv4Addr) -> Option<Self> {
        if address.is_multicast() {
            Some(Self(address))
        } else {
            None
        }
    }

    /// The address.
    pub const fn get(self) -> Ipv4Addr {
        self.0
    }
}

impl<C> Encode<C> for MulticastGroup {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), encode::Error<W::Error>> {
        self.0.encode(e, ctx)
    }
}

impl<'b, C> Decode<'b, C> for MulticastGroup {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, decode::Error> {
        let position = d.position();
        Self::new(Ipv4Addr::decode(d, ctx)?)
            .ok_or_else(|| decode::Error::message("not a multicast group").at(position))
    }
}

/// The receive delay D: a receiver plays each sample this long after its
/// media time. 1 µs to 100 ms; the default is 2 ms. CDDL `receive-delay`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ReceiveDelay(u32);

impl ReceiveDelay {
    /// The default: 2 ms, one 1 ms packet plus jitter.
    pub const DEFAULT: Self = Self(2_000);
    /// The largest delay, in microseconds.
    pub const MAX_US: u32 = 100_000;

    /// The delay of `us` microseconds, or `None` outside 1 to
    /// [`Self::MAX_US`].
    pub const fn from_us(us: u32) -> Option<Self> {
        if us >= 1 && us <= Self::MAX_US {
            Some(Self(us))
        } else {
            None
        }
    }

    /// The delay, in microseconds.
    pub const fn us(self) -> u32 {
        self.0
    }

    /// The delay in whole samples at `rate`, rounded up: 96 for the
    /// default at 48 kHz.
    pub fn frames(self, rate: SampleRate) -> u32 {
        let frames = (u64::from(self.0) * u64::from(rate.hz())).div_ceil(1_000_000);
        // At most 100 ms at 96 kHz: 9 600 frames.
        u32::try_from(frames).unwrap_or(u32::MAX)
    }
}

impl Default for ReceiveDelay {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl<C> Encode<C> for ReceiveDelay {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        _: &mut C,
    ) -> Result<(), encode::Error<W::Error>> {
        e.u32(self.0)?.ok()
    }
}

impl<'b, C> Decode<'b, C> for ReceiveDelay {
    fn decode(d: &mut Decoder<'b>, _: &mut C) -> Result<Self, decode::Error> {
        let position = d.position();
        Self::from_us(d.u32()?)
            .ok_or_else(|| decode::Error::message("receive delay is out of range").at(position))
    }
}

/// A subscription to a stream that SAP announces. CDDL `aes67-receive`.
///
/// The channel count comes from the stream's SDP, which the host finds at
/// run time. So validation checks only the first input; the host checks the
/// whole range when it finds the stream (see [`Show::validate`]).
///
/// [`Show::validate`]: crate::Show::validate
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Aes67Receive {
    /// Key 0: the ID.
    #[n(0)]
    pub id: StreamId,
    /// Key 1: the SDP session name (`s=`) of the stream.
    #[n(1)]
    pub session: String,
    /// Key 2: the AES67 input of the stream's first channel. The other
    /// channels take the next inputs.
    #[n(2)]
    pub input: IoChannel,
}

/// A stream that the engine sends and announces by SAP. L24 at the show
/// rate. CDDL `aes67-send`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Aes67Send {
    /// Key 0: the ID.
    #[n(0)]
    pub id: StreamId,
    /// Key 1: the SDP session name. Unique among the show's sends.
    #[n(1)]
    pub session: String,
    /// Key 2: the channel count, at most
    /// [`PacketTime::max_channels`] at the show rate.
    #[n(2)]
    pub channels: NonZeroU8,
    /// Key 3: the AES67 output of the stream's first channel. The other
    /// channels take the next outputs.
    #[n(3)]
    pub output: IoChannel,
    /// Key 4: the packet time.
    #[n(4)]
    pub packet_time: PacketTime,
    /// Key 5: the multicast group. Absent: the host picks a free group in
    /// 239.69.0.0/16.
    #[n(5)]
    pub group: Option<MulticastGroup>,
}

/// The AES67 streams of a show and the receive delay. CDDL `aes67`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Aes67 {
    /// Key 0: the receives.
    #[n(0)]
    pub receives: Vec<Aes67Receive>,
    /// Key 1: the sends.
    #[n(1)]
    pub sends: Vec<Aes67Send>,
    /// Key 2: the receive delay, for every receive.
    #[n(2)]
    pub delay: ReceiveDelay,
}

impl Aes67 {
    /// True if the section holds only defaults. A show leaves such a
    /// section out of its document.
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}
