//! The MIDI and OSC messages of a scene (`Scene::sends`), in the Scene tab
//! under "Actions and messages": the messages in order, each with "Send
//! now" and Remove (a second click confirms); a short form for a new one
//! (MIDI: output port, channel, program change, control change or note on
//! with its numbers; OSC: target, address and arguments) with "Send now"
//! to try it and Add; and the show's OSC targets (name, IP address, port).
//!
//! The host of the engine in control sends them once after the commit of
//! a recall; a port or target that it cannot reach shows in the recall
//! fault. "Send now" sends one at once (`HostRequest::SendNow`), and the
//! banner says that it went, or why not.

use std::net::IpAddr;
use std::num::NonZeroU16;
use std::ops::RangeInclusive;

use egui::{Ui, Vec2};
use lambda_model::{
    Edit, MAX_OSC_ARGS, MAX_OSC_TARGETS, MAX_SCENE_ACTIONS, MidiChannel, MidiSend, OscArg,
    OscTarget, Scene, SceneSend, Show, U7,
};
use lambda_protocol::{HostRequest, Request};

use crate::app::{Armed, Command, Cx};
use crate::mirror::Notice;
use crate::theme::widgets::{
    ButtonKind, Typed, button, galley, note, paint_text, segmented, text, text_field, two_step,
    typed,
};
use crate::theme::{Density, Role, Token, radius, space};

/// The kind of MIDI message of the form.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MidiKind {
    /// Program change.
    #[default]
    Program,
    /// Control change.
    Control,
    /// Note on.
    Note,
}

/// The form of a new send and of a new OSC target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SendDraft {
    /// True: OSC; false: MIDI.
    pub osc: bool,
    /// The MIDI output port, by name.
    pub port: String,
    /// The MIDI channel, 1 to 16.
    pub channel: u8,
    /// The MIDI message kind.
    pub kind: MidiKind,
    /// The program, controller or note.
    pub number: u8,
    /// The value or velocity.
    pub value: u8,
    /// The OSC target, by name.
    pub target: String,
    /// The OSC address.
    pub address: String,
    /// The OSC arguments as typed.
    pub args: String,
    /// The new OSC target: name, address and port as typed.
    pub new_target: (String, String, String),
    /// True once the form asked the host for its settings (its MIDI
    /// outputs).
    pub asked: bool,
}

impl Default for SendDraft {
    fn default() -> Self {
        Self {
            osc: false,
            port: String::new(),
            channel: 1,
            kind: MidiKind::Program,
            number: 0,
            value: 127,
            target: String::new(),
            address: String::new(),
            args: String::new(),
            new_target: (String::new(), String::new(), String::new()),
            asked: false,
        }
    }
}

/// The OSC arguments in `text`: words apart by spaces, each a whole
/// number, a number with a point, or else a string. `None` for more than
/// [`MAX_OSC_ARGS`].
fn osc_args(text: &str) -> Option<Vec<OscArg>> {
    let args: Vec<OscArg> = (text.split_whitespace())
        .map(|word| {
            if let Ok(value) = word.parse::<i32>() {
                OscArg::Int(value)
            } else if let Some(value) = word.parse::<f32>().ok().filter(|v| v.is_finite()) {
                OscArg::Float(value)
            } else {
                OscArg::Text(word.to_owned())
            }
        })
        .collect();
    (args.len() <= MAX_OSC_ARGS).then_some(args)
}

/// The send of the form, or why it is not one yet.
fn draft_send(draft: &SendDraft, show: &Show) -> Result<SceneSend, &'static str> {
    if draft.osc {
        if show.osc_target(&draft.target).is_none() {
            return Err("Choose a target.");
        }
        if !draft.address.starts_with('/') {
            return Err("Type an address that starts with /, such as /cue/12/go.");
        }
        let args = osc_args(&draft.args).ok_or("Type at most 8 arguments.")?;
        return Ok(SceneSend::Osc {
            target: draft.target.clone(),
            address: draft.address.trim().to_owned(),
            args,
        });
    }
    let port = draft.port.trim();
    if port.is_empty() {
        return Err("Choose a MIDI output.");
    }
    let seven = |n: u8| U7::new(n).ok_or("Numbers are 0 to 127.");
    let message = match draft.kind {
        MidiKind::Program => MidiSend::ProgramChange(seven(draft.number)?),
        MidiKind::Control => MidiSend::ControlChange(seven(draft.number)?, seven(draft.value)?),
        // Velocity 0 is a note off.
        MidiKind::Note if draft.value == 0 => return Err("Velocity is 1 to 127."),
        MidiKind::Note => MidiSend::NoteOn(seven(draft.number)?, seven(draft.value)?),
    };
    Ok(SceneSend::Midi {
        port: port.to_owned(),
        channel: MidiChannel::new(draft.channel.saturating_sub(1))
            .ok_or("Channels are 1 to 16.")?,
        message,
    })
}

