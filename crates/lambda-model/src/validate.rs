//! Show validation.

use std::collections::{HashMap, HashSet};

use lambda_catalogue::base::StereoMode;
use lambda_catalogue::{BusFormat, FxKind, Width};

use crate::aes67::AES67_CHANNELS;
use crate::control::MidiAction;
use crate::edit::overlaps;
use crate::error::ModelError;
use crate::fx::{MAX_LATENCY_RESERVE, MAX_PLUGIN_STATE_BYTES, MAX_SHOW_STATE_BYTES, PluginState};
use crate::id::{BusId, FxId, ObjectRef, StripRef};
use crate::layer::{MAX_LAYER_COLUMNS, MAX_LAYERS, MAX_MAIN_COLUMNS};
use crate::loudness::{LOUDNESS_TARGET_LUFS, MAX_LOUDNESS_TAPS, TRUE_PEAK_LIMIT_DB};
use crate::param::{BusParam, ChannelParam, ParamRef, ParamValue, ValueSpec};
use crate::patch::{DirectTap, MAX_ALIGNMENT_GROUPS, MAX_FIXED_LATENCY_US};
use crate::scene::{GroupSet, MAX_SCENES, RecallScope, StripSet};
use crate::show::{Objects, Show};
use crate::softkey::{MAX_SOFT_KEYS, SoftKeyAction};
use crate::strip::{Bus, STRIP_INSERTS};
use crate::template::MAX_TEMPLATE_INSERTS;

/// The most bytes of one free text of a show: its name, a strip, scene,
/// template, group or stream name, a scene's notes, a soft key's label,
/// the local clock device and a plug-in's name, vendor and version. A show
/// stays far under one message whatever its texts hold.
pub const MAX_TEXT_BYTES: usize = 4096;

/// The state of a bus in the cycle search.
#[derive(Clone, Copy, PartialEq)]
enum Visit {
    /// On the current search path.
    Open,
    /// Searched; no cycle through it.
    Done,
}

impl Show {
    /// Checks every rule of the model: IDs are unique, references exist,
    /// values are in range (FX values against the catalogue, plug-in values
    /// 0 to 1), plug-in data matches the kind and is in its limits, each
    /// strip has [`STRIP_INSERTS`] insert positions, widths match, each FX
    /// instance sits in exactly one insert position, the bus graph has no
    /// cycle, no bus needs more input connections than its profile has,
    /// each side-chain key is on a kind
    /// that takes one, names a strip that exists and makes no cycle through
    /// sends and keys, the AES67 streams fit the AES67
    /// channels without overlap, the alignment groups are at most
    /// [`MAX_ALIGNMENT_GROUPS`] with fixed latencies in range and outputs
    /// name only groups that exist, the layers are in their limits and name
    /// only strips that exist, the destinations of the generator and
    /// talkback exist and occur once, the scene pointers name scenes that
    /// exist, each soft key's action fits a target that exists, there are
    /// at most [`crate::MAX_RENDERERS`] renderers, and each channel object
    /// names a renderer that exists and an object that no other channel
    /// names. The
    /// talkback input is any I/O channel: it is mono, and an input that the
    /// backend does not have reads silence.
    ///
    /// A receive's channel count comes from its SDP at run time, so for a
    /// receive only the first input is checked: it is an AES67 input, and no
    /// other receive starts there. When the host finds the stream, it checks
    /// the whole range. It does not subscribe a receive that passes the last
    /// AES67 input or covers the first input of another receive, and its
    /// host report says why.
    ///
    /// # Errors
    ///
    /// The first rule that fails, in a fixed order.
    pub fn validate(&self) -> Result<(), ModelError> {
        self.check_ids()?;
        self.check_strips()?;
        self.check_fx()?;
        self.check_bus_graph()?;
        self.check_keys()?;
        self.check_patch()?;
        self.check_aes67()?;
        self.check_groups()?;
        self.check_gangs()?;
        self.check_soundcheck()?;
        self.check_automix()?;
        self.check_signals()?;
        self.check_layers()?;
        self.check_cues()?;
        self.check_templates()?;
        self.check_scenes()?;
        self.check_cue_lists()?;
        self.check_osc_targets()?;
        for scene in [self.pointers.last, self.pointers.next]
            .into_iter()
            .flatten()
        {
            self.scene(scene)?;
        }
        self.check_scope(&self.safes)?;
        self.check_preamps()?;
        self.check_renderers()?;
        self.check_midi()?;
        self.check_soft_keys()?;
        self.check_loudness()?;
        self.check_texts()
    }

