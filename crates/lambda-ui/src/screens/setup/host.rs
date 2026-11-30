//! The host settings on the Setup screen: the engine name, workers and
//! budget; the extra Core Audio devices, the rate, block size and channels
//! of the audio I/O; the MIDI
//! inputs and outputs; the network audio interfaces; a new plug-in scan
//! and the plug-in rack limits; and a new session. The preamp owner
//! switches and the preamp drivers use [`send`] and [`outcome`] too.
//!
//! Each change is a `HostRequest::Change`. The host saves it and says when
//! it takes effect. A change that starts a new session
//! ([`HostEffect::NewSession`]) needs a second click, as a new rate does:
//! audio stops for a moment. The latest settings and the outcome of the
//! last change are in the mirror; the screen reads the settings once per
//! engine and again on Refresh.

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::num::NonZeroU16;

use egui::Ui;
use lambda_model::{ClockSource, Edit, SampleRate, Show};
use lambda_protocol::{
    BackendKind, Capabilities, CostKind, ExtraDevice, Failure, HostChange, HostEffect, HostRequest,
    HostSettings, PluginLimits, RackPlatform, Request, RequestId,
};

use super::{LABEL, status};
use crate::app::{Armed as AppArmed, Command, Cx};
use crate::mirror::{HostOutcome, Notice};
use crate::screens::notice::NoticeText;
use crate::screens::patch::{active_backend, port_label};
use crate::theme::widgets::Hint as _;
use crate::theme::widgets::{
    action, cell, guard_note, note, number, state, text, text_field, toggle, two_step,
};
use crate::theme::{ROW, Role, Token, space};

/// The width of a value field.
const FIELD: f32 = 64.0;
/// The priority1 of a new AES67 master: the host's default, below real
/// grandmasters.
const DEFAULT_PRIORITY1: u8 = 250;

/// The drafts of the host settings, while they differ from the host's,
/// and what waits for a second click.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostView {
    /// True once the screen asked this engine for its settings.
    pub asked: bool,
    /// The engine name draft.
    pub name: Option<String>,
    /// The worker count draft.
    pub workers: Option<u16>,
    /// The budget draft, in percent.
    pub budget: Option<u8>,
    /// The block size draft, in frames.
    pub block: Option<u16>,
    /// The draft of the extra devices, by UID, in the order of use.
    pub devices: Option<Vec<String>>,
    /// The rack time drafts, in µs, by platform and block size.
    pub floors: BTreeMap<(RackPlatform, u16), u32>,
    /// The plug-in worker cap draft.
    pub plugin_workers: Option<u16>,
    /// The drafts of Tunnel paths A and B.
    pub tunnel: [Option<String>; 2],
    /// The draft of the Tunnel switch: `Some(false)` turns Tunnel off,
    /// `Some(true)` on; `None`: as the host has it.
    pub tunnel_on: Option<bool>,
    /// The Tunnel paths at the last Off, so that On brings them back. The
    /// host does not keep them while Tunnel is off.
    pub tunnel_kept: [String; 2],
    /// The AES67 interface draft.
    pub aes67: Option<String>,
    /// The AES67 master draft: `Some(None)` turns master off.
    #[allow(
        clippy::option_option,
        reason = "absent: no draft; Some(None): master off, as the wire has it"
    )]
    pub master: Option<Option<u8>>,
    /// The drafts of the driver settings, by driver name and key, while
    /// a field is edited.
    pub driver_values: BTreeMap<(String, String), String>,
    /// The group and request ID of the last tracked host action: its
    /// outcome shows there once that request replies.
    pub sent: Option<(Group, RequestId)>,
    /// The engine run that "Measure again" ends: until a new run starts
    /// (or the host refuses), the Costs row says that the engine measures.
    pub measuring: Option<lambda_protocol::RunId>,
}

/// A group of settings on the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    /// Name, workers and budget.
    Engine,
    /// The block size.
    Audio,
    /// The extra devices.
    Devices,
    /// The MIDI inputs.
    Midi,
    /// The MIDI outputs.
    MidiOutputs,
    /// The Mackie Control surface.
    Surface,
    /// Tunnel and AES67 interfaces.
    Network,
    /// The plug-in rack limits.
    Plugins,
    /// The preamp owner switches.
    Preamps,
    /// The preamp driver switches, settings and starts.
    Drivers,
    /// Windows VM restart and reset.
    Vm,
    /// The paired clients and pairing codes.
    Remote,
    /// "Measure again" of the costs.
    Costs,
}

/// A change that waits for its second click.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Armed {
    /// The show rate.
    Rate(SampleRate),
    /// The changes of a group.
    Apply(Group),
    /// The default rack times again.
    ResetFloors,
    /// Clear the stored costs of the plug-in class with this ID. A row
    /// that moves keeps its arm.
    ClearCost(String),
    /// Clear every stored plug-in cost.
    ClearCosts,
    /// A new session.
    Restart,
    /// Measure the costs again, in a new session.
    MeasureCosts,
    /// Turn on the preamp driver of this name, in this state. A row that
    /// moves keeps its arm; one whose state changes loses it.
    DriverOn(String, lambda_protocol::DriverState),
}

