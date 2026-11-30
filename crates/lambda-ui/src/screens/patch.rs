//! The patch: backend inputs to channel sources A and B, and buses, the
//! cue bus and channel direct outputs to backend outputs. Also the show's
//! AES67 streams: receives into the AES67 inputs, with the streams that
//! SAP announces, and sends from the AES67 outputs.
//!
//! The I/O channels are those of the show's clock source: a local device,
//! the engine's Tunnel endpoints, or its AES67 inputs and outputs. A
//! stereo object takes a pair. Every change is a transaction; the A/B
//! switch is a parameter set.
//!
//! A show can have 128 channels, so direct outputs list only the channels
//! and taps that feed outputs; Add direct output picks a tap and a channel.
//! Tie lines (an input straight to outputs) list in the same way; Add tie
//! line picks the input.
//!
//! The AES67 streams run only with the AES67 clock. A show with another
//! clock keeps them, so the screen shows them while the show has any.
//!
//! Outputs can be in alignment groups: each group plays aligned inside
//! itself, at its own latency. With groups, each output has a group picker,
//! and the "Alignment groups" list gives each group's latency now and its
//! fixed latency.
//!
//! A switch at the top shows the patch as lists, as a matrix
//! ([`matrix`]), or as the routing overview ([`super::routing`]). Where
//! the backend names its channels, every label of an I/O channel has the
//! name after the number: `In 3 · capture_3`.

pub mod matrix;

use egui::{Sense, Ui, Vec2};
use lambda_model::{
    AlignmentGroup, AlignmentGroupId, Bus, BusFormat, Channel, ChannelId, ChannelParam,
    ClockSource, CueId, DirectTap, Edit, IoChannel, MAX_ALIGNMENT_GROUPS, MAX_FIXED_LATENCY_US,
    OutputPatch, OutputSource, PacketTime, ParamRef, ParamValue, ReceiveDelay, SampleRate, Show,
    SourceSide, StreamId, VIRTUAL_BASE, Width, channel_count, format_channels,
};
use lambda_protocol::{
    Aes67Report, Backend, BackendKind, Capabilities, ClockIdentity, FoundStream, GroupLatency,
    PtpState, RefClock, StreamEncoding, StreamState,
};

use crate::app::{Armed, Cx, Overlay};
use crate::edits::SendForm;
use crate::meters::Peak;
use crate::screens::meters;
use crate::screens::strip::width_name;
use crate::theme::widgets::Hint as _;
use crate::theme::widgets::{
    action, cell, note, number, picker, section, segmented, tabs, text, text_field, two_step,
    vertical_meter,
};
use crate::theme::{LINE, ROW, Role, Token, space};

/// The width of the name column.
const NAME: f32 = 160.0;
/// The width of the width column.
const WIDTH: f32 = 56.0;
/// The width of a patch cell.
const PATCH: f32 = 88.0;
/// The width of a patch cell when the backend names its channels.
const NAMED_PATCH: f32 = 176.0;
/// The most characters of a port name in a label. A longer name keeps its
/// end, where port names differ.
const PORT_CHARS: usize = 20;

/// The state of the Patch screen.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PatchView {
    /// The view that shows.
    pub mode: PatchMode,
    /// The state of the matrix.
    pub matrix: matrix::MatrixView,
    /// The state of the routing overview.
    pub routing: super::routing::RoutingView,
    /// The name draft of an alignment group while the operator renames it.
    pub group_name: Option<(AlignmentGroupId, String)>,
    /// The fixed latency draft in ms of an alignment group (`None`: the
    /// default group), while it differs from the show.
    pub group_latency: Option<(Option<AlignmentGroupId>, f32)>,
    /// True while the virtual soundcheck panel is open, before Start
    /// ([`super::soundcheck`]). While the mode is on it is always open.
    pub soundcheck: bool,
    /// A recording patch shortcut of the panel that waits for its second
    /// click, with what its prompt shows.
    pub shortcut: Option<(super::soundcheck::Armed, matrix::Confirm)>,
    /// The shortcut whose prompt ended because its edits changed.
    pub shortcut_stale: Option<super::soundcheck::Armed>,
    /// A soundcheck Start whose channels would play silence, after its
    /// first press: what that press saw.
    pub start_armed: Option<super::soundcheck::StartPrompt>,
    /// The UI pass that last drew Start: a gap means the operator left the
    /// panel, which ends `start_armed`.
    pub start_shown: u64,
}

/// A view of the Patch screen, chosen at its top.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PatchMode {
    /// The lists of inputs, outputs and streams.
    #[default]
    List,
    /// The cross point grids of inputs and outputs.
    Matrix,
    /// The sends of every strip and the bus outputs ([`super::routing`]).
    Routing,
}

impl PatchMode {
    /// Every view, in the order of the switch.
    const ALL: [Self; 3] = [Self::List, Self::Matrix, Self::Routing];

    /// The switch at the top of the screen: List, Matrix and Routing.
    fn switch(ui: &mut Ui, view: &mut PatchView) {
        ui.horizontal(|ui| {
            ui.add_space(space::S16);
            let selected = Self::ALL
                .iter()
                .position(|mode| *mode == view.mode)
                .unwrap_or(0);
            if let Some(index) = tabs(ui, &["List", "Matrix", "Routing"], selected)
                && let Some(mode) = Self::ALL.get(index)
            {
                view.mode = *mode;
            }
        });
    }
}
/// The width of a stream state cell.
const STATE: f32 = 64.0;
/// The width of the group picker of an output.
const GROUP: f32 = 104.0;
/// The width of the latency cell of an alignment group.
const LATENCY: f32 = 136.0;
/// The width of the format cell of a found stream.
const FORMAT: f32 = 168.0;

