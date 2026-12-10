//! CBOR helpers: encode, decode with a typed error, and field codecs.
//!
//! Every type of the model and the protocol encodes deterministically, as
//! Tunnel does (RFC 8949 section 4.2.1): maps use small unsigned integer
//! keys in ascending order, absent optional keys are left out, integers and
//! lengths use their shortest form, every length is definite, and a float
//! uses the shortest of half and single precision that holds it exactly.
//! Decoders ignore unknown map keys.
//!
//! The field codecs are for types that `lambda-catalogue` owns, and for fields
//! whose stored form needs a rule. Use them with `#[cbor(with = "...")]`.

use std::cell::Cell;
use std::convert::Infallible;

use minicbor::decode::{Decoder, Error as DecodeError};
use minicbor::encode::{Encoder, Error as EncodeError, Write};
use minicbor::{Decode, Encode};

/// An error of CBOR decoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CborError {
    /// The bytes are not well-formed CBOR, or do not match the schema.
    #[error("CBOR does not match the schema")]
    Malformed,
    /// An enum value is unknown.
    #[error("unknown enum value")]
    UnknownValue,
    /// Bytes follow the data item.
    #[error("bytes follow the CBOR data item")]
    TrailingBytes,
}

impl From<DecodeError> for CborError {
    fn from(error: DecodeError) -> Self {
        if error.is_unknown_variant() {
            Self::UnknownValue
        } else {
            Self::Malformed
        }
    }
}

/// Encodes `value` to deterministic CBOR.
///
/// # Panics
///
/// Only if an `Encode` impl reports an error. No impl of this crate or of
/// `lambda-protocol` does, and writing to a vector cannot fail.
#[allow(
    clippy::expect_used,
    reason = "a vector does not fail, and no Encode impl here reports an error"
)]
pub fn encode<T: Encode<()>>(value: &T) -> Vec<u8> {
    minicbor::to_vec(value).expect("encoding to a Vec does not fail")
}

/// The number of bytes that [`encode`] gives for `value`, with no buffer.
pub fn encoded_len<T: Encode<()>>(value: &T) -> usize {
    let mut count = Count(0);
    // A counter never fails, and no impl of this crate reports an error.
    let _ = minicbor::encode(value, &mut count);
    count.0
}

/// The number of bytes of `value` with every value at its widest: each
/// float in single precision, and each key that holds its default (left out
/// by `skip_if`) present. A parameter set changes only such values (and adds
/// parameter keys), so no set makes a show encode longer than this. The
/// engine's message guard uses it (architecture section 6, "Limits").
pub fn wide_len<T: Encode<()>>(value: &T) -> usize {
    WIDE.set(true);
    let len = encoded_len(value);
    WIDE.set(false);
    len
}

thread_local! {
    /// True while [`wide_len`] encodes on this thread.
    static WIDE: Cell<bool> = const { Cell::new(false) };
}

/// A writer that counts bytes.
struct Count(usize);

impl Write for Count {
    type Error = Infallible;

    fn write_all(&mut self, buf: &[u8]) -> Result<(), Infallible> {
        self.0 += buf.len();
        Ok(())
    }
}

/// Decodes one `T` that fills all of `bytes`.
///
/// # Errors
///
/// [`CborError::UnknownValue`] for an unknown enum value,
/// [`CborError::TrailingBytes`] when bytes follow the value, and
/// [`CborError::Malformed`] for all other failures.
pub fn decode<'b, T: Decode<'b, ()>>(bytes: &'b [u8]) -> Result<T, CborError> {
    let mut decoder = Decoder::new(bytes);
    let value = decoder.decode()?;
    if decoder.position() == bytes.len() {
        Ok(value)
    } else {
        Err(CborError::TrailingBytes)
    }
}

/// Codec for an `f32` in its shortest exact form: half precision when the
/// value fits, else single. A NaN encodes as `f97e00`. Decoding accepts
/// half and single precision.
pub mod float {
    use super::{DecodeError, Decoder, EncodeError, Encoder, Write};

