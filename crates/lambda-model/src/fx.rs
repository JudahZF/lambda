//! FX instances and their parameter values, and the data of a hosted
//! plug-in ([`PluginFx`]).

use std::collections::BTreeMap;

use lambda_dsp::{FxKind, ParamDesc, ParamId, Width};
use minicbor::decode::{self, Decoder};
use minicbor::encode::{self, Encoder, Write};
use minicbor::{Decode, Encode};

use crate::cbor::float;
use crate::id::{FxId, StripRef};
use crate::patch::DirectTap;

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

/// The most bytes of a plug-in state blob: 256 KiB.
pub const MAX_PLUGIN_STATE_BYTES: usize = 256 * 1024;

/// The most bytes of a plug-in class ID (as Superposition's worker ABI).
pub const MAX_CLASS_ID_BYTES: usize = 64;

/// The largest latency reserve of a plug-in, in frames.
pub const MAX_LATENCY_RESERVE: u32 = 65_536;

/// Which worker build hosts a plug-in. CDDL `plugin-platform`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Encode, Decode)]
#[cbor(index_only)]
pub enum PluginPlatform {
    /// A plug-in built for the engine's own OS.
    #[default]
    #[n(0)]
    Native,
    /// A Windows plug-in, hosted under Wine on Linux.
    #[n(1)]
    Windows,
}

/// The plug-in that a [`PluginFx`] loads. CDDL `plugin-ref`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(map)]
pub struct PluginRef {
    /// Key 0: the VST3 class ID, as the scanner gives it (32 hex digits).
    /// Not empty, at most [`MAX_CLASS_ID_BYTES`] bytes.
    #[n(0)]
    pub class_id: String,
    /// Key 1: the plug-in name. Not empty.
    #[n(1)]
    pub name: String,
    /// Key 2: the vendor.
    #[n(2)]
    pub vendor: String,
    /// Key 3: the version string.
    #[n(3)]
    pub version: String,
    /// Key 4: the worker build.
    #[n(4)]
    pub platform: PluginPlatform,
}

impl PluginRef {
    /// True if the class ID and the name follow the model rules.
    pub fn is_valid(&self) -> bool {
        !self.class_id.is_empty()
            && self.class_id.len() <= MAX_CLASS_ID_BYTES
            && !self.name.is_empty()
    }
}

/// The ID of a plug-in parameter: the VST3 `ParamID`. Stable for one
/// plug-in class. CDDL `plugin-param-id`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Encode, Decode)]
#[cbor(transparent)]
pub struct PluginParamId(#[n(0)] pub u32);

/// The data of a [`FxKind::Plugin`] instance. CDDL `plugin-fx`.
///
/// The plug-in owns its parameter list; clients get it from the engine.
/// `values` holds the normalized values (0 to 1) that the show sets. A
/// parameter that `values` does not hold keeps the value in `state`.
#[derive(Clone, Debug, Default, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct PluginFx {
    /// Key 0: the plug-in.
    #[n(0)]
    pub plugin: PluginRef,
    /// Key 1: the plug-in's own state blob (VST3 component and controller
    /// state, as the worker saves it). At most [`MAX_PLUGIN_STATE_BYTES`].
    #[cbor(n(1), with = "minicbor::bytes")]
    pub state: Vec<u8>,
    /// Key 2: normalized parameter values by VST3 parameter ID.
    #[n(2)]
    pub values: PluginValues,
    /// Key 3: the latency reserve in frames, at most
    /// [`MAX_LATENCY_RESERVE`]. A rack's latency is one block plus the sum
    /// of its plug-ins' reserves, so a plug-in latency change inside the
    /// reserve is silent.
    #[n(3)]
    pub reserve: u32,
}

/// Normalized plug-in parameter values by parameter ID. CDDL
/// `plugin-values`: keys in ascending order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PluginValues(pub BTreeMap<PluginParamId, f32>);