    /// The metered taps: at most [`MAX_LOUDNESS_TAPS`], each once, each on a
    /// strip of the show; and the marks in their ranges.
    fn check_loudness(&self) -> Result<(), ModelError> {
        let taps = &self.loudness.taps;
        let repeated = (taps.iter().enumerate()).any(|(i, tap)| taps[..i].contains(tap));
        if taps.len() > MAX_LOUDNESS_TAPS || repeated {
            return Err(ModelError::LoudnessTaps(
                u32::try_from(taps.len()).unwrap_or(u32::MAX),
            ));
        }
        for tap in taps {
            self.strip(tap.strip)?;
        }
        let marks = self.loudness.marks;
        let inside = |value: Option<f32>, (low, high): (f32, f32)| {
            value.is_none_or(|value| (low..=high).contains(&value))
        };
        if !inside(marks.target_lufs, LOUDNESS_TARGET_LUFS)
            || !inside(marks.true_peak_db, TRUE_PEAK_LIMIT_DB)
        {
            return Err(ModelError::LoudnessMark);
        }
        Ok(())
    }

    /// Every name, label and note is at most [`MAX_TEXT_BYTES`].
    fn check_texts(&self) -> Result<(), ModelError> {
        let clock = match &self.clock {
            crate::show::ClockSource::Local(device) => Some(device.as_str()),
            _ => None,
        };
        let plugins = (self.fx.iter())
            .filter_map(|fx| fx.plugin.as_deref())
            .flat_map(|data| {
                let plugin = &data.plugin;
                [&plugin.name, &plugin.vendor, &plugin.version].map(String::as_str)
            });
        let texts = std::iter::once(self.name.as_str())
            .chain(clock)
            .chain(self.strips().map(crate::strip::Strip::name))
            .chain(
                self.scenes
                    .iter()
                    .flat_map(|scene| [&scene.name, &scene.notes])
                    .map(String::as_str),
            )
            .chain(self.templates.iter().map(|template| template.name.as_str()))
            .chain(self.dcas.iter().map(|dca| dca.name.as_str()))
            .chain(self.mute_groups.iter().map(|group| group.name.as_str()))
            .chain(self.automix.iter().map(|group| group.name.as_str()))
            .chain(self.gangs.iter().map(|gang| gang.name.as_str()))
            .chain(self.patch.groups.iter().map(|group| group.name.as_str()))
            .chain(
                self.preamps
                    .iter()
                    .flat_map(|preamp| match &preamp.target {
                        crate::preamp::PreampTarget::Local { device, .. } => [Some(device), None],
                        crate::preamp::PreampTarget::Driver { driver, device, .. } => {
                            [Some(driver), Some(device)]
                        }
                        crate::preamp::PreampTarget::Tunnel { .. } => [None, None],
                    })
                    .flatten()
                    .map(String::as_str),
            )
            .chain(self.soft_keys.iter().map(|key| key.label.as_str()))
            .chain(self.renderers.iter().map(|renderer| renderer.name.as_str()))
            .chain(
                self.aes67
                    .receives
                    .iter()
                    .map(|receive| receive.session.as_str()),
            )
            .chain(self.aes67.sends.iter().map(|send| send.session.as_str()))
            .chain(plugins);
        match texts.map(str::len).max() {
            Some(bytes) if bytes > MAX_TEXT_BYTES => Err(ModelError::TextSize(
                u32::try_from(bytes).unwrap_or(u32::MAX),
            )),
            _ => Ok(()),
        }
    }

    /// The mono input connections that the sends into `bus` use. A source
    /// uses one connection per channel of its width.
    pub fn bus_inputs(&self, bus: BusId) -> u32 {
        self.strips()
            .filter(|strip| strip.sends().iter().any(|send| send.bus == bus))
            .map(|strip| u32::from(strip.channels()))
            .sum()
    }