/// The backend of the show's clock source, from the capabilities.
pub fn active_backend<'a>(show: &Show, caps: Option<&'a Capabilities>) -> Option<&'a Backend> {
    caps?.backends.iter().find(|backend| match &show.clock {
        ClockSource::Tunnel => backend.kind == BackendKind::Tunnel,
        ClockSource::Aes67 { .. } => backend.kind == BackendKind::Aes67,
        ClockSource::Local(name) => {
            !matches!(backend.kind, BackendKind::Tunnel | BackendKind::Aes67)
                && backend.name == *name
        }
    })
}

/// The name of a backend kind.
pub const fn backend_kind(kind: BackendKind) -> &'static str {
    match kind {
        BackendKind::CoreAudio => "Core Audio",
        BackendKind::Jack => "JACK",
        BackendKind::Tunnel => "Tunnel",
        BackendKind::Aes67 => "AES67",
    }
}

/// The name of a PTP state, and its colour.
pub const fn ptp_state(state: PtpState) -> (&'static str, Token) {
    match state {
        PtpState::Unlocked => ("Unlocked", Token::Warn),
        PtpState::Following => ("Following", Token::Text),
        PtpState::Master => ("Master", Token::Text),
        PtpState::Holdover => ("Holdover", Token::Warn),
    }
}

/// A PTP clock identity as `ptp4l` writes it: `39a794.fffe.07cbd0`.
pub fn clock_identity(identity: ClockIdentity) -> String {
    let id = identity.0;
    format!(
        "{:02x}{:02x}{:02x}.{:02x}{:02x}.{:02x}{:02x}{:02x}",
        id[0], id[1], id[2], id[3], id[4], id[5], id[6], id[7]
    )
}

/// The name of a packet time.
pub const fn packet_time_name(time: PacketTime) -> &'static str {
    match time {
        PacketTime::Ms1 => "1 ms",
        PacketTime::Us125 => "125 µs",
    }
}

/// The way an I/O channel goes, for its label.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Port {
    /// An engine input: `In`, or a player track `Play`.
    In,
    /// An engine output: `Out`, or a recorder track `Rec`.
    Out,
}

/// A range of `count` I/O channels of `port` as operators count them:
/// `In 3` or `In 3–4`. The host's virtual channels from [`VIRTUAL_BASE`]
/// count from 1 as the player's tracks (`Play 1–2`, inputs) or the
/// recorder's (`Rec 1–2`, outputs).
pub fn io_label(port: Port, first: IoChannel, count: u16) -> String {
    let (prefix, first) = match (port, first.0.checked_sub(VIRTUAL_BASE)) {
        (Port::In, Some(track)) => ("Play", track),
        (Port::Out, Some(track)) => ("Rec", track),
        (Port::In, None) => ("In", first.0),
        (Port::Out, None) => ("Out", first.0),
    };
    let first = u32::from(first) + 1;
    match count {
        0 | 1 => format!("{prefix} {first}"),
        count => format!("{prefix} {first}–{}", first + u32::from(count) - 1),
    }
}

/// [`io_label`] with the name of the first channel, where `names` has one:
/// `In 3 · capture_3`. A long name is cut at its start.
pub fn port_label(port: Port, first: IoChannel, count: u16, names: &[String]) -> String {
    let label = io_label(port, first, count);
    match names
        .get(usize::from(first.0))
        .filter(|name| !name.is_empty())
    {
        Some(name) => {
            let chars = name.chars().count();
            let name: String = if chars > PORT_CHARS {
                std::iter::once('…')
                    .chain(name.chars().skip(chars + 1 - PORT_CHARS))
                    .collect()
            } else {
                name.clone()
            };
            format!("{label} · {name}")
        }
        None => label,
    }
}

/// The channel names of the backend of the show's clock source: inputs,
/// then outputs. Empty where it names none.
pub fn port_names<'a>(show: &Show, caps: Option<&'a Capabilities>) -> (&'a [String], &'a [String]) {
    active_backend(show, caps).map_or((&[], &[]), |backend| {
        (&backend.input_names[..], &backend.output_names[..])
    })
}

/// The first channels that an object of `format` can take of `count`:
/// every channel for mono, every pair for stereo, and for a surround bus
/// every channel from which its channels fit, so it can take any free run
/// (a 5.1 bus on Out 3–8 beside a stereo bus on Out 1–2).
pub fn starts(count: u16, format: impl Into<BusFormat>) -> impl Iterator<Item = IoChannel> {
    let size = format_channels(format.into());
    let step = if size > 2 { 1 } else { size };
    (0..count)
        .step_by(usize::from(step))
        .filter(move |first| u32::from(*first) + u32::from(size) <= u32::from(count))
        .map(IoChannel)
}

/// [`starts`] of the clock's `count` channels, then of the host's
/// `tracks` virtual tracks from [`VIRTUAL_BASE`]: what a picker offers.
pub fn pick_starts(
    count: u16,
    tracks: u16,
    format: impl Into<BusFormat>,
) -> impl Iterator<Item = IoChannel> {
    let format = format.into();
    let tracks = starts(tracks, format).map(|track| IoChannel(track.0 + VIRTUAL_BASE));
    starts(count, format).chain(tracks)
}

/// True if the range from `first` of `format` covers `channel`.
pub fn covers(first: IoChannel, format: impl Into<BusFormat>, channel: IoChannel) -> bool {
    (first.0..first.0.saturating_add(format_channels(format.into()))).contains(&channel.0)
}

/// The operator name of a direct output tap.
pub const fn tap_name(tap: DirectTap) -> &'static str {
    match tap {
        DirectTap::PreInsert => "Pre-insert",
        DirectTap::PreFader => "Pre-fader",
        DirectTap::PostFader => "Post-fader",
    }
}

