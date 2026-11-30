//! The Mackie Control surface on the Setup screen: its units from left to
//! right (one main unit and up to `MAX_EXTENDERS` extenders), each with its
//! state in words and its MIDI input and output, what the Rec buttons do,
//! and Apply, Cancel and Remove surface.
//!
//! The operator edits a draft: Edit opens a unit's port lists, the input
//! and the output are picked in any order and may have different names, and
//! "Add extender", "Move left", "Move right" and "Remove" change the units.
//! The draft stays until Apply makes it the host's settings (then it is the
//! same as the saved settings and goes) or Cancel drops it; a refused Apply
//! keeps it, with the reason. A port of the MIDI map or of another unit
//! cannot be picked: its switch is off and says why.

use egui::Ui;
use lambda_protocol::{
    HostChange, HostSettings, MAX_EXTENDERS, RecButton, SurfaceSettings, SurfaceState, SurfaceUnit,
};

use super::host::{Group, outcome, send};
use crate::app::{Armed, Cx};
use crate::theme::widgets::Hint as _;
use crate::theme::widgets::{
    action, cell, guard_note, list_row, note, state, text, toggle, two_step,
};
use crate::theme::{Role, Token, space};

/// The surface that the operator edits, while it differs from the host's.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SurfaceView {
    /// The draft; `None`: the host's settings.
    pub draft: Option<Draft>,
    /// The unit whose ports show, by place.
    pub editing: usize,
}

/// A surface draft: the units with the ports picked so far, and Rec.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Draft {
    /// The units, left to right.
    pub units: Vec<DraftUnit>,
    /// What the Rec buttons do.
    pub rec: RecButton,
}

/// One unit of a draft.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DraftUnit {
    /// The input, once picked.
    pub input: Option<String>,
    /// The output, once picked.
    pub output: Option<String>,
    /// True for an extender.
    pub extender: bool,
}

impl Draft {
    /// The draft of `saved`, or one main unit with no ports.
    fn of(saved: Option<&SurfaceSettings>) -> Self {
        let Some(saved) = saved else {
            return Self {
                units: vec![DraftUnit::default()],
                rec: RecButton::Off,
            };
        };
        Self {
            units: (saved.units.iter())
                .map(|unit| DraftUnit {
                    input: Some(unit.input.clone()),
                    output: Some(unit.output.clone()),
                    extender: unit.extender,
                })
                .collect(),
            rec: saved.rec,
        }
    }

    /// The settings, once every unit has both ports.
    fn settings(&self) -> Option<SurfaceSettings> {
        let units = self.units.iter().map(|unit| {
            Some(SurfaceUnit {
                input: unit.input.clone()?,
                output: unit.output.clone()?,
                extender: unit.extender,
            })
        });
        Some(SurfaceSettings {
            units: units.collect::<Option<_>>()?,
            rec: self.rec,
        })
    }
}

/// The dot, the word and the advice of a unit's state.
fn state_words(state: Option<&SurfaceState>) -> (Token, &'static str, Option<String>) {
    match state {
        None => (Token::Faint, "Not applied", None),
        Some(SurfaceState::Connected) => (Token::Success, "Connected", None),
        Some(SurfaceState::NoAnswer) => (
            Token::Warn,
            "No answer",
            Some("Check that the unit is on and set to Mackie Control (MCU) mode.".to_owned()),
        ),
        Some(SurfaceState::PortLost(port)) => (
            Token::Warn,
            "Port lost",
            Some(format!(
                "{port} is not found now. The engine tries it again."
            )),
        ),
    }
}

/// The ports of the unit in Edit, in a card of their own beside the units
/// ([`show`]): its input and output switches. They change the draft.
pub(super) fn unit_card(ui: &mut Ui, cx: &mut Cx<'_>) {
    let Some(settings) = cx.mirror.host_settings().cloned() else {
        text(ui, "Reading the host settings.", Role::Body, Token::Dim);
        return;
    };
    let saved = settings.surface.clone();
    let view = &mut cx.view.setup.surface;
    let mut draft = (view.draft.clone()).unwrap_or_else(|| Draft::of(saved.as_ref()));
    let editing = view.editing.min(draft.units.len().saturating_sub(1));
    unit_ports(ui, cx.online, &settings, &mut draft, editing);
    view.draft = (draft != Draft::of(saved.as_ref())).then_some(draft);
}