/// True if `text` is `IPv4[/PREFIX]` with a prefix of 0 to 32, as the
/// host reads an interface.
pub fn interface_ok(text: &str) -> bool {
    let (address, prefix) = text.split_once('/').unwrap_or((text, "24"));
    address.parse::<Ipv4Addr>().is_ok() && prefix.parse::<u8>().is_ok_and(|prefix| prefix <= 32)
}

/// Asks for the settings once per engine, and ends a cost measurement
/// that a new session or a refusal ended, in every section of Setup.
pub(super) fn ask(cx: &mut Cx<'_>) {
    let refused = measure_refused(cx).is_some();
    let run = cx.mirror.run();
    let view = &mut cx.view.setup.host;
    if view.measuring.is_some() && (view.measuring != run || refused) {
        view.measuring = None;
    }
    if cx.online && !view.asked && cx.mirror.host_settings().is_none() {
        view.asked = true;
        cx.commands
            .push(Command::Request(Request::Host(HostRequest::Read)));
    }
}

/// Why the engine did not measure the costs, while the last tracked host
/// request is the measurement.
fn measure_refused(cx: &Cx<'_>) -> Option<String> {
    let answer = (cx.view.setup.host.sent)
        .filter(|(group, _)| *group == Group::Costs)
        .and_then(|(_, id)| cx.mirror.host_outcome_for(id));
    match answer {
        Some(HostOutcome::Refused(reason)) => Some(reason.clone()),
        Some(HostOutcome::Failed(failure)) => {
            Some(NoticeText::of(&Notice::Failed(*failure), None).line)
        }
        _ => None,
    }
}

/// Sends a tracked host `request` of `group`. Its reply shows under `group`.
pub(super) fn send_request(cx: &mut Cx<'_>, group: Group, request: HostRequest) {
    cx.commands.push(Command::Host(group, request));
}

/// Sends `changes` of `group`.
pub(super) fn send(cx: &mut Cx<'_>, group: Group, changes: Vec<HostChange>) {
    send_request(cx, group, HostRequest::Change(changes));
}

/// Revert and Apply for the `changes` of `group`, at the right of the
/// card's foot. Revert drops the drafts while there are any (`drafted`). A
/// change that starts a new session needs a second click. Returns true when
/// the changes went or the drafts go: the caller drops its drafts.
fn apply(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    (group, drafted): (Group, bool),
    changes: &[HostChange],
) -> bool {
    let online = cx.online && !changes.is_empty();
    let session = changes
        .iter()
        .any(|change| change.effect(&show.clock) == HostEffect::NewSession);
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        let applied = if session {
            two_step(
                ui,
                &mut cx.view.armed,
                AppArmed::Host(Armed::Apply(group)),
                "Apply",
                "Confirm apply",
                online,
            )
        } else {
            action(ui, "Apply", online, false).clicked()
        };
        if applied {
            send(cx, group, changes.to_vec());
        }
        let reverted = action(ui, "Revert", drafted, false).clicked();
        if reverted {
            cx.view.armed = None;
        }
        applied || reverted
    })
    .inner
}

/// The warning under an armed change.
fn armed_note(ui: &mut Ui, cx: &Cx<'_>, armed: Armed, what: &str) {
    if cx.view.armed == Some(AppArmed::Host(armed)) {
        note(
            ui,
            &format!("{what} starts a new session: audio stops for a moment. Esc cancels."),
            Token::Warn,
        );
    }
}

/// What became of the last tracked host request of `group`.
pub(super) fn outcome(ui: &mut Ui, cx: &Cx<'_>, group: Group) {
    let Some((sent_group, id)) = cx.view.setup.host.sent else {
        return;
    };
    if sent_group != group {
        return;
    }
    match cx.mirror.host_outcome_for(id) {
        Some(HostOutcome::Refused(reason)) => {
            note(ui, &format!("Not saved: {reason}."), Token::Warn);
        }
        Some(HostOutcome::Failed(failure)) => {
            let line = match failure {
                Failure::Storage => "The host could not save its settings.".to_owned(),
                other => NoticeText::of(&Notice::Failed(*other), None).line,
            };
            note(ui, &format!("Failed: {line}"), Token::Warn);
        }
        Some(HostOutcome::Done) => {
            note(ui, "Done.", Token::Dim);
        }
        Some(HostOutcome::Applied(effects)) => {
            let words = if effects.contains(&HostEffect::NewSession) {
                "Saved. A new session started with it."
            } else if effects.contains(&HostEffect::NextStart) {
                "Saved. The name shows on the network from the next start of the engine."
            } else {
                "Saved."
            };
            note(ui, words, Token::Dim);
        }
        None => {}
    }
}