    /// Encodes `value`.
    ///
    /// # Errors
    ///
    /// The writer's error.
    pub fn encode<Ctx, W: Write>(
        value: &f32,
        e: &mut Encoder<W>,
        _: &mut Ctx,
    ) -> Result<(), EncodeError<W::Error>> {
        let value = if value.is_nan() { f32::NAN } else { *value };
        let half =
            value.is_nan() || half::f16::from_f32(value).to_f32().to_bits() == value.to_bits();
        if half && !super::WIDE.get() {
            e.f16(value)?;
        } else {
            e.f32(value)?;
        }
        Ok(())
    }

    /// Decodes a value.
    ///
    /// # Errors
    ///
    /// The decoder error, also for a double-precision float.
    pub fn decode<Ctx>(d: &mut Decoder<'_>, _: &mut Ctx) -> Result<f32, DecodeError> {
        d.f32()
    }
}

/// Codec for an `Option<f32>` field: `Some` as [`float`] encodes it. The
/// derive leaves a `None` field out (a map key, or the last element of an
/// array); a `null` decodes as `None`.
pub mod float_or_nil {
    use super::{DecodeError, Decoder, EncodeError, Encoder, Write};

    /// Encodes `value`.
    ///
    /// # Errors
    ///
    /// The writer's error.
    pub fn encode<Ctx, W: Write>(
        value: &Option<f32>,
        e: &mut Encoder<W>,
        ctx: &mut Ctx,
    ) -> Result<(), EncodeError<W::Error>> {
        match value {
            Some(value) => super::float::encode(value, e, ctx),
            None => e.null().map(|_| ()),
        }
    }

    /// Decodes a value.
    ///
    /// # Errors
    ///
    /// The decoder error.
    pub fn decode<Ctx>(d: &mut Decoder<'_>, _: &mut Ctx) -> Result<Option<f32>, DecodeError> {
        if d.datatype()? == minicbor::data::Type::Null {
            d.null()?;
            Ok(None)
        } else {
            d.f32().map(Some)
        }
    }
}

/// Codec for a list of `f32` values, each as [`float`] encodes it.
pub mod floats {
    use super::{DecodeError, Decoder, EncodeError, Encoder, Write, float};

    /// Encodes `values` as an array.
    ///
    /// # Errors
    ///
    /// The writer's error.
    pub fn encode<Ctx, W: Write>(
        values: &[f32],
        e: &mut Encoder<W>,
        ctx: &mut Ctx,
    ) -> Result<(), EncodeError<W::Error>> {
        e.array(values.len() as u64)?;
        values
            .iter()
            .try_for_each(|value| float::encode(value, e, ctx))
    }

    /// Decodes an array of floats. Only definite lengths decode.
    ///
    /// # Errors
    ///
    /// The decoder error.
    pub fn decode<Ctx>(d: &mut Decoder<'_>, ctx: &mut Ctx) -> Result<Vec<f32>, DecodeError> {
        let position = d.position();
        let len = d
            .array()?
            .ok_or_else(|| DecodeError::message("indefinite array").at(position))?;
        (0..len).map(|_| float::decode(d, ctx)).collect()
    }
}

/// True if `value` is its type's default. Use it with `skip_if`: a key that
/// holds its default is left out, so a document written before the key
/// existed loads unchanged.
pub(crate) fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    !WIDE.get() && *value == T::default()
}

/// Codec for a `bool` key whose default is true. Use it with `has_nil`: the
/// key is left out while true, and a missing key decodes as true.
pub mod default_true {
    use super::{DecodeError, Decoder, EncodeError, Encoder, Write};

    /// Encodes `value`.
    ///
    /// # Errors
    ///
    /// The writer's error.
    pub fn encode<Ctx, W: Write>(
        value: &bool,
        e: &mut Encoder<W>,
        _: &mut Ctx,
    ) -> Result<(), EncodeError<W::Error>> {
        e.bool(*value)?.ok()
    }

    /// Decodes a value.
    ///
    /// # Errors
    ///
    /// The decoder error.
    pub fn decode<Ctx>(d: &mut Decoder<'_>, _: &mut Ctx) -> Result<bool, DecodeError> {
        d.bool()
    }