/// The units, Rec, Apply, Cancel and Remove surface.
pub(super) fn show(ui: &mut Ui, cx: &mut Cx<'_>) {
    let Some(settings) = cx.mirror.host_settings().cloned() else {
        text(ui, "Reading the host settings.", Role::Body, Token::Dim);
        return;
    };
    let report = (cx.mirror.host()).map_or_else(Vec::new, |(report, _)| report.surface.clone());
    let saved = settings.surface.clone();
    let online = cx.online;
    let view = &mut cx.view.setup.surface;
    let mut draft = (view.draft.clone()).unwrap_or_else(|| Draft::of(saved.as_ref()));
    view.editing = view.editing.min(draft.units.len().saturating_sub(1));
    if saved.is_none() && view.draft.is_none() {
        text(
            ui,
            "Off. Pick the ports of the main unit.",
            Role::Body,
            Token::Dim,
        );
    }
    let editing = view.editing;
    let change = units(
        ui,
        (online, &mut cx.view.armed),
        &draft,
        saved.as_ref(),
        &report,
        editing,
    );
    let view = &mut cx.view.setup.surface;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        // A cell, so the label is centred on the row as the choice is.
        cell(ui, "Rec buttons", super::LABEL, Role::Body, Token::Dim);
        let at = Some(usize::from(draft.rec == RecButton::Source));
        if let Some(index) = crate::theme::widgets::choice(ui, &["Off", "Source A/B"], at, online) {
            draft.rec = [RecButton::Off, RecButton::Source][index];
        }
    });
    match change {
        Some(Change::Edit(index)) => view.editing = index,
        Some(Change::Swap(left)) => {
            draft.units.swap(left, left + 1);
            view.editing = if view.editing == left { left + 1 } else { left };
        }
        Some(Change::Remove(index)) => {
            draft.units.remove(index);
        }
        Some(Change::Add) => {
            draft.units.push(DraftUnit {
                extender: true,
                ..DraftUnit::default()
            });
            view.editing = draft.units.len() - 1;
        }
        None => {}
    }
    view.draft = (draft != Draft::of(saved.as_ref())).then(|| draft.clone());
    let pending = view.draft.is_some();
    let complete = draft.settings();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        if action(ui, "Apply", online && pending && complete.is_some(), false).clicked() {
            let change = HostChange::Surface(complete.clone());
            send(cx, Group::Surface, vec![change]);
        }
        if action(ui, "Cancel", pending, false).clicked() {
            cx.view.setup.surface = SurfaceView::default();
        }
    });
    let armed = cx.view.armed == Some(Armed::RemoveSurface);
    if two_step(
        ui,
        &mut cx.view.armed,
        Armed::RemoveSurface,
        "Remove surface",
        "Confirm remove",
        online && saved.is_some(),
    ) {
        send(cx, Group::Surface, vec![HostChange::Surface(None)]);
        cx.view.setup.surface = SurfaceView::default();
    }
    guard_note(
        ui,
        "The faders, keys and lamps of the surface stop. The show does not change.",
        armed,
    );
    if pending && complete.is_none() {
        note(ui, "Pick an input and an output for each unit.", Token::Dim);
    }
    note(
        ui,
        "Mackie Control (MCU) and its XT extenders; HUI is not supported. One bank runs \
         across the units. Rec does nothing unless it is set to Source A/B: then it switches \
         a channel that has a source B patch.",
        Token::Dim,
    );
    outcome(ui, cx, Group::Surface);
}

/// The units of `draft`, left to right, each with the host's state while
/// the draft has it as `saved` does, its ports and its buttons, then "Add
/// extender". Gives the change that a click asks for.
fn units(
    ui: &mut Ui,
    (online, armed): (bool, &mut Option<Armed>),
    draft: &Draft,
    saved: Option<&SurfaceSettings>,
    report: &[SurfaceState],
    editing: usize,
) -> Option<Change> {
    let count = draft.units.len();
    let mut change = None;
    for (index, unit) in draft.units.iter().enumerate() {
        let applied = (saved.and_then(|saved| saved.units.get(index))).is_some_and(|saved| {
            Some(&saved.input) == unit.input.as_ref()
                && Some(&saved.output) == unit.output.as_ref()
                && saved.extender == unit.extender
        });
        let (dot, word, why) = state_words(report.get(index).filter(|_| applied));
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::S8;
            let kind = if unit.extender {
                "Extender"
            } else {
                "Main unit"
            };
            text(
                ui,
                format!("{} · {kind}", index + 1),
                Role::Body,
                Token::Text,
            );
            state(ui, dot, word, Token::Text);
        });
        let ports = format!(
            "{} → {}",
            unit.input.as_deref().unwrap_or("no input"),
            unit.output.as_deref().unwrap_or("no output"),
        );
        text(ui, ports, Role::Body, Token::Dim);
        if let Some(why) = why {
            note(ui, &why, Token::Warn);
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::S8;
            let on = index == editing;
            if toggle(ui, "Edit", online, on, Token::Accent, None).clicked() {
                change = Some(Change::Edit(index));
            }
            if action(ui, "Move left", online && index > 0, false).clicked() {
                change = Some(Change::Swap(index - 1));
            }
            if action(ui, "Move right", online && index + 1 < count, false).clicked() {
                change = Some(Change::Swap(index));
            }
            if unit.extender
                && two_step(
                    ui,
                    armed,
                    Armed::RemoveExtender(index),
                    "Remove",
                    "Confirm remove",
                    online,
                )
            {
                change = Some(Change::Remove(index));
            }
        });
        ui.add_space(space::S4);
    }
    let extenders = draft.units.iter().filter(|unit| unit.extender).count();
    let more = online && extenders < MAX_EXTENDERS;
    if action(ui, "Add extender", more, false)
        .hint("A Mackie Control XT: 8 more strips, at the right")
        .clicked()
    {
        change = Some(Change::Add);
    }
    change
}