/// A label, then the contents, on one line.
fn row(ui: &mut Ui, label: &str, contents: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        cell(ui, label, LABEL, Role::Body, Token::Dim);
        contents(ui);
    });
    ui.add_space(space::S4);
}

/// The engine name, workers and budget, with Apply. Without the host's
/// settings, the worker count of the capabilities.
pub(super) fn engine(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, caps: &Capabilities) {
    let Some(settings) = cx.mirror.host_settings().cloned() else {
        status(ui, "Workers", &caps.workers.to_string(), Token::Text);
        return;
    };
    let view = &mut cx.view.setup.host;
    row(ui, "Name", |ui| {
        let mut name = view.name.clone().unwrap_or_else(|| settings.name.clone());
        text_field(ui, &mut name, "Engine name", ui.available_width());
        view.name = (name != settings.name).then_some(name);
    });
    row(ui, "Workers", |ui| {
        let mut workers = view.workers.unwrap_or(caps.workers);
        number(ui, "Workers", &mut workers, 1..=u16::MAX, 1.0, FIELD);
        view.workers = (workers != caps.workers).then_some(workers);
        let words = if settings.workers.is_some() {
            "set here"
        } else {
            "machine default"
        };
        text(ui, words, Role::Body, Token::Dim);
    });
    let budget = settings.budget.unwrap_or(70);
    row(ui, "Budget", |ui| {
        let mut percent = view.budget.unwrap_or(budget);
        number(ui, "Budget", &mut percent, 1..=100, 1.0, FIELD);
        view.budget = (percent != budget).then_some(percent);
        text(ui, "% of a block", Role::Body, Token::Dim);
    });
    let mut changes = Vec::new();
    if let Some(name) = view.name.as_ref().map(|name| name.trim().to_owned()) {
        changes.push(HostChange::Name(name));
    }
    if let Some(workers) = view.workers.and_then(NonZeroU16::new) {
        changes.push(HostChange::Workers(workers));
    }
    if let Some(percent) = view.budget {
        changes.push(HostChange::Budget(percent));
    }
    ui.horizontal(|ui| {
        let view = &cx.view.setup.host;
        let drafted = view.name.is_some() || view.workers.is_some() || view.budget.is_some();
        if apply(ui, cx, show, (Group::Engine, drafted), &changes) {
            let view = &mut cx.view.setup.host;
            (view.name, view.workers, view.budget) = (None, None, None);
        }
    });
    armed_note(
        ui,
        cx,
        Armed::Apply(Group::Engine),
        "A new worker count or budget",
    );
    outcome(ui, cx, Group::Engine);
}

/// The clock of the audio I/O: the show rate, the block size and the channels of the clock source, with the names of the
/// open device.
pub(super) fn audio(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    rate(ui, cx, show);
    block(ui, cx, show);
    channels(ui, cx, show);
}

/// The extra Core Audio devices that the clock device runs with: a switch
/// for each other Core Audio device and each stored device that is gone,
/// with Apply. A device that the operator turns on comes after the others
/// in the channel layout. Only for a show on a Core Audio device.
pub(super) fn devices(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    let caps = cx.mirror.capabilities();
    let ClockSource::Local(clock) = &show.clock else {
        return;
    };
    if active_backend(show, caps).map(|backend| backend.kind) != Some(BackendKind::CoreAudio) {
        return;
    }
    let Some(settings) = cx.mirror.host_settings().cloned() else {
        return;
    };
    let stored: Vec<String> = settings
        .devices
        .iter()
        .map(|device| device.uid.clone())
        .collect();
    // The stored devices first, in their order, then the others.
    let rows: Vec<ExtraDevice> = settings
        .devices
        .iter()
        .filter(|device| device.uid != *clock)
        .cloned()
        .chain(
            caps.iter()
                .flat_map(|caps| &caps.backends)
                .filter(|backend| backend.kind == BackendKind::CoreAudio)
                .filter(|backend| backend.name != *clock && !stored.contains(&backend.name))
                .map(|backend| ExtraDevice {
                    uid: backend.name.clone(),
                    name: backend.name.clone(),
                    inputs: backend.inputs,
                    outputs: backend.outputs,
                    present: true,
                }),
        )
        .collect();
    ui.add_space(space::S8);
    text(ui, "More devices", Role::Body, Token::Dim);
    ui.add_space(space::S4);
    if rows.is_empty() {
        text(
            ui,
            "No other Core Audio device found.",
            Role::Body,
            Token::Dim,
        );
    }
    let view = &mut cx.view.setup.host;
    let mut draft = view.devices.clone().unwrap_or_else(|| stored.clone());
    device_switches(ui, cx.online, &rows, &mut draft);
    view.devices = (draft != stored).then_some(draft);
    if let Some(reason) = cx
        .mirror
        .host()
        .and_then(|(report, _)| report.devices.clone())
    {
        note(ui, &format!("{reason}."), Token::Warn);
    }
    let changes: Vec<HostChange> = view
        .devices
        .clone()
        .map(HostChange::Devices)
        .into_iter()
        .collect();
    ui.horizontal(|ui| {
        let drafted = cx.view.setup.host.devices.is_some();
        if apply(ui, cx, show, (Group::Devices, drafted), &changes) {
            cx.view.setup.host.devices = None;
        }
    });
    armed_note(ui, cx, Armed::Apply(Group::Devices), "A new device list");
    note(
        ui,
        "Their channels follow the clock device's, in this order. Core Audio keeps them in time with the clock device.",
        Token::Dim,
    );
    outcome(ui, cx, Group::Devices);
}