impl<C> Encode<C> for PluginValues {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        ctx: &mut C,
    ) -> Result<(), encode::Error<W::Error>> {
        e.map(self.0.len() as u64)?;
        for (id, value) in &self.0 {
            e.u32(id.0)?;
            float::encode(value, e, ctx)?;
        }
        Ok(())
    }
}

impl<'b, C> Decode<'b, C> for PluginValues {
    fn decode(d: &mut Decoder<'b>, ctx: &mut C) -> Result<Self, decode::Error> {
        let position = d.position();
        let len = d
            .map()?
            .ok_or_else(|| decode::Error::message("indefinite map").at(position))?;
        let mut values = BTreeMap::new();
        for _ in 0..len {
            let key_position = d.position();
            let id = PluginParamId(d.u32()?);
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
    /// Key 5: the plug-in data. Present exactly when `kind` is
    /// [`FxKind::Plugin`].
    #[n(5)]
    pub plugin: Option<Box<PluginFx>>,
    /// Key 6: the side-chain key, or `None`: the detector reads the
    /// instance's own input. Only a kind that takes a key
    /// ([`FxKind::takes_key`]) holds one. It is structure: scenes,
    /// templates and presets do not hold it.
    #[n(6)]
    pub key: Option<KeySource>,
    /// Key 7: true if disabled. A disabled instance keeps its position and
    /// every setting, and stays in scenes and presets, but the plan treats
    /// its position as empty: no DSP, no latency, no rack slot. It is
    /// structure, not a parameter: an edit sets it ([`crate::Edit::SetFxDisabled`])
    /// and scenes do not hold it. Left out of the document while false.
    #[cbor(n(7), default, skip_if = "std::ops::Not::not")]
    pub disabled: bool,
    /// Key 8: true if the compiler leaves the instance's latency out of
    /// the alignment ("latency compensation off"). The instance still
    /// delays its own audio, so its strip arrives late by that latency and
    /// no other path is padded for it. Structure, as `disabled`: an edit
    /// sets it ([`crate::Edit::SetFxUncompensated`]), scenes do not hold
    /// it, templates and presets keep it. Left out of the document while
    /// false.
    #[cbor(n(8), default, skip_if = "std::ops::Not::not")]
    pub uncompensated: bool,
}

/// Where a side-chain key comes from: a strip at one of its taps. CDDL
/// `key-source`. A key from the instance's own strip is at
/// [`DirectTap::PreInsert`] only: the other taps come after the instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(map)]
pub struct KeySource {
    /// Key 0: the strip, by ID.
    #[n(0)]
    pub strip: StripRef,
    /// Key 1: the tap: before the inserts, after them (pre-fader), or after
    /// mute and fader (post-fader, before pan).
    #[n(1)]
    pub tap: DirectTap,
}

impl FxInstance {
    /// A new instance with every parameter at its default, not bypassed,
    /// not disabled and compensated.
    /// A [`FxKind::Plugin`] instance gets empty plug-in data; use
    /// [`FxInstance::plugin`] to name the plug-in.
    pub fn new(id: FxId, kind: FxKind, width: Width) -> Self {
        Self {
            id,
            kind,
            width,
            params: ParamValues::defaults(kind),
            bypass: false,
            plugin: (kind == FxKind::Plugin).then(Box::default),
            key: None,
            disabled: false,
            uncompensated: false,
        }
    }

    /// The name that labels the instance: its plug-in's name for a plug-in
    /// that has one, else its kind's name.
    pub fn name(&self) -> &str {
        match self.plugin.as_deref() {
            Some(data) if !data.plugin.name.is_empty() => &data.plugin.name,
            _ => self.kind.name(),
        }
    }

    /// A new plug-in instance of `plugin`, with no state, no set values and
    /// no latency reserve.
    pub fn plugin(id: FxId, width: Width, plugin: PluginRef) -> Self {
        Self {
            plugin: Some(Box::new(PluginFx {
                plugin,
                ..PluginFx::default()
            })),
            ..Self::new(id, FxKind::Plugin, width)
        }
    }
}