/// A send in words: `MIDI to Lights: ch 1 program 12`, `OSC to Video:
/// /cue/12/go 1`.
pub(crate) fn send_label(send: &SceneSend) -> String {
    match send {
        SceneSend::Midi {
            port,
            channel,
            message,
        } => {
            let what = match message {
                MidiSend::ProgramChange(n) => format!("program {}", n.get()),
                MidiSend::ControlChange(n, v) => format!("CC {} = {}", n.get(), v.get()),
                MidiSend::NoteOn(n, v) => format!("note {} on, velocity {}", n.get(), v.get()),
            };
            format!("MIDI to {port}: ch {} {what}", channel.get() + 1)
        }
        SceneSend::Osc {
            target,
            address,
            args,
        } => {
            let args: Vec<String> = (args.iter())
                .map(|arg| match arg {
                    OscArg::Int(value) => value.to_string(),
                    OscArg::Float(value) => format!("{value:?}"),
                    OscArg::Text(text) => format!("\"{text}\""),
                })
                .collect();
            format!("OSC to {target}: {address} {}", args.join(" "))
                .trim_end()
                .to_owned()
        }
    }
}

/// Sends `send` now, and says on the banner that it went; a refusal
/// says why.
fn send_now(cx: &mut Cx<'_>, send: SceneSend) {
    let line = format!("Sent {}.", send_label(&send));
    let done = Notice::Note {
        title: "Send now",
        line,
        refused: false,
    };
    let request = Request::Host(HostRequest::SendNow(send));
    cx.commands.push(Command::Noted(request, done));
}

/// A row that wraps, its items centred on the line, so a word beside a
/// touch-high button sits level with its label.
fn row() -> egui::Layout {
    egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true)
}

/// Words in a row of [`row`], as high as a control, so they sit level
/// with the buttons and fields beside them.
fn label(ui: &mut Ui, words: &str, token: Token) {
    let width = galley(ui, words, Role::Body, token, ui.available_width())
        .size()
        .x;
    let height = Density::of(ui.ctx()).control();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), egui::Sense::hover());
    paint_text(
        ui,
        rect.left_center(),
        egui::Align2::LEFT_CENTER,
        words,
        Role::Body,
        token,
        width,
    );
}

/// The MIDI outputs of the host settings that are there now, or `None`
/// until the settings came. The form asks for the settings once.
fn present_outputs(cx: &mut Cx<'_>) -> Option<Vec<String>> {
    let Some(settings) = cx.mirror.host_settings() else {
        if cx.online && !cx.view.scenes.sends.asked {
            cx.view.scenes.sends.asked = true;
            cx.commands
                .push(Command::Request(Request::Host(HostRequest::Read)));
        }
        return None;
    };
    let available = settings.midi_outputs_available.as_deref();
    Some(
        (settings.midi_outputs.iter())
            .filter(|name| available.is_none_or(|listed| listed.contains(name)))
            .cloned()
            .collect(),
    )
}

/// A whole number in `range`, `width` wide, that a click or a tap turns
/// into a typed field: text that does not read, or a number outside the
/// range, shows the "cannot read" state of typed values.
fn range_field(ui: &mut Ui, salt: &str, value: &mut u8, range: RangeInclusive<u8>, width: f32) {
    let height = Density::of(ui.ctx()).row();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), egui::Sense::hover());
    let id = ui.id().with(("scene-send-number", salt));
    let read = |text: &str| text.trim().parse::<u8>().ok().filter(|n| range.contains(n));
    match typed(ui, id, rect, true, &value.to_string(), read) {
        Typed::Closed => {
            ui.painter().rect_stroke(
                rect,
                radius::SMALL,
                Token::Hairline.hairline(),
                egui::StrokeKind::Inside,
            );
            paint_text(
                ui,
                rect.center(),
                egui::Align2::CENTER_CENTER,
                value.to_string(),
                Role::Mono,
                Token::Text,
                width,
            );
        }
        Typed::Entered(entered) => *value = entered,
        Typed::Open => {}
    }
}