/// A switch for each device of `rows`: on adds it to the end of `draft`,
/// off takes it out.
fn device_switches(ui: &mut Ui, online: bool, rows: &[ExtraDevice], draft: &mut Vec<String>) {
    for row in rows {
        let on = draft.contains(&row.uid);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::S8;
            let label = if on { "On" } else { "Off" };
            if toggle(ui, label, online, on, Token::Text, Some(40.0)).clicked() {
                if on {
                    draft.retain(|uid| *uid != row.uid);
                } else {
                    draft.push(row.uid.clone());
                }
            }
            let room = ui.available_width() - FIELD * 2.0 - space::S8;
            cell(ui, &row.name, room, Role::Body, Token::Text);
            let counts = format!("{} in, {} out", row.inputs, row.outputs);
            cell(ui, &counts, FIELD * 2.0, Role::Body, Token::Dim);
        });
        if !row.present {
            note(
                ui,
                "Not connected: its channels are silent. Connect it, then restart the engine.",
                Token::Warn,
            );
        }
        ui.add_space(space::S4);
    }
}

/// The show rate, with a second click to change it.
fn rate(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    let khz = |rate: SampleRate| format!("{} kHz", rate.hz() / 1_000);
    row(ui, "Rate", |ui| {
        cell(ui, &khz(show.rate), FIELD, Role::Body, Token::Text);
        for rate in SampleRate::ALL
            .into_iter()
            .filter(|rate| *rate != show.rate)
        {
            if two_step(
                ui,
                &mut cx.view.armed,
                AppArmed::Host(Armed::Rate(rate)),
                &format!("Use {}", khz(rate)),
                &format!("Confirm {}", khz(rate)),
                cx.online,
            ) {
                cx.transact(vec![Edit::SetRate(rate)]);
            }
        }
    });
    let armed = matches!(cx.view.armed, Some(AppArmed::Host(Armed::Rate(_))));
    guard_note(ui, "A rate change stops the audio for a moment.", armed);
    if armed && !matches!(show.clock, ClockSource::Local(_)) {
        note(
            ui,
            "The show waits for a clock at its rate: set the network to it too.",
            Token::Warn,
        );
    }
}

/// The block size: a control for a local device that takes one; else the
/// block and who sets it.
fn block(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    let caps = cx.mirror.capabilities();
    let running = caps.map(|caps| caps.block_frames);
    let kind = active_backend(show, caps).map(|backend| backend.kind);
    let fixed = match (&show.clock, kind) {
        (ClockSource::Tunnel, _) => Some("set by Tunnel"),
        (ClockSource::Aes67 { .. }, _) => Some("1 ms, set by AES67"),
        (ClockSource::Local(_), Some(BackendKind::Jack)) => Some("set by JACK"),
        (ClockSource::Local(_), _) => None,
    };
    let settings = cx.mirror.host_settings().cloned();
    match (fixed, settings) {
        (None, Some(settings)) => {
            let (low, high) = settings.blocks.unwrap_or((1, 1024));
            let view = &mut cx.view.setup.host;
            row(ui, "Block", |ui| {
                let mut frames = view.block.unwrap_or(settings.block);
                number(
                    ui,
                    "Block",
                    &mut frames,
                    low.max(1)..=high.min(1024),
                    1.0,
                    FIELD,
                );
                view.block = (frames != settings.block).then_some(frames);
                text(ui, "frames", Role::Body, Token::Dim);
            });
            let changes: Vec<HostChange> = view.block.map(HostChange::Block).into_iter().collect();
            ui.horizontal(|ui| {
                let drafted = !changes.is_empty();
                if apply(ui, cx, show, (Group::Audio, drafted), &changes) {
                    cx.view.setup.host.block = None;
                }
            });
            armed_note(ui, cx, Armed::Apply(Group::Audio), "A new block size");
            outcome(ui, cx, Group::Audio);
        }
        (fixed, _) => {
            let frames =
                running.map_or_else(|| "—".to_owned(), |frames| format!("{frames} frames"));
            let words = fixed.map_or(frames.clone(), |why| format!("{frames}, {why}"));
            status(ui, "Block", &words, Token::Text);
        }
    }
}

