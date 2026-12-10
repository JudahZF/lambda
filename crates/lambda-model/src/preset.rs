//! Presets: the stored settings of one FX, or of a strip's processing.
//!
//! An engine keeps presets outside every show, so each show on that engine
//! can use them. A preset holds values, not references into a show: a
//! recall copies its values into the show, so a show stays complete
//! without its presets. Factory presets are part of the program
//! ([`factory_presets`]) and are read-only; user presets are stored files.

mod factory;

use std::fmt;

use lambda_catalogue::base::StereoMode;
use lambda_catalogue::{FxKind, ParamId, Width};
use minicbor::decode::{self, Decoder};
use minicbor::encode::{self, Encoder, Write};
use minicbor::{Decode, Encode};
use uuid::Uuid;

use crate::cbor;
use crate::fx::{FxInstance, MAX_LATENCY_RESERVE, MAX_PLUGIN_STATE_BYTES, ParamValues, PluginFx};
use crate::id::FxId;
use crate::param::{ParamValue, ValueSpec, range};
use crate::strip::{Channel, Colour};
use crate::template::MAX_TEMPLATE_INSERTS;

pub use factory::{factory_preset, factory_presets};

object_id!(
    /// The ID of a preset. CDDL `preset-id`. A client makes the ID of a new
    /// user preset; the IDs of factory presets are fixed
    /// ([`PresetId::is_factory`]).
    PresetId
);

/// The upper 112 bits of every factory preset ID: `6c616d62-6461-8000-8000-
/// 00000000xxxx` ("lambda", UUID version 8). The low 16 bits name the
/// preset.
const FACTORY_BASE: u128 = 0x6c61_6d62_6461_8000_8000_0000_0000_0000;

impl PresetId {
    /// The ID of the factory preset with the low bits `code`.
    pub const fn factory(code: u16) -> Self {
        // `as` is lossless here; `u128::from` is not const.
        Self(Uuid::from_u128(FACTORY_BASE | code as u128))
    }

    /// True if the ID is in the range of factory preset IDs. Every ID in
    /// that range is read-only, also one that no factory preset has now.
    pub const fn is_factory(self) -> bool {
        self.0.as_u128() & !0xffff == FACTORY_BASE
    }
}

/// The most bytes of a preset name.
pub const MAX_PRESET_NAME_BYTES: usize = 64;

/// The most bytes of an encoded preset in the wire form (its plug-in
/// states by reference): 960 KiB. A preset then fits in one WebSocket
/// message of 1 MiB with its envelope. A preset file holds the states'
/// bytes, so it can be larger.
pub const MAX_PRESET_BYTES: usize = 960 * 1024;

/// The settings of one FX: its kind, every parameter value, the bypass
/// state, the disabled and compensation states, and for a plug-in its plug-in data. No ID and
/// no width: a recall makes a new FX at the width of the strip. CDDL
/// `preset-fx`; keys 0 to 2, 4 and 5 are those of `template-fx`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct PresetFx {
    /// Key 0: the FX kind.
    #[cbor(n(0), with = "crate::cbor::fx_kind")]
    pub kind: FxKind,
    /// Key 1: the catalogue parameter values. Missing values take the
    /// catalogue default. Empty for a plug-in.
    #[n(1)]
    pub params: ParamValues,
    /// Key 2: true if bypassed. Absent while false.
    #[cbor(n(2), default, skip_if = "std::ops::Not::not")]
    pub bypass: bool,
    /// Key 3: the plug-in data: the plug-in, its state, its values and its
    /// latency reserve. Present exactly when `kind` is [`FxKind::Plugin`].
    #[n(3)]
    pub plugin: Option<Box<PluginFx>>,
    /// Key 4: true if disabled, so a strip preset keeps the structure of
    /// its inserts. Absent while false.
    #[cbor(n(4), default, skip_if = "std::ops::Not::not")]
    pub disabled: bool,
    /// Key 5: true if latency compensation is off
    /// ([`FxInstance::uncompensated`]). Absent while false.
    #[cbor(n(5), default, skip_if = "std::ops::Not::not")]
    pub uncompensated: bool,
}

