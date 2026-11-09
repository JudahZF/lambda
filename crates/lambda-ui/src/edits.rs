//! Builds the transactions of the screens: new channels (with a
//! template and their inputs), new buses (a main bus with its sends and
//! outputs, an FX return with its effect), new FX instances, MIDI bindings,
//! AES67 sends and layers. Also the facts that mix mode needs: which strips
//! can send to a bus, and which strips feed it. Pure: the engine admits and
//! commits the edits.

use std::net::Ipv4Addr;
use std::num::NonZeroU8;

use lambda_model::{
    AES67_CHANNELS, Aes67Send, Bus, BusId, BusPreset, BusProfile, BusSend, Channel, ChannelId,
    Edit, FxId, FxInstance, FxKind, InputPatch, InsertCount, InsertSlot, IoChannel, Layer, LayerId,
    MidiAction, MidiBinding, MidiChannel, MidiMap, MidiMessage, MidiPattern, ModelError,
    MulticastGroup, OutputPatch, OutputSource, PacketTime, ParamRef, PluginRef, STANDARD_TEMPLATE,
    SceneId, Show, SourceSide, StreamId, StripRef, TemplateId, U7, Width, channel_count, range,
};

use crate::screens::mixer::automatic_layers;
use crate::screens::patch::{covers, source_width, starts};
use crate::screens::strip::{Base, base_param};

/// What the add-channels form asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewChannels {
    /// How many channels, 1 or more.
    pub count: u8,
    /// Mono or stereo.
    pub width: Width,
    /// The insert count, fixed from now on.
    pub inserts: InsertCount,
    /// The template that fills the inserts.
    pub template: Option<TemplateId>,
    /// True to add a send to every main bus.
    pub send_to_main: bool,
    /// True to patch source A of each channel to the next free inputs.
    pub patch_inputs: bool,
}

impl Default for NewChannels {
    fn default() -> Self {
        Self {
            count: 1,
            width: Width::Mono,
            inserts: InsertCount::Four,
            template: None,
            send_to_main: true,
            patch_inputs: true,
        }
    }
}

impl NewChannels {
    /// The form as it opens on `show`: with the Standard template when the
    /// show has one.
    pub fn for_show(show: &Show) -> Self {
        Self {
            template: show
                .templates
                .iter()
                .find(|template| template.name == STANDARD_TEMPLATE)
                .map(|template| template.id),
            ..Self::default()
        }
    }
}

/// What the add-bus form asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NewBus {
    /// The preset.
    pub preset: BusPreset,
    /// Mono or stereo.
    pub width: Width,
    /// The input profile.
    pub profile: BusProfile,
    /// For a main bus: true to add a send to it from every channel, group
    /// and FX return that sends to no main bus.
    pub feed_main: bool,
    /// For a main bus: true to patch it to the first free outputs.
    pub patch_output: bool,
    /// For an FX return: the effect to create in its first insert, with its
    /// mix at 100 %. The bus takes the effect's name.
    pub effect: Option<FxKind>,
}

impl Default for NewBus {
    fn default() -> Self {
        Self {
            preset: BusPreset::Aux,
            width: Width::Stereo,
            profile: BusProfile::In64,
            feed_main: true,
            patch_output: true,
            effect: None,
        }
    }
}

impl NewBus {
    /// The form as it opens on `show`: a main bus when the show has none,
    /// else an aux.
    pub fn for_show(show: &Show) -> Self {
        let has_main = show.buses.iter().any(|bus| bus.preset == BusPreset::Main);
        Self {
            preset: if has_main {
                BusPreset::Aux
            } else {
                BusPreset::Main
            },
            ..Self::default()
        }
    }
}

/// Sends from a new strip to every main bus of `show`.
fn main_sends(show: &Show) -> impl Iterator<Item = BusSend> + '_ {
    show.buses
        .iter()
        .filter(|bus| bus.preset == BusPreset::Main)
        .map(|bus| BusSend::new(bus.id, bus.preset.default_tap()))
}