    fn check_ids(&self) -> Result<(), ModelError> {
        let objects = (self.channels.iter().map(|ch| ObjectRef::Channel(ch.id)))
            .chain(self.buses.iter().map(|bus| ObjectRef::Bus(bus.id)))
            .chain(self.fx.iter().map(|fx| ObjectRef::Fx(fx.id)))
            .chain(self.scenes.iter().map(|scene| ObjectRef::Scene(scene.id)))
            .chain(self.templates.iter().map(|t| ObjectRef::Template(t.id)))
            .chain(self.aes67.receives.iter().map(|r| ObjectRef::Stream(r.id)))
            .chain(self.aes67.sends.iter().map(|s| ObjectRef::Stream(s.id)))
            .chain(self.layers.layers.iter().map(|l| ObjectRef::Layer(l.id)))
            .chain(self.dcas.iter().map(|dca| ObjectRef::Dca(dca.id)))
            .chain(self.mute_groups.iter().map(|g| ObjectRef::MuteGroup(g.id)))
            .chain(self.soft_keys.iter().map(|key| ObjectRef::SoftKey(key.id)))
            .chain(self.automix.iter().map(|g| ObjectRef::AutomixGroup(g.id)))
            .chain(self.gangs.iter().map(|g| ObjectRef::Gang(g.id)))
            .chain(self.cue_lists.iter().map(|l| ObjectRef::CueList(l.id)))
            .chain(self.preamps.iter().map(|p| ObjectRef::Preamp(p.id)))
            .chain(self.renderers.iter().map(|r| ObjectRef::Renderer(r.id)))
            .chain(
                self.patch
                    .groups
                    .iter()
                    .map(|g| ObjectRef::AlignmentGroup(g.id)),
            );
        let mut seen = HashSet::new();
        for object in objects {
            if !seen.insert(object.uuid()) {
                return Err(ModelError::DuplicateId(object));
            }
        }
        Ok(())
    }

    fn check_strips(&self) -> Result<(), ModelError> {
        let lookup = self.lookup();
        for strip in self.strips() {
            let at = strip.strip_ref();
            let count = strip.inserts().len();
            if count != usize::from(STRIP_INSERTS) {
                return Err(ModelError::InsertCount {
                    strip: at,
                    count: u32::try_from(count).unwrap_or(u32::MAX),
                });
            }
            for id in strip.inserts().iter().flatten() {
                let fx = lookup.fx(*id).map_err(|_| ModelError::Dangling {
                    from: at.into(),
                    to: ObjectRef::Fx(*id),
                })?;
                if fx.width != strip.width() {
                    return Err(ModelError::WidthMismatch { fx: *id, strip: at });
                }
            }
            let mut targets = HashSet::new();
            for send in strip.sends() {
                let to = lookup.bus(send.bus).map_err(|_| ModelError::Dangling {
                    from: at.into(),
                    to: ObjectRef::Bus(send.bus),
                })?;
                let from = strip.format();
                if let StripRef::Bus(from_id) = at
                    && from.is_surround()
                    && to.format.is_surround()
                    && to.format != from
                {
                    return Err(ModelError::SendFormat {
                        from: from_id,
                        to: send.bus,
                    });
                }
                if !to.format.is_surround()
                    && (send.position != crate::strip::Position::DEFAULT
                        || send.lfe_db != f32::NEG_INFINITY)
                {
                    return Err(ModelError::NoSuchParam(ParamRef::Send {
                        from: at,
                        to: send.bus,
                        param: crate::param::SendParam::Azimuth,
                    }));
                }
                if !targets.insert(send.bus) {
                    return Err(ModelError::DuplicateSend {
                        from: at,
                        to: send.bus,
                    });
                }
            }
            for (target, found) in lookup.strip_values(at) {
                let (value, spec) = found?;
                spec.check(target, value)?;
            }
        }
        // The checks above cover every known preamp value; an ID that the
        // stage does not have is no parameter.
        for ch in &self.channels {
            if let Some(id) = (ch.preamp.0.keys())
                .find(|id| !crate::PREAMP_PARAMS.iter().any(|desc| desc.id == **id))
            {
                return Err(ModelError::NoSuchParam(ParamRef::Preamp(ch.id, *id)));
            }
        }
        for ch in self.channels.iter().filter(|ch| ch.width == Width::Mono) {
            let stereo_only = [
                (ch.invert[1], ChannelParam::InvertRight),
                (
                    ch.stereo_mode != StereoMode::LeftRight,
                    ChannelParam::StereoMode,
                ),
                (
                    ch.stereo_width.to_bits() != 100.0_f32.to_bits(),
                    ChannelParam::StereoWidth,
                ),
            ];
            if let Some((_, param)) = stereo_only.into_iter().find(|(set, _)| *set) {
                return Err(ModelError::NoSuchParam(ParamRef::Channel(ch.id, param)));
            }
        }
        for bus in self
            .buses
            .iter()
            .filter(|bus| bus.format != BusFormat::Stereo)
        {
            let stereo_only = [
                (bus.invert[1], BusParam::InvertRight),
                (
                    !bus.follow_pan && bus.format == BusFormat::Mono,
                    BusParam::FollowPan,
                ),
            ];
            if let Some((_, param)) = stereo_only.into_iter().find(|(set, _)| *set) {
                return Err(ModelError::NoSuchParam(ParamRef::Bus(bus.id, param)));
            }
        }
        Ok(())
    }