/// The channel counts of the clock source and the names of the open
/// device.
fn channels(ui: &mut Ui, cx: &Cx<'_>, show: &Show) {
    let Some(backend) = active_backend(show, cx.mirror.capabilities()) else {
        return;
    };
    status(
        ui,
        "Channels",
        &format!("{} in, {} out", backend.inputs, backend.outputs),
        Token::Text,
    );
    if backend.input_names.is_empty() && backend.output_names.is_empty() {
        return;
    }
    egui::ScrollArea::vertical()
        .id_salt("port-names")
        .max_height(ROW * 5.0)
        .show(ui, |ui| {
            let names = |prefix, names: &[String]| {
                (0..u16::try_from(names.len()).unwrap_or(u16::MAX))
                    .map(|index| {
                        let channel = lambda_model::IoChannel(index);
                        port_label(prefix, channel, 1, names)
                    })
                    .collect::<Vec<_>>()
            };
            for label in names(crate::screens::patch::Port::In, &backend.input_names)
                .into_iter()
                .chain(names(
                    crate::screens::patch::Port::Out,
                    &backend.output_names,
                ))
            {
                let room = ui.available_width();
                cell(ui, &label, room, Role::Body, Token::Dim);
            }
        });
}

/// The MIDI inputs, or the MIDI outputs that get feedback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Direction {
    /// The inputs, for the MIDI map and MIDI learn.
    Inputs,
    /// The outputs, for feedback to motor faders and lamps.
    Outputs,
}

/// The MIDI ports of `direction` that exist, as switches; a port that is
/// set and missing shows as missing.
pub(super) fn midi_ports(ui: &mut Ui, cx: &mut Cx<'_>, direction: Direction) {
    let group = match direction {
        Direction::Inputs => Group::Midi,
        Direction::Outputs => Group::MidiOutputs,
    };
    let Some(settings) = cx.mirror.host_settings().cloned() else {
        text(ui, "Reading the host settings.", Role::Body, Token::Dim);
        return;
    };
    let (set, listed) = match direction {
        Direction::Inputs => (&settings.midi_inputs, &settings.midi_available),
        Direction::Outputs => (&settings.midi_outputs, &settings.midi_outputs_available),
    };
    let available = listed.clone().unwrap_or_default();
    let mut names = available.clone();
    names.extend(set.iter().filter(|name| !available.contains(name)).cloned());
    if names.is_empty() {
        let none = match direction {
            Direction::Inputs => "No MIDI inputs found.",
            Direction::Outputs => "No MIDI outputs found.",
        };
        text(ui, none, Role::Body, Token::Dim);
    }
    for name in &names {
        let on = set.contains(name);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::S8;
            let label = if on { "On" } else { "Off" };
            if toggle(ui, label, cx.online, on, Token::Text, Some(40.0)).clicked() {
                let ports: Vec<String> = if on {
                    set.iter().filter(|port| *port != name).cloned().collect()
                } else {
                    set.iter().cloned().chain([name.clone()]).collect()
                };
                let change = match direction {
                    Direction::Inputs => HostChange::MidiInputs(ports),
                    Direction::Outputs => HostChange::MidiOutputs(ports),
                };
                send(cx, group, vec![change]);
            }
            let room = ui.available_width();
            cell(ui, name, room, Role::Body, Token::Text);
        });
        if !available.contains(name) {
            note(ui, "Not found now. The engine tries it again.", Token::Warn);
        }
        ui.add_space(space::S4);
    }
    match (direction, listed) {
        (Direction::Inputs, None) => {
            note(ui, "The engine cannot list its MIDI inputs.", Token::Warn);
        }
        (Direction::Outputs, None) => {
            note(ui, "The engine cannot list its MIDI outputs.", Token::Warn);
        }
        (Direction::Outputs, Some(_)) => note(
            ui,
            "An output gets the value of each binding, for motor faders and lamps.",
            Token::Dim,
        ),
        (Direction::Inputs, Some(_)) => {}
    }
    outcome(ui, cx, group);
}

/// A text field for an interface. The draft holds the text while it
/// differs from `saved`.
fn interface_field(ui: &mut Ui, label: &str, draft: &mut Option<String>, saved: &str) {
    row(ui, label, |ui| {
        let mut value = draft.clone().unwrap_or_else(|| saved.to_owned());
        text_field(ui, &mut value, "IPv4/prefix", ui.available_width());
        *draft = (value.trim() != saved).then(|| value.trim().to_owned());
    });
}