impl PresetFx {
    /// The settings of `fx`.
    pub fn of(fx: &FxInstance) -> Self {
        Self {
            kind: fx.kind,
            params: fx.params.clone(),
            bypass: fx.bypass,
            plugin: fx.plugin.clone(),
            disabled: fx.disabled,
            uncompensated: fx.uncompensated,
        }
    }

    /// A new FX instance `id` with these settings, at `width`.
    pub fn instance(&self, id: FxId, width: Width) -> FxInstance {
        FxInstance {
            id,
            kind: self.kind,
            width,
            params: self.params.clone(),
            bypass: self.bypass,
            plugin: self.plugin.clone(),
            key: None,
            disabled: self.disabled,
            uncompensated: self.uncompensated,
        }
    }
}

/// The input values and the pan of a channel. CDDL `preset-input`. A
/// recall onto a mono channel leaves out the values that only a stereo
/// channel has: right polarity, stereo mode and stereo width.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct PresetInput {
    /// Key 0: trim, dB.
    #[cbor(n(0), with = "crate::cbor::float")]
    pub trim_db: f32,
    /// Key 1: polarity invert, left (or mono) and right. A recall onto a
    /// mono channel uses only the left.
    #[n(1)]
    pub invert: [bool; 2],
    /// Key 2: alignment, ms.
    #[cbor(n(2), with = "crate::cbor::float")]
    pub align_ms: f32,
    /// Key 3: pan or balance.
    #[cbor(n(3), with = "crate::cbor::float")]
    pub pan: f32,
    /// Key 4: how a stereo channel reads its two input sides. Absent while
    /// L/R.
    #[cbor(
        n(4),
        with = "crate::cbor::stereo_mode",
        skip_if = "crate::cbor::is_default"
    )]
    pub stereo_mode: StereoMode,
    /// Key 5: the stereo width in percent, 0 to 100. Absent while 100.
    #[cbor(n(5), with = "crate::cbor::full_width", has_nil)]
    pub stereo_width: f32,
    /// Key 6: the preamp model values, as `Channel` key 38. Absent while
    /// empty (every value at its default: off).
    #[cbor(n(6), skip_if = "crate::cbor::is_default")]
    pub preamp: crate::fx::ParamValues,
}

impl PresetInput {
    /// The input values and the pan of `channel`.
    pub fn of(channel: &Channel) -> Self {
        Self {
            trim_db: channel.trim_db,
            invert: channel.invert,
            align_ms: channel.align_ms,
            pan: channel.pan,
            stereo_mode: channel.stereo_mode,
            stereo_width: channel.stereo_width,
            preamp: channel.preamp.clone(),
        }
    }
}

/// The name and the colour of a strip. CDDL `preset-label`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct PresetLabel {
    /// Key 0: the strip name.
    #[n(0)]
    pub name: String,
    /// Key 1: the strip colour.
    #[n(1)]
    pub colour: Colour,
}

/// The processing of a strip. It holds no sends: they name the buses of
/// one show. CDDL `strip-preset`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct StripPreset {
    /// Key 0: the insert positions in order, each empty or an FX. At most
    /// [`MAX_TEMPLATE_INSERTS`].
    #[n(0)]
    pub inserts: Vec<Option<PresetFx>>,
    /// Key 1: a channel's input values and pan. Absent: none stored (for
    /// example a bus).
    #[n(1)]
    pub input: Option<PresetInput>,
    /// Key 2: the strip's name and colour. Absent: none stored.
    #[n(2)]
    pub label: Option<PresetLabel>,
}

