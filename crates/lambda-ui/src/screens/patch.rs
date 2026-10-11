//! The patch: backend inputs to channel sources A and B, and buses, the
//! cue bus and channel direct outputs to backend outputs.
//!
//! The I/O channels are those of the show's clock source: a local device,
//! or the engine's Tunnel endpoints. A stereo object takes a pair. Every
//! change is a transaction; the A/B switch is a parameter set.
//!
//! A show can have 128 channels, so direct outputs list only the channels
//! and taps that feed outputs; Add direct output picks a tap and a channel.

use egui::{Ui, Vec2};
use lambda_model::{
    Bus, Channel, ChannelId, ChannelParam, ClockSource, DirectTap, Edit, IoChannel, OutputPatch,
    OutputSource, ParamRef, ParamValue, Show, SourceSide, Width, channel_count,
};
use lambda_protocol::{Backend, BackendKind, Capabilities};

use crate::app::{Cx, Overlay};
use crate::screens::strip::width_name;
use crate::theme::widgets::{action, cell, note, picker, section, text, toggle};
use crate::theme::{LINE, Role, Token, space};

/// The width of the name column.
const NAME: f32 = 160.0;
/// The width of the width column.
const WIDTH: f32 = 56.0;
/// The width of a patch cell.
const PATCH: f32 = 88.0;

/// The backend of the show's clock source, from the capabilities.
pub fn active_backend<'a>(show: &Show, caps: Option<&'a Capabilities>) -> Option<&'a Backend> {
    caps?.backends.iter().find(|backend| match &show.clock {
        ClockSource::Tunnel => backend.kind == BackendKind::Tunnel,
        ClockSource::Local(name) => backend.kind != BackendKind::Tunnel && backend.name == *name,
    })
}

/// The name of a backend kind.
pub const fn backend_kind(kind: BackendKind) -> &'static str {
    match kind {
        BackendKind::CoreAudio => "Core Audio",
        BackendKind::Jack => "JACK",
        BackendKind::Tunnel => "Tunnel",
    }
}

/// An I/O channel range as operators count it: `In 3` or `In 3–4`.
pub fn io_label(prefix: &str, first: IoChannel, width: Width) -> String {
    let first = u32::from(first.0) + 1;
    match width {
        Width::Mono => format!("{prefix} {first}"),
        Width::Stereo => format!("{prefix} {first}–{}", first + 1),
    }
}

/// The first channels that an object of `width` can take of `count`:
/// every channel for mono, every pair for stereo.
pub fn starts(count: u16, width: Width) -> impl Iterator<Item = IoChannel> {
    let step = usize::from(channel_count(width));
    (0..count)
        .step_by(step)
        .filter(move |first| {
            u32::from(*first) + u32::from(channel_count(width)) <= u32::from(count)
        })
        .map(IoChannel)
}

