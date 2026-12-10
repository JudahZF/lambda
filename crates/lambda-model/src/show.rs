//! The show document and object lookup.

use std::collections::HashMap;

use lambda_catalogue::SampleRate;
use minicbor::decode::{self, Decoder};
use minicbor::encode::{self, Encoder, Write};
use minicbor::{Decode, Encode};

use crate::aes67::{Aes67, PtpDomain};
use crate::automix::AutomixGroup;
use crate::control::{MidiMap, OscSettings};
use crate::cue::CueBus;
use crate::cues::CueList;
use crate::error::ModelError;
use crate::fx::FxInstance;
use crate::gang::Gang;
use crate::groups::{Dca, MuteGroup};
use crate::id::{BusId, ChannelId, FxId, ObjectRef, SceneId, ShowId, StripRef};
use crate::layer::Layers;
use crate::loudness::Loudness;
use crate::param::{ParamRef, ParamValue, StripValue, ValueSpec};
use crate::patch::Patch;
use crate::preamp::Preamp;
use crate::renderer::Renderer;
use crate::scene::{RecallScope, Scene, SceneData, ScenePointers};
use crate::scene_actions::OscTarget;
use crate::signals::{Generator, Talkback};
use crate::softkey::SoftKey;
use crate::soundcheck::Soundcheck;
use crate::strip::{Bus, Channel, Strip};
use crate::template::ChannelTemplate;

/// The show format version that this build writes.
///
/// Version 2 holds scenes by reference: a head in `scenes` and the body in
/// `scene_data`. Version 1 held each scene's values inline; it still loads.
pub const FORMAT_VERSION: u16 = 2;

/// The format version field of a show. It encodes [`FORMAT_VERSION`] and
/// decodes every version that this build reads; [`crate::load_show`]
/// migrates older versions.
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
        if (1..=FORMAT_VERSION).contains(&d.u16()?) {
            Ok(Self)
        } else {
            Err(decode::Error::message("show format version is not supported").at(position))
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
    /// Key 8: Cue A, the cue bus of every show before Cue B.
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
    /// Key 23: the automix groups, in operator order. At most
    /// [`crate::MAX_AUTOMIX_GROUPS`]. Absent in the document while empty,
    /// so older shows load unchanged.
    #[cbor(n(23), default, skip_if = "Vec::is_empty")]
    pub automix: Vec<AutomixGroup>,
    /// Key 24: the metered taps and the loudness marks. Absent in the
    /// document while empty, so older shows load unchanged.
    #[cbor(n(24), default, skip_if = "Loudness::is_default")]
    pub loudness: Loudness,
    /// Key 25: Cue B. Absent in the document at its default, so older
    /// shows load unchanged.
    #[cbor(n(25), default, skip_if = "crate::cbor::is_default")]
    pub cue_b: CueBus,
    /// Key 26: the gangs, in operator order. At most
    /// [`crate::MAX_GANGS`]. Absent in the document while empty, so older
    /// shows load unchanged.
    #[cbor(n(26), default, skip_if = "Vec::is_empty")]
    pub gangs: Vec<Gang>,
    /// Key 27: the bodies and target tables of the scenes, in the document
    /// form only (architecture section 6, "Scenes by reference"). Absent
    /// in the wire form: snapshots, deltas and the running show of an
    /// engine.
    #[cbor(n(27), default, skip_if = "SceneData::is_empty")]
    pub scene_data: SceneData,
    /// Key 28: the virtual soundcheck: the channels that stay live, and
    /// while the mode is on, the sources from before it. Absent at the
    /// default, so older shows load unchanged.
    #[cbor(n(28), default, skip_if = "Soundcheck::is_default")]
    pub soundcheck: Soundcheck,
    /// Key 29: the cue lists, in operator order. At most
    /// [`crate::MAX_CUE_LISTS`]. Absent while empty, so older shows load
    /// unchanged.
    #[cbor(n(29), default, skip_if = "Vec::is_empty")]
    pub cue_lists: Vec<CueList>,
    /// Key 30: the OSC targets that scenes send to, by name. At most
    /// [`crate::MAX_OSC_TARGETS`]. Absent while empty, so older shows load
    /// unchanged.
    #[cbor(n(30), default, skip_if = "Vec::is_empty")]
    pub osc_targets: Vec<OscTarget>,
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
            automix: Vec::new(),
            loudness: Loudness::default(),
            cue_b: CueBus::default(),
            gangs: Vec::new(),
            scene_data: SceneData::default(),
            soundcheck: Soundcheck::default(),
            cue_lists: Vec::new(),
            osc_targets: Vec::new(),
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

    /// The objects of the show by ID, for many lookups in a row.
    pub fn lookup(&self) -> Lookup<'_> {
        // A map collects the last item of a key, so the items go in
        // reverse: the first wins, as in a search of the list.
        let mut owners = HashMap::new();
        for strip in self.strips() {
            for fx in strip.inserts().iter().flatten() {
                owners.entry(*fx).or_insert_with(|| strip.strip_ref());
            }
        }
        Lookup {
            show: self,
            channels: (self.channels.iter().rev()).map(|ch| (ch.id, ch)).collect(),
            buses: (self.buses.iter().rev()).map(|bus| (bus.id, bus)).collect(),
            fx: (self.fx.iter().rev()).map(|fx| (fx.id, fx)).collect(),
            owners,
        }
    }
}

