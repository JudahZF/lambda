//! The patch: backend inputs to channel sources A and B, and buses and the
//! cue bus to backend outputs.
//!
//! The I/O channels are those of the show's clock source: a local device,
//! or the engine's Tunnel endpoints. A stereo object takes a pair. Every
//! change is a transaction; the A/B switch is a parameter set.

use egui::{Ui, Vec2};
use lambda_model::{
    Bus, Channel, ChannelParam, ClockSource, IoChannel, OutputSource, ParamRef, ParamValue, Show,
    SourceSide, Width, channel_count,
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

/// The name of an output source.
pub fn source_name(show: &Show, source: OutputSource) -> String {
    match source {
        OutputSource::Bus(id) => show
            .bus(id)
            .map_or_else(|_| "A removed bus".to_owned(), |bus| bus.name.clone()),
        OutputSource::Cue => "Cue".to_owned(),
        OutputSource::Direct { channel, .. } => show
            .channel(channel)
            .map_or_else(|_| "A removed channel".to_owned(), |ch| ch.name.clone()),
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
        output_row(ui, cx, show, source);
    }
}

fn output_row(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, source: OutputSource) {
    let width = source_width(show, source);
    let detail = match source {
        OutputSource::Bus(id) => show.bus(id).map_or("", |bus| bus.preset.default_name()),
        OutputSource::Cue => "Cue bus",
        OutputSource::Direct { .. } => "Direct",
    };
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(space::S8, space::S4);
        cell(
            ui,
            &source_name(show, source),
            NAME,
            Role::Title,
            Token::Text,
        );
        cell(ui, detail, 72.0, Role::Body, Token::Dim);
        cell(ui, width_name(width), WIDTH, Role::Body, Token::Dim);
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
