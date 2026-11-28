//! Builds the transactions of the screens: new channels (with a
//! template and their inputs), new buses (a main bus with its sends and
//! outputs, an FX return with its effect), new FX instances, MIDI bindings,
//! AES67 sends and layers. Also the facts that mix mode needs: which strips
//! can send to a bus, and which strips feed it; and what a width change does
//! to the patch. Also the changes that a selection of many strips makes at
//! once: the ganged fader level, mute, solo and send levels. Pure: the
//! engine admits and commits the edits.

use std::net::Ipv4Addr;
use std::num::NonZeroU8;

use lambda_dsp::FxFamily;
use lambda_model::{
    AES67_CHANNELS, Aes67Send, Bus, BusFormat, BusId, BusParam, BusPreset, BusProfile, BusSend,
    Channel, ChannelId, ChannelParam, ChannelTemplate, CueId, Dca, DcaId, Edit, FxId, FxInstance,
    FxKind, GroupSet, InputPatch, InsertSlot, IoChannel, Layer, LayerId, LayerItem,
    MAX_MAIN_COLUMNS, MainColumn, MidiAction, MidiBinding, MidiChannel, MidiMap, MidiMessage,
    MidiPattern, ModelError, MulticastGroup, MuteGroup, MuteGroupId, OutputPatch, OutputSource,
    PacketTime, ParamRef, ParamSet, ParamValue, PluginRef, PresetFx, PresetInput, PresetLabel,
    RecallScope, STANDARD_TEMPLATE, SceneId, ScopeRule, SendParam, Show, Solo, SoloMode,
    SourceSide, StreamId, StripPreset, StripRef, StripSet, Tap, TemplateFx, TemplateId, U7,
    ValueSpec, Width, format_channels, range,
};

use crate::screens::mixer::{automatic_layers, main_columns};
use crate::screens::patch::{Port, covers, io_label, source_format, starts};
use crate::screens::strip::{Base, base_param};

/// What the add-channels form asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewChannels {
    /// How many channels, 1 or more.
    pub count: u8,
    /// Mono or stereo.
    pub width: Width,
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
    /// The format: mono, stereo, LCR or a surround format.
    pub format: BusFormat,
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
            format: BusFormat::Stereo,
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

/// True if a strip of format `from` can send to a bus of format `to`: the
/// same format, a mono or stereo strip into any bus, or a surround bus
/// into a mono or stereo bus through its fold. The model refuses a send
/// between two surround formats (`ModelError::SendFormat`).
pub fn formats_fit(from: BusFormat, to: BusFormat) -> bool {
    from == to || !from.is_surround() || !to.is_surround()
}

/// Sends from a new strip of `format` to every main bus of `show` that it
/// can feed ([`formats_fit`]).
fn main_sends(show: &Show, format: BusFormat) -> impl Iterator<Item = BusSend> + '_ {
    show.buses
        .iter()
        .filter(move |bus| bus.preset == BusPreset::Main && formats_fit(format, bus.format))
        .map(|bus| BusSend::new(bus.id, bus.preset.default_tap()))
}

