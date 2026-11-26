//! Engine capabilities: what an engine runs and what it admits.

use lambda_model::{
    AlignmentGroupId, BusFormat, BusProfile, DirectTap, FxId, FxKind, PacketTime, RendererProtocol,
    SampleRate,
};
use minicbor::{Decode, Encode};

use crate::editor::EditorMode;
use crate::loudness::LoudnessSupport;

/// The kind of engine. CDDL `engine-kind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum EngineKind {
    /// The CPU engine on macOS or Linux.
    #[n(0)]
    Pc,
    /// The Qubit Lambda Mixer role (FPGA).
    #[n(1)]
    Qubit,
}

/// An audio backend kind. CDDL `backend-kind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(index_only)]
pub enum BackendKind {
    /// A Core Audio device through AUHAL (macOS).
    #[n(0)]
    CoreAudio,
    /// A JACK server, also `pipewire-jack` (Linux).
    #[n(1)]
    Jack,
    /// The engine's Tunnel input and output endpoints.
    #[n(2)]
    Tunnel,
    /// The engine's AES67 inputs and outputs.
    #[n(3)]
    Aes67,
}

/// One I/O backend that the engine can use. CDDL `backend`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Backend {
    /// Key 0: the kind.
    #[n(0)]
    pub kind: BackendKind,
    /// Key 1: the device name. A show's local clock source names it.
    #[n(1)]
    pub name: String,
    /// Key 2: the most input channels.
    #[n(2)]
    pub inputs: u16,
    /// Key 3: the most output channels.
    #[n(3)]
    pub outputs: u16,
    /// Key 4: the names of the input channels, in channel order. Empty:
    /// no names. The host names the channels of the open local device.
    #[n(4)]
    pub input_names: Vec<String>,
    /// Key 5: the names of the output channels, as `input_names`.
    #[n(5)]
    pub output_names: Vec<String>,
}

/// An FX kind that the engine runs. CDDL `fx-support`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct FxSupport {
    /// Key 0: the kind.
    #[cbor(n(0), with = "lambda_model::cbor::fx_kind")]
    pub kind: FxKind,
    /// Key 1: the version of the kind's parameter list, from 1. It changes
    /// when parameters are added, removed or change range.
    #[n(1)]
    pub schema: u16,
}

/// How an engine runs AES67 streams. CDDL `aes67-support`.
///
/// A sent stream has at most
/// `min(max_channels, floor(max_payload / (3 × frames per packet)))`
/// channels of L24 ([`PacketTime::max_channels`]).
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Aes67Support {
    /// Key 0: the packet times of sent streams.
    #[n(0)]
    pub packet_times: Vec<PacketTime>,
    /// Key 1: the largest RTP payload of a sent packet, in bytes.
    #[n(1)]
    pub max_payload: u16,
    /// Key 2: the most channels in one sent stream.
    #[n(2)]
    pub max_channels: u8,
}

/// DSP time per block: the admitted schedule bound and the budget. CDDL
/// `dsp-load`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct DspLoad {
    /// Key 0: the schedule bound of the running graph, in nanoseconds.
    #[n(0)]
    pub used_ns: u32,
    /// Key 1: the admission budget (on the PC, 70% of a block period), in
    /// nanoseconds.
    #[n(1)]
    pub budget_ns: u32,
}

/// Where the admission costs come from. CDDL `budget-basis`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(index_only)]
pub enum BudgetBasis {
    /// Planning estimates, not yet measured on this machine or image.
    #[n(0)]
    Estimate,
    /// Measured costs: a calibration on this machine, or measured image
    /// limits.
    #[n(1)]
    Measured,
}

/// The admission budget and its use. CDDL `budget`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Budget {
    /// Key 0: where the costs come from.
    #[n(0)]
    pub basis: BudgetBasis,
    /// Key 1: the use and the budget.
    #[n(1)]
    pub load: DspLoad,
}

/// Meters and analysis beyond the strip meters. CDDL `meter-support`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct MeterSupport {
    /// Key 0: true if the engine sends FX detail meters
    /// ([`crate::Subscribe::fx`]).
    #[n(0)]
    pub fx: bool,
    /// Key 1: true if it sends the cue and output meters.
    #[n(1)]
    pub cue_and_outputs: bool,
    /// Key 2: the most spectrum taps that it analyses at a time. 0: no
    /// analyser.
    #[n(2)]
    pub spectrum_taps: u8,
}

