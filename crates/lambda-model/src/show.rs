//! The show document and object lookup.

use lambda_dsp::SampleRate;
use minicbor::decode::{self, Decoder};
use minicbor::encode::{self, Encoder, Write};
use minicbor::{Decode, Encode};

use crate::aes67::{Aes67, PtpDomain};
use crate::control::{MidiMap, OscSettings};
use crate::error::ModelError;
use crate::fx::FxInstance;
use crate::groups::{Dca, MuteGroup, SoloMode};
use crate::id::{BusId, ChannelId, FxId, ObjectRef, SceneId, ShowId, StripRef};
use crate::layer::Layers;
use crate::loudness::Loudness;
use crate::patch::Patch;
use crate::preamp::Preamp;
use crate::renderer::Renderer;
use crate::scene::{RecallScope, Scene, ScenePointers};
use crate::signals::{Generator, Talkback};
use crate::softkey::SoftKey;
use crate::strip::{Bus, Channel, Strip};
use crate::template::ChannelTemplate;

/// The show format version that this build reads and writes.
pub const FORMAT_VERSION: u16 = 1;

/// The format version field of a show. It always holds
/// [`FORMAT_VERSION`]; [`crate::load_show`] migrates older versions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Format;

impl<C> Encode<C> for Format {
    fn encode<W: Write>(
        &self,
        e: &mut Encoder<W>,
        _: &mut C,
    ) -> Result<(), encode::Error<W::Error>> {
        e.u16(FORMAT_VERSION)?.ok()
    }
}

impl<'b, C> Decode<'b, C> for Format {
    fn decode(d: &mut Decoder<'b>, _: &mut C) -> Result<Self, decode::Error> {
        let position = d.position();
        if d.u16()? == FORMAT_VERSION {
            Ok(Self)
        } else {
            Err(decode::Error::message("show format version is not current").at(position))
        }
    }
}