/// The direct output taps that the engine runs, in signal order. Every tap
/// before the capabilities come.
pub fn offered_taps(caps: Option<&Capabilities>) -> Vec<DirectTap> {
    caps.map_or_else(
        || DirectTap::ALL.to_vec(),
        |caps| {
            DirectTap::ALL
                .into_iter()
                .filter(|tap| caps.direct_taps.contains(tap))
                .collect()
        },
    )
}

/// The format of an output source: a channel's width, a bus's format, the
/// stereo cue bus, a mono tie line.
pub fn source_format(show: &Show, source: OutputSource) -> BusFormat {
    match source {
        OutputSource::Bus(id) => show.bus(id).map_or(BusFormat::Stereo, |bus| bus.format),
        OutputSource::Cue(_) => BusFormat::Stereo,
        OutputSource::Tie(_) => BusFormat::Mono,
        OutputSource::Direct { channel, .. } => show
            .channel(channel)
            .map_or(BusFormat::Mono, |ch| ch.width.into()),
    }
}

/// The name of an output source. A direct output names its tap, so a
/// picker shows which signal it patches: `Vox direct, post-fader`. A tie
/// line names its input: `Tie line from In 3`.
pub fn source_name(show: &Show, source: OutputSource) -> String {
    match source {
        OutputSource::Tie(input) => format!("Tie line from {}", io_label(Port::In, input, 1)),
        OutputSource::Bus(id) => show
            .bus(id)
            .map_or_else(|_| "A removed bus".to_owned(), |bus| bus.name.clone()),
        OutputSource::Cue(cue) => cue.name().to_owned(),
        OutputSource::Direct { channel, tap } => {
            let tap = tap_name(tap).to_lowercase();
            show.channel(channel).map_or_else(
                |_| format!("A removed channel, {tap}"),
                |ch| format!("{} direct, {tap}", ch.name),
            )
        }
    }
}

/// Draws the patch.
pub fn show(ui: &mut Ui, cx: &mut Cx<'_>) {
    let Some(show) = cx.mirror.show() else {
        text(ui, "No show yet.", Role::Body, Token::Dim);
        return;
    };
    let aes67 = &show.aes67;
    let streams = matches!(show.clock, ClockSource::Aes67 { .. })
        || !aes67.receives.is_empty()
        || !aes67.sends.is_empty();
    let lines = if cx.mirror.aes67().is_some() {
        3.0
    } else {
        2.0
    };
    let (names, _) = port_names(show, cx.mirror.capabilities());
    let patch = if names.is_empty() { PATCH } else { NAMED_PATCH };
    // The routing grid scrolls on its own, so it is not in the screen's
    // scroll area.
    if cx.view.patch.mode == PatchMode::Routing {
        ui.add_space(space::S8);
        PatchMode::switch(ui, &mut cx.view.patch);
        super::routing::show(ui, cx, show);
        return;
    }
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| {
            ui.add_space(space::S8);
            PatchMode::switch(ui, &mut cx.view.patch);
            if cx.view.patch.mode == PatchMode::Matrix {
                ui.horizontal_top(|ui| {
                    ui.add_space(space::S16);
                    ui.vertical(|ui| {
                        ui.set_width(ui.available_width() - space::S16);
                        backend_line(ui, cx, show);
                        matrix::show(ui, cx, show);
                    });
                });
                ui.add_space(space::S24);
                return;
            }
            // The inputs beside the outputs where both fit; else one column,
            // the outputs under the inputs, so the view scrolls only down.
            let inputs_width = NAME + WIDTH + 80.0 + patch * 2.0 + space::S8 * 4.0;
            let wide = ui.available_width() >= inputs_width + space::S24 * 2.0 + 480.0;
            let outputs_part = |ui: &mut Ui, cx: &mut Cx<'_>| {
                if streams {
                    sends(ui, cx, show);
                }
                outputs(ui, cx, show);
                direct_outputs(ui, cx, show);
                tie_lines(ui, cx, show);
                alignment_groups(ui, cx, show);
            };
            ui.horizontal_top(|ui| {
                ui.add_space(space::S16);
                ui.spacing_mut().item_spacing.x = space::S24 * 2.0;
                ui.vertical(|ui| {
                    if wide {
                        ui.set_width(inputs_width);
                    } else {
                        ui.set_width(ui.available_width() - space::S16);
                    }
                    backend_line(ui, cx, show);
                    if streams {
                        receives(ui, cx, show);
                    }
                    inputs(ui, cx, show, wide);
                    if !wide {
                        outputs_part(ui, cx);
                    }
                });
                if wide {
                    ui.vertical(|ui| {
                        ui.set_width(ui.available_width().max(NAME) - space::S16);
                        ui.add_space(space::S16 + LINE * lines);
                        outputs_part(ui, cx);
                    });
                }
            });
            ui.add_space(space::S24);
        });
}

/// The clock source and its channel counts.
fn backend_line(ui: &mut Ui, cx: &Cx<'_>, show: &Show) {
    ui.add_space(space::S16);
    match active_backend(show, cx.mirror.capabilities()) {
        Some(backend) => {
            let source = match backend.kind {
                BackendKind::Tunnel => "Tunnel endpoints".to_owned(),
                BackendKind::Aes67 => "AES67 streams".to_owned(),
                kind => format!("{} {}", backend_kind(kind), backend.name),
            };
            text(
                ui,
                format!(
                    "{source}: {} inputs, {} outputs",
                    backend.inputs, backend.outputs
                ),
                Role::Body,
                Token::Text,
            );
        }
        None => note(
            ui,
            "The engine has no I/O for the show's clock source. Choose a clock source in Setup, Audio.",
            Token::Warn,
        ),
    }
    if let Some(report) = cx.mirror.aes67() {
        let (state, token) = ptp_state(report.ptp);
        let line = match report.grandmaster {
            Some(grandmaster) => {
                format!("PTP: {state}, grandmaster {}", clock_identity(grandmaster))
            }
            None => format!("PTP: {state}"),
        };
        text(ui, line, Role::Body, token);
    }
    text(
        ui,
        "A stereo object takes a pair of channels.",
        Role::Body,
        Token::Dim,
    );
}