    fn check_fx(&self) -> Result<(), ModelError> {
        let mut placed: HashMap<FxId, usize> = HashMap::new();
        for id in self.strips().flat_map(|s| s.inserts().iter().flatten()) {
            *placed.entry(*id).or_default() += 1;
        }
        for fx in &self.fx {
            match placed.get(&fx.id) {
                None => return Err(ModelError::FxUnplaced(fx.id)),
                Some(1) => {}
                Some(_) => return Err(ModelError::FxPlacedTwice(fx.id)),
            }
            if let Some(param) = fx
                .params
                .0
                .keys()
                .find(|id| !fx.kind.params().iter().any(|desc| desc.id == **id))
            {
                return Err(ModelError::NoSuchParam(ParamRef::Fx(fx.id, *param)));
            }
            if (fx.kind == FxKind::Plugin) != fx.plugin.is_some() {
                return Err(ModelError::PluginData(fx.id));
            }
            if let Some(plugin) = &fx.plugin {
                if !plugin.plugin.is_valid() {
                    return Err(ModelError::PluginReference(fx.id));
                }
                if plugin.state.len() > MAX_PLUGIN_STATE_BYTES {
                    return Err(ModelError::PluginStateSize {
                        fx: fx.id,
                        bytes: u32::try_from(plugin.state.len()).unwrap_or(u32::MAX),
                    });
                }
                if plugin.reserve > MAX_LATENCY_RESERVE {
                    return Err(ModelError::LatencyReserve {
                        fx: fx.id,
                        frames: plugin.reserve,
                    });
                }
            }
        }
        // The show document holds the bytes once for each instance.
        let total: u64 = (self.states().filter_map(PluginState::reference))
            .map(|reference| u64::from(reference.size))
            .sum();
        if total > MAX_SHOW_STATE_BYTES {
            return Err(ModelError::ShowStateSize(total));
        }
        Ok(())
    }

    fn check_bus_graph(&self) -> Result<(), ModelError> {
        let buses: HashMap<BusId, &Bus> = self.buses.iter().map(|bus| (bus.id, bus)).collect();
        let mut visits = HashMap::new();
        let mut stack = Vec::new();
        for bus in &self.buses {
            find_cycle(bus.id, &buses, &mut visits, &mut stack)?;
        }
        for bus in &self.buses {
            let needed = self.bus_inputs(bus.id);
            let available = u32::from(bus.profile.get());
            if needed > available {
                return Err(ModelError::BusFanIn {
                    bus: bus.id,
                    needed,
                    available,
                });
            }
        }
        Ok(())
    }