/// The Tunnel `On | Off` switch over the host's `saved` paths. The host
/// runs Tunnel while it has path A. Off keeps the paths in the view, and
/// On brings them back. Returns true while the switch is on.
fn tunnel_switch(ui: &mut Ui, view: &mut HostView, saved: &[String; 2]) -> bool {
    let saved_on = !saved[0].is_empty();
    let on = view.tunnel_on.unwrap_or(saved_on);
    row(ui, "Tunnel", |ui| {
        let picked = crate::theme::widgets::segmented(
            ui,
            ["On", "Off"],
            usize::from(!on),
            true,
            Token::Accent,
            Some(ROW * 2.5),
        );
        match picked {
            Some(0) => {
                view.tunnel_on = (!saved_on).then_some(true);
                for (index, kept) in view.tunnel_kept.iter().enumerate() {
                    if view.tunnel[index].is_none() && saved[index].is_empty() && !kept.is_empty() {
                        view.tunnel[index] = Some(kept.clone());
                    }
                }
            }
            Some(_) => {
                view.tunnel_kept = [0, 1].map(|index| {
                    view.tunnel[index]
                        .clone()
                        .unwrap_or_else(|| saved[index].clone())
                });
                view.tunnel_on = saved_on.then_some(false);
            }
            None => {}
        }
    });
    view.tunnel_on.unwrap_or(saved_on)
}

/// The network audio interfaces: Tunnel paths A and B, and (where the
/// engine runs AES67) the AES67 interface and master mode.
pub(super) fn network(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    let Some(settings) = cx.mirror.host_settings().cloned() else {
        text(ui, "Reading the host settings.", Role::Body, Token::Dim);
        return;
    };
    let runs_aes67 = cx
        .mirror
        .capabilities()
        .is_some_and(|caps| caps.aes67.is_some());
    let view = &mut cx.view.setup.host;
    let saved = |index: usize| {
        settings
            .tunnel_interfaces
            .get(index)
            .cloned()
            .unwrap_or_default()
    };
    let saved = [0, 1].map(saved);
    let on = tunnel_switch(ui, view, &saved);
    let paths = |view: &HostView| {
        [0, 1].map(|index| {
            view.tunnel[index]
                .clone()
                .unwrap_or_else(|| saved[index].clone())
        })
    };
    if on {
        interface_field(ui, "Tunnel path A", &mut view.tunnel[0], &saved[0]);
        interface_field(ui, "Tunnel path B", &mut view.tunnel[1], &saved[1]);
    }
    if runs_aes67 {
        aes67_fields(ui, view, &settings);
    }
    let tunnel = paths(view);
    let mut bad = Vec::new();
    let mut changes = Vec::new();
    if on {
        for (path, text) in ["Tunnel path A", "Tunnel path B"].iter().zip(&tunnel) {
            if !text.is_empty() && !interface_ok(text) {
                bad.push(*path);
            }
        }
        if tunnel[0].is_empty() {
            bad.push("Tunnel path A");
        }
        if view.tunnel_on.is_some() || view.tunnel.iter().any(Option::is_some) {
            changes.push(HostChange::TunnelInterfaces(
                tunnel
                    .iter()
                    .filter(|text| !text.is_empty())
                    .cloned()
                    .collect(),
            ));
        }
    } else if !saved[0].is_empty() {
        // Off: no path, as the host reads it.
        changes.push(HostChange::TunnelInterfaces(Vec::new()));
    }
    if let Some(text) = view.aes67.clone() {
        if !text.is_empty() && !interface_ok(&text) {
            bad.push("AES67 interface");
        }
        changes.push(HostChange::Aes67Interface(
            (!text.is_empty()).then_some(text),
        ));
    }
    if let Some(master) = view.master {
        changes.push(HostChange::Aes67Master(master));
    }
    if !bad.is_empty() {
        note(
            ui,
            &format!(
                "{} needs an IPv4 address, with an optional prefix: 10.0.0.2/24.",
                bad.join(" and ")
            ),
            Token::Warn,
        );
        changes.clear();
    }
    ui.horizontal(|ui| {
        let view = &cx.view.setup.host;
        let drafted = view.tunnel.iter().any(Option::is_some)
            || view.tunnel_on.is_some()
            || view.aes67.is_some()
            || view.master.is_some();
        if apply(ui, cx, show, (Group::Network, drafted), &changes) {
            let view = &mut cx.view.setup.host;
            (view.tunnel, view.tunnel_on, view.aes67, view.master) =
                ([None, None], None, None, None);
        }
    });
    armed_note(
        ui,
        cx,
        Armed::Apply(Group::Network),
        "A new interface of the running clock",
    );
    outcome(ui, cx, Group::Network);
}

/// The AES67 interface and PTP master mode, with priority1 while it is on.
fn aes67_fields(ui: &mut Ui, view: &mut HostView, settings: &HostSettings) {
    let aes67 = settings.aes67_interface.clone().unwrap_or_default();
    interface_field(ui, "AES67 interface", &mut view.aes67, &aes67);
    row(ui, "PTP master", |ui| {
        let master = view.master.unwrap_or(settings.aes67_master);
        let on = master.is_some();
        let label = if on { "On" } else { "Off" };
        let next = if toggle(ui, label, true, on, Token::Text, Some(40.0)).clicked() {
            if on { None } else { Some(DEFAULT_PRIORITY1) }
        } else if let Some(mut priority1) = master {
            number(ui, "PTP priority 1", &mut priority1, 0..=254, 1.0, FIELD);
            text(ui, "Priority 1", Role::Body, Token::Dim);
            Some(priority1)
        } else {
            None
        };
        view.master = (next != settings.aes67_master).then_some(next);
    });
}