/// The clock that drives the engine. One clock domain per show: the other
/// backend is not available in the show. CDDL `clock-source`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(flat)]
pub enum ClockSource {
    /// A local audio device, by its stable device name (the Core Audio
    /// device UID on macOS, the JACK server name on Linux).
    #[n(0)]
    Local(#[n(0)] String),
    /// The Tunnel network clock.
    #[n(1)]
    Tunnel,
    /// The AES67 network clock: the PTP grandmaster of this domain, or the
    /// engine's host as grandmaster when the network has no better clock.
    /// The show's AES67 streams run only with this clock.
    #[n(2)]
    Aes67 {
        /// The PTP domain.
        #[n(0)]
        domain: PtpDomain,
    },
}

/// What the cue bus carries when no strip is soloed. CDDL `cue-source`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[cbor(flat)]
pub enum CueSource {
    /// Silence.
    #[default]
    #[n(0)]
    Silent,
    /// A bus, for example main.
    #[n(1)]
    Bus(#[n(0)] BusId),
}

/// The stereo cue bus and its monitor controls. Every show has exactly
/// one. Soloed strips feed it at their PFL or AFL tap (the solo state is on
/// each strip). The patch sends it to outputs. Keys 2 to 6 are absent in
/// the document at their defaults. CDDL `cue-bus`.
///
/// The PFL trim acts on each PFL source as it enters the bus; then mono,
/// the level and dim act on the bus, in that order (`spec/dsp/base.md`).
#[derive(Clone, Copy, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CueBus {
    /// Key 0: the source when no strip is soloed.
    #[n(0)]
    pub idle: CueSource,
    /// Key 1: the level in dB (see [`crate::range::CUE_DB`]).
    #[cbor(n(1), with = "crate::cbor::float")]
    pub level_db: f32,
    /// Key 2: how a new solo acts on the other solos. Not in scenes.
    #[cbor(n(2), skip_if = "crate::cbor::is_default")]
    pub solo_mode: SoloMode,
    /// Key 3: true while the cue bus is dimmed by [`CueBus::dim_db`].
    #[cbor(n(3), skip_if = "crate::cbor::is_default")]
    pub dim: bool,
    /// Key 4: the dim level in dB (see [`crate::range::DIM_DB`]).
    #[cbor(n(4), with = "crate::cbor::dim_db", has_nil)]
    pub dim_db: f32,
    /// Key 5: true if both sides carry the mean of the two sides.
    #[cbor(n(5), skip_if = "crate::cbor::is_default")]
    pub mono: bool,
    /// Key 6: the gain in dB of each PFL source against the AFL sources
    /// (see [`crate::range::PFL_TRIM_DB`]).
    #[cbor(n(6), with = "crate::cbor::float", skip_if = "crate::cbor::is_default")]
    pub pfl_trim_db: f32,
}

impl Default for CueBus {
    fn default() -> Self {
        Self {
            idle: CueSource::Silent,
            level_db: 0.0,
            solo_mode: SoloMode::Additive,
            dim: false,
            dim_db: crate::range::DIM_DEFAULT_DB,
            mono: false,
            pfl_trim_db: 0.0,
        }
    }
}

/// A show: the complete, versioned state of a mix. CDDL `show`.
///
/// The engine owns the running show. Clients change it only through edits
/// ([`Show::apply`]) and parameter sets ([`Show::apply_sets`]).
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct Show {
    /// Key 0: the format version.
    #[n(0)]
    pub format: Format,
    /// Key 1: the ID.
    #[n(1)]
    pub id: ShowId,
    /// Key 2: the operator name.
    #[n(2)]
    pub name: String,
    /// Key 3: the system rate.
    #[cbor(n(3), with = "crate::cbor::rate")]
    pub rate: SampleRate,
    /// Key 4: the clock source.
    #[n(4)]
    pub clock: ClockSource,
    /// Key 5: the channels, in operator order.
    #[n(5)]
    pub channels: Vec<Channel>,
    /// Key 6: the buses, in operator order.
    #[n(6)]
    pub buses: Vec<Bus>,
    /// Key 7: the FX instances. Each sits in exactly one insert position.
    #[n(7)]
    pub fx: Vec<FxInstance>,
    /// Key 8: the cue bus.
    #[n(8)]
    pub cue: CueBus,
    /// Key 9: the patch.
    #[n(9)]
    pub patch: Patch,
    /// Key 10: the channel templates.
    #[n(10)]
    pub templates: Vec<ChannelTemplate>,
    /// Key 11: the scenes.
    #[n(11)]
    pub scenes: Vec<Scene>,
    /// Key 12: the recall safes: what no recall changes.
    #[n(12)]
    pub safes: RecallScope,
    /// Key 13: the MIDI map.
    #[n(13)]
    pub midi: MidiMap,
    /// Key 14: the OSC settings.
    #[n(14)]
    pub osc: OscSettings,
    /// Key 15: the AES67 streams. Absent in the document while it holds
    /// only defaults, so older shows load unchanged.
    #[cbor(n(15), skip_if = "Aes67::is_default")]
    pub aes67: Aes67,
    /// Key 16: the layers of operator surfaces. Absent in the document
    /// while it holds only defaults, so older shows load unchanged.
    #[cbor(n(16), skip_if = "Layers::is_default")]
    pub layers: Layers,
    /// Key 17: the DCA groups, in operator order. At most
    /// [`crate::MAX_DCAS`]. Absent in the document while empty.
    #[cbor(n(17), skip_if = "Vec::is_empty")]
    pub dcas: Vec<Dca>,
    /// Key 18: the mute groups, in operator order. At most
    /// [`crate::MAX_MUTE_GROUPS`]. Absent in the document while empty.
    #[cbor(n(18), skip_if = "Vec::is_empty")]
    pub mute_groups: Vec<MuteGroup>,
    /// Key 19: the scene pointers. Absent in the document while it holds
    /// only defaults, so older shows load unchanged.
    #[cbor(n(19), default, skip_if = "ScenePointers::is_default")]
    pub pointers: ScenePointers,
    /// Key 20: the soft keys, in operator order. At most
    /// [`crate::MAX_SOFT_KEYS`]. Absent in the document while empty.
    #[cbor(n(20), default, skip_if = "Vec::is_empty")]
    pub soft_keys: Vec<SoftKey>,
    /// Key 21: the signal generator. Absent in the document at its
    /// default.
    #[cbor(n(21), default, skip_if = "crate::cbor::is_default")]
    pub generator: Generator,
    /// Key 22: talkback. Absent in the document at its default.
    #[cbor(n(22), default, skip_if = "crate::cbor::is_default")]
    pub talkback: Talkback,
    /// Key 24: the metered taps and the loudness marks. Absent in the
    /// document while empty, so older shows load unchanged.
    #[cbor(n(24), default, skip_if = "Loudness::is_default")]
    pub loudness: Loudness,
    /// Key 43: the remote preamps, at most one per target. Absent in the
    /// document while empty.
    #[cbor(n(43), default, skip_if = "Vec::is_empty")]
    pub preamps: Vec<Preamp>,
    /// Key 64: the object renderers that channel positions go to. At most
    /// [`crate::MAX_RENDERERS`]. Absent in the document while empty.
    #[cbor(n(64), default, skip_if = "Vec::is_empty")]
    pub renderers: Vec<Renderer>,
}

impl Show {
    /// An empty show.
    pub fn new(id: ShowId, name: impl Into<String>, rate: SampleRate, clock: ClockSource) -> Self {
        Self {
            format: Format,
            id,
            name: name.into(),
            rate,
            clock,
            channels: Vec::new(),
            buses: Vec::new(),
            fx: Vec::new(),
            cue: CueBus::default(),
            patch: Patch::default(),
            templates: Vec::new(),
            scenes: Vec::new(),
            safes: RecallScope::default(),
            midi: MidiMap::default(),
            osc: OscSettings::default(),
            aes67: Aes67::default(),
            layers: Layers::default(),
            dcas: Vec::new(),
            mute_groups: Vec::new(),
            pointers: ScenePointers::default(),
            soft_keys: Vec::new(),
            generator: Generator::default(),
            talkback: Talkback::default(),
            loudness: Loudness::default(),
            preamps: Vec::new(),
            renderers: Vec::new(),
        }
    }