    /// Each side-chain key: its kind takes a key, its strip exists, and it
    /// makes no cycle. The key of an instance on strip T from strip S is an
    /// edge S to T; a send is an edge from its strip to its bus. An edge is
    /// on a cycle when T reaches S. A key from T itself is a cycle unless it
    /// is at the pre-insert tap, which comes before the inserts.
    fn check_keys(&self) -> Result<(), ModelError> {
        let mut after: HashMap<StripRef, Vec<StripRef>> = HashMap::new();
        for strip in self.strips() {
            let from = strip.strip_ref();
            for send in strip.sends() {
                after.entry(from).or_default().push(StripRef::Bus(send.bus));
            }
        }
        // The automix gain of each member comes from the inserts of every
        // member of its group, so a key between two members makes a cycle
        // (`spec/dsp/automix.md`, "Engine placement").
        for group in &self.automix {
            for member in &group.members {
                let others = (group.members.iter())
                    .filter(|other| other.channel != member.channel)
                    .map(|other| StripRef::Channel(other.channel));
                (after.entry(StripRef::Channel(member.channel)).or_default()).extend(others);
            }
        }
        let mut keys = Vec::new();
        for fx in &self.fx {
            let Some(key) = fx.key else { continue };
            if !fx.kind.takes_key() {
                return Err(ModelError::KeyKind(fx.id));
            }
            self.strip(key.strip).map_err(|_| ModelError::Dangling {
                from: ObjectRef::Fx(fx.id),
                to: key.strip.into(),
            })?;
            let Some(owner) = self.fx_owner(fx.id) else {
                continue;
            };
            if owner == key.strip {
                if key.tap != DirectTap::PreInsert {
                    return Err(ModelError::KeyCycle(fx.id));
                }
                continue;
            }
            after.entry(key.strip).or_default().push(owner);
            keys.push((fx.id, key.strip, owner));
        }
        for (fx, source, owner) in keys {
            let mut seen = HashSet::from([owner]);
            let mut next = vec![owner];
            while let Some(strip) = next.pop() {
                if strip == source {
                    return Err(ModelError::KeyCycle(fx));
                }
                for &to in after.get(&strip).into_iter().flatten() {
                    if seen.insert(to) {
                        next.push(to);
                    }
                }
            }
        }
        Ok(())
    }

    fn check_patch(&self) -> Result<(), ModelError> {
        let mut sides = HashSet::new();
        for input in &self.patch.inputs {
            let channel = self.channel(input.channel)?;
            if !sides.insert((input.channel, input.side)) {
                return Err(ModelError::DuplicateInputPatch {
                    channel: input.channel,
                    side: input.side,
                });
            }
            if channel.width == Width::Stereo && input.input.0 == u16::MAX {
                return Err(ModelError::IoChannelRange(input.input));
            }
        }
        let mut used = HashSet::new();
        for output in &self.patch.outputs {
            match output.source {
                crate::patch::OutputSource::Bus(id) => {
                    self.bus(id)?;
                }
                crate::patch::OutputSource::Direct { channel, .. } => {
                    self.channel(channel)?;
                }
                // The engine's admission checks that the input exists.
                crate::patch::OutputSource::Cue(_) | crate::patch::OutputSource::Tie(_) => {}
            }
            for offset in 0..self.output_width(output.source) {
                let channel = output
                    .output
                    .0
                    .checked_add(offset)
                    .ok_or(ModelError::IoChannelRange(output.output))?;
                if !used.insert(channel) {
                    return Err(ModelError::OutputConflict(crate::patch::IoChannel(channel)));
                }
            }
            if let Some(group) = output.group {
                self.patch.group(group)?;
            }
        }
        let groups = &self.patch.groups;
        if groups.len() > MAX_ALIGNMENT_GROUPS {
            return Err(ModelError::TooManyAlignmentGroups(
                u32::try_from(groups.len()).unwrap_or(u32::MAX),
            ));
        }
        let fixed =
            (groups.iter().map(|group| group.fixed_us)).chain([self.patch.default_fixed_us]);
        if let Some(us) = fixed.flatten().find(|&us| us > MAX_FIXED_LATENCY_US) {
            return Err(ModelError::FixedLatency(us));
        }
        Ok(())
    }

