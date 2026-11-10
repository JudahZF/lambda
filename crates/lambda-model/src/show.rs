//! The show document and object lookup.

use lambda_dsp::SampleRate;
use minicbor::decode::{self, Decoder};
use minicbor::encode::{self, Encoder, Write};
use minicbor::{Decode, Encode};

use crate::aes67::{Aes67, PtpDomain};
use crate::control::{MidiMap, OscSettings};
use crate::error::ModelError;
use crate::fx::FxInstance;
use crate::id::{BusId, ChannelId, FxId, ObjectRef, SceneId, ShowId, StripRef};
use crate::layer::Layers;
use crate::patch::Patch;
use crate::scene::{RecallScope, Scene, ScenePointers};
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

/// The stereo cue bus. Every show has exactly one. Soloed strips feed it at
/// their PFL or AFL tap (the solo state is on each strip). The patch sends
/// it to outputs. CDDL `cue-bus`.
#[derive(Clone, Copy, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct CueBus {
    /// Key 0: the source when no strip is soloed.
    #[n(0)]
    pub idle: CueSource,
    /// Key 1: the level in dB (see [`crate::range::CUE_DB`]).
    #[cbor(n(1), with = "crate::cbor::float")]
    pub level_db: f32,
}

impl Default for CueBus {
    fn default() -> Self {
        Self {
            idle: CueSource::Silent,
            level_db: 0.0,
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
    /// Key 19: the scene pointers. Absent in the document while it holds
    /// only defaults, so older shows load unchanged.
    #[cbor(n(19), default, skip_if = "ScenePointers::is_default")]
    pub pointers: ScenePointers,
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
            pointers: ScenePointers::default(),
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