    /// The value of a missing key.
    #[allow(clippy::unnecessary_wraps, reason = "the derive needs this signature")]
    pub const fn nil() -> Option<bool> {
        Some(true)
    }

    /// True if the key is left out.
    pub const fn is_nil(value: &bool) -> bool {
        *value
    }
}

/// Codec for a stereo width in percent whose default is 100. Use it with
/// `has_nil`: the key is left out while 100, and a missing key decodes as
/// 100. Values encode as [`float`] does.
pub mod full_width {
    use super::{DecodeError, Decoder, EncodeError, Encoder, Write, float};

    /// Encodes `value`.
    ///
    /// # Errors
    ///
    /// The writer's error.
    pub fn encode<Ctx, W: Write>(
        value: &f32,
        e: &mut Encoder<W>,
        ctx: &mut Ctx,
    ) -> Result<(), EncodeError<W::Error>> {
        float::encode(value, e, ctx)
    }

    /// Decodes a value.
    ///
    /// # Errors
    ///
    /// The decoder error.
    pub fn decode<Ctx>(d: &mut Decoder<'_>, ctx: &mut Ctx) -> Result<f32, DecodeError> {
        float::decode(d, ctx)
    }

    /// The value of a missing key.
    #[allow(clippy::unnecessary_wraps, reason = "the derive needs this signature")]
    pub const fn nil() -> Option<f32> {
        Some(100.0)
    }

    /// True if the key is left out.
    pub fn is_nil(value: &f32) -> bool {
        value.to_bits() == 100.0_f32.to_bits()
    }
}

/// Codec for the cue bus dim level in dB, whose default is
/// [`crate::range::DIM_DEFAULT_DB`]. Use it with `has_nil`: the key is left
/// out at the default, and a missing key decodes as the default. Values
/// encode as [`float`] does.
pub mod dim_db {
    use super::{DecodeError, Decoder, EncodeError, Encoder, Write, float};
    use crate::range::DIM_DEFAULT_DB;

    /// Encodes `value`.
    ///
    /// # Errors
    ///
    /// The writer's error.
    pub fn encode<Ctx, W: Write>(
        value: &f32,
        e: &mut Encoder<W>,
        ctx: &mut Ctx,
    ) -> Result<(), EncodeError<W::Error>> {
        float::encode(value, e, ctx)
    }

    /// Decodes a value.
    ///
    /// # Errors
    ///
    /// The decoder error.
    pub fn decode<Ctx>(d: &mut Decoder<'_>, ctx: &mut Ctx) -> Result<f32, DecodeError> {
        float::decode(d, ctx)
    }

    /// The value of a missing key.
    #[allow(clippy::unnecessary_wraps, reason = "the derive needs this signature")]
    pub const fn nil() -> Option<f32> {
        Some(DIM_DEFAULT_DB)
    }

    /// True if the key is left out.
    pub fn is_nil(value: &f32) -> bool {
        value.to_bits() == DIM_DEFAULT_DB.to_bits()
    }
}

/// Codec for [`lambda_catalogue::base::StereoMode`]: its code, 0 to 5. CDDL
/// `stereo-mode`.
pub mod stereo_mode {
    use lambda_catalogue::base::StereoMode;

    use super::{DecodeError, Decoder, EncodeError, Encoder, Write};

    /// Encodes `mode`.
    ///
    /// # Errors
    ///
    /// The writer's error.
    pub fn encode<Ctx, W: Write>(
        mode: &StereoMode,
        e: &mut Encoder<W>,
        _: &mut Ctx,
    ) -> Result<(), EncodeError<W::Error>> {
        e.u8(mode.code())?.ok()
    }

    /// Decodes a mode.
    ///
    /// # Errors
    ///
    /// The decoder error, or an unknown-variant error.
    pub fn decode<Ctx>(d: &mut Decoder<'_>, _: &mut Ctx) -> Result<StereoMode, DecodeError> {
        let position = d.position();
        let code = d.u8()?;
        StereoMode::from_code(code)
            .ok_or_else(|| DecodeError::unknown_variant(i64::from(code)).at(position))
    }
}