/// A new plug-in scan, with its state, and the rack limits of a host that
/// runs plug-ins.
pub(super) fn plugins(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    // Why plug-ins do not run, with the remedy, from the host report.
    if let Some(why) = (cx.mirror.host()).and_then(|(report, _)| report.plugins.clone()) {
        note(ui, &why, Token::Warn);
        ui.add_space(space::S4);
    }
    let scanning = cx
        .mirror
        .waits_for_host(|request| *request == HostRequest::ScanPlugins);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        if action(ui, "Scan again", cx.online && !scanning, false)
            .hint("Find plug-ins installed since the last scan. Racks keep playing.")
            .clicked()
        {
            cx.commands
                .push(Command::Request(Request::Host(HostRequest::ScanPlugins)));
        }
        if scanning {
            state(ui, Token::Warn, "Scanning", Token::Text);
        }
    });
    if let Some(limits) = cx
        .mirror
        .host_settings()
        .and_then(|settings| settings.plugins.clone())
    {
        ui.add_space(space::S8);
        rack_limits(ui, cx, show, &limits);
        ui.add_space(space::S8);
        plugin_costs(ui, cx, &limits);
    }
}

/// The stored plug-in costs, by plug-in class: each build at each block
/// size and rate, with its time and its kind. "Clear" removes the costs of
/// one class and "Clear all costs" every cost, each on a second click; the
/// settings are read again after it.
fn plugin_costs(ui: &mut Ui, cx: &mut Cx<'_>, limits: &PluginLimits) {
    text(ui, "Plug-in costs", Role::Body, Token::Text);
    if limits.costs.is_empty() {
        text(
            ui,
            "None stored: admission does not count plug-in CPU.",
            Role::Body,
            Token::Dim,
        );
        return;
    }
    let mut classes: Vec<&str> = Vec::new();
    for cost in &limits.costs {
        if !classes.contains(&cost.class_id.as_str()) {
            classes.push(&cost.class_id);
        }
    }
    let mut clear = None;
    for class in &classes {
        for cost in limits.costs.iter().filter(|cost| cost.class_id == *class) {
            let name = if cost.name.is_empty() {
                &cost.class_id
            } else {
                &cost.name
            };
            let platform = if cost.vm {
                "Windows VM"
            } else {
                crate::screens::plugin::platform_name(cost.platform)
            };
            let (kind, token) = match cost.kind {
                CostKind::Imported => ("imported", Token::Text),
                CostKind::Foreign => ("imported from another machine", Token::Warn),
                CostKind::Learned => ("learned, advisory", Token::Dim),
            };
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = space::S8;
                let label = format!("{name} {} · {platform}", cost.version);
                cell(ui, &label, LABEL + FIELD * 2.0, Role::Body, Token::Dim);
                let line = format!(
                    "{} frames, {} Hz · {} µs · {kind}",
                    cost.block,
                    cost.rate,
                    (u64::from(cost.time_ns) + 500) / 1000
                );
                text(ui, line, Role::Body, token);
            });
        }
        if two_step(
            ui,
            &mut cx.view.armed,
            AppArmed::Host(Armed::ClearCost((*class).to_owned())),
            "Clear",
            "Confirm clear",
            cx.online,
        ) {
            clear = Some(Some((*class).to_owned()));
        }
        ui.add_space(space::S4);
    }
    if two_step(
        ui,
        &mut cx.view.armed,
        AppArmed::Host(Armed::ClearCosts),
        "Clear all costs",
        "Confirm clear all",
        cx.online,
    ) {
        clear = Some(None);
    }
    if let Some(class) = clear {
        send_request(cx, Group::Plugins, HostRequest::ClearPluginCosts(class));
        cx.commands
            .push(Command::Request(Request::Host(HostRequest::Read)));
    }
    note(
        ui,
        "An imported cost (from plugins check) can refuse a show; clearing one starts a new session. \
         A learned cost comes from a running rack and only warns.",
        Token::Dim,
    );
}