/// The first I/O channels of each free range of `width`, in order, among
/// `count` channels. A range is free when no range of `used` covers one
/// of its channels.
fn free_starts(
    count: u16,
    width: Width,
    used: Vec<(IoChannel, Width)>,
) -> impl Iterator<Item = IoChannel> {
    starts(count, width).filter(move |first| {
        (first.0..first.0 + channel_count(width)).all(|channel| {
            !used
                .iter()
                .any(|(start, used)| covers(*start, *used, IoChannel(channel)))
        })
    })
}

/// The edits that add channels at the end of the channel order, named
/// `Ch n` after the last channel. With [`NewChannels::patch_inputs`], each
/// channel's source A takes the next of the `inputs` backend inputs that no
/// channel side uses; channels past the last free input stay unpatched.
///
/// # Errors
///
/// [`ModelError::NotFound`] for an unknown template, and
/// [`ModelError::TemplateTooLong`] when the template fills more positions
/// than the channel has.
pub fn add_channels(show: &Show, form: &NewChannels, inputs: u16) -> Result<Vec<Edit>, ModelError> {
    let template = form
        .template
        .map(|id| {
            show.templates
                .iter()
                .find(|template| template.id == id)
                .ok_or(lambda_model::ObjectRef::Template(id))
        })
        .transpose()
        .map_err(ModelError::NotFound)?;
    let used = show
        .patch
        .inputs
        .iter()
        .filter_map(|patch| Some((patch.input, show.channel(patch.channel).ok()?.width)))
        .collect();
    let mut free = free_starts(inputs, form.width, used).filter(|_| form.patch_inputs);
    let mut edits = Vec::new();
    let mut patches = Vec::new();
    for offset in 0..u32::from(form.count) {
        let at = u32::try_from(show.channels.len()).unwrap_or(u32::MAX) + offset;
        let mut channel = Channel::new(
            ChannelId::generate(),
            format!("Ch {}", at + 1),
            form.width,
            form.inserts,
        );
        if form.send_to_main {
            channel.sends.extend(main_sends(show));
        }
        if let Some(input) = free.next() {
            patches.push(Edit::PatchInput(InputPatch {
                channel: channel.id,
                side: SourceSide::A,
                input,
            }));
        }
        match template {
            Some(template) => edits.extend(template.edits(channel, at, FxId::generate)?),
            None => edits.push(Edit::AddChannel { channel, at }),
        }
    }
    edits.extend(patches);
    Ok(edits)
}

/// The catalogue key of the wet and dry mix of an effect.
const MIX_KEY: &str = "mix_percent";

/// The effects that the add-bus form offers for an FX return: the kernel
/// kinds that `runs` says the engine runs and that have a mix parameter.
pub fn return_effects(runs: impl Fn(FxKind) -> bool) -> Vec<FxKind> {
    FxKind::KERNELS
        .into_iter()
        .filter(|kind| runs(*kind) && kind.params().iter().any(|param| param.key == MIX_KEY))
        .collect()
}

/// `name`, or the first of `name 2`, `name 3` and on that no bus of `show`
/// has.
fn free_bus_name(show: &Show, name: &str) -> String {
    let taken = |candidate: &str| show.buses.iter().any(|bus| bus.name == candidate);
    if !taken(name) {
        return name.to_owned();
    }
    // One more candidate than the buses: one of them is free.
    (2..=show.buses.len() + 1)
        .map(|count| format!("{name} {count}"))
        .find(|candidate| !taken(candidate))
        .unwrap_or_default()
}