/// A table row: cells left to right with 8 px gaps.
fn table_row(ui: &mut Ui, add_contents: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        add_contents(ui);
    });
    ui.add_space(space::S4);
}

/// The inputs: the virtual soundcheck, then a row per channel. `wide`: a
/// table with a header; else each row wraps its source pickers under its
/// name, each with its side in words.
fn inputs(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, wide: bool) {
    if !show.channels.is_empty() {
        super::soundcheck::section(ui, cx, show);
    }
    section(ui, "Inputs");
    if show.channels.is_empty() {
        text(ui, "No channels yet.", Role::Body, Token::Dim);
        return;
    }
    let (names, _) = port_names(show, cx.mirror.capabilities());
    let patch = if names.is_empty() { PATCH } else { NAMED_PATCH };
    if wide {
        table_row(ui, |ui| {
            for (label, width) in [
                ("Channel", NAME),
                ("Width", WIDTH),
                ("Active", 80.0),
                ("Source A", patch),
                ("Source B", patch),
            ] {
                cell(ui, label, width, Role::Label, Token::Dim);
            }
        });
    }
    for channel in &show.channels {
        input_row(ui, cx, show, channel, (names, patch, wide));
    }
}

fn input_row(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    channel: &Channel,
    (names, patch, wide): (&[String], f32, bool),
) {
    let row = |ui: &mut Ui, add_contents: &mut dyn FnMut(&mut Ui)| {
        if wide {
            table_row(ui, add_contents);
        } else {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(space::S8, space::S4);
                add_contents(ui);
            });
            ui.add_space(space::S8);
        }
    };
    row(ui, &mut |ui| {
        cell(ui, &channel.name, NAME, Role::Title, Token::Text);
        cell(ui, width_name(channel.width), WIDTH, Role::Body, Token::Dim);
        // The active source: a choice of two, `A | B`.
        let picked = usize::from(channel.source == SourceSide::B);
        if let Some(pick) = segmented(ui, ["A", "B"], picked, cx.online, Token::Accent, Some(80.0))
        {
            let side = if pick == 0 {
                SourceSide::A
            } else {
                SourceSide::B
            };
            cx.set(
                ParamRef::Channel(channel.id, ChannelParam::Source),
                ParamValue::Source(side),
            );
        }
        for side in [SourceSide::A, SourceSide::B] {
            let patched = show
                .patch
                .inputs
                .iter()
                .find(|input| input.channel == channel.id && input.side == side);
            let label =
                |input: IoChannel| port_label(Port::In, input, channel_count(channel.width), names);
            let (label, token) = match patched {
                Some(input) if channel.source == side => (label(input.input), Token::Text),
                Some(input) => (label(input.input), Token::Dim),
                None => ("None".to_owned(), Token::Faint),
            };
            if !wide {
                let word = if side == SourceSide::A {
                    "Source A"
                } else {
                    "Source B"
                };
                text(ui, word, Role::Label, Token::Dim);
            }
            let response = picker(ui, &label, token, patch).hint(&label);
            if response.clicked() && cx.online {
                cx.view.overlay = Some((
                    Overlay::InputPicker(channel.id, side),
                    response.rect.left_bottom(),
                ));
            }
        }
    });
}

fn outputs(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    section(ui, "Outputs");
    let sources = show
        .buses
        .iter()
        .map(|bus: &Bus| OutputSource::Bus(bus.id))
        .chain(CueId::ALL.map(OutputSource::Cue));

    for source in sources {
        let detail = match source {
            OutputSource::Bus(id) => show.bus(id).map_or("", |bus| bus.preset.default_name()),
            _ => "Cue bus",
        };
        output_row(ui, cx, show, source, |ui, _| {
            cell(
                ui,
                &source_name(show, source),
                NAME,
                Role::Title,
                Token::Text,
            );
            cell(ui, detail, 72.0, Role::Body, Token::Dim);
            cell(
                ui,
                source_format(show, source).name(),
                WIDTH,
                Role::Body,
                Token::Dim,
            );
        });
        // The outputs of a surround bus, each by its channel's name.
        if let OutputSource::Bus(id) = source
            && let Ok(bus) = show.bus(id)
            && bus.format.is_surround()
        {
            let names = super::surround::channel_names(&bus.name, bus.format);
            for patch in show
                .patch
                .outputs
                .iter()
                .filter(|patch| patch.source == source)
            {
                let labels: Vec<String> = (patch.output.0..)
                    .zip(&names)
                    .map(|(output, name)| {
                        format!("{} {name}", io_label(Port::Out, IoChannel(output), 1))
                    })
                    .collect();
                note(ui, &labels.join(" · "), Token::Dim);
            }
        }
    }
}

