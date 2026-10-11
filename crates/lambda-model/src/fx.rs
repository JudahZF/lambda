//! FX instances and their parameter values.

use std::collections::BTreeMap;

use lambda_dsp::{FxKind, ParamDesc, ParamId, Width};
use minicbor::decode::{self, Decoder};
use minicbor::encode::{self, Encoder, Write};
use minicbor::{Decode, Encode};

use crate::cbor::float;
use crate::id::FxId;

/// Parameter values by parameter ID. A parameter that the map does not
/// hold has its catalogue default. CDDL `param-values`: a map from
/// parameter ID to value, keys in ascending order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ParamValues(pub BTreeMap<ParamId, f32>);

impl ParamValues {
    /// The catalogue default of every parameter of `kind`.
    pub fn defaults(kind: FxKind) -> Self {
        Self(kind.params().iter().map(|p| (p.id, p.default)).collect())
    }

    /// The value of `desc`: the stored value, or the default.
    pub fn value(&self, desc: &ParamDesc) -> f32 {
        self.0.get(&desc.id).copied().unwrap_or(desc.default)
    }
}

impl<C> Encode<C> for ParamValues {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), encode::Error<W::Error>> {
        e.map(self.0.len() as u64)?;
        for (id, value) in &self.0 {
            e.u16(id.0)?;
            float::encode(value, e, ctx)?;
        }
        Ok(())
    }
}

impl<'b, C> Decode<'b, C> for ParamValues {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, decode::Error> {
        let position = d.position();
        let len = d
            .map()?
            .ok_or_else(|| decode::Error::message("indefinite map").at(position))?;
        let mut values = BTreeMap::new();
        for _ in 0..len {
            let key_position = d.position();
            let id = ParamId(d.u16()?);
            if values.insert(id, float::decode(d, ctx)?).is_some() {
                return Err(decode::Error::message("duplicate parameter ID").at(key_position));
            }
        }
        Ok(Self(values))
    }
}

/// One FX instance. It sits in exactly one insert position, and its width
/// equals the width of the strip that holds it. CDDL `fx`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct FxInstance {
    /// Key 0: the ID.
    #[n(0)]
    pub id: FxId,
    /// Key 1: the kind.
    #[cbor(n(1), with = "crate::cbor::fx_kind")]
    pub kind: FxKind,
    /// Key 2: mono or stereo.
    #[cbor(n(2), with = "crate::cbor::width")]
    pub width: Width,
    /// Key 3: the parameter values.
    #[n(3)]
    pub params: ParamValues,
    /// Key 4: true if bypassed.
    #[n(4)]
    pub bypass: bool,
}

impl FxInstance {
    /// A new instance with every parameter at its default, not bypassed.
    pub fn new(id: FxId, kind: FxKind, width: Width) -> Self {
        Self {
            id,
            kind,
            width,
            params: ParamValues::defaults(kind),
            bypass: false,
        }
    }
}