    fn check_layers(&self) -> Result<(), ModelError> {
        let layers = &self.layers.layers;
        if layers.len() > MAX_LAYERS {
            return Err(ModelError::TooManyLayers(
                u32::try_from(layers.len()).unwrap_or(u32::MAX),
            ));
        }
        for layer in layers {
            if layer.columns.len() > MAX_LAYER_COLUMNS {
                return Err(ModelError::LayerColumns {
                    layer: layer.id,
                    columns: u32::try_from(layer.columns.len()).unwrap_or(u32::MAX),
                });
            }
            for item in layer.columns.iter().flatten() {
                let (exists, to) = match (item.strip(), item.group()) {
                    (Some(strip), _) => (self.strip(strip).is_ok(), strip.into()),
                    (None, Some(group)) => (self.members(group).is_ok(), group.into()),
                    (None, None) => continue,
                };
                if !exists {
                    return Err(ModelError::Dangling {
                        from: ObjectRef::Layer(layer.id),
                        to,
                    });
                }
            }
        }
        if let Some(main) = &self.layers.main {
            let repeats = (1..main.len()).any(|at| main[at..].contains(&main[at - 1]));
            if main.is_empty() || main.len() > MAX_MAIN_COLUMNS || repeats {
                return Err(ModelError::MainColumns);
            }
            for strip in main.iter().filter_map(|column| column.strip()) {
                self.strip(strip)?;
            }
        }
        Ok(())
    }

    fn check_aes67(&self) -> Result<(), ModelError> {
        let receives = &self.aes67.receives;
        for (index, receive) in receives.iter().enumerate() {
            if receive.session.is_empty() {
                return Err(ModelError::SessionName(receive.id));
            }
            if receive.input.0 >= AES67_CHANNELS {
                return Err(ModelError::StreamRange(receive.id));
            }
            if let Some(other) = receives[..index].iter().find(|r| r.input == receive.input) {
                return Err(ModelError::StreamOverlap {
                    stream: receive.id,
                    other: other.id,
                });
            }
        }
        let sends = &self.aes67.sends;
        for (index, send) in sends.iter().enumerate() {
            let earlier = &sends[..index];
            if send.session.is_empty() || earlier.iter().any(|s| s.session == send.session) {
                return Err(ModelError::SessionName(send.id));
            }
            let max = send.packet_time.max_channels(self.rate);
            if send.channels.get() > max {
                return Err(ModelError::StreamChannels {
                    stream: send.id,
                    channels: send.channels.get(),
                    max,
                });
            }
            let channels = u16::from(send.channels.get());
            if u32::from(send.output.0) + u32::from(channels) > u32::from(AES67_CHANNELS) {
                return Err(ModelError::StreamRange(send.id));
            }
            if let Some(other) = earlier
                .iter()
                .find(|s| overlaps(send.output, channels, s.output, u16::from(s.channels.get())))
            {
                return Err(ModelError::StreamOverlap {
                    stream: send.id,
                    other: other.id,
                });
            }
            if send.group.is_some() && earlier.iter().any(|s| s.group == send.group) {
                return Err(ModelError::DuplicateGroup(send.id));
            }
        }
        Ok(())
    }

    fn check_templates(&self) -> Result<(), ModelError> {
        for template in &self.templates {
            if template.inserts.len() > MAX_TEMPLATE_INSERTS {
                return Err(ModelError::TemplateTooLong {
                    template: template.id,
                    positions: u32::try_from(template.inserts.len()).unwrap_or(u32::MAX),
                });
            }
            for (position, content) in (0u8..).zip(&template.inserts) {
                let Some(content) = content else { continue };
                if content.kind == FxKind::Plugin {
                    return Err(ModelError::TemplatePlugin {
                        template: template.id,
                        position,
                    });
                }
                for (param, value) in &content.params.0 {
                    let valid = content
                        .kind
                        .params()
                        .iter()
                        .find(|desc| desc.id == *param)
                        .is_some_and(|desc| {
                            ValueSpec::fx(desc).accepts(ParamValue::Number(*value))
                        });
                    if !valid {
                        return Err(ModelError::TemplateParam {
                            template: template.id,
                            position,
                            param: param.0,
                        });
                    }
                }
            }
        }
        Ok(())
    }