/// The direct outputs that feed outputs, one row per channel and tap in
/// channel order, then Add direct output. Hidden when the engine has no
/// direct outputs and the show patches none.
fn direct_outputs(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    let taps = offered_taps(cx.mirror.capabilities());
    let mut sources: Vec<(ChannelId, DirectTap)> = Vec::new();
    for output in &show.patch.outputs {
        if let OutputSource::Direct { channel, tap } = output.source
            && !sources.contains(&(channel, tap))
        {
            sources.push((channel, tap));
        }
    }
    if taps.is_empty() && sources.is_empty() {
        return;
    }
    sources.sort_by_key(|(channel, tap)| {
        (
            show.channels.iter().position(|ch| ch.id == *channel),
            DirectTap::ALL.iter().position(|each| each == tap),
        )
    });
    section(ui, "Direct outputs");
    if taps.is_empty() {
        note(
            ui,
            "This engine has no direct outputs. Unpatch these here.",
            Token::Warn,
        );
    } else if sources.is_empty() {
        note(
            ui,
            "A direct output feeds one channel to outputs at its width, never panned.",
            Token::Dim,
        );
    }
    for (channel, tap) in sources {
        let source = OutputSource::Direct { channel, tap };
        output_row(ui, cx, show, source, |ui, cx| {
            let (name, width) = show
                .channel(channel)
                .map_or(("A removed channel", Width::Mono), |ch| {
                    (ch.name.as_str(), ch.width)
                });
            cell(ui, name, NAME, Role::Title, Token::Text);
            cell(ui, width_name(width), WIDTH, Role::Body, Token::Dim);
            tap_choice(ui, cx, show, source, &taps);
        });
    }
    let tap = cx
        .view
        .direct_tap
        .filter(|tap| taps.contains(tap))
        .or_else(|| taps.first().copied());
    if let Some(tap) = tap {
        ui.add_space(space::S4);
        let add = action(
            ui,
            "Add direct output",
            cx.online && !show.channels.is_empty(),
            false,
        );
        if add.clicked() {
            cx.view.overlay = Some((Overlay::AddDirect(tap), add.rect.left_bottom()));
        }
    }
}

/// The tie lines: one row per input that feeds outputs straight, in input
/// order, then Add tie line.
fn tie_lines(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    section(ui, "Tie lines");
    let sources: Vec<OutputSource> = matrix::output_sources(show)
        .into_iter()
        .filter(|source| matches!(source, OutputSource::Tie(_)))
        .collect();
    if sources.is_empty() {
        note(
            ui,
            "A tie line feeds one input straight to outputs: no channel, no gain, no \
             processing, at the minimum latency, outside the alignment groups.",
            Token::Dim,
        );
    }
    let (names, _) = port_names(show, cx.mirror.capabilities());
    for source in sources {
        let OutputSource::Tie(input) = source else {
            continue;
        };
        output_row(ui, cx, show, source, |ui, _| {
            cell(
                ui,
                &port_label(Port::In, input, 1, names),
                NAME,
                Role::Title,
                Token::Text,
            );
            cell(ui, "Mono", WIDTH, Role::Body, Token::Dim);
        });
    }
    ui.add_space(space::S4);
    let add = action(ui, "Add tie line", cx.online, false);
    if add.clicked() {
        cx.view.overlay = Some((Overlay::AddTie, add.rect.left_bottom()));
    }
}

/// The tap choice of a direct output: the offered taps and its own. A
/// new tap moves every output of the direct output to it.
fn tap_choice(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, source: OutputSource, taps: &[DirectTap]) {
    let OutputSource::Direct {
        channel,
        tap: current,
    } = source
    else {
        return;
    };
    // The offered taps, and the current one also when it is no longer
    // offered.
    let shown: Vec<DirectTap> = (DirectTap::ALL.into_iter())
        .filter(|tap| taps.contains(tap) || *tap == current)
        .collect();
    let labels: Vec<&str> = shown.iter().map(|tap| tap_name(*tap)).collect();
    let at = shown.iter().position(|tap| *tap == current);
    if let Some(index) = crate::theme::widgets::choice(ui, &labels, at, cx.online)
        && taps.contains(&shown[index])
    {
        let tap = shown[index];
        let edits = show
            .patch
            .outputs
            .iter()
            .filter(|output| output.source == source)
            .map(|output| {
                Edit::PatchOutput(OutputPatch {
                    source: OutputSource::Direct { channel, tap },
                    ..*output
                })
            })
            .collect();
        cx.transact(edits);
    }
}

/// One output source: the cells of `head`, then a picker per output it
/// feeds, each with a small meter of its channels when the engine sends
/// the output meters, then Add output.
fn output_row(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    source: OutputSource,
    head: impl FnOnce(&mut Ui, &mut Cx<'_>),
) {
    let width = source_format(show, source);
    let (_, names) = port_names(show, cx.mirror.capabilities());
    let patch = if names.is_empty() { PATCH } else { NAMED_PATCH };
    let metered = meters::cue_and_outputs(cx.mirror);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(space::S8, space::S4);
        head(ui, cx);
        let feeds = show
            .patch
            .outputs
            .iter()
            .filter(|output| output.source == source);
        for output in feeds {
            let label = port_label(Port::Out, output.output, format_channels(width), names);
            let response = picker(ui, &label, Token::Text, patch).hint(format!(
                "{label}: move this output to another, or remove it"
            ));
            if response.clicked() && cx.online {
                cx.view.overlay = Some((
                    Overlay::OutputPicker(source, Some(output.output)),
                    response.rect.left_bottom(),
                ));
            }
            if metered {
                output_meter(ui, cx, output.output, format_channels(width));
            }
            // A tie line is outside the alignment groups.
            if !show.patch.groups.is_empty() && !matches!(source, OutputSource::Tie(_)) {
                let (name, token) = match output.group.and_then(|id| show.patch.group(id).ok()) {
                    Some(group) => (group.name.as_str(), Token::Text),
                    None => ("Default", Token::Dim),
                };
                let response =
                    picker(ui, name, token, GROUP).hint(format!("{label}: its alignment group"));
                if response.clicked() && cx.online {
                    cx.view.overlay = Some((
                        Overlay::OutputGroup(output.output),
                        response.rect.left_bottom(),
                    ));
                }
            }
        }
        let add = action(ui, "Add output", cx.online, false);
        if add.clicked() {
            cx.view.overlay = Some((Overlay::OutputPicker(source, None), add.rect.left_bottom()));
        }
    });
    ui.add_space(space::S4);
}