/// True if the range from `first` of `width` covers `channel`.
pub fn covers(first: IoChannel, width: Width, channel: IoChannel) -> bool {
    (first.0..first.0.saturating_add(channel_count(width))).contains(&channel.0)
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

/// The width of an output source.
pub fn source_width(show: &Show, source: OutputSource) -> Width {
    match source {
        OutputSource::Bus(id) => show.bus(id).map_or(Width::Stereo, |bus| bus.width),
        OutputSource::Cue => Width::Stereo,
        OutputSource::Direct { channel, .. } => {
            show.channel(channel).map_or(Width::Mono, |ch| ch.width)
        }
    }
}

/// The name of an output source. A direct output names its tap, so a
/// picker shows which signal it patches: `Vox direct, post-fader`.
pub fn source_name(show: &Show, source: OutputSource) -> String {
    match source {
        OutputSource::Bus(id) => show
            .bus(id)
            .map_or_else(|_| "A removed bus".to_owned(), |bus| bus.name.clone()),
        OutputSource::Cue => "Cue".to_owned(),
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
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.add_space(space::S16);
                ui.spacing_mut().item_spacing.x = space::S24 * 2.0;
                ui.vertical(|ui| {
                    ui.set_width(NAME + WIDTH + 80.0 + PATCH * 2.0 + space::S8 * 4.0);
                    backend_line(ui, cx, show);
                    inputs(ui, cx, show);
                });
                ui.vertical(|ui| {
                    ui.set_width(ui.available_width().max(NAME) - space::S16);
                    ui.add_space(space::S16 + LINE * 2.0);
                    outputs(ui, cx, show);
                    direct_outputs(ui, cx, show);
                });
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
            "The engine has no I/O for the show's clock source. Choose a clock source on Setup.",
            Token::Warn,
        ),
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

fn inputs(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    section(ui, "Inputs");
    if show.channels.is_empty() {
        text(ui, "No channels yet.", Role::Body, Token::Dim);
        return;
    }
    table_row(ui, |ui| {
        for (label, width) in [
            ("Channel", NAME),
            ("Width", WIDTH),
            ("Active", 80.0),
            ("Source A", PATCH),
            ("Source B", PATCH),
        ] {
            cell(ui, label, width, Role::Label, Token::Dim);
        }
    });
    for channel in &show.channels {
        input_row(ui, cx, show, channel);
    }
}

fn input_row(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, channel: &Channel) {
    table_row(ui, |ui| {
        cell(ui, &channel.name, NAME, Role::Title, Token::Text);
        cell(ui, width_name(channel.width), WIDTH, Role::Body, Token::Dim);
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.x = space::S4;
            ui.set_width(80.0);
            for (label, side) in [("A", SourceSide::A), ("B", SourceSide::B)] {
                let on = channel.source == side;
                if toggle(ui, label, cx.online, on, Token::Text, Some(32.0)).clicked() && !on {
                    cx.set(
                        ParamRef::Channel(channel.id, ChannelParam::Source),
                        ParamValue::Source(side),
                    );
                }
            }
        });
        for side in [SourceSide::A, SourceSide::B] {
            let patched = show
                .patch
                .inputs
                .iter()
                .find(|input| input.channel == channel.id && input.side == side);
            let (label, token) = match patched {
                Some(input) if channel.source == side => {
                    (io_label("In", input.input, channel.width), Token::Text)
                }
                Some(input) => (io_label("In", input.input, channel.width), Token::Dim),
                None => ("None".to_owned(), Token::Faint),
            };
            let response = picker(ui, &label, token, PATCH);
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
        .chain([OutputSource::Cue]);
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
                width_name(source_width(show, source)),
                WIDTH,
                Role::Body,
                Token::Dim,
            );
        });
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

/// The tap toggles of a direct output: the offered taps and its own. A
/// new tap moves every output of the direct output to it.
fn tap_choice(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, source: OutputSource, taps: &[DirectTap]) {
    let OutputSource::Direct {
        channel,
        tap: current,
    } = source
    else {
        return;
    };
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.x = space::S4;
        for tap in DirectTap::ALL {
            let offered = taps.contains(&tap);
            if !offered && tap != current {
                continue;
            }
            let on = tap == current;
            if toggle(
                ui,
                tap_name(tap),
                cx.online && offered,
                on,
                Token::Text,
                None,
            )
            .clicked()
                && !on
            {
                let edits = show
                    .patch
                    .outputs
                    .iter()
                    .filter(|output| output.source == source)
                    .map(|output| {
                        Edit::PatchOutput(OutputPatch {
                            source: OutputSource::Direct { channel, tap },
                            output: output.output,
                        })
                    })
                    .collect();
                cx.transact(edits);
            }
        }
    });
}

/// One output source: the cells of `head`, then a picker per output it
/// feeds, then Add output.
fn output_row(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    source: OutputSource,
    head: impl FnOnce(&mut Ui, &mut Cx<'_>),
) {
    let width = source_width(show, source);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(space::S8, space::S4);
        head(ui, cx);
        let feeds = show
            .patch
            .outputs
            .iter()
            .filter(|output| output.source == source);
        for output in feeds {
            let label = io_label("Out", output.output, width);
            let response = picker(ui, &label, Token::Text, PATCH)
                .on_hover_text("Move this output to another, or remove it");
            if response.clicked() && cx.online {
                cx.view.overlay = Some((
                    Overlay::OutputPicker(source, Some(output.output)),
                    response.rect.left_bottom(),
                ));
            }
        }
        let add = action(ui, "Add output", cx.online, false);
        if add.clicked() {
            cx.view.overlay = Some((Overlay::OutputPicker(source, None), add.rect.left_bottom()));
        }
    });
    ui.add_space(space::S4);
}