/// What a preset holds. CDDL `preset-body`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(flat)]
pub enum PresetBody {
    /// One FX, for one insert position.
    #[n(0)]
    Fx(#[n(0)] PresetFx),
    /// A strip's processing.
    #[n(1)]
    Strip(#[n(0)] StripPreset),
}

/// What a preset is for. CDDL `preset-kind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(flat)]
pub enum PresetKind {
    /// An FX preset of this kind.
    #[n(0)]
    Fx(#[cbor(n(0), with = "crate::cbor::fx_kind")] FxKind),
    /// A strip preset.
    #[n(1)]
    Strip,
}

/// A stored preset. CDDL `preset`: also the document of an exported
/// preset.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct Preset {
    /// Key 0: the ID.
    #[n(0)]
    pub id: PresetId,
    /// Key 1: the operator name. Not empty, at most
    /// [`MAX_PRESET_NAME_BYTES`].
    #[n(1)]
    pub name: String,
    /// Key 2: true for a factory preset, which is read-only. Absent while
    /// false.
    #[cbor(n(2), default, skip_if = "std::ops::Not::not")]
    pub factory: bool,
    /// Key 3: the content.
    #[n(3)]
    pub body: PresetBody,
}

impl Preset {
    /// What the preset is for.
    pub fn kind(&self) -> PresetKind {
        match &self.body {
            PresetBody::Fx(fx) => PresetKind::Fx(fx.kind),
            PresetBody::Strip(_) => PresetKind::Strip,
        }
    }

    /// Checks the preset on its own: the name, each FX (every value has a
    /// catalogue descriptor and is in its range, plug-in data matches the
    /// kind and is in its limits), the number of positions, the input
    /// values and the encoded size. Values out of range are refused, not
    /// clamped, as in a template.
    ///
    /// # Errors
    ///
    /// The first [`PresetError`].
    pub fn validate(&self) -> Result<(), PresetError> {
        if self.name.trim().is_empty() || self.name.len() > MAX_PRESET_NAME_BYTES {
            return Err(PresetError::Name);
        }
        match &self.body {
            PresetBody::Fx(fx) => check_fx(fx, None)?,
            PresetBody::Strip(strip) => {
                if strip.inserts.len() > MAX_TEMPLATE_INSERTS {
                    return Err(PresetError::Inserts(strip.inserts.len()));
                }
                for (position, fx) in (0u8..).zip(&strip.inserts) {
                    if let Some(fx) = fx {
                        check_fx(fx, Some(position))?;
                    }
                }
                if let Some(input) = &strip.input {
                    let valid = range::TRIM_DB.contains(&input.trim_db)
                        && range::ALIGN_MS.contains(&input.align_ms)
                        && range::PAN.contains(&input.pan)
                        && range::STEREO_WIDTH.contains(&input.stereo_width)
                        && input.preamp.0.iter().all(|(id, value)| {
                            (crate::PREAMP_PARAMS.iter()).any(|desc| {
                                desc.id == *id
                                    && crate::param::ValueSpec::fx(desc)
                                        .accepts(crate::ParamValue::Number(*value))
                            })
                        });
                    if !valid {
                        return Err(PresetError::Input);
                    }
                }
            }
        }
        // The wire form: a message holds the states by reference.
        let mut wire = self.clone();
        for state in wire.states_mut() {
            state.detach();
        }
        let bytes = cbor::encode(&wire).len();
        if bytes > MAX_PRESET_BYTES {
            return Err(PresetError::Size(bytes));
        }
        Ok(())
    }
}

/// The format of a [`PresetFile`]. A file of a newer format does not load.
pub const PRESET_FILE_FORMAT: u16 = 1;

/// A preset file: the export of one user preset or of the user library,
/// and an import. Each preset holds its plug-in states' bytes (the
/// document form). CDDL `preset-file`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct PresetFile {
    /// Key 0: the format, [`PRESET_FILE_FORMAT`].
    #[n(0)]
    pub format: u16,
    /// Key 1: the presets.
    #[n(1)]
    pub presets: Vec<Preset>,
}

/// The format key of a preset file, read before the rest.
#[derive(Decode)]
#[cbor(map)]
struct FileFormat {
    #[n(0)]
    format: u16,
}

/// Why bytes are not a preset file that this build loads.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PresetFileError {
    /// The bytes are not a preset file, nor one preset document.
    #[error("not a Lambda preset file")]
    NotPresets,
    /// The file has a newer format than [`PRESET_FILE_FORMAT`].
    #[error("preset file format {0}, newer than {PRESET_FILE_FORMAT}")]
    Newer(u16),
    /// A preset is a factory preset, which every engine has.
    #[error("the preset {0:?} is a factory preset")]
    Factory(String),
    /// A preset is not valid.
    #[error("the preset {name:?} is not valid: {error}")]
    Invalid {
        /// The preset name.
        name: String,
        /// The rule.
        error: PresetError,
    },
}