/// The output alignment groups: the default group, then the show's groups,
/// each with its latency now (from the capabilities), its fixed latency
/// and, for a show group, its name and Remove. Then Add group.
fn alignment_groups(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    section(ui, "Alignment groups");
    note(
        ui,
        "The outputs of a group play aligned with each other, at the group's \
         latency: its longest path, or its fixed latency while the path fits in it.",
        Token::Dim,
    );
    let latencies: Vec<GroupLatency> = cx
        .mirror
        .capabilities()
        .map_or_else(Vec::new, |caps| caps.groups.clone());
    let rows = std::iter::once((None, "Default", show.patch.default_fixed_us)).chain(
        (show.patch.groups.iter())
            .map(|group| (Some(group.id), group.name.as_str(), group.fixed_us)),
    );
    for (group, name, fixed) in rows {
        let now = latencies.iter().find(|latency| latency.group == group);
        table_row(ui, |ui| {
            match group {
                None => cell(ui, name, NAME, Role::Title, Token::Text),
                Some(id) => group_name(ui, cx, id, name),
            }
            latency_cell(ui, now, show.rate);
            fixed_latency(ui, cx, show, group, fixed, now);
            if let Some(id) = group
                && two_step(
                    ui,
                    &mut cx.view.armed,
                    Armed::RemoveAlignmentGroup(id),
                    "Remove",
                    "Confirm remove",
                    cx.online,
                )
            {
                cx.transact(vec![Edit::RemoveAlignmentGroup(id)]);
            }
        });
        ui.add_space(space::S4);
    }
    let full = show.patch.groups.len() >= MAX_ALIGNMENT_GROUPS;
    if action(ui, "Add group", cx.online && !full, false).clicked() {
        cx.transact(vec![Edit::AddAlignmentGroup(AlignmentGroup {
            id: AlignmentGroupId::generate(),
            name: format!("Group {}", show.patch.groups.len() + 1),
            fixed_us: None,
        })]);
    }
}

/// The name field of an alignment group. Enter or a click elsewhere
/// renames the group.
fn group_name(ui: &mut Ui, cx: &mut Cx<'_>, id: AlignmentGroupId, name: &str) {
    let mut value = match &cx.view.patch.group_name {
        Some((draft, value)) if *draft == id => value.clone(),
        _ => name.to_owned(),
    };
    let response = text_field(ui, &mut value, "Name", NAME - space::S16);
    if response.changed() {
        cx.view.patch.group_name = Some((id, value));
    }
    if response.lost_focus()
        && let Some((draft, value)) = cx.view.patch.group_name.take_if(|(draft, _)| *draft == id)
        && !value.trim().is_empty()
        && value != name
    {
        cx.transact(vec![Edit::RenameAlignmentGroup {
            group: draft,
            name: value,
        }]);
    }
}

/// A latency in frames as ms at `rate`, with the frames: `2.83 ms · 136`.
fn latency_text(frames: u32, rate: SampleRate) -> String {
    format!(
        "{:.2} ms · {frames}",
        f64::from(frames) * 1000.0 / f64::from(rate.hz())
    )
}

/// The latency of a group now: in the warn colour with "over" while its
/// longest path is over its fixed latency. A dash before the engine says.
fn latency_cell(ui: &mut Ui, now: Option<&GroupLatency>, rate: SampleRate) {
    let (label, token) = match now {
        Some(now) if now.over => (
            format!("{}, over", latency_text(now.latency, rate)),
            Token::Warn,
        ),
        Some(now) => (latency_text(now.latency, rate), Token::Text),
        None => ("–".to_owned(), Token::Faint),
    };
    let response = ui
        .scope(|ui| cell(ui, &label, LATENCY, Role::Body, token))
        .response;
    if let Some(GroupLatency {
        over: true,
        fixed: Some(fixed),
        latency,
        ..
    }) = now
    {
        response.hint(format!(
            "The longest path, {}, is over the fixed latency, {}",
            latency_text(*latency, rate),
            latency_text(*fixed, rate)
        ));
    }
}

/// The fixed latency of a group. Automatic: Fix holds the group at its
/// latency now. Fixed: the value in ms with Apply, and Auto.
fn fixed_latency(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    group: Option<AlignmentGroupId>,
    fixed: Option<u32>,
    now: Option<&GroupLatency>,
) {
    let set = |fixed_us| Edit::SetGroupLatency { group, fixed_us };
    let Some(us) = fixed else {
        // The fixed latency leaves out the AES67 receive delay.
        let receive = match show.clock {
            ClockSource::Aes67 { .. } => show.aes67.delay.frames(show.rate),
            _ => 0,
        };
        let hold = now.map(|now| {
            let frames = u64::from(now.latency.saturating_sub(receive));
            let us = frames * 1_000_000 / u64::from(show.rate.hz());
            u32::try_from(us)
                .unwrap_or(u32::MAX)
                .min(MAX_FIXED_LATENCY_US)
        });
        if action(ui, "Fix", cx.online && hold.is_some(), false)
            .hint("Hold the group at its latency now, so a longer path inside it moves none of its outputs")
            .clicked()
        {
            cx.transact(vec![set(hold)]);
        }
        return;
    };
    #[allow(clippy::cast_precision_loss, reason = "at most 100 000 µs")]
    let current = us as f32 / 1000.0;
    let mut ms = match cx.view.patch.group_latency {
        Some((draft, ms)) if draft == group => ms,
        _ => current,
    };
    #[allow(clippy::cast_precision_loss, reason = "at most 100 000 µs")]
    let most = MAX_FIXED_LATENCY_US as f32 / 1000.0;
    number(ui, "Latency", &mut ms, 0.0..=most, 0.1, 64.0);
    text(ui, "ms", Role::Body, Token::Dim);
    if ms.to_bits() == current.to_bits() {
        if cx
            .view
            .patch
            .group_latency
            .is_some_and(|(draft, _)| draft == group)
        {
            cx.view.patch.group_latency = None;
        }
    } else {
        cx.view.patch.group_latency = Some((group, ms));
        if action(ui, "Apply", cx.online, false).clicked() {
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "the field keeps 0 to 100 ms"
            )]
            let us = (ms * 1000.0).round() as u32;
            cx.transact(vec![set(Some(us))]);
            cx.view.patch.group_latency = None;
        }
    }
    if action(ui, "Auto", cx.online, false)
        .hint("Play the group at its longest path")
        .clicked()
    {
        cx.transact(vec![set(None)]);
        cx.view.patch.group_latency = None;
    }
}