/// Finds the objects that a parameter names: [`Show`] searches its lists,
/// [`Lookup`] its maps. Both find the same object or give the same error.
pub(crate) trait Objects {
    fn channel(&self, id: ChannelId) -> Result<&Channel, ModelError>;
    fn bus(&self, id: BusId) -> Result<&Bus, ModelError>;
    fn fx(&self, id: FxId) -> Result<&FxInstance, ModelError>;

    fn strip(&self, strip: StripRef) -> Result<&dyn Strip, ModelError> {
        match strip {
            StripRef::Channel(id) => self.channel(id).map(|ch| ch as &dyn Strip),
            StripRef::Bus(id) => self.bus(id).map(|bus| bus as &dyn Strip),
        }
    }
}

impl Objects for Show {
    fn channel(&self, id: ChannelId) -> Result<&Channel, ModelError> {
        Self::channel(self, id)
    }

    fn bus(&self, id: BusId) -> Result<&Bus, ModelError> {
        Self::bus(self, id)
    }

    fn fx(&self, id: FxId) -> Result<&FxInstance, ModelError> {
        Self::fx(self, id)
    }
}

/// The objects of a show by ID ([`Show::lookup`]), for many lookups in a
/// row: each lookup on [`Show`] searches a list. A parameter has the same
/// value, values, owner and errors here as on the show.
pub struct Lookup<'a> {
    show: &'a Show,
    channels: HashMap<ChannelId, &'a Channel>,
    buses: HashMap<BusId, &'a Bus>,
    fx: HashMap<FxId, &'a FxInstance>,
    /// The first strip whose inserts hold each FX instance.
    owners: HashMap<FxId, StripRef>,
}

impl Lookup<'_> {
    /// As [`Show::param`].
    ///
    /// # Errors
    ///
    /// As [`Show::param`].
    pub fn param(&self, target: &ParamRef) -> Result<(ParamValue, ValueSpec), ModelError> {
        self.show.param_in(self, target)
    }

    /// As [`Show::strip_params`], each parameter with what [`Show::param`]
    /// gives for it.
    pub fn strip_values(&self, strip: StripRef) -> Vec<StripValue> {
        self.show.strip_values(self, strip)
    }

    /// As [`Show::known_value`].
    pub fn known_value(&self, target: &ParamRef) -> Option<ParamValue> {
        self.show.known_value_in(self, target)
    }

    /// As [`Show::owner`].
    pub fn owner(&self, target: &ParamRef) -> Option<StripRef> {
        match target.fx() {
            Some(fx) => self.owners.get(&fx).copied(),
            None => self.show.owner(target),
        }
    }
}

impl Objects for Lookup<'_> {
    fn channel(&self, id: ChannelId) -> Result<&Channel, ModelError> {
        (self.channels.get(&id).copied()).ok_or(ModelError::NotFound(ObjectRef::Channel(id)))
    }

    fn bus(&self, id: BusId) -> Result<&Bus, ModelError> {
        (self.buses.get(&id).copied()).ok_or(ModelError::NotFound(ObjectRef::Bus(id)))
    }

    fn fx(&self, id: FxId) -> Result<&FxInstance, ModelError> {
        (self.fx.get(&id).copied()).ok_or(ModelError::NotFound(ObjectRef::Fx(id)))
    }
}