impl PresetFile {
    /// A file of `presets` at [`PRESET_FILE_FORMAT`].
    pub const fn new(presets: Vec<Preset>) -> Self {
        Self {
            format: PRESET_FILE_FORMAT,
            presets,
        }
    }

    /// Loads the user presets of a preset file, or of one bare preset
    /// document (a file of the engine's preset store), and validates each.
    ///
    /// # Errors
    ///
    /// The first [`PresetFileError`].
    pub fn load(bytes: &[u8]) -> Result<Vec<Preset>, PresetFileError> {
        let presets = match cbor::decode::<FileFormat>(bytes) {
            Ok(FileFormat { format }) if format > PRESET_FILE_FORMAT => {
                return Err(PresetFileError::Newer(format));
            }
            Ok(_) => {
                cbor::decode::<Self>(bytes)
                    .map_err(|_| PresetFileError::NotPresets)?
                    .presets
            }
            Err(_) => vec![cbor::decode::<Preset>(bytes).map_err(|_| PresetFileError::NotPresets)?],
        };
        for preset in &presets {
            if preset.factory || preset.id.is_factory() {
                return Err(PresetFileError::Factory(preset.name.clone()));
            }
            preset
                .validate()
                .map_err(|error| PresetFileError::Invalid {
                    name: preset.name.clone(),
                    error,
                })?;
        }
        Ok(presets)
    }
}

/// Checks one FX of a preset. `at` is its insert position in a strip
/// preset.
fn check_fx(fx: &PresetFx, at: Option<u8>) -> Result<(), PresetError> {
    for (param, value) in &fx.params.0 {
        let valid = fx
            .kind
            .params()
            .iter()
            .find(|desc| desc.id == *param)
            .is_some_and(|desc| ValueSpec::fx(desc).accepts(ParamValue::Number(*value)));
        if !valid {
            return Err(PresetError::Param { at, param: *param });
        }
    }
    if (fx.kind == FxKind::Plugin) != fx.plugin.is_some() {
        return Err(PresetError::PluginData { at });
    }
    if let Some(plugin) = &fx.plugin {
        if !plugin.plugin.is_valid()
            || plugin
                .values
                .0
                .values()
                .any(|value| !range::NORMALIZED.contains(value))
        {
            return Err(PresetError::PluginData { at });
        }
        if plugin.state.len() > MAX_PLUGIN_STATE_BYTES {
            return Err(PresetError::PluginStateSize {
                at,
                bytes: plugin.state.len(),
            });
        }
        if plugin.reserve > MAX_LATENCY_RESERVE {
            return Err(PresetError::LatencyReserve {
                at,
                frames: plugin.reserve,
            });
        }
    }
    Ok(())
}