/// Codec for [`lambda_catalogue::SampleRate`]: the rate in hertz, 48 000 or
/// 96 000. CDDL `rate`.
pub mod rate {
    use lambda_catalogue::SampleRate;

    use super::{DecodeError, Decoder, EncodeError, Encoder, Write};

    /// Encodes `rate`.
    ///
    /// # Errors
    ///
    /// The writer's error.
    pub fn encode<Ctx, W: Write>(
        rate: &SampleRate,
        e: &mut Encoder<W>,
        _: &mut Ctx,
    ) -> Result<(), EncodeError<W::Error>> {
        e.u32(rate.hz())?.ok()
    }

    /// Decodes a rate. Any other rate is an unknown value.
    ///
    /// # Errors
    ///
    /// The decoder error, or an unknown-variant error.
    pub fn decode<Ctx>(d: &mut Decoder<'_>, _: &mut Ctx) -> Result<SampleRate, DecodeError> {
        let position = d.position();
        let hz = d.u32()?;
        SampleRate::try_from(hz)
            .map_err(|_| DecodeError::unknown_variant(i64::from(hz)).at(position))
    }
}

/// Codec for [`lambda_catalogue::Width`]: the channel count, 1 or 2. CDDL
/// `width`.
pub mod width {
    use lambda_catalogue::Width;

    use super::{DecodeError, Decoder, EncodeError, Encoder, Write};

    /// Encodes `width`.
    ///
    /// # Errors
    ///
    /// The writer's error.
    pub fn encode<Ctx, W: Write>(
        width: &Width,
        e: &mut Encoder<W>,
        _: &mut Ctx,
    ) -> Result<(), EncodeError<W::Error>> {
        e.u8(match width {
            Width::Mono => 1,
            Width::Stereo => 2,
        })?
        .ok()
    }

    /// Decodes a width.
    ///
    /// # Errors
    ///
    /// The decoder error, or an unknown-variant error.
    pub fn decode<Ctx>(d: &mut Decoder<'_>, _: &mut Ctx) -> Result<Width, DecodeError> {
        let position = d.position();
        match d.u8()? {
            1 => Ok(Width::Mono),
            2 => Ok(Width::Stereo),
            other => Err(DecodeError::unknown_variant(i64::from(other)).at(position)),
        }
    }
}

/// Codec for [`lambda_catalogue::BusFormat`]: its channel count, 1, 2, 3, 6, 8,
/// 10 or 12. CDDL `bus-format`. An engine that does not know a code fails
/// to decode the document.
pub mod bus_format {
    use lambda_catalogue::BusFormat;

    use super::{DecodeError, Decoder, EncodeError, Encoder, Write};

    /// Encodes `format`.
    ///
    /// # Errors
    ///
    /// The writer's error.
    pub fn encode<Ctx, W: Write>(
        format: &BusFormat,
        e: &mut Encoder<W>,
        _: &mut Ctx,
    ) -> Result<(), EncodeError<W::Error>> {
        e.u8(format.code())?.ok()
    }

    /// Decodes a format.
    ///
    /// # Errors
    ///
    /// The decoder error, or an unknown-variant error.
    pub fn decode<Ctx>(d: &mut Decoder<'_>, _: &mut Ctx) -> Result<BusFormat, DecodeError> {
        let position = d.position();
        let code = d.u8()?;
        BusFormat::from_code(code)
            .ok_or_else(|| DecodeError::unknown_variant(i64::from(code)).at(position))
    }
}

/// Codec for a stereo spread in degrees whose default is 30. Use it with
/// `has_nil`, as [`full_width`].
pub mod spread {
    use super::{DecodeError, Decoder, EncodeError, Encoder, Write, float};
    use lambda_catalogue::surround::DEFAULT_SPREAD_DEG;

    /// Encodes `value`.
    ///
    /// # Errors
    ///
    /// The writer's error.
    pub fn encode<Ctx, W: Write>(
        value: &f32,
        e: &mut Encoder<W>,
        ctx: &mut Ctx,
    ) -> Result<(), EncodeError<W::Error>> {
        float::encode(value, e, ctx)
    }