    /// The channel with `id`.
    ///
    /// # Errors
    ///
    /// [`ModelError::NotFound`].
    pub fn channel(&self, id: ChannelId) -> Result<&Channel, ModelError> {
        self.channels
            .iter()
            .find(|ch| ch.id == id)
            .ok_or(ModelError::NotFound(ObjectRef::Channel(id)))
    }

    /// The bus with `id`.
    ///
    /// # Errors
    ///
    /// [`ModelError::NotFound`].
    pub fn bus(&self, id: BusId) -> Result<&Bus, ModelError> {
        self.buses
            .iter()
            .find(|bus| bus.id == id)
            .ok_or(ModelError::NotFound(ObjectRef::Bus(id)))
    }

    /// The FX instance with `id`.
    ///
    /// # Errors
    ///
    /// [`ModelError::NotFound`].
    pub fn fx(&self, id: FxId) -> Result<&FxInstance, ModelError> {
        self.fx
            .iter()
            .find(|fx| fx.id == id)
            .ok_or(ModelError::NotFound(ObjectRef::Fx(id)))
    }

    /// The scene with `id`.
    ///
    /// # Errors
    ///
    /// [`ModelError::NotFound`].
    pub fn scene(&self, id: SceneId) -> Result<&Scene, ModelError> {
        self.scenes
            .iter()
            .find(|scene| scene.id == id)
            .ok_or(ModelError::NotFound(ObjectRef::Scene(id)))
    }

    /// The channel or bus `strip`.
    ///
    /// # Errors
    ///
    /// [`ModelError::NotFound`].
    pub fn strip(&self, strip: StripRef) -> Result<&dyn Strip, ModelError> {
        match strip {
            StripRef::Channel(id) => self.channel(id).map(|ch| ch as &dyn Strip),
            StripRef::Bus(id) => self.bus(id).map(|bus| bus as &dyn Strip),
        }
    }

    /// The channel or bus `strip`, for change.
    pub(crate) fn strip_mut(&mut self, strip: StripRef) -> Option<&mut dyn Strip> {
        match strip {
            StripRef::Channel(id) => self
                .channels
                .iter_mut()
                .find(|ch| ch.id == id)
                .map(|ch| ch as &mut dyn Strip),
            StripRef::Bus(id) => self
                .buses
                .iter_mut()
                .find(|bus| bus.id == id)
                .map(|bus| bus as &mut dyn Strip),
        }
    }

    /// Every strip: the channels, then the buses, in operator order.
    pub fn strips(&self) -> impl Iterator<Item = &dyn Strip> {
        let channels = self.channels.iter().map(|ch| ch as &dyn Strip);
        channels.chain(self.buses.iter().map(|bus| bus as &dyn Strip))
    }

    /// The strip whose inserts hold the FX instance `fx`, if any.
    pub fn fx_owner(&self, fx: FxId) -> Option<StripRef> {
        self.strips()
            .find(|strip| strip.inserts().contains(&Some(fx)))
            .map(Strip::strip_ref)
    }
}