/// Why a preset is not valid. `at` is the insert position of the FX in a
/// strip preset, or `None` in an FX preset.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PresetError {
    /// The name is empty or longer than [`MAX_PRESET_NAME_BYTES`].
    #[error("a preset name must have 1 to {MAX_PRESET_NAME_BYTES} bytes")]
    Name,
    /// A strip preset has more than [`MAX_TEMPLATE_INSERTS`] positions.
    #[error("a strip preset has {0} insert positions, more than {MAX_TEMPLATE_INSERTS}")]
    Inserts(usize),
    /// A value has no catalogue descriptor, or is out of its range.
    #[error("FX {at:?}: parameter {} is unknown or out of range", param.0)]
    Param {
        /// The insert position.
        at: Option<u8>,
        /// The parameter.
        param: ParamId,
    },
    /// Plug-in data without a plug-in kind or the reverse, a plug-in
    /// reference that is not valid, or a plug-in value outside 0 to 1.
    #[error("FX {at:?}: the plug-in data is not valid")]
    PluginData {
        /// The insert position.
        at: Option<u8>,
    },
    /// A plug-in state is larger than [`MAX_PLUGIN_STATE_BYTES`].
    #[error("FX {at:?}: the plug-in state has {bytes} bytes")]
    PluginStateSize {
        /// The insert position.
        at: Option<u8>,
        /// The state size.
        bytes: usize,
    },
    /// A latency reserve is above [`MAX_LATENCY_RESERVE`].
    #[error("FX {at:?}: the latency reserve is {frames} frames")]
    LatencyReserve {
        /// The insert position.
        at: Option<u8>,
        /// The reserve.
        frames: u32,
    },
    /// A trim, alignment, pan or stereo width is out of its model range.
    #[error("an input value is out of range")]
    Input,
    /// The encoded preset is larger than [`MAX_PRESET_BYTES`].
    #[error("the preset has {0} bytes, more than {MAX_PRESET_BYTES}")]
    Size(usize),
}

#[cfg(test)]
#[allow(clippy::float_cmp, reason = "these tests check exact values")]
mod tests {
    use super::*;
    use crate::fx::{PluginParamId, PluginPlatform, PluginRef};

    fn plugin_fx(state: usize) -> PresetFx {
        let mut plugin = PluginFx {
            plugin: PluginRef {
                class_id: "565354416D7031746F6E650000000000".into(),
                name: "Tone".into(),
                vendor: "Example Audio".into(),
                version: "1.2.0".into(),
                platform: PluginPlatform::Native,
            },
            state: vec![7; state].into(),
            reserve: 64,
            ..PluginFx::default()
        };
        plugin.values.0.insert(PluginParamId(3), 0.25);
        PresetFx {
            kind: FxKind::Plugin,
            params: ParamValues::default(),
            bypass: true,
            plugin: Some(Box::new(plugin)),
            disabled: false,
            uncompensated: false,
        }
    }

    fn compressor() -> PresetFx {
        let mut params = ParamValues::defaults(FxKind::Compressor);
        params.0.insert(ParamId(1), -20.0);
        PresetFx {
            kind: FxKind::Compressor,
            params,
            bypass: false,
            plugin: None,
            disabled: false,
            uncompensated: false,
        }
    }

    fn preset(body: PresetBody) -> Preset {
        Preset {
            id: PresetId::generate(),
            name: "Lead vocal".into(),
            factory: false,
            body,
        }
    }

    fn round_trip(preset: &Preset) {
        let bytes = cbor::encode(preset);
        assert_eq!(&cbor::decode::<Preset>(&bytes).unwrap(), preset);
        assert_eq!(
            cbor::encode(&cbor::decode::<Preset>(&bytes).unwrap()),
            bytes
        );
    }