/// A small vertical meter of the `count` output channels from `first`, as
/// they leave the engine.
fn output_meter(ui: &mut Ui, cx: &Cx<'_>, first: IoChannel, count: u16) {
    let mut peaks = [Peak::default(); 2];
    let count = usize::from(count).min(peaks.len());
    for (offset, peak) in peaks.iter_mut().take(count).enumerate() {
        if let Some(levels) = cx.mirror.outputs().get(usize::from(first.0) + offset) {
            *peak = levels.peaks.first().copied().unwrap_or_default();
        }
    }
    let width = if count > 1 { 14.0 } else { 6.0 };
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, ROW), Sense::hover());
    vertical_meter(ui, rect, &peaks[..count], cx.now, cx.online);
}

/// The state cell of a show stream: Off while the host does not report
/// AES67, Waiting until it reports the stream. Returns the reason of a
/// failed stream.
fn state_cell<'a>(ui: &mut Ui, report: Option<&'a Aes67Report>, id: StreamId) -> Option<&'a str> {
    let (label, token, reason) = match report.map(|report| {
        report
            .streams
            .iter()
            .find(|stream| stream.stream == id)
            .map(|stream| &stream.state)
    }) {
        None => ("Off", Token::Faint, None),
        Some(None | Some(StreamState::Waiting)) => ("Waiting", Token::Dim, None),
        Some(Some(StreamState::Running)) => ("Running", Token::Text, None),
        Some(Some(StreamState::Failed(reason))) => ("Failed", Token::Warn, Some(reason.as_str())),
    };
    cell(ui, label, STATE, Role::Body, token);
    reason
}

/// The note under a failed stream: the host's reason.
fn failed_note(ui: &mut Ui, reason: Option<&str>) {
    if let Some(reason) = reason {
        note(
            ui,
            &format!("The engine does not run it: {reason}."),
            Token::Warn,
        );
    }
}

/// The receives of the show: each with its state, then its packet
/// counters or why it failed. Then the receive delay and the streams that
/// SAP announces.
fn receives(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    section(ui, "AES67 receives");
    let mirror = cx.mirror;
    let report = mirror.aes67();
    if !matches!(show.clock, ClockSource::Aes67 { .. }) {
        note(
            ui,
            "The AES67 streams run only with the AES67 clock. Choose it in Setup, Audio.",
            Token::Warn,
        );
    }
    if show.aes67.receives.is_empty() {
        text(
            ui,
            "No receives. Subscribe to a found stream.",
            Role::Body,
            Token::Dim,
        );
    }
    let counters = mirror
        .telemetry()
        .and_then(|telemetry| telemetry.aes67.as_ref())
        .map_or(&[][..], |aes67| &aes67.receives);
    for receive in &show.aes67.receives {
        let channels = report
            .and_then(|report| {
                report
                    .found
                    .iter()
                    .find(|found| found.session == receive.session)
            })
            .map_or(1, |found| found.channels);
        let mut reason = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(space::S8, space::S4);
            cell(ui, &receive.session, NAME, Role::Title, Token::Text);
            let inputs = picker(
                ui,
                &io_label(Port::In, receive.input, channels),
                Token::Text,
                PATCH,
            )
            .hint("Move this stream to other inputs");
            if inputs.clicked() && cx.online {
                let overlay = Overlay::ReceiveInput {
                    id: receive.id,
                    session: receive.session.clone(),
                };
                cx.view.overlay = Some((overlay, inputs.rect.left_bottom()));
            }
            reason = state_cell(ui, report, receive.id);
            let remove = Armed::RemoveStream(receive.id);
            if two_step(
                ui,
                &mut cx.view.armed,
                remove,
                "Remove",
                "Confirm remove",
                cx.online,
            ) {
                cx.transact(vec![Edit::RemoveStream(receive.id)]);
            }
        });
        if let Some(count) = counters.iter().find(|count| count.stream == receive.id) {
            let token = if count.lost > 0 || count.late > 0 {
                Token::Warn
            } else {
                Token::Dim
            };
            let counts = format!(
                "{} received, {} lost, {} late",
                count.received, count.lost, count.late
            );
            text(ui, counts, Role::Body, token);
        }
        failed_note(ui, reason);
        ui.add_space(space::S4);
    }
    receive_delay(ui, cx, show);
    found_streams(ui, cx, show, report);
}