    /// Decodes a value.
    ///
    /// # Errors
    ///
    /// The decoder error.
    pub fn decode<Ctx>(d: &mut Decoder<'_>, ctx: &mut Ctx) -> Result<f32, DecodeError> {
        float::decode(d, ctx)
    }

    /// The value of a missing key.
    #[allow(clippy::unnecessary_wraps, reason = "the derive needs this signature")]
    pub const fn nil() -> Option<f32> {
        Some(DEFAULT_SPREAD_DEG)
    }

    /// True if the key is left out.
    pub fn is_nil(value: &f32) -> bool {
        !super::WIDE.get() && value.to_bits() == DEFAULT_SPREAD_DEG.to_bits()
    }
}

/// Codec for a level in dB whose default is `-inf` (off). Use it with
/// `has_nil`, as [`full_width`].
pub mod off_db {
    use super::{DecodeError, Decoder, EncodeError, Encoder, Write, float};

    /// Encodes `value`.
    ///
    /// # Errors
    ///
    /// The writer's error.
    pub fn encode<Ctx, W: Write>(
        value: &f32,
        e: &mut Encoder<W>,
        ctx: &mut Ctx,
    ) -> Result<(), EncodeError<W::Error>> {
        float::encode(value, e, ctx)
    }

    /// Decodes a value.
    ///
    /// # Errors
    ///
    /// The decoder error.
    pub fn decode<Ctx>(d: &mut Decoder<'_>, ctx: &mut Ctx) -> Result<f32, DecodeError> {
        float::decode(d, ctx)
    }

    /// The value of a missing key.
    #[allow(clippy::unnecessary_wraps, reason = "the derive needs this signature")]
    pub const fn nil() -> Option<f32> {
        Some(f32::NEG_INFINITY)
    }

    /// True if the key is left out.
    pub fn is_nil(value: &f32) -> bool {
        !super::WIDE.get() && value.to_bits() == f32::NEG_INFINITY.to_bits()
    }
}

/// Codec for [`lambda_catalogue::FxKind`]: its wire code. CDDL `fx-kind`.
pub mod fx_kind {
    use lambda_catalogue::FxKind;

    use super::{DecodeError, Decoder, EncodeError, Encoder, Write};

    /// Encodes `kind`.
    ///
    /// # Errors
    ///
    /// The writer's error.
    pub fn encode<Ctx, W: Write>(
        kind: &FxKind,
        e: &mut Encoder<W>,
        _: &mut Ctx,
    ) -> Result<(), EncodeError<W::Error>> {
        e.u16(u16::from(*kind))?.ok()
    }

    /// Decodes a kind.
    ///
    /// # Errors
    ///
    /// The decoder error, or an unknown-variant error.
    pub fn decode<Ctx>(d: &mut Decoder<'_>, _: &mut Ctx) -> Result<FxKind, DecodeError> {
        let position = d.position();
        let code = d.u16()?;
        FxKind::try_from(code)
            .map_err(|_| DecodeError::unknown_variant(i64::from(code)).at(position))
    }
}

/// Codec for [`lambda_catalogue::ParamId`]: its number. CDDL `param-id`.
pub mod param_id {
    use lambda_catalogue::ParamId;

    use super::{DecodeError, Decoder, EncodeError, Encoder, Write};

    /// Encodes `id`.
    ///
    /// # Errors
    ///
    /// The writer's error.
    pub fn encode<Ctx, W: Write>(
        id: &ParamId,
        e: &mut Encoder<W>,
        _: &mut Ctx,
    ) -> Result<(), EncodeError<W::Error>> {
        e.u16(id.0)?.ok()
    }

    /// Decodes an ID.
    ///
    /// # Errors
    ///
    /// The decoder error.
    pub fn decode<Ctx>(d: &mut Decoder<'_>, _: &mut Ctx) -> Result<ParamId, DecodeError> {
        d.u16().map(ParamId)
    }
}

/// Codec for the insert positions of a channel or a bus. A strip has
/// [`crate::STRIP_INSERTS`] positions. A document written while a strip
/// could have 4 positions stores 4: they decode as those 4, then 4 empty.
/// Other lengths decode unchanged, and validation refuses them.
pub mod inserts {
    use minicbor::{Decode, Encode};