/// The sends of `scene`, the form of a new one, and the OSC targets.
pub fn show(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, scene: &Scene) {
    let online = cx.online;
    let present = present_outputs(cx);
    // A MIDI output that the settings do not name now, or that is not
    // there: the send stays, and says so.
    let gone = |port: &str| {
        present
            .as_ref()
            .is_some_and(|names| !names.iter().any(|n| n == port))
    };
    ui.add_space(space::S8);
    text(ui, "MIDI and OSC after recall", Role::Label, Token::Dim);
    note(
        ui,
        "The host of the engine in control sends each once after the recall. A port or a target that it cannot reach shows beside Go; the recall still applies.",
        Token::Dim,
    );
    let put = |sends: Vec<SceneSend>| {
        Edit::PutScene(Scene {
            sends,
            ..scene.clone()
        })
    };
    let mut edit = None;
    for (at, send) in scene.sends.iter().enumerate() {
        ui.with_layout(row(), |ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(space::S8);
            label(ui, &send_label(send), Token::Text);
            if let SceneSend::Midi { port, .. } = send
                && gone(port)
            {
                label(ui, "· not connected now", Token::Warn);
            }
            if button(ui, "Send now", ButtonKind::Outline, online).clicked() {
                send_now(cx, send.clone());
            }
            let armed = Armed::RemoveSceneSend(scene.id, at);
            if two_step(
                ui,
                &mut cx.view.armed,
                armed,
                "Remove",
                "Confirm remove",
                online,
            ) {
                let mut sends = scene.sends.clone();
                sends.remove(at);
                edit = Some(put(sends));
            }
        });
    }
    let room = scene.actions.len() + scene.sends.len() < MAX_SCENE_ACTIONS;
    let draft = &mut cx.view.scenes.sends;
    ui.with_layout(row(), |ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(space::S4);
        let picked = usize::from(draft.osc);
        if let Some(pick) = segmented(ui, ["MIDI", "OSC"], picked, true, Token::Text, None) {
            draft.osc = pick == 1;
        }
    });
    if draft.osc {
        osc_form(ui, draft, show);
    } else {
        midi_form(ui, draft, show, present.as_deref());
    }
    let send = draft_send(draft, show);
    ui.with_layout(row(), |ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(space::S4);
        let ready = send.as_ref().ok().cloned();
        if button(
            ui,
            "Send now",
            ButtonKind::Outline,
            online && ready.is_some(),
        )
        .clicked()
            && let Some(send) = ready.clone()
        {
            send_now(cx, send);
        }
        if button(
            ui,
            "Add",
            ButtonKind::Outline,
            online && room && ready.is_some(),
        )
        .clicked()
            && let Some(send) = ready
        {
            let mut sends = scene.sends.clone();
            sends.push(send);
            edit = Some(put(sends));
        }
    });
    if let Err(why) = send {
        note(ui, why, Token::Dim);
    }
    if let Some(edit) = edit {
        cx.transact(vec![edit]);
    }
    targets(ui, cx, show);
}

/// The MIDI part of the form: the output, the channel, the kind, and its
/// numbers, each label with its range. The outputs are those that are
/// `present` (`None` until the settings came), then each one that a scene
/// of `show` sends to and that is not there now: it says "not connected
/// now" and stays selectable.
fn midi_form(ui: &mut Ui, draft: &mut SendDraft, show: &Show, present: Option<&[String]>) {
    let mut ports = present.map(<[String]>::to_vec).unwrap_or_default();
    let stored = (show.scenes.iter()).flat_map(|scene| &scene.sends);
    for send in stored {
        if let SceneSend::Midi { port, .. } = send
            && !ports.contains(port)
        {
            ports.push(port.clone());
        }
    }
    let gone = |port: &str| present.is_some_and(|names| !names.iter().any(|n| n == port));
    let known = present.is_some();
    ui.with_layout(row(), |ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(space::S4);
        label(ui, "MIDI output", Token::Dim);
        let words: Vec<String> = (ports.iter())
            .map(|port| {
                if gone(port) {
                    format!("{port} · not connected now")
                } else {
                    port.clone()
                }
            })
            .collect();
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        let at = ports.iter().position(|port| *port == draft.port);
        if let Some(index) = crate::theme::widgets::choice(ui, &words, at, true) {
            draft.port.clone_from(&ports[index]);
        }
        if ports.is_empty() {
            let why = if known {
                "No MIDI output in the host settings: add one in Setup, Control."
            } else {
                "Reading the host settings."
            };
            label(ui, why, Token::Dim);
        }
    });
    ui.with_layout(row(), |ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(space::S4);
        label(ui, "Channel 1-16", Token::Dim);
        range_field(ui, "channel", &mut draft.channel, 1..=16, 48.0);
    });
    ui.with_layout(row(), |ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(space::S4);
        let kinds = [MidiKind::Program, MidiKind::Control, MidiKind::Note];
        let labels = ["Program change", "Control change", "Note on"];
        let at = kinds.iter().position(|kind| *kind == draft.kind);
        if let Some(index) = crate::theme::widgets::choice(ui, &labels, at, true) {
            draft.kind = kinds[index];
        }
    });
    ui.with_layout(row(), |ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(space::S4);
        let (first, second) = match draft.kind {
            MidiKind::Program => ("Program 0-127", None),
            MidiKind::Control => ("Controller 0-127", Some(("Value 0-127", 0))),
            MidiKind::Note => ("Note 0-127", Some(("Velocity 1-127", 1))),
        };
        label(ui, first, Token::Dim);
        range_field(ui, "number", &mut draft.number, 0..=127, 56.0);
        if let Some((second, low)) = second {
            label(ui, second, Token::Dim);
            range_field(ui, "value", &mut draft.value, low..=127, 56.0);
        }
    });
}