/// The edits that add a bus at the end of the bus order. A group or FX
/// return sends to every main bus; its name counts the buses of its preset.
/// An FX return with [`NewBus::effect`] gets that effect in its first
/// insert, fully wet, and the effect's name. A main bus, as the form asks,
/// gets a send from every channel, group and FX return that sends to no main
/// bus, and the first free outputs of the `outputs` backend outputs.
pub fn add_bus(show: &Show, form: NewBus, outputs: u16) -> Vec<Edit> {
    let mut bus = Bus::new(BusId::generate(), form.preset, form.width, form.profile);
    let effect = form.effect.filter(|_| form.preset == BusPreset::FxReturn);
    let same = show
        .buses
        .iter()
        .filter(|other| other.preset == form.preset)
        .count();
    if let Some(kind) = effect {
        bus.name = free_bus_name(show, kind.name());
    } else if same > 0 {
        bus.name = format!("{} {}", form.preset.default_name(), same + 1);
    }
    if matches!(form.preset, BusPreset::Group | BusPreset::FxReturn) {
        bus.sends.extend(main_sends(show));
    }
    let id = bus.id;
    let mut edits = vec![Edit::AddBus {
        at: u32::try_from(show.buses.len()).unwrap_or(u32::MAX),
        bus,
    }];
    if let Some(kind) = effect {
        let mut fx = FxInstance::new(FxId::generate(), kind, form.width);
        if let Some(mix) = kind.params().iter().find(|param| param.key == MIX_KEY) {
            fx.params.0.insert(mix.id, 100.0);
        }
        edits.push(Edit::CreateFx {
            fx,
            slot: InsertSlot {
                strip: StripRef::Bus(id),
                index: 0,
            },
        });
    }
    if form.preset != BusPreset::Main {
        return edits;
    }
    if form.feed_main {
        let feeds = show.strips().filter(|strip| match strip.strip_ref() {
            StripRef::Channel(_) => true,
            StripRef::Bus(bus) => show
                .bus(bus)
                .is_ok_and(|bus| matches!(bus.preset, BusPreset::Group | BusPreset::FxReturn)),
        });
        let unfed = feeds.filter(|strip| {
            !strip.sends().iter().any(|send| {
                show.bus(send.bus)
                    .is_ok_and(|bus| bus.preset == BusPreset::Main)
            })
        });
        edits.extend(unfed.map(|strip| Edit::AddSend {
            from: strip.strip_ref(),
            send: BusSend::new(id, BusPreset::Main.default_tap()),
        }));
    }
    let used = show
        .patch
        .outputs
        .iter()
        .map(|patch| (patch.output, source_width(show, patch.source)))
        .collect();
    let output = free_starts(outputs, form.width, used).next();
    if let Some(output) = output.filter(|_| form.patch_output) {
        edits.push(Edit::PatchOutput(OutputPatch {
            source: OutputSource::Bus(id),
            output,
        }));
    }
    edits
}

/// True if `from` can send to the bus `to`: a channel always can; a bus can
/// when it is not `to` and `to` does not feed it, through any chain of bus
/// sends, as a send back would make a loop.
pub fn can_send(show: &Show, from: StripRef, to: BusId) -> bool {
    let StripRef::Bus(from) = from else {
        return true;
    };
    let mut seen = Vec::new();
    let mut next = vec![to];
    while let Some(bus) = next.pop() {
        if bus == from {
            return false;
        }
        if seen.contains(&bus) {
            continue;
        }
        seen.push(bus);
        if let Ok(bus) = show.bus(bus) {
            next.extend(bus.sends.iter().map(|send| send.bus));
        }
    }
    true
}

/// The strips that send to `bus`, in show order (channels, then buses),
/// with their sends.
pub fn sources(show: &Show, bus: BusId) -> Vec<(StripRef, BusSend)> {
    show.strips()
        .filter_map(|strip| {
            let send = strip.sends().iter().find(|send| send.bus == bus)?;
            Some((strip.strip_ref(), *send))
        })
        .collect()
}

/// The edit that creates an FX instance of `kind` in an empty insert
/// position. The instance takes the width of the strip.
///
/// # Errors
///
/// [`ModelError::NotFound`] when the strip does not exist.
pub fn create_fx(show: &Show, slot: InsertSlot, kind: FxKind) -> Result<Edit, ModelError> {
    let width = show.strip(slot.strip)?.width();
    Ok(Edit::CreateFx {
        fx: FxInstance::new(FxId::generate(), kind, width),
        slot,
    })
}