/// What an engine runs. The engine sends it after its hello, and again
/// when it changes. CDDL `capabilities`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct Capabilities {
    /// Key 0: the engine kind.
    #[n(0)]
    pub kind: EngineKind,
    /// Key 1: the system rates that it runs.
    #[cbor(n(1), with = "rates")]
    pub rates: Vec<SampleRate>,
    /// Key 2: the block size, in frames.
    #[n(2)]
    pub block_frames: u16,
    /// Key 3: the declared engine latency, input to output, in samples:
    /// the largest latency of the alignment groups ([`Capabilities::groups`]).
    /// With the AES67 clock it includes the receive delay D.
    /// Path alignment and Tunnel flow budgets use it.
    #[n(3)]
    pub latency: u32,
    /// Key 4: the I/O backends.
    #[n(4)]
    pub backends: Vec<Backend>,
    /// Key 5: the FX kinds that it runs. A show may hold other known kinds:
    /// the engine keeps their settings and passes audio through them
    /// (placeholders). A new FX kind is a major protocol change until a
    /// tolerant decoder exists.
    #[n(5)]
    pub fx: Vec<FxSupport>,
    /// Key 7: the bus input profiles that it runs.
    #[n(7)]
    pub bus_profiles: Vec<BusProfile>,
    /// Key 8: the DSP worker count.
    #[n(8)]
    pub workers: u16,
    /// Key 9: the admission budget and its use.
    #[n(9)]
    pub budget: Budget,
    /// Key 10: the taps that a channel direct output can use. Empty: the
    /// engine has no direct outputs.
    #[n(10)]
    pub direct_taps: Vec<DirectTap>,
    /// Key 11: how the engine runs AES67 streams. Absent: it does not run
    /// AES67, and an AES67 show does not run ([`crate::Limit::Aes67`]).
    #[n(11)]
    pub aes67: Option<Aes67Support>,
    /// Key 12: the meters and analysis beyond the strip meters. Absent: the
    /// engine sends strip meters only, as the Qubit role does.
    #[n(12)]
    pub meters: Option<MeterSupport>,
    /// Key 13: the side-chain keys that the engine uses late, because their
    /// tap has more latency than the audio at their instance. Empty: every
    /// key is aligned.
    #[cbor(n(13), default, skip_if = "Vec::is_empty")]
    pub key_lags: Vec<KeyLag>,
    /// Key 14: how the engine shows plug-in editors
    /// ([`crate::PluginRequest::OpenEditor`]). Absent: it does not.
    #[n(14)]
    pub plugin_editors: Option<EditorMode>,
    /// Key 15: the largest channel alignment delay that the engine runs, in
    /// ms. The engine clamps a larger show value to it. Absent:
    /// [`DEFAULT_CHANNEL_DELAY_MS`], as on the Qubit role.
    #[cbor(n(15), with = "channel_delay", has_nil)]
    pub max_channel_delay_ms: f32,
    /// Key 20: how the engine meters the metered taps of the show
    /// (loudness, true peak, correlation, goniometer). Absent: it does
    /// not, as on the Qubit role; the show keeps its taps.
    #[n(20)]
    pub loudness: Option<LoudnessSupport>,
    /// Key 17: true if the engine runs automix groups
    /// (`spec/dsp/automix.md`). Absent: it keeps them and passes every
    /// member at unity gain, as a placeholder.
    #[cbor(n(17), default, skip_if = "std::ops::Not::not")]
    pub automix: bool,
    /// Key 16: the latency of each output alignment group, the default
    /// group first, then the show's groups in order. Empty: the engine has
    /// no alignment groups, and every output plays at key 3.
    #[cbor(n(16), default, skip_if = "Vec::is_empty")]
    pub groups: Vec<GroupLatency>,
    /// Key 41: the bus formats that the engine runs (`spec/dsp/base.md`,
    /// "Bus formats"). Absent: mono and stereo, as on the Qubit role. A
    /// show with a bus in another format is not admitted
    /// ([`crate::Limit::BusFormat`]).
    #[cbor(n(41), with = "bus_formats", has_nil)]
    pub bus_formats: Vec<BusFormat>,
    /// Key 62: the renderer protocols that the engine's host sends object
    /// positions in. Empty (absent): it sends none, as on the Qubit role;
    /// the show keeps its renderers and objects.
    #[cbor(n(62), default, skip_if = "Vec::is_empty")]
    pub renderers: Vec<RendererProtocol>,
}

/// The formats of an engine that states none: mono and stereo.
pub const DEFAULT_BUS_FORMATS: [BusFormat; 2] = [BusFormat::Mono, BusFormat::Stereo];

/// Codec for [`Capabilities::bus_formats`]: an array of format codes. The
/// key is left out while it holds [`DEFAULT_BUS_FORMATS`]; a missing key
/// decodes as them.
#[allow(
    clippy::trivially_copy_pass_by_ref,
    clippy::ptr_arg,
    reason = "the derive passes the field by reference"
)]
mod bus_formats {
    use lambda_model::BusFormat;
    use minicbor::decode::{self, Decoder};
    use minicbor::encode::{self, Encoder, Write};

    use super::DEFAULT_BUS_FORMATS;