/// The OSC part of the form.
fn osc_form(ui: &mut Ui, draft: &mut SendDraft, show: &Show) {
    ui.with_layout(row(), |ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(space::S4);
        let names: Vec<&str> = (show.osc_targets.iter())
            .map(|target| target.name.as_str())
            .collect();
        let at = names.iter().position(|name| *name == draft.target);
        if let Some(index) = crate::theme::widgets::choice(ui, &names, at, true) {
            names[index].clone_into(&mut draft.target);
        }
        if show.osc_targets.is_empty() {
            text(
                ui,
                "No OSC target yet: add one below.",
                Role::Body,
                Token::Dim,
            );
        }
    });
    ui.with_layout(row(), |ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(space::S4);
        let width = ui.available_width().clamp(120.0, 200.0);
        text_field(ui, &mut draft.address, "/cue/12/go", width);
        text_field(ui, &mut draft.args, "Arguments: 1 0.5 go", width);
    });
}

/// The show's OSC targets, each with Remove (a second click confirms),
/// and the form of a new one.
fn targets(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    let online = cx.online;
    ui.add_space(space::S8);
    text(ui, "OSC targets", Role::Label, Token::Dim);
    let mut edit = None;
    for (at, target) in show.osc_targets.iter().enumerate() {
        ui.with_layout(row(), |ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(space::S8);
            let line = format!("{}: {} port {}", target.name, target.address, target.port);
            label(ui, &line, Token::Text);
            let used = (show.scenes.iter()).flat_map(|scene| &scene.sends).any(
                |send| matches!(send, SceneSend::Osc { target: name, .. } if *name == target.name),
            );
            let armed = Armed::RemoveOscTarget(at);
            let removed = two_step(
                ui,
                &mut cx.view.armed,
                armed,
                "Remove",
                "Confirm remove",
                online && !used,
            );
            if removed {
                let mut targets = show.osc_targets.clone();
                targets.remove(at);
                edit = Some(Edit::SetOscTargets(targets));
            }
        });
    }
    let (name, address, port) = &mut cx.view.scenes.sends.new_target;
    ui.with_layout(row(), |ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(space::S4);
        text_field(ui, name, "Name", 120.0);
        text_field(ui, address, "IP address", 140.0);
        text_field(ui, port, "Port", 64.0);
    });
    let target = (
        name.trim(),
        address.trim().parse::<IpAddr>(),
        port.trim().parse::<NonZeroU16>(),
    );
    let ready = match target {
        (name, Ok(address), Ok(port)) if !name.is_empty() && show.osc_target(name).is_none() => {
            Some(OscTarget {
                name: name.to_owned(),
                address,
                port,
            })
        }
        _ => None,
    };
    let room = show.osc_targets.len() < MAX_OSC_TARGETS;
    if button(
        ui,
        "Add target",
        ButtonKind::Outline,
        online && room && ready.is_some(),
    )
    .clicked()
        && let Some(target) = ready
    {
        let mut targets = show.osc_targets.clone();
        targets.push(target);
        edit = Some(Edit::SetOscTargets(targets));
        cx.view.scenes.sends.new_target = Default::default();
    }
    note(
        ui,
        "A target is an IP address and a UDP port; a new name each. A target that a scene sends to cannot be removed.",
        Token::Dim,
    );
    if let Some(edit) = edit {
        cx.transact(vec![edit]);
    }
}