/// The input and output switches of unit `editing` of `draft`. A port of
/// the MIDI map or of another unit is off.
fn unit_ports(
    ui: &mut Ui,
    online: bool,
    settings: &HostSettings,
    draft: &mut Draft,
    editing: usize,
) {
    let used = |pick: fn(&DraftUnit) -> &Option<String>| -> Vec<String> {
        (draft.units.iter().enumerate())
            .filter(|(index, _)| *index != editing)
            .filter_map(|(_, unit)| pick(unit).clone())
            .collect()
    };
    let (other_inputs, other_outputs) = (used(|unit| &unit.input), used(|unit| &unit.output));
    let Some(unit) = draft.units.get_mut(editing) else {
        return;
    };
    text(
        ui,
        format!("Unit {} input", editing + 1),
        Role::Body,
        Token::Dim,
    );
    let inputs = names(settings.midi_available.as_deref(), unit.input.as_deref());
    let taken = Taken {
        map: &settings.midi_inputs,
        units: &other_inputs,
    };
    if let Some(picked) = ports(ui, online, &inputs, unit.input.as_deref(), &taken) {
        unit.input = Some(picked);
    }
    text(
        ui,
        format!("Unit {} output", editing + 1),
        Role::Body,
        Token::Dim,
    );
    let listed = settings.midi_outputs_available.as_deref();
    let outputs = names(listed, unit.output.as_deref());
    let taken = Taken {
        map: &settings.midi_outputs,
        units: &other_outputs,
    };
    if let Some(picked) = ports(ui, online, &outputs, unit.output.as_deref(), &taken) {
        unit.output = Some(picked);
    }
}

/// A change to the units, made after they are drawn.
enum Change {
    /// Show the ports of this unit.
    Edit(usize),
    /// Swap this unit with the one at its right.
    Swap(usize),
    /// Remove this extender.
    Remove(usize),
    /// Add an extender at the right.
    Add,
}

/// The ports that another owner holds.
struct Taken<'a> {
    /// The ports of the MIDI map.
    map: &'a [String],
    /// The ports of the other units.
    units: &'a [String],
}

/// The ports to list: the ones that exist, then `set` if it is gone.
fn names(listed: Option<&[String]>, set: Option<&str>) -> Vec<String> {
    let mut names = listed.map(<[String]>::to_vec).unwrap_or_default();
    if let Some(set) = set
        && !names.iter().any(|name| name == set)
    {
        names.push(set.to_owned());
    }
    names
}

/// One list row per port, `current` picked; a port that is `taken` is
/// disabled and says why. Gives the port that the operator picked.
fn ports(
    ui: &mut Ui,
    online: bool,
    names: &[String],
    current: Option<&str>,
    taken: &Taken<'_>,
) -> Option<String> {
    if names.is_empty() {
        text(ui, "No MIDI ports found.", Role::Body, Token::Dim);
    }
    let mut picked = None;
    for name in names {
        let why = if taken.map.contains(name) {
            Some("A port of the MIDI map. Turn it off there first.")
        } else if taken.units.contains(name) {
            Some("Another unit of the surface uses this port.")
        } else {
            None
        };
        let on = current == Some(name.as_str());
        // The row shows the reason, or has it as its hover when it is cut.
        let response = list_row(ui, name, why.unwrap_or(""), on, online && why.is_none());
        if response.clicked() && !on {
            picked = Some(name.clone());
        }
    }
    picked
}