    pub fn encode<Ctx, W: Write>(
        formats: &Vec<BusFormat>,
        e: &mut Encoder<W>,
        _: &mut Ctx,
    ) -> Result<(), encode::Error<W::Error>> {
        e.array(formats.len() as u64)?;
        for format in formats {
            e.u8(format.code())?;
        }
        Ok(())
    }

    pub fn decode<Ctx>(d: &mut Decoder<'_>, _: &mut Ctx) -> Result<Vec<BusFormat>, decode::Error> {
        let mut formats = Vec::new();
        for code in d.array_iter::<u8>()? {
            let code = code?;
            formats.push(
                BusFormat::from_code(code)
                    .ok_or_else(|| decode::Error::unknown_variant(i64::from(code)))?,
            );
        }
        Ok(formats)
    }

    #[allow(clippy::unnecessary_wraps, reason = "the derive needs this signature")]
    pub fn nil() -> Option<Vec<BusFormat>> {
        Some(DEFAULT_BUS_FORMATS.to_vec())
    }

    pub fn is_nil(formats: &Vec<BusFormat>) -> bool {
        formats[..] == DEFAULT_BUS_FORMATS
    }
}

/// The latency of one output alignment group. CDDL `group-latency`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct GroupLatency {
    /// Key 0: the group, or `None`: the default group.
    #[n(0)]
    pub group: Option<AlignmentGroupId>,
    /// Key 1: the latency that the group's outputs play at, input to
    /// output, in samples, as [`Capabilities::latency`].
    #[n(1)]
    pub latency: u32,
    /// Key 2: the fixed latency of the group, in samples, with the AES67
    /// receive delay as key 1. Absent: automatic.
    #[n(2)]
    pub fixed: Option<u32>,
    /// Key 3: true if the longest path of the group is over its fixed
    /// latency: the group plays at `latency`, more than `fixed`. Absent
    /// while false.
    #[cbor(n(3), default, skip_if = "std::ops::Not::not")]
    pub over: bool,
}

/// The largest channel alignment delay of an engine that does not state one
/// ([`Capabilities::max_channel_delay_ms`]), in ms.
pub const DEFAULT_CHANNEL_DELAY_MS: f32 = 10.0;

/// Codec for [`Capabilities::max_channel_delay_ms`]: the key is left out at
/// [`DEFAULT_CHANNEL_DELAY_MS`], and a missing key decodes as it.
#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "the derive passes the field by reference"
)]
mod channel_delay {
    use lambda_model::cbor::float;
    use minicbor::decode::{Decoder, Error as DecodeError};
    use minicbor::encode::{Encoder, Error as EncodeError, Write};

    use super::DEFAULT_CHANNEL_DELAY_MS;

    pub fn encode<Ctx, W: Write>(
        value: &f32,
        e: &mut Encoder<W>,
        ctx: &mut Ctx,
    ) -> Result<(), EncodeError<W::Error>> {
        float::encode(value, e, ctx)
    }

    pub fn decode<Ctx>(d: &mut Decoder<'_>, ctx: &mut Ctx) -> Result<f32, DecodeError> {
        float::decode(d, ctx)
    }

    #[allow(clippy::unnecessary_wraps, reason = "the derive needs this signature")]
    pub const fn nil() -> Option<f32> {
        Some(DEFAULT_CHANNEL_DELAY_MS)
    }

    pub fn is_nil(value: &f32) -> bool {
        value.to_bits() == DEFAULT_CHANNEL_DELAY_MS.to_bits()
    }
}

/// A side-chain key that arrives late at its instance. CDDL `key-lag`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct KeyLag {
    /// Key 0: the keyed FX instance.
    #[n(0)]
    pub fx: FxId,
    /// Key 1: how late the key is, in frames.
    #[n(1)]
    pub frames: u32,
}

/// Codec for a list of rates, each as `lambda_model::cbor::rate`.
mod rates {
    use lambda_model::SampleRate;
    use lambda_model::cbor::rate;
    use minicbor::decode::{Decoder, Error as DecodeError};
    use minicbor::encode::{Encoder, Error as EncodeError, Write};

    pub fn encode<Ctx, W: Write>(
        rates: &[SampleRate],
        e: &mut Encoder<W>,
        ctx: &mut Ctx,
    ) -> Result<(), EncodeError<W::Error>> {
        e.array(rates.len() as u64)?;
        rates.iter().try_for_each(|r| rate::encode(r, e, ctx))
    }

    pub fn decode<Ctx>(d: &mut Decoder<'_>, ctx: &mut Ctx) -> Result<Vec<SampleRate>, DecodeError> {
        let position = d.position();
        let len = d
            .array()?
            .ok_or_else(|| DecodeError::message("indefinite array").at(position))?;
        (0..len).map(|_| rate::decode(d, ctx)).collect()
    }
}