    /// Both preset kinds round-trip with and without each optional part,
    /// and with a plug-in of the largest state, which still validates.
    #[test]
    fn presets_round_trip_with_and_without_each_part() {
        let fx = preset(PresetBody::Fx(compressor()));
        let plugin = preset(PresetBody::Fx(plugin_fx(MAX_PLUGIN_STATE_BYTES)));
        let bare = preset(PresetBody::Strip(StripPreset {
            inserts: vec![None, None, None, None],
            input: None,
            label: None,
        }));
        let full = preset(PresetBody::Strip(StripPreset {
            inserts: vec![Some(compressor()), None, Some(plugin_fx(16))],
            input: Some(PresetInput {
                trim_db: 6.5,
                invert: [true, false],
                align_ms: 1.25,
                pan: -30.0,
                stereo_mode: StereoMode::MidSide,
                stereo_width: 40.0,
                preamp: crate::fx::ParamValues::default(),
            }),
            label: Some(PresetLabel {
                name: "Vox".into(),
                colour: Colour {
                    r: 0xff,
                    g: 0x80,
                    b: 0,
                },
            }),
        }));
        let factory = Preset {
            factory: true,
            ..fx.clone()
        };
        for preset in [&fx, &plugin, &bare, &full, &factory] {
            round_trip(preset);
            assert_eq!(preset.validate(), Ok(()));
        }
        assert_eq!(full.kind(), PresetKind::Strip);
        assert_eq!(fx.kind(), PresetKind::Fx(FxKind::Compressor));
        // A false bypass and a user preset leave their keys out.
        let PresetBody::Fx(body) = &fx.body else {
            unreachable!()
        };
        assert_eq!(cbor::encode(body)[0], 0xa2, "keys 0 and 1 only");
        assert_eq!(cbor::encode(&fx)[0], 0xa3, "keys 0, 1 and 3 only");
    }

    #[test]
    fn validation_names_each_fault() {
        let mut fx = compressor();
        fx.params.0.insert(ParamId(1), 3.0);
        assert_eq!(
            preset(PresetBody::Fx(fx.clone())).validate(),
            Err(PresetError::Param {
                at: None,
                param: ParamId(1)
            })
        );
        fx.params.0.insert(ParamId(1), -20.0);
        fx.params.0.insert(ParamId(99), 0.0);
        let strip = |fx: PresetFx| {
            preset(PresetBody::Strip(StripPreset {
                inserts: vec![None, Some(fx)],
                input: None,
                label: None,
            }))
        };
        assert_eq!(
            strip(fx).validate(),
            Err(PresetError::Param {
                at: Some(1),
                param: ParamId(99)
            })
        );
        let mut no_data = plugin_fx(0);
        no_data.plugin = None;
        assert_eq!(
            strip(no_data).validate(),
            Err(PresetError::PluginData { at: Some(1) })
        );
        let mut value = plugin_fx(0);
        if let Some(plugin) = &mut value.plugin {
            plugin.values.0.insert(PluginParamId(4), 1.5);
        }
        assert_eq!(
            strip(value).validate(),
            Err(PresetError::PluginData { at: Some(1) })
        );
        assert_eq!(
            strip(plugin_fx(MAX_PLUGIN_STATE_BYTES + 1)).validate(),
            Err(PresetError::PluginStateSize {
                at: Some(1),
                bytes: MAX_PLUGIN_STATE_BYTES + 1
            })
        );
        let mut reserve = plugin_fx(0);
        if let Some(plugin) = &mut reserve.plugin {
            plugin.reserve = MAX_LATENCY_RESERVE + 1;
        }
        assert!(matches!(
            strip(reserve).validate(),
            Err(PresetError::LatencyReserve { .. })
        ));
        // States count by reference: only values make the wire form large.
        let states = preset(PresetBody::Strip(StripPreset {
            inserts: vec![Some(plugin_fx(MAX_PLUGIN_STATE_BYTES)); 4],
            input: None,
            label: None,
        }));
        assert_eq!(states.validate(), Ok(()));
        let mut values = plugin_fx(0);
        if let Some(plugin) = &mut values.plugin {
            plugin.values.0 = (0..150_000).map(|id| (PluginParamId(id), 0.5)).collect();
        }
        let large = preset(PresetBody::Fx(values));
        assert!(matches!(large.validate(), Err(PresetError::Size(_))));
        let long = preset(PresetBody::Strip(StripPreset {
            inserts: vec![None; MAX_TEMPLATE_INSERTS + 1],
            input: None,
            label: None,
        }));
        assert_eq!(
            long.validate(),
            Err(PresetError::Inserts(MAX_TEMPLATE_INSERTS + 1))
        );
        let input = preset(PresetBody::Strip(StripPreset {
            inserts: Vec::new(),
            input: Some(PresetInput {
                trim_db: 0.0,
                invert: [false; 2],
                align_ms: 341.0,
                pan: 0.0,
                stereo_mode: StereoMode::LeftRight,
                stereo_width: 100.0,
                preamp: crate::fx::ParamValues::default(),
            }),
            label: None,
        }));
        assert_eq!(input.validate(), Err(PresetError::Input));
        for name in ["", "  ", &"x".repeat(MAX_PRESET_NAME_BYTES + 1)] {
            let mut named = preset(PresetBody::Fx(compressor()));
            name.clone_into(&mut named.name);
            assert_eq!(named.validate(), Err(PresetError::Name));
        }
    }