/// The receive delay of every receive, in microseconds, with Apply.
fn receive_delay(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    ui.add_space(space::S4);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        cell(ui, "Receive delay", NAME, Role::Body, Token::Dim);
        let current = show.aes67.delay.us();
        let mut us = cx.view.receive_delay.unwrap_or(current);
        number(
            ui,
            "Receive delay",
            &mut us,
            1..=ReceiveDelay::MAX_US,
            100.0,
            72.0,
        );
        text(ui, "µs", Role::Body, Token::Dim);
        cx.view.receive_delay = (us != current).then_some(us);
        if let Some(delay) = cx.view.receive_delay.and_then(ReceiveDelay::from_us)
            && action(ui, "Apply", cx.online, false).clicked()
        {
            cx.transact(vec![Edit::SetReceiveDelay(delay)]);
            cx.view.receive_delay = None;
        }
    });
    ui.add_space(space::S4);
    note(
        ui,
        "Every receive plays its audio this long after the sender's media time. \
         A longer delay stops more late packets.",
        Token::Dim,
    );
}

/// The format of a found stream: `8 ch, L24, 48 kHz, 1 ms`.
fn stream_format(found: &FoundStream) -> String {
    let encoding = match found.encoding {
        StreamEncoding::L16 => "L16",
        StreamEncoding::L24 => "L24",
        StreamEncoding::Other => "other",
    };
    let us = u64::from(found.packet_frames) * 1_000_000 / u64::from(found.rate_hz.max(1));
    let packet = if us % 1_000 == 0 {
        format!("{} ms", us / 1_000)
    } else {
        format!("{us} µs")
    };
    format!(
        "{} ch, {encoding}, {} kHz, {packet}",
        found.channels,
        f64::from(found.rate_hz) / 1_000.0
    )
}

/// Why the engine does not receive `found` in `show`, if it does not.
fn unfit(found: &FoundStream, show: &Show) -> Option<&'static str> {
    if found.rate_hz != show.rate.hz() {
        Some("Not the show rate")
    } else if found.encoding == StreamEncoding::Other {
        Some("Not L16 or L24")
    } else {
        match (&found.refclk, &show.clock) {
            (RefClock::Other, _) => Some("Not on PTP"),
            (
                RefClock::Ptp { domain, .. },
                ClockSource::Aes67 {
                    domain: show_domain,
                },
            ) if domain != show_domain => Some("Not on the show's PTP domain"),
            _ => None,
        }
    }
}

/// The streams that SAP announces. Subscribe opens the input picker of a
/// new receive. A stream that the engine does not receive says why.
fn found_streams(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, report: Option<&Aes67Report>) {
    section(ui, "Found streams");
    let Some(report) = report else {
        text(
            ui,
            "The engine looks for streams while the clock is AES67.",
            Role::Body,
            Token::Dim,
        );
        return;
    };
    if report.found.is_empty() {
        text(ui, "No streams found yet.", Role::Body, Token::Dim);
        return;
    }
    egui::ScrollArea::vertical()
        .id_salt("found-streams")
        .max_height(ROW * 9.0)
        .show(ui, |ui| {
            for found in &report.found {
                table_row(ui, |ui| {
                    cell(ui, &found.session, NAME, Role::Title, Token::Text);
                    cell(ui, &stream_format(found), FORMAT, Role::Body, Token::Dim);
                    let subscribed = show
                        .aes67
                        .receives
                        .iter()
                        .any(|receive| receive.session == found.session);
                    if subscribed {
                        text(ui, "Subscribed", Role::Body, Token::Dim);
                    } else if let Some(reason) = unfit(found, show) {
                        text(ui, reason, Role::Body, Token::Warn);
                    } else {
                        let subscribe = action(ui, "Subscribe", cx.online, false).hint(format!(
                            "From {} on {}:{}",
                            found.source, found.group, found.port
                        ));
                        if subscribe.clicked() {
                            let overlay = Overlay::ReceiveInput {
                                id: StreamId::generate(),
                                session: found.session.clone(),
                            };
                            cx.view.overlay = Some((overlay, subscribe.rect.left_bottom()));
                        }
                    }
                });
            }
        });
}

/// The sends of the show with their state, Edit and Remove, then Add send.
fn sends(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    section(ui, "AES67 sends");
    let report = cx.mirror.aes67();
    if show.aes67.sends.is_empty() {
        note(
            ui,
            "A send streams AES67 outputs to the network. SAP announces it.",
            Token::Dim,
        );
    }
    for send in &show.aes67.sends {
        let mut reason = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(space::S8, space::S4);
            cell(ui, &send.session, NAME, Role::Title, Token::Text);
            let outputs = io_label(Port::Out, send.output, u16::from(send.channels.get()));
            cell(ui, &outputs, PATCH, Role::Body, Token::Text);
            cell(
                ui,
                packet_time_name(send.packet_time),
                WIDTH,
                Role::Body,
                Token::Dim,
            );
            let group = send.group.map_or_else(
                || "Group by engine".to_owned(),
                |group| group.get().to_string(),
            );
            cell(ui, &group, 112.0, Role::Body, Token::Dim);
            reason = state_cell(ui, report, send.id);
            let edit = action(ui, "Edit", cx.online, false);
            if edit.clicked() {
                let overlay = Overlay::SendForm(SendForm::of(send));
                cx.view.overlay = Some((overlay, edit.rect.left_bottom()));
            }
            let remove = Armed::RemoveStream(send.id);
            if two_step(
                ui,
                &mut cx.view.armed,
                remove,
                "Remove",
                "Confirm remove",
                cx.online,
            ) {
                cx.transact(vec![Edit::RemoveStream(send.id)]);
            }
        });
        failed_note(ui, reason);
        ui.add_space(space::S4);
    }
    ui.add_space(space::S4);
    let add = action(ui, "Add send", cx.online, false);
    if add.clicked() {
        let overlay = Overlay::SendForm(SendForm::new(show));
        cx.view.overlay = Some((overlay, add.rect.left_bottom()));
    }
}