    /// The scene heads: at most [`MAX_SCENES`], unique numbers, valid
    /// scopes, and a body each. The bodies are checked as they come
    /// ([`crate::SceneReader::checked`]).
    fn check_scenes(&self) -> Result<(), ModelError> {
        if self.scenes.len() > MAX_SCENES {
            return Err(ModelError::TooManyScenes(
                u32::try_from(self.scenes.len()).unwrap_or(u32::MAX),
            ));
        }
        let mut numbers = HashSet::new();
        for scene in &self.scenes {
            if !numbers.insert(scene.number) {
                return Err(ModelError::DuplicateSceneNumber {
                    scene: scene.id,
                    number: scene.number,
                });
            }
            let from = ObjectRef::Scene(scene.id);
            let dangling = |error| match error {
                ModelError::NotFound(to) => ModelError::Dangling { from, to },
                other => other,
            };
            self.check_scope(&scene.scope).map_err(dangling)?;
            self.check_scene_actions(scene)?;
            if scene.body.size == 0 {
                return Err(ModelError::SceneData(scene.id));
            }
        }
        Ok(())
    }

    /// Each strip and FX instance that a rule names exists. An FX rule
    /// holds no group or only Inserts, and names an instance no other rule
    /// names.
    fn check_scope(&self, scope: &RecallScope) -> Result<(), ModelError> {
        let mut named = HashSet::new();
        for rule in &scope.0 {
            match &rule.strips {
                StripSet::All => {}
                StripSet::Only(strips) => {
                    for strip in strips {
                        self.strip(*strip)?;
                    }
                }
                StripSet::Fx(fx) => {
                    self.fx(*fx)?;
                    let groups = rule.groups;
                    if !named.insert(*fx)
                        || (groups != GroupSet::EMPTY && groups != GroupSet::INSERTS)
                    {
                        return Err(ModelError::FxRule(*fx));
                    }
                }
            }
        }
        Ok(())
    }

    fn check_midi(&self) -> Result<(), ModelError> {
        for binding in &self.midi.0 {
            self.check_midi_action(&binding.action)?;
        }
        Ok(())
    }

    pub(crate) fn check_midi_action(&self, action: &MidiAction) -> Result<(), ModelError> {
        match *action {
            MidiAction::SetParam { target, min, max } => {
                let (_, spec) = self.param(&target)?;
                if !matches!(spec, ValueSpec::Number { .. }) {
                    return Err(ModelError::MidiTarget(target));
                }
                for value in [min, max] {
                    spec.check(target, ParamValue::Number(value))?;
                    if !value.is_finite() {
                        return Err(ModelError::OutOfRange { target, value });
                    }
                }
            }
            MidiAction::ToggleMute(strip) => {
                self.strip(strip)?;
            }
            MidiAction::RecallScene(scene) => {
                self.scene(scene)?;
            }
            MidiAction::Scene(_) | MidiAction::ClearSolo => {}
            MidiAction::Toggle(target) => {
                if self.param(&target)?.1 != ValueSpec::Switch {
                    return Err(ModelError::MidiTarget(target));
                }
            }
            MidiAction::SetTo { target, value } => {
                if !self.param(&target)?.1.accepts(value) {
                    return Err(ModelError::MidiTarget(target));
                }
            }
        }
        Ok(())
    }