    /// A recall copies the settings into a new FX at the strip's width;
    /// the copy of an instance gives the same settings back.
    #[test]
    fn an_fx_preset_copies_an_instance_and_makes_one() {
        let id = FxId::generate();
        let mut fx = FxInstance::new(id, FxKind::Gate, Width::Stereo);
        fx.bypass = true;
        fx.params.0.insert(ParamId(1), -40.0);
        let copy = PresetFx::of(&fx);
        let mono = copy.instance(FxId::generate(), Width::Mono);
        assert_eq!(mono.width, Width::Mono);
        assert_eq!(mono.params, fx.params);
        assert!(mono.bypass);
        assert_eq!(copy.instance(id, Width::Stereo), fx);
    }

    /// The stereo mode and width are left out of the document at their
    /// defaults, and a preset document from before them loads with L/R
    /// and 100 %.
    #[test]
    fn stereo_input_keys_are_left_out_at_their_defaults() {
        let mut channel = Channel::new(crate::id::ChannelId::generate(), "Keys", Width::Stereo);
        let plain = PresetInput::of(&channel);
        assert_eq!(cbor::encode(&plain)[0], 0xa4, "keys 0 to 3 only");
        // A document from before keys 4 and 5: the same map of four keys.
        let mut old = Vec::new();
        let mut encoder = Encoder::new(&mut old);
        encoder.map(4).unwrap();
        encoder.u8(0).unwrap().f32(plain.trim_db).unwrap();
        encoder.u8(1).unwrap().encode(plain.invert).unwrap();
        encoder.u8(2).unwrap().f32(plain.align_ms).unwrap();
        encoder.u8(3).unwrap().f32(plain.pan).unwrap();
        let loaded: PresetInput = cbor::decode(&old).unwrap();
        assert_eq!(loaded.stereo_mode, StereoMode::LeftRight);
        assert_eq!(loaded.stereo_width, 100.0);
        assert_eq!(loaded, plain);

        channel.stereo_mode = StereoMode::RightLeft;
        channel.stereo_width = 25.0;
        let stereo = PresetInput::of(&channel);
        let bytes = cbor::encode(&stereo);
        assert_eq!(bytes[0], 0xa6, "keys 0 to 5");
        assert_eq!(cbor::decode::<PresetInput>(&bytes).unwrap(), stereo);
        let wide = preset(PresetBody::Strip(StripPreset {
            inserts: Vec::new(),
            input: Some(PresetInput {
                stereo_width: 101.0,
                ..stereo
            }),
            label: None,
        }));
        assert_eq!(wide.validate(), Err(PresetError::Input));
    }

    #[test]
    fn factory_ids_are_reserved() {
        assert!(PresetId::factory(0).is_factory());
        assert!(PresetId::factory(u16::MAX).is_factory());
        assert!(!PresetId::generate().is_factory());
        assert_eq!(
            PresetId::factory(0x0501).to_string(),
            "6c616d62-6461-8000-8000-000000000501"
        );
    }
}