/// The edit that creates an instance of `plugin` in the empty position
/// `slot`, at the strip's width, with no state and no reserve.
///
/// # Errors
///
/// [`ModelError::NotFound`] if the strip does not exist.
pub fn create_plugin(show: &Show, slot: InsertSlot, plugin: PluginRef) -> Result<Edit, ModelError> {
    let width = show.strip(slot.strip)?.width();
    Ok(Edit::CreateFx {
        fx: FxInstance::plugin(FxId::generate(), width, plugin),
        slot,
    })
}

/// The edit that removes `strip`.
pub fn remove_strip(strip: StripRef) -> Edit {
    match strip {
        StripRef::Channel(id) => Edit::RemoveChannel(id),
        StripRef::Bus(id) => Edit::RemoveBus(id),
    }
}

/// The level that MIDI data 0 sets on a fader or the cue level, in dB.
/// MIDI cannot set "Off": a binding's range is finite.
pub const MIDI_FLOOR_DB: f32 = -80.0;

/// What a MIDI binding controls, as the MIDI map editor offers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MidiControl {
    /// The fader of a strip, [`MIDI_FLOOR_DB`] to the top.
    Fader(StripRef),
    /// The pan of a strip, left to right.
    Pan(StripRef),
    /// Toggles the mute of a strip.
    Mute(StripRef),
    /// Recalls a scene.
    Scene(SceneId),
    /// The cue level, [`MIDI_FLOOR_DB`] to the top.
    CueLevel,
}

impl MidiControl {
    /// The action of a binding for this control.
    pub fn action(self) -> MidiAction {
        let level = |target| MidiAction::SetParam {
            target,
            min: MIDI_FLOOR_DB,
            max: *range::FADER_DB.end(),
        };
        match self {
            Self::Fader(strip) => level(base_param(strip, Base::Fader)),
            Self::Pan(strip) => MidiAction::SetParam {
                target: base_param(strip, Base::Pan),
                min: *range::PAN.start(),
                max: *range::PAN.end(),
            },
            Self::Mute(strip) => MidiAction::ToggleMute(strip),
            Self::Scene(scene) => MidiAction::RecallScene(scene),
            Self::CueLevel => level(ParamRef::CueLevel),
        }
    }
}

/// The kind of a MIDI message, without its number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageKind {
    /// A control change.
    ControlChange,
    /// A note.
    Note,
    /// A program change.
    ProgramChange,
}

/// The MIDI map editor's form for a new binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NewBinding {
    /// The control to bind, once the operator picks one.
    pub control: Option<MidiControl>,
    /// The MIDI channel as operators count it, 1 to 16.
    pub channel: u8,
    /// The message kind.
    pub kind: MessageKind,
    /// The controller, note or program number, 0 to 127.
    pub number: u8,
}

impl Default for NewBinding {
    fn default() -> Self {
        Self {
            control: None,
            channel: 1,
            kind: MessageKind::ControlChange,
            number: 0,
        }
    }
}

impl NewBinding {
    /// The pattern of the form, or `None` when a number is out of range.
    pub fn pattern(&self) -> Option<MidiPattern> {
        let number = U7::new(self.number)?;
        Some(MidiPattern {
            channel: MidiChannel::new(self.channel.checked_sub(1)?)?,
            message: match self.kind {
                MessageKind::ControlChange => MidiMessage::ControlChange(number),
                MessageKind::Note => MidiMessage::Note(number),
                MessageKind::ProgramChange => MidiMessage::ProgramChange(number),
            },
        })
    }