    use super::{DecodeError, Decoder, EncodeError, Encoder, Write};
    use crate::id::FxId;
    use crate::strip::STRIP_INSERTS;

    /// The length of an insert list in a document from before every strip
    /// had [`STRIP_INSERTS`] positions.
    const OLD_INSERTS: usize = 4;

    /// Encodes `inserts`.
    ///
    /// # Errors
    ///
    /// The writer's error.
    pub fn encode<Ctx, W: Write>(
        inserts: &[Option<FxId>],
        e: &mut Encoder<W>,
        ctx: &mut Ctx,
    ) -> Result<(), EncodeError<W::Error>> {
        inserts.encode(e, ctx)
    }

    /// Decodes an insert list, and fills a 4-position list to
    /// [`STRIP_INSERTS`] with empty positions.
    ///
    /// # Errors
    ///
    /// The decoder error.
    pub fn decode<Ctx>(
        d: &mut Decoder<'_>,
        ctx: &mut Ctx,
    ) -> Result<Vec<Option<FxId>>, DecodeError> {
        let mut inserts = Vec::<Option<FxId>>::decode(d, ctx)?;
        if inserts.len() == OLD_INSERTS {
            inserts.resize(usize::from(STRIP_INSERTS), None);
        }
        Ok(inserts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A float field in a test struct.
    #[derive(Debug, PartialEq, Encode, Decode)]
    #[cbor(transparent)]
    struct Float(#[cbor(n(0), with = "float")] f32);

    /// RFC 8949 section 4.2.1: a float uses the shortest exact form.
    #[test]
    fn floats_use_shortest_exact_form() {
        let cases: [(f32, &[u8]); 6] = [
            (0.0, &[0xf9, 0x00, 0x00]),
            (-6.0, &[0xf9, 0xc6, 0x00]),
            (f32::NEG_INFINITY, &[0xf9, 0xfc, 0x00]),
            (f32::NAN, &[0xf9, 0x7e, 0x00]),
            (0.1, &[0xfa, 0x3d, 0xcc, 0xcc, 0xcd]),
            (100_000.0, &[0xfa, 0x47, 0xc3, 0x50, 0x00]),
        ];
        for (value, bytes) in cases {
            assert_eq!(encode(&Float(value)), bytes, "{value}");
            let back: Float = decode(bytes).unwrap();
            assert_eq!(back.0.to_bits(), value.to_bits(), "{value}");
        }
    }
}

/// Codec for an optional `f32` as [`float`] encodes it. Use it with
/// `has_nil`: `None` leaves the key out, and a missing key decodes as
/// `None`.
#[allow(
    clippy::ref_option,
    reason = "the derive passes the field by reference"
)]
pub mod opt_float {
    use minicbor::decode::{Decoder, Error as DecodeError};
    use minicbor::encode::{Encoder, Error as EncodeError, Write};

    use super::float;

    /// Encodes `value`; `None` as null.
    ///
    /// # Errors
    ///
    /// The writer's error.
    pub fn encode<Ctx, W: Write>(
        value: &Option<f32>,
        e: &mut Encoder<W>,
        ctx: &mut Ctx,
    ) -> Result<(), EncodeError<W::Error>> {
        match value {
            Some(value) => float::encode(value, e, ctx),
            None => e.null().map(|_| ()),
        }
    }

    /// Decodes a value or null.
    ///
    /// # Errors
    ///
    /// The decoder error.
    pub fn decode<Ctx>(d: &mut Decoder<'_>, ctx: &mut Ctx) -> Result<Option<f32>, DecodeError> {
        if d.datatype()? == minicbor::data::Type::Null {
            d.null()?;
            Ok(None)
        } else {
            float::decode(d, ctx).map(Some)
        }
    }

    /// The value of a missing key.
    #[allow(clippy::unnecessary_wraps, reason = "the derive needs this signature")]
    pub const fn nil() -> Option<Option<f32>> {
        Some(None)
    }

    /// True if the key is left out.
    pub fn is_nil(value: &Option<f32>) -> bool {
        value.is_none()
    }
}