/// The rack time of each qualified platform and block size, and the worker
/// cap, with Apply and a reset to the defaults. Each starts a new session.
fn rack_limits(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, limits: &PluginLimits) {
    let view = &mut cx.view.setup.host;
    for row in &limits.rows {
        let key = (row.platform, row.block);
        let platform = match row.platform {
            RackPlatform::Native => "Native",
            RackPlatform::Windows => "Windows",
            RackPlatform::Mixed => "Mixed",
            RackPlatform::WindowsVm => "Windows VM",
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::S8;
            let label = format!("{platform}, {} frames", row.block);
            cell(ui, &label, LABEL, Role::Body, Token::Dim);
            text(ui, "rack time", Role::Body, Token::Dim);
            let mut floor = view.floors.get(&key).copied().unwrap_or(row.floor_us);
            number(
                ui,
                &format!("{label} rack time"),
                &mut floor,
                1..=100_000,
                10.0,
                FIELD,
            );
            text(ui, "µs", Role::Body, Token::Dim);
            if row.changed {
                text(ui, "changed", Role::Body, Token::Warn);
            }
            if floor == row.floor_us {
                view.floors.remove(&key);
            } else {
                view.floors.insert(key, floor);
            }
        });
        ui.add_space(space::S4);
    }
    row(ui, "Workers", |ui| {
        let mut workers = view.plugin_workers.unwrap_or(limits.max_workers);
        number(ui, "Plug-in workers", &mut workers, 1..=64, 1.0, FIELD);
        view.plugin_workers = (workers != limits.max_workers).then_some(workers);
        text(ui, "processes", Role::Body, Token::Dim);
    });
    let mut changes: Vec<HostChange> = (view.floors.iter())
        .map(|(&(platform, block), &floor_us)| HostChange::RackFloor {
            platform,
            block,
            floor_us,
        })
        .collect();
    changes.extend(view.plugin_workers.map(HostChange::PluginWorkers));
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        let edited = limits.rows.iter().any(|row| row.changed);
        if two_step(
            ui,
            &mut cx.view.armed,
            AppArmed::Host(Armed::ResetFloors),
            "Reset to measured values",
            "Confirm reset",
            cx.online && edited,
        ) {
            cx.view.setup.host.floors.clear();
            send(cx, Group::Plugins, vec![HostChange::ResetRackFloors]);
        }
        let view = &cx.view.setup.host;
        let drafted = !view.floors.is_empty() || view.plugin_workers.is_some();
        if apply(ui, cx, show, (Group::Plugins, drafted), &changes) {
            let view = &mut cx.view.setup.host;
            view.floors.clear();
            view.plugin_workers = None;
        }
    });
    armed_note(
        ui,
        cx,
        Armed::Apply(Group::Plugins),
        "A new rack time or worker cap",
    );
    armed_note(ui, cx, Armed::ResetFloors, "The reset");
    note(
        ui,
        "A rack is refused when it has less time than this in a block. A lower value admits more plug-ins and can cause drop-outs.",
        Token::Dim,
    );
    outcome(ui, cx, Group::Plugins);
}

/// The Costs row: where the admission costs come from, and "Measure
/// again" on a second click, as "Restart the engine". While the engine
/// measures, the row says so; a refusal shows its reason.
pub(super) fn costs(ui: &mut Ui, cx: &mut Cx<'_>, basis: (&str, Token)) {
    let run = cx.mirror.run();
    let refused = measure_refused(cx);
    let measuring = cx.view.setup.host.measuring.is_some();
    let armed = AppArmed::Host(Armed::MeasureCosts);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        cell(ui, "Costs", LABEL, Role::Body, Token::Dim);
        if measuring {
            text(ui, "Measuring on this machine…", Role::Body, Token::Warn);
            return;
        }
        text(ui, basis.0, Role::Body, basis.1);
        if two_step(
            ui,
            &mut cx.view.armed,
            armed.clone(),
            "Measure again",
            "Confirm measure",
            cx.online,
        ) {
            send_request(cx, Group::Costs, HostRequest::MeasureCosts);
            cx.view.setup.host.measuring = run;
        }
    });
    ui.add_space(space::S4);
    if let Some(reason) = refused {
        note(ui, &format!("Not measured: {reason}"), Token::Warn);
    } else if !measuring && cx.view.armed == Some(armed) {
        // Shown while armed only, so the idle column stays short.
        note(
            ui,
            "Measures how long each block of processing takes on this machine. Audio stops for \
             some seconds. Close other heavy apps first.",
            Token::Warn,
        );
    }
}

/// A new session of the engine, on a second click.
pub(super) fn restart(ui: &mut Ui, cx: &mut Cx<'_>) {
    if two_step(
        ui,
        &mut cx.view.armed,
        AppArmed::Host(Armed::Restart),
        "Restart the engine",
        "Confirm restart",
        cx.online,
    ) {
        cx.commands
            .push(Command::Request(Request::Host(HostRequest::Restart)));
    }
    guard_note(
        ui,
        "A new session stops the audio for a moment. It clears DSP faults and opens the clock \
         again.",
        cx.view.armed == Some(AppArmed::Host(Armed::Restart)),
    );
}

#[cfg(test)]
mod tests {
    use super::interface_ok;

    /// The screen accepts the interface text that the host accepts, so
    /// Apply does not send a value that the host refuses.
    #[test]
    fn interfaces_are_ipv4_with_an_optional_prefix() {
        for good in ["10.0.0.2", "10.0.0.2/24", "192.168.1.20/32", "0.0.0.0/0"] {
            assert!(interface_ok(good), "{good}");
        }
        for bad in ["", "10.0.0.300", "10.0.0.2/33", "host", "10.0.0.2/", "::1"] {
            assert!(!interface_ok(bad), "{bad}");
        }
    }
}