    /// Fills the pattern fields from a message that MIDI learn heard.
    pub fn learn(&mut self, pattern: MidiPattern) {
        self.channel = pattern.channel.get() + 1;
        (self.kind, self.number) = match pattern.message {
            MidiMessage::ControlChange(n) => (MessageKind::ControlChange, n.get()),
            MidiMessage::Note(n) => (MessageKind::Note, n.get()),
            MidiMessage::ProgramChange(n) => (MessageKind::ProgramChange, n.get()),
        };
    }
}

/// The edit that binds `pattern` to `control`. An earlier binding of the
/// same pattern goes, so the new one is the binding that matches.
pub fn bind(show: &Show, pattern: MidiPattern, control: MidiControl) -> Edit {
    let mut map: Vec<MidiBinding> = show
        .midi
        .0
        .iter()
        .filter(|binding| binding.pattern != pattern)
        .copied()
        .collect();
    map.push(MidiBinding {
        pattern,
        action: control.action(),
    });
    Edit::SetMidiMap(MidiMap(map))
}

/// What the AES67 send form asks for: a new send, or a change to the send
/// with the same ID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SendForm {
    /// The ID of the send.
    pub id: StreamId,
    /// The SDP session name, as typed.
    pub session: String,
    /// The channel count, 1 or more.
    pub channels: u8,
    /// The first AES67 output, from 0.
    pub output: u16,
    /// The packet time.
    pub packet_time: PacketTime,
    /// The multicast group, as typed. Blank: the engine picks one.
    pub group: String,
}

impl SendForm {
    /// A form for a new stereo send at 1 ms, named `Lambda n` with the
    /// lowest free `n`, from the first output after the other sends.
    pub fn new(show: &Show) -> Self {
        let sends = &show.aes67.sends;
        let session = (1..=sends.len() + 1)
            .map(|n| format!("Lambda {n}"))
            .find(|name| sends.iter().all(|send| send.session != *name))
            .unwrap_or_default();
        let channels = 2;
        let after = sends
            .iter()
            .map(|send| send.output.0 + u16::from(send.channels.get()))
            .max()
            .unwrap_or(0);
        Self {
            id: StreamId::generate(),
            session,
            channels,
            output: after.min(AES67_CHANNELS - u16::from(channels)),
            packet_time: PacketTime::Ms1,
            group: String::new(),
        }
    }

    /// The form for a change to `send`.
    pub fn of(send: &Aes67Send) -> Self {
        Self {
            id: send.id,
            session: send.session.clone(),
            channels: send.channels.get(),
            output: send.output.0,
            packet_time: send.packet_time,
            group: send
                .group
                .map(|group| group.get().to_string())
                .unwrap_or_default(),
        }
    }

    /// The send of the form, or what is wrong with it. The engine checks
    /// the rest: the channel limit, overlaps and repeated names or groups.
    ///
    /// # Errors
    ///
    /// The words for the operator when the name is blank, or the group is
    /// not a multicast address.
    pub fn send(&self) -> Result<Aes67Send, &'static str> {
        let session = self.session.trim();
        if session.is_empty() {
            return Err("Enter a session name.");
        }
        let channels = NonZeroU8::new(self.channels).ok_or("A send has 1 channel or more.")?;
        let group = match self.group.trim() {
            "" => None,
            typed => {
                let address: Ipv4Addr = typed
                    .parse()
                    .map_err(|_| "The group is not an IPv4 address.")?;
                Some(MulticastGroup::new(address).ok_or("The group is not a multicast address.")?)
            }
        };
        Ok(Aes67Send {
            id: self.id,
            session: session.to_owned(),
            channels,
            output: IoChannel(self.output),
            packet_time: self.packet_time,
            group,
        })
    }
}

/// The show's layers as its own: its layers, or for a show with none, its
/// automatic layers with new IDs. With them, the edits that put the new
/// ones in the show. Every layer edit starts here, so the first change to
/// an automatic layer keeps the others as they showed.
pub fn own_layers(show: &Show) -> (Vec<Layer>, Vec<Edit>) {
    if !show.layers.layers.is_empty() {
        return (show.layers.layers.clone(), Vec::new());
    }
    let layers: Vec<Layer> = automatic_layers(show, show.layers.size)
        .into_iter()
        .map(|shown| {
            let mut columns = shown.columns;
            trim(&mut columns);
            Layer {
                id: LayerId::generate(),
                columns,
            }
        })
        .collect();
    let edits = layers.iter().cloned().map(Edit::PutLayer).collect();
    (layers, edits)
}