/// What the add-bus form says about the automatic sends to main that
/// `form` leaves out, by format: for a group or FX return, the mains that
/// it cannot feed; for a main that strips are sent to, the groups and FX
/// returns that send to no main and cannot feed it. `None` when it leaves
/// none out.
pub fn main_sends_note(show: &Show, form: &NewBus) -> Option<String> {
    let names = |buses: Vec<&Bus>| {
        (buses.iter())
            .map(|bus| bus.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let format = form.format.name();
    match form.preset {
        BusPreset::Group | BusPreset::FxReturn => {
            let left: Vec<&Bus> = (show.buses.iter())
                .filter(|bus| {
                    bus.preset == BusPreset::Main && !formats_fit(form.format, bus.format)
                })
                .collect();
            (!left.is_empty()).then(|| {
                format!(
                    "No send to {}: a {format} bus cannot feed another surround format.",
                    names(left)
                )
            })
        }
        BusPreset::Main if form.feed_main => {
            let left: Vec<&Bus> = (show.buses.iter())
                .filter(|bus| matches!(bus.preset, BusPreset::Group | BusPreset::FxReturn))
                .filter(|bus| !sends_to_main(show, &bus.sends))
                .filter(|bus| !formats_fit(bus.format, form.format))
                .collect();
            (!left.is_empty()).then(|| {
                format!(
                    "Not sent to it: {}, of another surround format than {format}.",
                    names(left)
                )
            })
        }
        _ => None,
    }
}

/// True if one of `sends` goes to a main bus.
fn sends_to_main(show: &Show, sends: &[BusSend]) -> bool {
    (sends.iter()).any(|send| {
        show.bus(send.bus)
            .is_ok_and(|bus| bus.preset == BusPreset::Main)
    })
}

/// The first I/O channels of each free range of `width`, in order, among
/// `count` channels. A range is free when no range of `used` covers one
/// of its channels.
fn free_starts(
    count: u16,
    format: impl Into<BusFormat>,
    used: Vec<(IoChannel, BusFormat)>,
) -> impl Iterator<Item = IoChannel> {
    let format = format.into();
    starts(count, format).filter(move |first| {
        (first.0..first.0 + format_channels(format)).all(|channel| {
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
        .filter_map(|patch| Some((patch.input, show.channel(patch.channel).ok()?.width.into())))
        .collect();
    let mut free = free_starts(inputs, form.width, used).filter(|_| form.patch_inputs);
    let mut edits = Vec::new();
    let mut patches = Vec::new();
    for offset in 0..u32::from(form.count) {
        let at = u32::try_from(show.channels.len()).unwrap_or(u32::MAX) + offset;
        let mut channel = Channel::new(ChannelId::generate(), format!("Ch {}", at + 1), form.width);
        if form.send_to_main {
            channel.sends.extend(main_sends(show, form.width.into()));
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
/// kinds of the families that suit a send and return (reverb and delay,
/// modulation and pitch) that `runs` says the engine runs. Each has a mix
/// parameter, which the return sets fully wet.
pub fn return_effects(runs: impl Fn(FxKind) -> bool) -> Vec<FxKind> {
    FxKind::KERNELS
        .into_iter()
        .filter(|kind| {
            matches!(kind.family(), FxFamily::Time | FxFamily::Modulation) && runs(*kind)
        })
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
/// return sends to every main bus that its format can feed
/// ([`formats_fit`]; [`main_sends_note`] names the others); its name counts
/// the buses of its preset.
/// An FX return with [`NewBus::effect`] gets that effect in its first
/// insert, fully wet, and the effect's name. A main bus, as the form asks,
/// gets a send from every channel, group and FX return that sends to no main
/// bus and can feed it, and the first free outputs of the `outputs` backend
/// outputs.
pub fn add_bus(show: &Show, form: NewBus, outputs: u16) -> Vec<Edit> {
    let mut bus = Bus::new(BusId::generate(), form.preset, form.format, form.profile);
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
        bus.sends.extend(main_sends(show, form.format));
    }
    let id = bus.id;
    let mut edits = vec![Edit::AddBus {
        at: u32::try_from(show.buses.len()).unwrap_or(u32::MAX),
        bus,
    }];
    if let Some(kind) = effect {
        let mut fx = FxInstance::new(FxId::generate(), kind, form.format.kernel_width());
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
            !sends_to_main(show, strip.sends()) && formats_fit(strip.format(), form.format)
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
        .map(|patch| (patch.output, source_format(show, patch.source)))
        .collect();
    let output = free_starts(outputs, form.format, used).next();
    if let Some(output) = output.filter(|_| form.patch_output) {
        edits.push(Edit::PatchOutput(OutputPatch {
            source: OutputSource::Bus(id),
            output,
            group: None,
        }));
    }
    edits
}

/// True if `from` can send to the bus `to`: a channel always can; a bus can
/// when its format can feed `to` ([`formats_fit`]), it is not `to` and `to`
/// does not feed it, through any chain of bus sends, as a send back would
/// make a loop.
pub fn can_send(show: &Show, from: StripRef, to: BusId) -> bool {
    let StripRef::Bus(from) = from else {
        return true;
    };
    if let (Ok(source), Ok(target)) = (show.bus(from), show.bus(to))
        && !formats_fit(source.format, target.format)
    {
        return false;
    }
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

/// Why `from` cannot send to the bus `to`, in words for a picker, or
/// `None` when it can ([`can_send`]).
pub fn send_refusal(show: &Show, from: StripRef, to: BusId) -> Option<String> {
    if can_send(show, from, to) {
        return None;
    }
    let formats = |id| show.bus(id).map(|bus| bus.format);
    Some(match (from, formats(to)) {
        (StripRef::Bus(from), Ok(target))
            if formats(from).is_ok_and(|f| !formats_fit(f, target)) =>
        {
            "Two surround buses of different formats do not feed each other".to_owned()
        }
        (StripRef::Bus(from), _) if from == to => "A bus does not send to itself".to_owned(),
        _ => "It feeds this bus: a send back would make a loop".to_owned(),
    })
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

/// One line on what a change of `strip` to `width` does: its processing
/// starts again, and each patch keeps its first I/O channel and takes or
/// frees the next one.
pub fn width_note(show: &Show, strip: StripRef, width: Width) -> String {
    let (from, to) = match width {
        Width::Mono => (2, 1),
        Width::Stereo => (1, 2),
    };
    let inputs = (show.patch.inputs.iter())
        .filter(|input| StripRef::Channel(input.channel) == strip)
        .map(|input| (Port::In, input.input));
    let outputs = (show.patch.outputs.iter())
        .filter(|output| match output.source {
            OutputSource::Bus(bus) => StripRef::Bus(bus) == strip,
            OutputSource::Direct { channel, .. } => StripRef::Channel(channel) == strip,
            OutputSource::Cue(_) | OutputSource::Tie(_) => false,
        })
        .map(|output| (Port::Out, output.output));
    let changes: Vec<String> = inputs
        .chain(outputs)
        .map(|(prefix, first)| {
            let (old, new) = (io_label(prefix, first, from), io_label(prefix, first, to));
            format!("{old} becomes {new}")
        })
        .collect();
    if changes.is_empty() {
        "Its processing starts again. It has no patch.".to_owned()
    } else {
        format!("Its processing starts again. {}.", changes.join(", "))
    }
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
    /// Steps through the scenes: Go, Next, Previous or Undo.
    Step(lambda_model::SceneStep),
    /// The cue level, [`MIDI_FLOOR_DB`] to the top.
    CueLevel,
    /// Clears every solo on each press.
    ClearSolo,
    /// Any parameter of a strip, and how the binding changes it.
    Param(ParamRef, ParamUse),
}

/// How a binding changes a parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParamUse {
    /// Sets a number across its range; a whole number steps
    /// (`MidiAction::SetParam`).
    Range,
    /// Toggles a switch on each press (`MidiAction::Toggle`).
    Toggle,
    /// Sets one value on each press (`MidiAction::SetTo`).
    SetTo(Fixed),
}

/// A value that a binding sets. It holds no float, so the form can
/// compare it exactly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fixed {
    /// On or off.
    Switch(bool),
    /// Source A or B.
    Source(SourceSide),
    /// A send tap.
    Tap(Tap),
    /// A solo state.
    Solo(Solo),
    /// A whole number: an FX toggle or choice.
    Whole(u16),
}

impl Fixed {
    /// The parameter value.
    pub fn value(self) -> ParamValue {
        match self {
            Self::Switch(on) => ParamValue::Switch(on),
            Self::Source(side) => ParamValue::Source(side),
            Self::Tap(tap) => ParamValue::Tap(tap),
            Self::Solo(solo) => ParamValue::Solo(solo),
            Self::Whole(n) => ParamValue::Number(f32::from(n)),
        }
    }
}

/// The uses that a parameter with the values `spec` offers, the default
/// first: a number sets its range (a whole number can also be set to each
/// value), a switch toggles or is set on or off, and the other kinds are
/// set to each of their values.
pub fn uses(spec: &ValueSpec) -> Vec<ParamUse> {
    let set = |values: &[Fixed]| values.iter().copied().map(ParamUse::SetTo).collect();
    match spec {
        ValueSpec::Number { whole: false, .. } => vec![ParamUse::Range],
        ValueSpec::Number { range, whole: true } => std::iter::once(ParamUse::Range)
            .chain(
                (0..=u16::MAX)
                    .take_while(|n| f32::from(*n) <= *range.end())
                    .filter(|n| range.contains(&f32::from(*n)))
                    .map(|n| ParamUse::SetTo(Fixed::Whole(n))),
            )
            .collect(),
        ValueSpec::Switch => [
            ParamUse::Toggle,
            ParamUse::SetTo(Fixed::Switch(true)),
            ParamUse::SetTo(Fixed::Switch(false)),
        ]
        .into(),
        ValueSpec::Source => set(&[Fixed::Source(SourceSide::A), Fixed::Source(SourceSide::B)]),
        ValueSpec::Tap => set(&[Fixed::Tap(Tap::PreFader), Fixed::Tap(Tap::PostFader)]),
        ValueSpec::Solo => set(&[
            Fixed::Solo(Solo::Off),
            Fixed::Solo(Solo::Pfl),
            Fixed::Solo(Solo::Afl),
        ]),
    }
}

impl MidiControl {
    /// The action of a binding for this control, or `None` for a
    /// parameter that the show does not have, or a use that does not fit
    /// it.
    pub fn action(self, show: &Show) -> Option<MidiAction> {
        let level = |target| MidiAction::SetParam {
            target,
            min: MIDI_FLOOR_DB,
            max: *range::FADER_DB.end(),
        };
        Some(match self {
            Self::Fader(strip) => level(base_param(strip, Base::Fader)),
            Self::Pan(strip) => MidiAction::SetParam {
                target: base_param(strip, Base::Pan),
                min: *range::PAN.start(),
                max: *range::PAN.end(),
            },
            Self::Mute(strip) => MidiAction::ToggleMute(strip),
            Self::Scene(scene) => MidiAction::RecallScene(scene),
            Self::Step(step) => MidiAction::Scene(step),
            Self::CueLevel => level(ParamRef::CueLevel),
            Self::ClearSolo => MidiAction::ClearSolo,
            Self::Param(target, how) => {
                let (_, spec) = show.param(&target).ok()?;
                if !uses(&spec).contains(&how) {
                    return None;
                }
                match (how, spec) {
                    (ParamUse::Range, ValueSpec::Number { range, .. }) => MidiAction::SetParam {
                        target,
                        // MIDI cannot set "Off": a binding's range is finite.
                        min: if range.start().is_finite() {
                            *range.start()
                        } else {
                            MIDI_FLOOR_DB
                        },
                        max: *range.end(),
                    },
                    (ParamUse::Toggle, _) => MidiAction::Toggle(target),
                    (ParamUse::SetTo(value), _) => MidiAction::SetTo {
                        target,
                        value: value.value(),
                    },
                    (ParamUse::Range, _) => return None,
                }
            }
        })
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
    /// A 14-bit pitch bend: a motor fader. It has no number.
    PitchBend,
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
                MessageKind::PitchBend => MidiMessage::PitchBend,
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
            MidiMessage::PitchBend => (MessageKind::PitchBend, self.number),
        };
    }
}

/// The edit that binds `pattern` to `control`, or `None` when the control
/// has no action in `show`. An earlier binding of the same pattern goes,
/// so the new one is the binding that matches.
pub fn bind(show: &Show, pattern: MidiPattern, control: MidiControl) -> Option<Edit> {
    let mut map: Vec<MidiBinding> = show
        .midi
        .0
        .iter()
        .filter(|binding| binding.pattern != pattern)
        .copied()
        .collect();
    map.push(MidiBinding {
        pattern,
        action: control.action(show)?,
    });
    Some(Edit::SetMidiMap(MidiMap(map)))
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
fn trim(columns: &mut Vec<Option<LayerItem>>) {
    while columns.last() == Some(&None) {
        columns.pop();
    }
}

/// The edits that put `item` (a strip or a group), or nothing, in column
/// `column` of layer `index`. `None` when there is no such layer.
pub fn assign_column(
    show: &Show,
    index: usize,
    column: usize,
    item: Option<LayerItem>,
) -> Option<Vec<Edit>> {
    let (mut layers, mut edits) = own_layers(show);
    let layer = layers.get_mut(index)?;
    if layer.columns.len() <= column {
        layer.columns.resize(column + 1, None);
    }
    layer.columns[column] = item;
    trim(&mut layer.columns);
    edits.push(Edit::PutLayer(layer.clone()));
    Some(edits)
}

/// The edit that puts `pick` on column `column` of the main section, or,
/// with `add`, on a new column after it. A pick that another column holds
/// moves: it swaps with this column, or, with `add`, leaves its old place.
/// `None` when nothing changes, or when `add` needs a column that a full
/// section does not have.
pub fn pick_main_column(show: &Show, column: usize, pick: MainColumn, add: bool) -> Option<Edit> {
    let before = main_columns(show);
    let mut columns = before.clone();
    let held = columns.iter().position(|held| *held == pick);
    if add {
        let mut at = (column + 1).min(columns.len());
        match held {
            Some(from) => {
                columns.remove(from);
                if from < at {
                    at -= 1;
                }
            }
            None if columns.len() >= MAX_MAIN_COLUMNS => return None,
            None => {}
        }
        columns.insert(at, pick);
    } else {
        match held {
            Some(from) => columns.swap(from, column),
            None => *columns.get_mut(column)? = pick,
        }
    }
    (columns != before).then_some(Edit::SetMainColumns(Some(columns)))
}

/// The edit that removes column `column` of the main section. `None` for
/// its last column: the section keeps at least one.
pub fn remove_main_column(show: &Show, column: usize) -> Option<Edit> {
    let mut columns = main_columns(show);
    if columns.len() < 2 || column >= columns.len() {
        return None;
    }
    columns.remove(column);
    Some(Edit::SetMainColumns(Some(columns)))
}

/// The edits that move the strip in column `from` of layer `index` to
/// column `to`: the two columns swap, so an empty `to` leaves `from` empty.
/// `None` when there is no such layer.
pub fn move_column(show: &Show, index: usize, from: usize, to: usize) -> Option<Vec<Edit>> {
    let (mut layers, mut edits) = own_layers(show);
    let layer = layers.get_mut(index)?;
    let len = from.max(to) + 1;
    if layer.columns.len() < len {
        layer.columns.resize(len, None);
    }
    layer.columns.swap(from, to);
    trim(&mut layer.columns);
    edits.push(Edit::PutLayer(layer.clone()));
    Some(edits)
}

/// The edits that put `strip` in column `column` of layer `index`, and the
/// strips after it in show order (channels, then buses) in the columns
/// after it, to the end of the layer size. Columns past the last strip
/// stay. `None` when there is no such layer or strip.
pub fn fill_columns(
    show: &Show,
    index: usize,
    column: usize,
    strip: StripRef,
) -> Option<Vec<Edit>> {
    let order: Vec<StripRef> = show.strips().map(lambda_model::Strip::strip_ref).collect();
    let first = order.iter().position(|found| *found == strip)?;
    let (mut layers, mut edits) = own_layers(show);
    let layer = layers.get_mut(index)?;
    let end = show.layers.size.columns();
    if layer.columns.len() < end {
        layer.columns.resize(end, None);
    }
    for (at, strip) in (column..end).zip(&order[first..]) {
        layer.columns[at] = Some((*strip).into());
    }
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
        .flat_map(|layer| layer.columns.iter().flatten())
        .filter_map(|item| item.strip())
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
        .map(|strip| Some(strip.into()))
        .collect();
    edits.push(Edit::PutLayer(Layer {
        id: LayerId::generate(),
        columns,
    }));
    edits
}

/// The edit that adds a DCA group at the end, named `DCA` and the next
/// number that no DCA name uses.
pub fn new_dca(show: &Show) -> Edit {
    let names: Vec<&str> = show.dcas.iter().map(|dca| dca.name.as_str()).collect();
    let name = next_name("DCA", &names);
    Edit::AddDca {
        dca: Dca::new(DcaId::generate(), name),
        at: u32::try_from(show.dcas.len()).unwrap_or(u32::MAX),
    }
}

/// The edit that adds a mute group at the end, named `Mute` and the next
/// number that no mute group name uses.
pub fn new_mute_group(show: &Show) -> Edit {
    let names: Vec<&str> = (show.mute_groups.iter())
        .map(|group| group.name.as_str())
        .collect();
    Edit::AddMuteGroup {
        group: MuteGroup::new(MuteGroupId::generate(), next_name("Mute", &names)),
        at: u32::try_from(show.mute_groups.len()).unwrap_or(u32::MAX),
    }
}

/// `prefix` and the first number from 1 that makes a name not in `names`.
fn next_name(prefix: &str, names: &[&str]) -> String {
    (1..=names.len() + 1)
        .map(|number| format!("{prefix} {number}"))
        .find(|name| !names.contains(&name.as_str()))
        .unwrap_or_else(|| prefix.to_owned())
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

/// What the "Name strips" form asks for: a prefix and a start number for
/// a strip and the strips of its kind after it, in show order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NameStrips {
    /// The first strip to name.
    pub strip: StripRef,
    /// The words before the number, such as `Tom`.
    pub prefix: String,
    /// The number of the first strip.
    pub start: u16,
    /// How many strips to name, the first one included.
    pub count: u16,
}

impl NameStrips {
    /// The form as it opens on `strip`: for it and the strips after it,
    /// eight at most, from 1.
    pub fn new(show: &Show, strip: StripRef) -> Self {
        let count = same_kind_from(show, strip).len().clamp(1, 8);
        Self {
            strip,
            prefix: String::new(),
            start: 1,
            count: u16::try_from(count).unwrap_or(1),
        }
    }
}

/// `strip` and the strips of its kind (channels or buses) after it, in
/// show order.
pub fn same_kind_from(show: &Show, strip: StripRef) -> Vec<StripRef> {
    let strips: Vec<StripRef> = match strip {
        StripRef::Channel(_) => show
            .channels
            .iter()
            .map(|ch| StripRef::Channel(ch.id))
            .collect(),
        StripRef::Bus(_) => show.buses.iter().map(|bus| StripRef::Bus(bus.id)).collect(),
    };
    let from = strips
        .iter()
        .position(|found| *found == strip)
        .unwrap_or(strips.len());
    strips[from..].to_vec()
}

/// The edits that name the form's strips `prefix start`, `prefix start+1`
/// and on, as one transaction. Fewer when the kind has fewer strips after
/// the first.
pub fn name_strips(show: &Show, form: &NameStrips) -> Vec<Edit> {
    let prefix = form.prefix.trim();
    same_kind_from(show, form.strip)
        .into_iter()
        .take(usize::from(form.count))
        .zip(u32::from(form.start)..)
        .map(|(strip, number)| Edit::RenameStrip {
            strip,
            name: format!("{prefix} {number}"),
        })
        .collect()
}

/// A new template of the inserts of `channel`, named `name`: each FX's
/// kind, values and bypass, position by position. A template holds
/// built-in effects only, so plug-ins are left out; also returns how many.
///
/// # Errors
///
/// [`ModelError::NotFound`] when the channel or one of its FX does not
/// exist.
pub fn template_of(
    show: &Show,
    channel: ChannelId,
    name: &str,
) -> Result<(ChannelTemplate, usize), ModelError> {
    let mut plugins = 0;
    let mut inserts = show
        .channel(channel)?
        .inserts
        .iter()
        .map(|fx| {
            let Some(fx) = fx else { return Ok(None) };
            let fx = show.fx(*fx)?;
            if fx.kind == FxKind::Plugin {
                plugins += 1;
                return Ok(None);
            }
            Ok(Some(TemplateFx {
                kind: fx.kind,
                params: fx.params.clone(),
                bypass: fx.bypass,
                disabled: fx.disabled,
                uncompensated: fx.uncompensated,
            }))
        })
        .collect::<Result<Vec<_>, ModelError>>()?;
    while inserts.last() == Some(&None) {
        inserts.pop();
    }
    let template = ChannelTemplate {
        id: TemplateId::generate(),
        name: name.trim().to_owned(),
        inserts,
    };
    Ok((template, plugins))
}

/// What the clipboard holds. An insert and a strip's processing are the
/// model's preset types, so Paste and a preset recall use the same
/// builders. They hold no IDs, so they outlive their source.
#[derive(Clone, Debug, PartialEq)]
pub enum Copied {
    /// One insert: the kind, every value, the bypass, and for a plug-in its
    /// plug-in data.
    Insert(PresetFx),
    /// The processing of a strip: each insert position, for a channel its
    /// input values and pan, and its name and colour (Paste leaves those
    /// out).
    Strip(StripPreset),
    /// The sends of a strip.
    Sends(Vec<BusSend>),
}

/// The clipboard of Copy and Paste: the copy, and its name in words, such
/// as `EQ 4 from Vox`. UI state for the session.
#[derive(Clone, Debug, PartialEq)]
pub struct Clipboard {
    /// The copy.
    pub copied: Copied,
    /// What it is, in words.
    pub label: String,
}

/// The processing of `strip`: its inserts, for a channel its input values
/// and pan, and its name and colour.
///
/// # Errors
///
/// [`ModelError::NotFound`] when the strip or one of its FX does not exist.
pub fn copy_strip(show: &Show, strip: StripRef) -> Result<StripPreset, ModelError> {
    let view = show.strip(strip)?;
    let inserts = view
        .inserts()
        .iter()
        .map(|fx| fx.map(|id| show.fx(id).map(PresetFx::of)).transpose())
        .collect::<Result<_, _>>()?;
    let input = match strip {
        StripRef::Channel(id) => Some(PresetInput::of(show.channel(id)?)),
        StripRef::Bus(_) => None,
    };
    Ok(StripPreset {
        inserts,
        input,
        label: Some(PresetLabel {
            name: view.name().to_owned(),
            colour: view.colour(),
        }),
    })
}

/// What a strip paste or a strip preset recall puts on the strip, of what
/// the copy holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Recall {
    /// Every insert position.
    pub inserts: bool,
    /// A channel's input values and pan.
    pub input: bool,
    /// The name and the colour.
    pub label: bool,
}

impl Recall {
    /// What Paste puts on a strip: its processing, not its name and colour.
    pub const PASTE: Self = Self {
        inserts: true,
        input: true,
        label: false,
    };
}

/// A transaction and parameter sets: what a paste or a reset sends. The
/// sets go after the transaction, on objects that exist before it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Changes {
    /// The structural edits, as one transaction.
    pub edits: Vec<Edit>,
    /// The parameter sets.
    pub sets: Vec<ParamSet>,
}

impl Changes {
    fn set(&mut self, target: ParamRef, value: ParamValue) {
        self.sets.push(ParamSet {
            target,
            value,
            ramp: None,
        });
    }

    /// Puts `copy`, or nothing, in the existing position `slot`. An empty
    /// position gets a new FX at the strip's width; an FX of the same
    /// kind takes the values, the bypass state and the instance switches
    /// (Disable, compensation off), so the result is the same as on an
    /// empty position; another kind, or a plug-in, is replaced, so a
    /// plug-in takes its state with it. The FX keeps its own key: a copy
    /// holds none.
    fn put_insert(
        &mut self,
        show: &Show,
        slot: InsertSlot,
        current: Option<FxId>,
        copy: Option<&PresetFx>,
    ) -> Result<(), ModelError> {
        let current = current.map(|id| show.fx(id)).transpose()?;
        match (current, copy) {
            (None, None) => {}
            (Some(fx), Some(copy)) if fx.kind == copy.kind && copy.kind != FxKind::Plugin => {
                if fx.disabled != copy.disabled {
                    self.edits.push(Edit::SetFxDisabled {
                        fx: fx.id,
                        disabled: copy.disabled,
                    });
                }
                if fx.uncompensated != copy.uncompensated {
                    self.edits.push(Edit::SetFxUncompensated {
                        fx: fx.id,
                        uncompensated: copy.uncompensated,
                    });
                }
                self.set_values(fx.id, copy);
            }
            (current, copy) => {
                if let Some(fx) = current {
                    self.edits.push(Edit::RemoveFx(fx.id));
                }
                if let Some(copy) = copy {
                    let width = show.strip(slot.strip)?.width();
                    self.edits.push(Edit::CreateFx {
                        fx: copy.instance(FxId::generate(), width),
                        slot,
                    });
                }
            }
        }
        Ok(())
    }

    /// Sets the catalogue values, the plug-in values and the bypass of
    /// `copy` on the FX `fx`.
    fn set_values(&mut self, fx: FxId, copy: &PresetFx) {
        for desc in copy.kind.params() {
            let value = ParamValue::Number(copy.params.value(desc));
            self.set(ParamRef::Fx(fx, desc.id), value);
        }
        for (id, value) in copy.plugin.iter().flat_map(|data| &data.values.0) {
            self.set(ParamRef::Plugin(fx, *id), ParamValue::Number(*value));
        }
        self.set(ParamRef::FxBypass(fx), ParamValue::Switch(copy.bypass));
    }

    /// Sets the FX `fx` to the catalogue defaults of its kind, bypass off.
    /// A plug-in's values are not in the catalogue: they stay.
    fn reset_fx(&mut self, fx: &FxInstance) {
        for desc in fx.kind.params() {
            self.set(
                ParamRef::Fx(fx.id, desc.id),
                ParamValue::Number(desc.default),
            );
        }
        self.set(ParamRef::FxBypass(fx.id), ParamValue::Switch(false));
    }

    /// Sets the input values and the pan of `channel` to `input`. Right
    /// polarity, stereo mode and stereo width go to a stereo channel only.
    fn set_input(&mut self, channel: &Channel, input: &PresetInput) {
        let param = |param| ParamRef::Channel(channel.id, param);
        self.set(param(ChannelParam::Trim), ParamValue::Number(input.trim_db));
        self.set(
            param(ChannelParam::InvertLeft),
            ParamValue::Switch(input.invert[0]),
        );
        if channel.width == Width::Stereo {
            self.set(
                param(ChannelParam::InvertRight),
                ParamValue::Switch(input.invert[1]),
            );
            self.set(
                param(ChannelParam::StereoMode),
                ParamValue::Number(f32::from(input.stereo_mode.code())),
            );
            self.set(
                param(ChannelParam::StereoWidth),
                ParamValue::Number(input.stereo_width),
            );
        }
        self.set(
            param(ChannelParam::Align),
            ParamValue::Number(input.align_ms),
        );
        self.set(param(ChannelParam::Pan), ParamValue::Number(input.pan));
        for desc in &lambda_model::PREAMP_PARAMS {
            self.set(
                ParamRef::Preamp(channel.id, desc.id),
                ParamValue::Number(input.preamp.value(desc)),
            );
        }
    }
}

/// The changes that paste `copy` into the insert position `slot`.
///
/// # Errors
///
/// [`ModelError::NoSuchSlot`] when the strip does not have the position,
/// and [`ModelError::NotFound`] when the strip does not exist.
pub fn paste_insert(show: &Show, slot: InsertSlot, copy: &PresetFx) -> Result<Changes, ModelError> {
    let current = *show
        .strip(slot.strip)?
        .inserts()
        .get(usize::from(slot.index))
        .ok_or(ModelError::NoSuchSlot(slot))?;
    let mut changes = Changes::default();
    changes.put_insert(show, slot, current, Some(copy))?;
    Ok(changes)
}

/// The changes that put a new FX with the settings of `copy` in `slot`,
/// in place of the FX there (Paste FX of the insert menu). The FX there
/// goes with its settings. The copy takes the strip's width.
///
/// # Errors
///
/// [`ModelError::NoSuchSlot`] when the strip does not have the position,
/// and [`ModelError::NotFound`] when the strip does not exist.
pub fn replace_insert(
    show: &Show,
    slot: InsertSlot,
    copy: &PresetFx,
) -> Result<Changes, ModelError> {
    let strip = show.strip(slot.strip)?;
    let current = *strip
        .inserts()
        .get(usize::from(slot.index))
        .ok_or(ModelError::NoSuchSlot(slot))?;
    let mut edits: Vec<Edit> = current.map(Edit::RemoveFx).into_iter().collect();
    edits.push(Edit::CreateFx {
        fx: copy.instance(FxId::generate(), strip.width()),
        slot,
    });
    Ok(Changes {
        edits,
        sets: Vec::new(),
    })
}

/// True if the settings of `copy` fit `fx`: the same kind, and for a
/// plug-in the same plug-in class on the same platform. The name does not
/// count: a plug-in can change its name between versions.
pub fn settings_fit(fx: &FxInstance, copy: &PresetFx) -> bool {
    fx.kind == copy.kind
        && match (&fx.plugin, &copy.plugin) {
            (Some(own), Some(copied)) => {
                own.plugin.class_id == copied.plugin.class_id
                    && own.plugin.platform == copied.plugin.platform
            }
            (own, copied) => own.is_none() && copied.is_none(),
        }
}

/// The changes that put the settings of `copy` on `fx` (Paste settings):
/// the values, the bypass, a plug-in's values and, when the copy holds
/// one, its stored state (`SetPluginState`). The structure stays: no FX
/// is made or removed. `None` when the settings do not fit
/// ([`settings_fit`]).
pub fn paste_settings(fx: &FxInstance, copy: &PresetFx) -> Option<Changes> {
    if !settings_fit(fx, copy) {
        return None;
    }
    let mut changes = Changes::default();
    if let (Some(own), Some(copied)) = (&fx.plugin, &copy.plugin)
        && !copied.state.is_empty()
        && copied.state != own.state
    {
        changes.edits.push(Edit::SetPluginState {
            fx: fx.id,
            state: copied.state.clone(),
        });
    }
    changes.set_values(fx.id, copy);
    Some(changes)
}

/// The edit that moves the FX in `from` to `to`: one `MoveFx`. To an empty
/// position of the same strip, or of a strip of the same width, it moves.
/// Onto an FX of the same strip, the two swap. `None` when no move fits: no
/// FX in `from`, the same position, another width, or an FX of another
/// strip.
pub fn move_insert(show: &Show, from: InsertSlot, to: InsertSlot) -> Option<Vec<Edit>> {
    let source = show.strip(from.strip).ok()?;
    let target = show.strip(to.strip).ok()?;
    let fx = (*source.inserts().get(usize::from(from.index))?)?;
    let filled = target.inserts().get(usize::from(to.index))?.is_some();
    let fits =
        from != to && source.width() == target.width() && (!filled || from.strip == to.strip);
    fits.then(|| vec![Edit::MoveFx { fx, slot: to }])
}

/// True if the recall safes keep `fx` safe through its own FX rule.
pub fn fx_safe(safes: &RecallScope, fx: FxId) -> bool {
    safes
        .fx_rule(fx)
        .is_some_and(|rule| rule.groups == GroupSet::INSERTS)
}

/// The recall safes with the FX rule of `fx` set: safe, or no rule (the
/// strip rules decide for it again). The other rules stay as they are.
pub fn with_fx_safe(safes: &RecallScope, fx: FxId, safe: bool) -> RecallScope {
    let mut rules: Vec<ScopeRule> = (safes.0.iter())
        .filter(|rule| rule.strips != StripSet::Fx(fx))
        .cloned()
        .collect();
    if safe {
        rules.push(ScopeRule {
            strips: StripSet::Fx(fx),
            groups: GroupSet::INSERTS,
        });
    }
    RecallScope(rules)
}

/// The changes that paste a strip's processing onto `strip`, or recall a
/// strip preset: what `recall` asks for of what `copy` holds. The inserts
/// go position by position (an empty one empties the target's position,
/// and so does a position that the copy does not have); the input values
/// and the pan only onto a channel; the name and the colour in the same
/// transaction. All or nothing.
///
/// # Errors
///
/// [`ModelError::NoSuchSlot`] for the first position that the copy fills
/// and the target does not have (when the inserts are recalled), and
/// [`ModelError::NotFound`] when the strip does not exist.
pub fn paste_strip(
    show: &Show,
    strip: StripRef,
    copy: &StripPreset,
    recall: Recall,
) -> Result<Changes, ModelError> {
    let target = show.strip(strip)?;
    let positions = target.inserts();
    let mut changes = Changes::default();
    if recall.inserts {
        if let Some(index) = (0u8..)
            .zip(&copy.inserts)
            .find(|(index, fx)| fx.is_some() && usize::from(*index) >= positions.len())
            .map(|(index, _)| index)
        {
            return Err(ModelError::NoSuchSlot(InsertSlot { strip, index }));
        }
        for (index, current) in (0u8..).zip(positions) {
            let fx = copy
                .inserts
                .get(usize::from(index))
                .and_then(Option::as_ref);
            changes.put_insert(show, InsertSlot { strip, index }, *current, fx)?;
        }
    }
    if let (true, StripRef::Channel(id), Some(input)) = (recall.input, strip, copy.input.clone()) {
        changes.set_input(show.channel(id)?, &input);
    }
    if let (true, Some(label)) = (recall.label, &copy.label) {
        if label.name != target.name() {
            changes.edits.push(Edit::RenameStrip {
                strip,
                name: label.name.clone(),
            });
        }
        if label.colour != target.colour() {
            changes.edits.push(Edit::SetColour {
                strip,
                colour: label.colour,
            });
        }
    }
    Ok(changes)
}

/// The changes that paste `sends` onto `strip`: each send that the strip
/// lacks is added, and each one that it has takes every value of the copy
/// that a send into its bus has ([`lambda_model::send_params`]): level,
/// pan, tap and on, and the position and LFE level where the format has
/// them. Its other sends stay. Also returns the buses left out: a send to them
/// would make a loop, or the bus is gone.
///
/// # Errors
///
/// [`ModelError::NotFound`] when the strip does not exist.
pub fn paste_sends(
    show: &Show,
    strip: StripRef,
    sends: &[BusSend],
) -> Result<(Changes, Vec<BusId>), ModelError> {
    let existing = show.strip(strip)?.sends();
    let mut changes = Changes::default();
    let mut left_out = Vec::new();
    for send in sends {
        if show.bus(send.bus).is_err() || !can_send(show, strip, send.bus) {
            left_out.push(send.bus);
        } else if let Ok(bus) = show.bus(send.bus)
            && existing.iter().any(|other| other.bus == send.bus)
        {
            for param in lambda_model::send_params(bus.format) {
                let target = ParamRef::Send {
                    from: strip,
                    to: send.bus,
                    param,
                };
                changes.set(target, lambda_model::send_param(send, param).0);
            }
        } else {
            changes.edits.push(Edit::AddSend {
                from: strip,
                send: *send,
            });
        }
    }
    Ok((changes, left_out))
}

/// The parameter sets that reset the FX `fx` to the catalogue defaults of
/// its kind, bypass off.
///
/// # Errors
///
/// [`ModelError::NotFound`] when the FX does not exist.
pub fn reset_insert(show: &Show, fx: FxId) -> Result<Vec<ParamSet>, ModelError> {
    let mut changes = Changes::default();
    changes.reset_fx(show.fx(fx)?);
    Ok(changes.sets)
}

/// The parameter sets that reset `strip`: each FX as [`reset_insert`],
/// then the input values (a channel's trim, polarity, stereo mode and
/// width, and alignment; a bus's trim, polarity and delay) and the pan to
/// the model's defaults. It removes nothing.
///
/// # Errors
///
/// [`ModelError::NotFound`] when the strip or one of its FX does not exist.
pub fn reset_strip(show: &Show, strip: StripRef) -> Result<Vec<ParamSet>, ModelError> {
    let mut changes = Changes::default();
    for fx in show.strip(strip)?.inserts().iter().flatten() {
        changes.reset_fx(show.fx(*fx)?);
    }
    match strip {
        StripRef::Channel(id) => {
            let channel = show.channel(id)?;
            let fresh = Channel::new(id, "", channel.width);
            changes.set_input(channel, &PresetInput::of(&fresh));
        }
        StripRef::Bus(id) => {
            let bus = show.bus(id)?;
            let fresh = Bus::new(id, bus.preset, bus.format, bus.profile);
            let param = |param| ParamRef::Bus(id, param);
            changes.set(param(BusParam::Trim), ParamValue::Number(fresh.trim_db));
            changes.set(
                param(BusParam::InvertLeft),
                ParamValue::Switch(fresh.invert[0]),
            );
            if bus.format == lambda_model::BusFormat::Stereo {
                changes.set(
                    param(BusParam::InvertRight),
                    ParamValue::Switch(fresh.invert[1]),
                );
            }
            changes.set(param(BusParam::Delay), ParamValue::Number(fresh.delay_ms));
            changes.set(param(BusParam::Pan), ParamValue::Number(fresh.pan));
        }
    }
    Ok(changes.sets)
}

/// How a fader move goes to the other selected strips.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gang {
    /// A drag or a key: each fader moves by the same change in dB.
    Relative,
    /// A typed value: each fader takes the same level.
    Absolute,
}

/// The level that a ganged fader at `level` takes when the moved fader goes
/// from `old` to `new`. A relative move follows the rule of a stored gang
/// ([`lambda_model::linked_level`]): the same change in dB, stopping at the
/// top and going to Off under [`lambda_model::LINK_FLOOR_DB`]; a move to
/// Off takes every fader to Off, and a move from Off moves only the faders
/// at Off.
pub fn ganged_level(level: f32, old: f32, new: f32, gang: Gang) -> f32 {
    match gang {
        Gang::Absolute => new,
        Gang::Relative => lambda_model::linked_level(level, old, new),
    }
}

/// The mute switch of a strip or a group: a strip's Mute, a DCA's Mute, or
/// a mute group's On.
pub const fn mute_param(item: LayerItem) -> ParamRef {
    match item {
        LayerItem::Channel(id) => base_param(StripRef::Channel(id), Base::Mute),
        LayerItem::Bus(id) => base_param(StripRef::Bus(id), Base::Mute),
        LayerItem::Dca(id) => ParamRef::DcaMute(id),
        LayerItem::MuteGroup(id) => ParamRef::MuteGroup(id),
    }
}

/// The sets of a press on the mute of `pressed`: every item of `gang` (the
/// selection that holds `pressed`, or `pressed` alone) takes the new state
/// of `pressed`. Items that the show does not hold, or that are in that
/// state already, get no set. Empty when the show does not hold `pressed`.
pub fn ganged_mute(show: &Show, pressed: LayerItem, gang: &[LayerItem]) -> Vec<ParamSet> {
    let switch = |item: LayerItem| match show.param(&mute_param(item)) {
        Ok((ParamValue::Switch(on), _)) => Some(on),
        _ => None,
    };
    let Some(on) = switch(pressed).map(|on| !on) else {
        return Vec::new();
    };
    gang.iter()
        .filter(|item| switch(**item).is_some_and(|now| now != on))
        .map(|item| ParamSet {
            target: mute_param(*item),
            value: ParamValue::Switch(on),
            ramp: None,
        })
        .collect()
}

/// The sets of a press on the `solo` switch (PFL or AFL) of `pressed` on
/// the cue bus `cue`: every strip of `gang` takes the new solo state of
/// `pressed`, off when `pressed` had that solo. Groups have no solo. In the
/// exclusive solo mode one strip is soloed at a time, so a solo that turns
/// on goes to `pressed` alone; turning off still goes to the whole gang.
pub fn ganged_solo(
    show: &Show,
    cue: CueId,
    pressed: StripRef,
    solo: Solo,
    gang: &[LayerItem],
) -> Vec<ParamSet> {
    let state = |strip: StripRef| match show.param(&ParamRef::solo(cue, strip)) {
        Ok((ParamValue::Solo(state), _)) => Some(state),
        _ => None,
    };
    let Some(next) = state(pressed).map(|now| if now == solo { Solo::Off } else { solo }) else {
        return Vec::new();
    };
    let alone = [LayerItem::from(pressed)];
    let gang = if show.cue_bus(cue).solo_mode == SoloMode::Exclusive && next != Solo::Off {
        &alone[..]
    } else {
        gang
    };
    gang.iter()
        .filter_map(|item| item.strip())
        .filter(|strip| state(*strip).is_some_and(|now| now != next))
        .map(|strip| ParamSet {
            target: ParamRef::solo(cue, strip),
            value: ParamValue::Solo(next),

            ramp: None,
        })
        .collect()
}

/// The changes that set the send levels in `levels` (from, to, dB): a set
/// for each send that the show holds, and for the others one transaction
/// that adds each send at its bus's default tap and at its level. A send to
/// a bus that is gone, or that would make a loop, is left out.
pub fn set_send_levels(show: &Show, levels: &[(StripRef, BusId, f32)]) -> Changes {
    let mut changes = Changes::default();
    for &(from, to, level_db) in levels {
        let Ok(bus) = show.bus(to) else {
            continue;
        };
        let exists = show
            .strip(from)
            .is_ok_and(|strip| strip.sends().iter().any(|send| send.bus == to));
        if exists {
            let target = ParamRef::Send {
                from,
                to,
                param: SendParam::Level,
            };
            changes.set(target, ParamValue::Number(level_db));
        } else if show.strip(from).is_ok() && can_send(show, from, to) {
            let send = BusSend {
                level_db,
                ..BusSend::new(to, bus.preset.default_tap())
            };
            changes.edits.push(Edit::AddSend { from, send });
        }
    }
    changes
}

#[cfg(test)]
mod tests {
    use lambda_model::{
        ChannelTemplate, ClockSource, LayerSize, ParamValues, SampleRate, ShowId, Tap, TemplateFx,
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
                    disabled: false,
                    uncompensated: false,
                }),
                None,
                Some(TemplateFx {
                    kind: FxKind::Compressor,
                    params: ParamValues::default(),
                    bypass: false,
                    disabled: false,
                    uncompensated: false,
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
        // The pickers show a refused send with its reason.
        assert_eq!(send_refusal(&show, bus(ids[0]), ids[2]), None);
        assert!(send_refusal(&show, bus(ids[2]), ids[0]).is_some_and(|why| why.contains("loop")));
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
        for kind in [FxKind::Compressor, FxKind::ToneSaturation, FxKind::Eq4] {
            assert!(!effects.contains(&kind), "{kind:?} is not a return effect");
        }
        assert!(
            effects
                .iter()
                .all(|kind| kind.params().iter().any(|param| param.key == MIX_KEY)),
            "a return sets its effect fully wet"
        );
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

    /// "Name strips" names this strip and the next ones of its kind in show
    /// order, in one transaction, and stops at the last strip of the kind.
    #[test]
    fn name_strips_counts_up_through_one_kind() {
        let mut show = mix_show();
        let vox = strip(&show, 1);
        let form = NameStrips {
            prefix: " Tom ".to_owned(),
            start: 3,
            count: 5,
            ..NameStrips::new(&show, vox)
        };
        let edits = name_strips(&show, &form);
        assert_eq!(edits.len(), 2, "Vox and Keys, then the channels end");
        show.apply(&edits).expect("the names apply");
        let names: Vec<&str> = show.channels.iter().map(|ch| ch.name.as_str()).collect();
        assert_eq!(names, ["Kick", "Tom 3", "Tom 4"]);
        let group = BusPreset::Group.default_name();
        assert!(
            show.buses.iter().all(|bus| bus.name == group),
            "the buses stay"
        );
    }

    /// A drag on a layer swaps two columns, or moves a strip to an empty
    /// column and leaves its own empty. The first drag on automatic layers
    /// makes them the show's own in the same transaction.
    #[test]
    fn a_column_drag_swaps_or_moves() {
        let mut show = mix_show();
        show.layers.size = LayerSize::Eight;
        let [kick, vox, keys] = [0, 1, 2].map(|index| Some(LayerItem::from(strip(&show, index))));
        let edits = move_column(&show, 0, 0, 2).expect("layer A");
        show.apply(&edits).expect("the swap applies");
        assert_eq!(
            show.layers.layers.len(),
            2,
            "both automatic layers are kept"
        );
        assert_eq!(show.layers.layers[0].columns[..3], [keys, vox, kick]);
        show.apply(&move_column(&show, 0, 1, 6).expect("layer A"))
            .expect("the move applies");
        let columns = &show.layers.layers[0].columns;
        assert_eq!(columns[1], None, "the source column empties");
        assert_eq!(columns[6], vox);
        assert_eq!(columns.len(), 7);
    }

    /// "Fill from here" puts the picked strip and the strips after it in
    /// show order on the columns from here to the end of the layer.
    #[test]
    fn fill_from_here_runs_to_the_end_of_the_layer() {
        let mut show = mix_show();
        show.layers.size = LayerSize::Eight;
        show.apply(&assign_column(&show, 0, 0, None).expect("layer A"))
            .expect("the layers become the show's");
        let vox = strip(&show, 1);
        let edits = fill_columns(&show, 0, 5, vox).expect("it builds");
        show.apply(&edits).expect("the fill applies");
        let order: Vec<Option<LayerItem>> =
            show.strips().map(|s| Some(s.strip_ref().into())).collect();
        let columns = &show.layers.layers[0].columns;
        assert_eq!(columns.len(), 8, "to the end of the layer size");
        assert_eq!(columns[5..], order[1..4], "Vox, Keys, then the first bus");
        assert_eq!(columns[2], order[2], "the columns before stay");
    }

    /// A template of a channel's inserts keeps each FX's kind, values and
    /// bypass by position, leaves plug-ins out (a template holds built-in
    /// effects only) and counts them, and applies as a valid template.
    #[test]
    fn a_template_keeps_bypass_and_leaves_plugins_out() {
        let mut show = mix_show();
        let vox = show.channels[1].id;
        let eq = shaped_eq(Width::Mono);
        let plugin = FxInstance::plugin(
            FxId::generate(),
            Width::Mono,
            PluginRef {
                class_id: "0123".to_owned(),
                name: "Tape".to_owned(),
                ..PluginRef::default()
            },
        );
        show.channels[1].inserts[1] = Some(eq.id);
        show.channels[1].inserts[3] = Some(plugin.id);
        show.fx = vec![eq.clone(), plugin];
        let (template, plugins) = template_of(&show, vox, " Lead vox ").expect("it builds");
        assert_eq!(plugins, 1);
        assert_eq!(template.name, "Lead vox");
        assert_eq!(
            template.inserts,
            [
                None,
                Some(TemplateFx {
                    kind: FxKind::Eq4,
                    params: eq.params,
                    bypass: true,
                    disabled: false,
                    uncompensated: false,
                })
            ],
            "the plug-in's position and the empty ones after it go"
        );
        show.apply(&[Edit::PutTemplate(template)])
            .expect("the template is valid");
    }

    /// Applies `changes` as the engine does: the transaction, then the sets.
    fn apply(show: &mut Show, changes: &Changes) {
        show.apply(&changes.edits).expect("the transaction applies");
        show.apply_sets(&changes.sets).expect("the sets apply");
    }

    /// A show with two mono channels, a stereo channel and two groups.
    fn mix_show() -> Show {
        let mut show = empty_show();
        show.channels = vec![
            Channel::new(ChannelId::generate(), "Kick", Width::Mono),
            Channel::new(ChannelId::generate(), "Vox", Width::Mono),
            Channel::new(ChannelId::generate(), "Keys", Width::Stereo),
        ];
        show.buses = (0..2)
            .map(|_| {
                Bus::new(
                    BusId::generate(),
                    BusPreset::Group,
                    Width::Stereo,
                    BusProfile::In32,
                )
            })
            .collect();
        show
    }

    fn strip(show: &Show, index: usize) -> StripRef {
        StripRef::Channel(show.channels[index].id)
    }

    fn insert(show: &Show, strip: StripRef, index: usize) -> Option<&FxInstance> {
        let id = show.strip(strip).ok()?.inserts()[index]?;
        show.fx(id).ok()
    }

    /// An EQ with one value off its default, bypassed.
    fn shaped_eq(width: Width) -> FxInstance {
        let mut fx = FxInstance::new(FxId::generate(), FxKind::Eq4, width);
        let desc = FxKind::Eq4.params()[0];
        fx.params.0.insert(desc.id, desc.max);
        fx.bypass = true;
        fx
    }

    /// An insert pastes onto an empty position as a new FX, onto the same
    /// kind as values and bypass with no structural edit, and onto another
    /// kind as a replacement in one transaction. Each result validates.
    #[test]
    fn an_insert_pastes_onto_empty_same_and_other_kinds() {
        let mut show = mix_show();
        let kick = strip(&show, 0);
        let source = shaped_eq(Width::Mono);
        let copy = PresetFx::of(&source);
        let slot = |index| InsertSlot { strip: kick, index };

        let empty = paste_insert(&show, slot(0), &copy).expect("it builds");
        assert!(empty.sets.is_empty());
        apply(&mut show, &empty);
        let made = insert(&show, kick, 0).expect("a new EQ").clone();
        assert_eq!((made.kind, made.bypass), (FxKind::Eq4, true));
        assert_eq!(made.params, source.params);

        // The same kind, back at its defaults.
        let desc = FxKind::Eq4.params()[0];
        show.apply_sets(&reset_insert(&show, made.id).expect("it builds"))
            .expect("the reset applies");
        let same = paste_insert(&show, slot(0), &copy).expect("it builds");
        assert!(same.edits.is_empty(), "no structural edit");
        apply(&mut show, &same);
        let kept = insert(&show, kick, 0).expect("the same EQ");
        assert_eq!(kept.id, made.id, "the instance stays");
        assert_eq!(kept.params.value(&desc).to_bits(), desc.max.to_bits());
        assert!(kept.bypass);

        show.apply(&[create_fx(&show, slot(1), FxKind::Compressor).expect("it builds")])
            .expect("a compressor applies");
        let other = paste_insert(&show, slot(1), &copy).expect("it builds");
        assert!(matches!(
            other.edits[..],
            [Edit::RemoveFx(_), Edit::CreateFx { .. }]
        ));
        apply(&mut show, &other);
        assert_eq!(insert(&show, kick, 1).map(|fx| fx.kind), Some(FxKind::Eq4));
        assert_eq!(show.fx.len(), 2, "the compressor went");

        let absent = paste_insert(&show, slot(8), &copy);
        assert_eq!(absent, Err(ModelError::NoSuchSlot(slot(8))));
    }

    /// Finding: a paste or an FX preset onto an FX of the same kind takes
    /// the copy's compensation and Disable switches, as onto an empty
    /// position: the result does not depend on whether the position was
    /// empty. A strip paste does the same.
    #[test]
    fn instance_switches_paste_onto_the_same_kind() {
        let mut show = mix_show();
        let (kick, vox) = (strip(&show, 0), strip(&show, 1));
        let mut source = FxInstance::new(FxId::generate(), FxKind::Limiter, Width::Mono);
        source.uncompensated = true;
        source.disabled = true;
        let copy = PresetFx::of(&source);
        for target in [kick, vox] {
            let slot = InsertSlot {
                strip: target,
                index: 0,
            };
            show.apply(&[create_fx(&show, slot, FxKind::Limiter).expect("it builds")])
                .expect("a limiter applies");
        }
        let switches = |show: &Show, strip| {
            let fx = insert(show, strip, 0).expect("a limiter");
            (fx.uncompensated, fx.disabled)
        };
        let slot = InsertSlot {
            strip: kick,
            index: 0,
        };
        let pasted = paste_insert(&show, slot, &copy).expect("it builds");
        apply(&mut show, &pasted);
        assert_eq!(switches(&show, kick), (true, true), "an insert paste");
        let preset = StripPreset {
            inserts: vec![Some(copy.clone())],
            input: None,
            label: None,
        };
        let pasted = paste_strip(&show, vox, &preset, Recall::PASTE).expect("it builds");
        apply(&mut show, &pasted);
        assert_eq!(switches(&show, vox), (true, true), "a strip paste");
        // And back: the copy of a compensated, enabled limiter.
        let plain = PresetFx::of(&FxInstance::new(
            FxId::generate(),
            FxKind::Limiter,
            Width::Mono,
        ));
        let back = paste_insert(&show, slot, &plain).expect("it builds");
        apply(&mut show, &back);
        assert_eq!(switches(&show, kick), (false, false));
    }

    /// Finding: a new bus is patched to the first free run that fits, not
    /// only to a multiple of its channel count. On eight outputs with a
    /// stereo main on Out 1–2, a 5.1 main takes Out 3–8.
    #[test]
    fn a_new_surround_main_takes_the_first_free_run() {
        let mut show = empty_show();
        let stereo = NewBus {
            preset: BusPreset::Main,
            ..NewBus::default()
        };
        show.apply(&add_bus(&show, stereo, 8))
            .expect("the stereo main applies");
        let surround = NewBus {
            format: BusFormat::Surround51,
            feed_main: false,
            ..stereo
        };
        let edits = add_bus(&show, surround, 8);
        show.apply(&edits).expect("the 5.1 main applies");
        let starts: Vec<(IoChannel, BusFormat)> = (show.patch.outputs.iter())
            .map(|patch| (patch.output, source_format(&show, patch.source)))
            .collect();
        assert_eq!(
            starts,
            [
                (IoChannel(0), BusFormat::Stereo),
                (IoChannel(2), BusFormat::Surround51)
            ]
        );
    }

    /// Finding: the automatic sends to main follow the send rule of the
    /// formats. With a 7.1 main, a new 5.1 group or FX return (with its
    /// effect) is made with no send to main, and the form says so; a
    /// stereo or 7.1 group sends to it, and a new stereo main takes the
    /// 5.1 buses through their fold. A new 5.1 main with "Send strips to
    /// it" leaves out a 7.1 group, and the form says so.
    #[test]
    fn automatic_main_sends_follow_the_formats() {
        let mut show = empty_show();
        let main = NewBus {
            preset: BusPreset::Main,
            format: BusFormat::Surround71,
            ..NewBus::default()
        };
        show.apply(&add_bus(&show, main, 0))
            .expect("the 7.1 main applies");
        let main_id = show.buses[0].id;
        let sends_to_main = |show: &Show| {
            let bus = show.buses.last().expect("the new bus");
            bus.sends.iter().any(|send| send.bus == main_id)
        };
        for (preset, effect) in [
            (BusPreset::Group, None),
            (BusPreset::FxReturn, Some(FxKind::Reverb)),
        ] {
            let form = NewBus {
                preset,
                format: BusFormat::Surround51,
                effect,
                ..NewBus::default()
            };
            assert!(main_sends_note(&show, &form).is_some_and(|note| note.contains("Main")));
            show.apply(&add_bus(&show, form, 0))
                .expect("the 5.1 bus applies");
            assert!(!sends_to_main(&show), "{preset:?}: no send to the 7.1 main");
        }
        let five_one = show.buses[1].id;
        assert!(!can_send(&show, StripRef::Bus(five_one), main_id));
        for format in [BusFormat::Stereo, BusFormat::Surround71] {
            let form = NewBus {
                preset: BusPreset::Group,
                format,
                ..NewBus::default()
            };
            assert_eq!(main_sends_note(&show, &form), None);
            show.apply(&add_bus(&show, form, 0))
                .expect("the group applies");
            assert!(sends_to_main(&show), "{format:?} sends to the 7.1 main");
        }
        let stereo = NewBus {
            preset: BusPreset::Main,
            ..NewBus::default()
        };
        assert_eq!(main_sends_note(&show, &stereo), None);
        show.apply(&add_bus(&show, stereo, 0))
            .expect("the stereo main applies");
        let stereo_id = show.buses.last().expect("the stereo main").id;
        assert!(show.buses[1].sends.iter().any(|send| send.bus == stereo_id));
        let mut show = empty_show();
        let seven = NewBus {
            preset: BusPreset::Group,
            format: BusFormat::Surround71,
            ..NewBus::default()
        };
        show.apply(&add_bus(&show, seven, 0))
            .expect("the 7.1 group applies");
        let five = NewBus {
            preset: BusPreset::Main,
            format: BusFormat::Surround51,
            ..NewBus::default()
        };
        assert!(main_sends_note(&show, &five).is_some_and(|note| note.contains("Group")));
        show.apply(&add_bus(&show, five, 0))
            .expect("the 5.1 main applies");
        assert!(
            show.buses[0].sends.is_empty(),
            "the 7.1 group cannot feed it"
        );
    }

    /// A pasted strip's inserts follow the copy position by position, and
    /// the input values and pan come along; a mono copy pastes onto a
    /// stereo channel at the target's width.
    #[test]
    fn a_strip_pastes_position_by_position() {
        let mut show = mix_show();
        let (vox, keys) = (strip(&show, 1), strip(&show, 2));
        let vox_fx = shaped_eq(Width::Mono);
        let late = FxInstance::new(FxId::generate(), FxKind::Gate, Width::Mono);
        show.channels[1].inserts[1] = Some(vox_fx.id);
        show.channels[1].inserts[6] = Some(late.id);
        show.channels[1].trim_db = 6.0;
        show.channels[1].invert = [true, false];
        show.channels[1].pan = -40.0;
        show.fx = vec![vox_fx, late];
        // Keys has an FX where Vox has none: the paste empties it.
        show.apply(&[create_fx(
            &show,
            InsertSlot {
                strip: keys,
                index: 0,
            },
            FxKind::Delay,
        )
        .expect("it builds")])
            .expect("the delay applies");
        let copy = copy_strip(&show, vox).expect("it copies");
        let changes = paste_strip(&show, keys, &copy, Recall::PASTE).expect("it fits");
        apply(&mut show, &changes);
        assert!(
            insert(&show, keys, 0).is_none(),
            "an empty position empties"
        );
        let eq = insert(&show, keys, 1).expect("the EQ");
        assert_eq!(
            (eq.kind, eq.width, eq.bypass),
            (FxKind::Eq4, Width::Stereo, true)
        );
        let gate = insert(&show, keys, 6).expect("the gate");
        assert_eq!((gate.kind, gate.width), (FxKind::Gate, Width::Stereo));
        let channel = show.channel(show.channels[2].id).expect("Keys");
        assert_eq!(channel.trim_db.to_bits(), 6.0f32.to_bits());
        assert_eq!(channel.invert, [true, false]);
        assert_eq!(channel.pan.to_bits(), (-40.0f32).to_bits());
        assert_eq!(channel.name, "Keys", "Paste leaves the name");
    }

    /// Pasted sends add what the target lacks and take every value of the
    /// copy; a send that would make a loop is left out and named; the
    /// target's other sends stay.
    #[test]
    fn pasted_sends_leave_out_a_loop() {
        let mut show = mix_show();
        let [first, second] = [show.buses[0].id, show.buses[1].id];
        // The first group feeds the second; the second has its own send.
        show.buses[0]
            .sends
            .push(BusSend::new(second, Tap::PostFader));
        let mut copy = BusSend::new(first, Tap::PreFader);
        copy.level_db = -12.0;
        copy.pan = 30.0;
        copy.on = false;
        let mut to_second = BusSend::new(second, Tap::PreFader);
        to_second.level_db = -3.0;
        let sends = [copy, to_second];

        let (changes, left_out) =
            paste_sends(&show, StripRef::Bus(second), &sends).expect("it builds");
        assert_eq!(left_out, vec![first, second], "a loop and the bus itself");
        assert!(changes.edits.is_empty() && changes.sets.is_empty());

        let kick = strip(&show, 0);
        show.channels[0]
            .sends
            .push(BusSend::new(second, Tap::PostFader));
        let (changes, left_out) = paste_sends(&show, kick, &sends).expect("it builds");
        assert!(left_out.is_empty());
        apply(&mut show, &changes);
        let sends = &show.channels[0].sends;
        assert_eq!(sends.len(), 2);
        assert_eq!(sends.iter().find(|s| s.bus == first), Some(&copy));
        assert_eq!(sends.iter().find(|s| s.bus == second), Some(&to_second));
    }

    /// Finding K2: a pasted send onto a send that exists into a 5.1 bus
    /// sets its own position and LFE level too, as an added send has them.
    #[test]
    fn a_pasted_send_that_exists_takes_position_and_lfe() {
        let mut show = mix_show();
        let bus = show.buses[1].id;
        show.buses[1].format = BusFormat::Surround51;
        show.channels[0]
            .sends
            .push(BusSend::new(bus, Tap::PostFader));
        let mut copy = BusSend::new(bus, Tap::PostFader);
        copy.lfe_db = -6.0;
        copy.position.azimuth = 30.0;
        let kick = strip(&show, 0);
        let (changes, _) = paste_sends(&show, kick, &[copy]).expect("it builds");
        let value = |param| {
            (changes.sets.iter())
                .find(|set| {
                    set.target
                        == ParamRef::Send {
                            from: kick,
                            to: bus,
                            param,
                        }
                })
                .map(|set| set.value)
        };
        assert_eq!(value(SendParam::Lfe), Some(ParamValue::Number(-6.0)));
        assert_eq!(value(SendParam::Azimuth), Some(ParamValue::Number(30.0)));
    }

    /// Reset puts an insert at its catalogue defaults with bypass off, and
    /// a strip's inserts, input values and pan at the model defaults. It
    /// removes nothing.
    #[test]
    fn reset_restores_defaults_and_removes_nothing() {
        let mut show = mix_show();
        let keys = strip(&show, 2);
        let eq = shaped_eq(Width::Stereo);
        show.channels[2].inserts[0] = Some(eq.id);
        show.channels[2].trim_db = -6.0;
        show.channels[2].invert = [true, true];
        show.channels[2].align_ms = 2.0;
        show.channels[2].pan = 50.0;
        show.fx = vec![eq.clone()];
        let sets = reset_strip(&show, keys).expect("it builds");
        show.apply_sets(&sets).expect("the reset applies");
        let reset = insert(&show, keys, 0).expect("the EQ stays");
        assert_eq!(reset.params, ParamValues::defaults(FxKind::Eq4));
        assert!(!reset.bypass);
        let fresh = Channel::new(ChannelId::generate(), "", Width::Stereo);
        assert_eq!(PresetInput::of(&show.channels[2]), PresetInput::of(&fresh));

        let bus = StripRef::Bus(show.buses[0].id);
        show.buses[0].pan = 20.0;
        show.apply_sets(&reset_strip(&show, bus).expect("it builds"))
            .expect("the bus reset applies");
        assert_eq!(show.buses[0].pan.to_bits(), 0.0f32.to_bits());
    }

    /// A factory FX preset applies through the paste builder: onto an
    /// instance of its kind as sets of every value and the bypass, with no
    /// structural edit, so the operator hears it on the same instance; onto
    /// an empty position as a new FX.
    #[test]
    fn an_fx_preset_applies_as_a_paste() {
        let preset = lambda_model::factory_presets()
            .find_map(|preset| match preset.body {
                lambda_model::PresetBody::Fx(fx) if fx.kind == FxKind::Compressor => Some(fx),
                _ => None,
            })
            .expect("a factory compressor preset");
        let mut show = mix_show();
        let kick = strip(&show, 0);
        let slot = |index| InsertSlot { strip: kick, index };
        show.apply(&[create_fx(&show, slot(0), FxKind::Compressor).expect("it builds")])
            .expect("a compressor applies");
        let id = insert(&show, kick, 0).expect("the compressor").id;
        show.apply_sets(&[ParamSet {
            target: ParamRef::FxBypass(id),
            value: ParamValue::Switch(!preset.bypass),
            ramp: None,
        }])
        .expect("the bypass applies");

        let changes = paste_insert(&show, slot(0), &preset).expect("it builds");
        assert!(changes.edits.is_empty(), "no structural edit");
        assert_eq!(changes.sets.len(), FxKind::Compressor.params().len() + 1);
        apply(&mut show, &changes);
        let fx = insert(&show, kick, 0).expect("the same compressor");
        assert_eq!(fx.id, id);
        assert_eq!(PresetFx::of(fx).bypass, preset.bypass);
        for desc in FxKind::Compressor.params() {
            assert_eq!(
                fx.params.value(desc).to_bits(),
                preset.params.value(desc).to_bits(),
                "{}",
                desc.key
            );
        }

        let empty = paste_insert(&show, slot(1), &preset).expect("it builds");
        assert!(matches!(empty.edits[..], [Edit::CreateFx { .. }]));
        apply(&mut show, &empty);
        let made = insert(&show, kick, 1).expect("a new compressor");
        assert_eq!(made.params, preset.params);
    }

    /// A strip preset recalls what each switch asks for, and only that:
    /// the inserts, the input values and pan, the name and colour.
    #[test]
    fn a_strip_preset_recalls_what_the_switches_ask() {
        let mut show = mix_show();
        let (kick, vox) = (strip(&show, 0), strip(&show, 1));
        let eq = shaped_eq(Width::Mono);
        show.channels[1].inserts[0] = Some(eq.id);
        show.channels[1].trim_db = 9.0;
        show.channels[1].colour = lambda_model::Colour { r: 1, g: 2, b: 3 };
        show.fx = vec![eq];
        let preset = copy_strip(&show, vox).expect("it copies");
        let none = Recall {
            inserts: false,
            input: false,
            label: false,
        };
        assert_eq!(
            paste_strip(&show, kick, &preset, none),
            Ok(Changes::default())
        );
        let each = [
            Recall {
                inserts: true,
                ..none
            },
            Recall {
                input: true,
                ..none
            },
            Recall {
                label: true,
                ..none
            },
        ];
        for recall in each {
            let mut target = show.clone();
            let changes = paste_strip(&target, kick, &preset, recall).expect("it fits");
            apply(&mut target, &changes);
            let kick_now = &target.channels[0];
            assert_eq!(kick_now.inserts[0].is_some(), recall.inserts);
            assert_eq!(kick_now.trim_db.to_bits() == 9.0f32.to_bits(), recall.input);
            assert_eq!(kick_now.name == "Vox", recall.label);
            assert_eq!(kick_now.colour == show.channels[1].colour, recall.label);
        }
    }

    /// Right polarity, stereo mode and stereo width go to a stereo channel
    /// only: a mono channel has none of them, so no set names them.
    #[test]
    fn stereo_input_values_skip_a_mono_channel() {
        let mut show = mix_show();
        show.channels[2].stereo_mode = lambda_model::StereoMode::MidSide;
        show.channels[2].stereo_width = 30.0;
        show.channels[2].invert = [false, true];
        let keys = copy_strip(&show, strip(&show, 2)).expect("it copies");
        let stereo_only = |set: &ParamSet| {
            matches!(
                set.target,
                ParamRef::Channel(
                    _,
                    ChannelParam::InvertRight
                        | ChannelParam::StereoMode
                        | ChannelParam::StereoWidth
                )
            )
        };
        let input = Recall {
            inserts: false,
            input: true,
            label: false,
        };
        let onto_kick = paste_strip(&show, strip(&show, 0), &keys, input).expect("it builds");
        assert!(!onto_kick.sets.iter().any(stereo_only));
        apply(&mut show, &onto_kick);
        let mut copy = show.clone();
        copy.channels[2].stereo_mode = lambda_model::StereoMode::LeftRight;
        let back = paste_strip(&copy, strip(&copy, 2), &keys, input).expect("it builds");
        assert_eq!(back.sets.iter().filter(|set| stereo_only(set)).count(), 3);
        apply(&mut copy, &back);
        assert_eq!(
            copy.channels[2].stereo_mode,
            lambda_model::StereoMode::MidSide
        );
    }

    /// A ganged drag moves each fader by the same dB and stops at the top
    /// and at Off; a move to Off takes all to Off; a move from Off moves
    /// only the faders at Off; a typed value sets every fader to it.
    #[test]
    #[allow(clippy::float_cmp, reason = "the levels are exact in f32")]
    fn a_ganged_fader_moves_by_the_same_db_and_a_typed_value_is_absolute() {
        let off = f32::NEG_INFINITY;
        let relative = |level| ganged_level(level, -10.0, -4.0, Gang::Relative);
        assert_eq!(relative(-20.0), -14.0, "the same 6 dB");
        assert_eq!(relative(8.0), 10.0, "stops at the top");
        assert_eq!(relative(off), off, "a fader at Off stays");
        assert_eq!(ganged_level(-76.0, 0.0, -6.0, Gang::Relative), off);
        assert_eq!(ganged_level(-3.0, 0.0, off, Gang::Relative), off);
        assert_eq!(ganged_level(off, off, -40.0, Gang::Relative), -40.0);
        assert_eq!(ganged_level(-3.0, off, -40.0, Gang::Relative), -3.0);
        assert_eq!(ganged_level(-20.0, -10.0, -4.0, Gang::Absolute), -4.0);
        assert_eq!(ganged_level(off, 0.0, 2.0, Gang::Absolute), 2.0);
    }

    /// A press on one selected mute gives every selected strip and group
    /// the new state of the one pressed, in one batch; an item that is in
    /// that state already gets no set; out of the selection it acts alone.
    #[test]
    fn a_ganged_mute_gives_all_the_new_state_of_the_one_pressed() {
        let mut show = mix_show();
        show.apply(&[new_dca(&show)]).expect("the DCA adds");
        let [kick, vox, keys] = [0, 1, 2].map(|index| LayerItem::from(strip(&show, index)));
        let dca = LayerItem::Dca(show.dcas[0].id);
        show.channels[2].mute = true;
        let gang = [kick, vox, keys, dca];
        let sets = ganged_mute(&show, kick, &gang);
        assert_eq!(
            sets.iter().map(|set| set.target).collect::<Vec<_>>(),
            [kick, vox, dca].map(mute_param),
            "Keys is muted already"
        );
        assert!(sets.iter().all(|set| set.value == ParamValue::Switch(true)));
        show.apply_sets(&sets).expect("the sets apply");
        let sets = ganged_mute(&show, dca, &gang);
        assert_eq!(sets.len(), 4, "all unmute");
        assert_eq!(ganged_mute(&show, vox, &[vox]).len(), 1);
    }

    /// A ganged solo gives every selected strip the new state. In the
    /// exclusive solo mode the engine keeps one solo, so a solo that turns
    /// on goes to the pressed strip alone, and off goes to all.
    #[test]
    fn a_ganged_solo_respects_the_exclusive_mode() {
        let mut show = mix_show();
        let strips = [0, 1, 2].map(|index| strip(&show, index));
        let gang = strips.map(LayerItem::from);
        let targets = |sets: &[ParamSet]| sets.iter().map(|set| set.target).collect::<Vec<_>>();
        let all = strips.map(ParamRef::Solo);
        let on = ganged_solo(&show, CueId::A, strips[0], Solo::Pfl, &gang);
        assert_eq!(targets(&on), all, "additive: all three");
        show.apply_sets(&on).expect("the sets apply");
        show.cue.solo_mode = SoloMode::Exclusive;
        let off = ganged_solo(&show, CueId::A, strips[1], Solo::Pfl, &gang);
        assert_eq!(targets(&off), all, "off goes to the whole gang");
        show.apply_sets(&off).expect("the sets apply");
        let one = ganged_solo(&show, CueId::A, strips[1], Solo::Afl, &gang);
        assert_eq!(targets(&one), [ParamRef::Solo(strips[1])], "one at a time");
    }

    /// A ganged send move sets the sends that exist and adds the missing
    /// ones in one transaction, at each bus's default tap and at the level;
    /// a send that would make a loop is left out.
    #[test]
    fn a_ganged_send_move_adds_the_missing_sends_in_one_transaction() {
        let mut show = mix_show();
        let (a, b) = (show.buses[0].id, show.buses[1].id);
        show.channels[0].sends.push(BusSend::new(a, Tap::PostFader));
        show.buses[0].sends.push(BusSend::new(b, Tap::PostFader));
        let changes = set_send_levels(
            &show,
            &[
                (strip(&show, 0), a, -6.0),
                (strip(&show, 1), a, -6.0),
                (strip(&show, 2), a, -12.0),
                (StripRef::Bus(b), a, -6.0),
            ],
        );
        assert_eq!(changes.sets.len(), 1, "Kick's send exists");
        assert_eq!(changes.edits.len(), 2, "Vox and Keys, in one transaction");
        let Edit::AddSend { send, .. } = changes.edits[1] else {
            panic!("an AddSend: {:?}", changes.edits);
        };
        assert_eq!(send.tap, BusPreset::Group.default_tap());
        assert_eq!(send.level_db.to_bits(), (-12.0_f32).to_bits());
        apply(&mut show, &changes);
        assert_eq!(sources(&show, a).len(), 3);
    }
}