    /// The limit, then each key's action: its target exists
    /// ([`ModelError::Dangling`] from the key) and the action fits it
    /// ([`ModelError::SoftKeyAction`]). A control action has the MIDI
    /// map's rules, a press cannot give `SetParam` its data, and a key
    /// clears the solos with its own `ClearSolo`.
    fn check_soft_keys(&self) -> Result<(), ModelError> {
        if self.soft_keys.len() > MAX_SOFT_KEYS {
            return Err(ModelError::TooManySoftKeys(
                u32::try_from(self.soft_keys.len()).unwrap_or(u32::MAX),
            ));
        }
        for key in &self.soft_keys {
            let from = ObjectRef::SoftKey(key.id);
            let result = match key.action {
                SoftKeyAction::Control(MidiAction::SetParam { .. } | MidiAction::ClearSolo) => {
                    Err(ModelError::SoftKeyAction(key.id))
                }
                SoftKeyAction::Control(action) => self.check_midi_action(&action),
                SoftKeyAction::Mix(item) => match (item.strip(), item.group()) {
                    (Some(strip), _) => self.strip(strip).map(|_| ()),
                    (None, Some(group)) => self.members(group).map(|_| ()),
                    (None, None) => Ok(()),
                },
                SoftKeyAction::Spill(dca) => self.dca(dca).map(|_| ()),
                SoftKeyAction::ClearSolo
                | SoftKeyAction::AllSources(_)
                | SoftKeyAction::Lock
                | SoftKeyAction::Soundcheck
                | SoftKeyAction::TapTempo => Ok(()),
            };
            result.map_err(|error| match error {
                ModelError::NotFound(to) => ModelError::Dangling { from, to },
                _ => ModelError::SoftKeyAction(key.id),
            })?;
        }
        Ok(())
    }
}

/// Searches sends depth first. Each heap frame holds a bus and its next
/// send index, so a long chain does not use the thread's call stack.
fn find_cycle(
    bus: BusId,
    buses: &HashMap<BusId, &Bus>,
    visits: &mut HashMap<BusId, Visit>,
    stack: &mut Vec<(BusId, usize)>,
) -> Result<(), ModelError> {
    if visits.get(&bus) == Some(&Visit::Done) {
        return Ok(());
    }
    visits.insert(bus, Visit::Open);
    stack.push((bus, 0));
    while let Some((current, next_send)) = stack.last_mut() {
        let current = *current;
        let next = buses
            .get(&current)
            .and_then(|node| node.sends.get(*next_send))
            .map(|send| send.bus);
        let Some(next) = next else {
            stack.pop();
            visits.insert(current, Visit::Done);
            continue;
        };
        *next_send += 1;
        match visits.get(&next) {
            Some(Visit::Done) => {}
            Some(Visit::Open) => {
                let start = stack.iter().position(|(id, _)| *id == next).unwrap_or(0);
                let cycle = stack[start..].iter().map(|(id, _)| *id).collect();
                return Err(ModelError::BusCycle(cycle));
            }
            None => {
                visits.insert(next, Visit::Open);
                stack.push((next, 0));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strip::{BusPreset, BusProfile, BusSend, Tap};
    use uuid::Uuid;

    #[test]
    fn deep_bus_search_does_not_use_the_call_stack() {
        let mut nodes: Vec<Bus> = (1..=16_384)
            .map(|n| {
                Bus::new(
                    BusId(Uuid::from_u128(n)),
                    BusPreset::Group,
                    Width::Mono,
                    BusProfile::In32,
                )
            })
            .collect();
        for index in 1..nodes.len() {
            let next = nodes[index].id;
            nodes[index - 1]
                .sends
                .push(BusSend::new(next, Tap::PostFader));
        }
        std::thread::Builder::new()
            .stack_size(128 * 1024)
            .spawn(move || {
                let buses = nodes.iter().map(|bus| (bus.id, bus)).collect();
                let mut visits = HashMap::new();
                let mut stack = Vec::new();
                find_cycle(nodes[0].id, &buses, &mut visits, &mut stack).unwrap();
                assert_eq!(visits.len(), nodes.len());
                assert!(visits.values().all(|visit| *visit == Visit::Done));
                assert!(stack.is_empty());

                // A back edge near the end reports only the cycle, not its
                // long acyclic prefix.
                let start = nodes.len() - 3;
                let target = nodes[start].id;
                nodes
                    .last_mut()
                    .unwrap()
                    .sends
                    .push(BusSend::new(target, Tap::PostFader));
                let buses = nodes.iter().map(|bus| (bus.id, bus)).collect();
                visits.clear();
                assert_eq!(
                    find_cycle(nodes[0].id, &buses, &mut visits, &mut stack),
                    Err(ModelError::BusCycle(
                        nodes[start..].iter().map(|bus| bus.id).collect()
                    ))
                );
            })
            .unwrap()
            .join()
            .unwrap();
    }
}