/// Drops the empty columns at the end of a layer.
fn trim(columns: &mut Vec<Option<StripRef>>) {
    while columns.last() == Some(&None) {
        columns.pop();
    }
}

/// The edits that put `strip`, or nothing, in column `column` of layer
/// `index`. `None` when there is no such layer.
pub fn assign_column(
    show: &Show,
    index: usize,
    column: usize,
    strip: Option<StripRef>,
) -> Option<Vec<Edit>> {
    let (mut layers, mut edits) = own_layers(show);
    let layer = layers.get_mut(index)?;
    if layer.columns.len() <= column {
        layer.columns.resize(column + 1, None);
    }
    layer.columns[column] = strip;
    trim(&mut layer.columns);
    edits.push(Edit::PutLayer(layer.clone()));
    Some(edits)
}

/// The edits that add a layer at the end, with the next
/// strips that are on no layer: channels, then buses that are not main
/// buses, as many as the layer size.
pub fn new_layer(show: &Show) -> Vec<Edit> {
    let (layers, mut edits) = own_layers(show);
    let placed: Vec<StripRef> = layers
        .iter()
        .flat_map(|layer| layer.columns.iter().flatten().copied())
        .collect();
    let channels = show.channels.iter().map(|ch| StripRef::Channel(ch.id));
    let buses = show
        .buses
        .iter()
        .filter(|bus| bus.preset != BusPreset::Main)
        .map(|bus| StripRef::Bus(bus.id));
    let columns = channels
        .chain(buses)
        .filter(|strip| !placed.contains(strip))
        .take(show.layers.size.columns())
        .map(Some)
        .collect();
    edits.push(Edit::PutLayer(Layer {
        id: LayerId::generate(),
        columns,
    }));
    edits
}

/// The edits that move layer `index` to position `to`.
pub fn move_layer(show: &Show, index: usize, to: usize) -> Option<Vec<Edit>> {
    let (layers, mut edits) = own_layers(show);
    let layer = layers.get(index)?.id;
    let to = u32::try_from(to).ok()?;
    edits.push(Edit::MoveLayer { layer, to });
    Some(edits)
}

/// The edits that remove layer `index`.
pub fn remove_layer(show: &Show, index: usize) -> Option<Vec<Edit>> {
    let (layers, mut edits) = own_layers(show);
    edits.push(Edit::RemoveLayer(layers.get(index)?.id));
    Some(edits)
}

#[cfg(test)]
mod tests {
    use lambda_model::{
        ChannelTemplate, ClockSource, ParamValues, SampleRate, ShowId, Tap, TemplateFx,
    };

    use super::*;

    /// A templated channel with main sends is one valid transaction: the
    /// model applies it, the template fills the inserts, and the channel
    /// sends to main.
    #[test]
    fn templated_channels_apply_as_one_transaction() {
        let mut show = Show::new(
            ShowId::generate(),
            "Test",
            SampleRate::Hz48000,
            ClockSource::Tunnel,
        );
        let main = add_bus(
            &show,
            NewBus {
                preset: BusPreset::Main,
                ..NewBus::default()
            },
            0,
        );
        show.apply(&main).expect("a main bus applies");
        let template = ChannelTemplate {
            id: TemplateId::generate(),
            name: "Vocal".into(),
            inserts: vec![
                Some(TemplateFx {
                    kind: FxKind::HpLp,
                    params: ParamValues::default(),
                    bypass: false,
                }),
                None,
                Some(TemplateFx {
                    kind: FxKind::Compressor,
                    params: ParamValues::default(),
                    bypass: false,
                }),
            ],
        };
        show.apply(&[Edit::PutTemplate(template.clone())])
            .expect("the template applies");
        let form = NewChannels {
            count: 2,
            template: Some(template.id),
            ..NewChannels::default()
        };
        let edits = add_channels(&show, &form, 0).expect("the edits build");
        show.apply(&edits).expect("the transaction applies");
        assert_eq!(show.channels.len(), 2);
        assert_eq!(show.fx.len(), 4);
        let channel = &show.channels[1];
        assert_eq!(channel.name, "Ch 2");
        assert!(channel.inserts[0].is_some() && channel.inserts[1].is_none());
        assert_eq!(channel.sends.len(), 1);
        assert_eq!(channel.sends[0].bus, show.buses[0].id);
    }

    fn empty_show() -> Show {
        Show::new(
            ShowId::generate(),
            "Test",
            SampleRate::Hz48000,
            ClockSource::Tunnel,
        )
    }

    /// A bus can send to a bus only when no chain of sends leads back: the
    /// model refuses a loop, so mix mode must not offer one.
    #[test]
    fn a_send_that_makes_a_loop_is_refused() {
        let mut show = empty_show();
        let ids: Vec<BusId> = (0..3).map(|_| BusId::generate()).collect();
        let mut buses: Vec<Bus> = ids
            .iter()
            .map(|id| Bus::new(*id, BusPreset::Group, Width::Stereo, BusProfile::In32))
            .collect();
        // 0 feeds 1, 1 feeds 2.
        buses[0].sends.push(BusSend::new(ids[1], Tap::PostFader));
        buses[1].sends.push(BusSend::new(ids[2], Tap::PostFader));
        show.buses = buses;
        let bus = StripRef::Bus;
        assert!(can_send(&show, bus(ids[0]), ids[2]), "a second path");
        assert!(!can_send(&show, bus(ids[2]), ids[0]), "2 to 0 is a loop");
        assert!(!can_send(&show, bus(ids[1]), ids[1]), "a bus to itself");
        let channel = StripRef::Channel(ChannelId::generate());
        assert!(can_send(&show, channel, ids[0]));
    }

    /// An FX return with an effect is one valid transaction: the bus takes
    /// the effect's name (counted when taken), the effect sits fully wet in
    /// its first insert, and the return sends to main. The form offers only
    /// effects with a mix that the engine runs.
    #[test]
    fn an_fx_return_takes_its_effect_and_its_name() {
        let mut show = empty_show();
        let main = NewBus {
            preset: BusPreset::Main,
            ..NewBus::default()
        };
        show.apply(&add_bus(&show, main, 0)).expect("main applies");
        let effects = return_effects(|_| true);
        assert!(effects.contains(&FxKind::Reverb) && effects.contains(&FxKind::Delay));
        assert!(!effects.contains(&FxKind::Eq4), "no mix parameter");
        assert!(!return_effects(|kind| kind != FxKind::Reverb).contains(&FxKind::Reverb));

        let form = NewBus {
            preset: BusPreset::FxReturn,
            effect: Some(FxKind::Reverb),
            ..NewBus::default()
        };
        for name in ["Reverb", "Reverb 2"] {
            let edits = add_bus(&show, form, 0);
            show.apply(&edits).expect("the return applies");
            let bus = show.buses.last().expect("the new bus");
            assert_eq!(bus.name, name);
            assert_eq!(bus.sends.len(), 1, "it sends to main");
            let fx = show
                .fx(bus.inserts[0].expect("the effect"))
                .expect("it exists");
            let mix = fx
                .kind
                .params()
                .iter()
                .find(|p| p.key == MIX_KEY)
                .expect("a mix");
            assert_eq!(fx.params.0.get(&mix.id).copied(), Some(100.0));
        }
        let aux = NewBus {
            preset: BusPreset::Aux,
            ..form
        };
        assert_eq!(
            add_bus(&show, aux, 0).len(),
            1,
            "only a return takes an effect"
        );
    }
}
