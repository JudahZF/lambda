//! The preamp driver packages under "Preamp drivers": each installed
//! driver from the host report with its title, name and version, its state
//! in words and why it does not run, its counters, the switch, "Start
//! again" for a stopped one, and a text field for each of its settings.
//!
//! A driver is native code with the engine's rights (plan decision 2), so
//! "Turn on" needs a second click, as other consequential Setup actions do;
//! "Turn off" is one click. The first click arms the driver by its name and
//! its state, not by its row: a package that sorts in above it does not
//! take the second click, and a change of its state disarms it. Each is `HostChange::DriverOn`. A setting is
//! sent (`HostChange::DriverSetting`) when its field is committed: Enter,
//! or focus that leaves the field. Esc drops the draft. "Start again" is
//! `HostRequest::StartDriver`.

use egui::Ui;
use lambda_protocol::{
    DriverReport, DriverSettings, DriverState, HostChange, HostRequest, Request,
};

use super::host::{Armed, Group, outcome, send};
use super::{COLUMN, LABEL};
use crate::app::{Command, Cx};
use crate::theme::widgets::{action, cell, note, section, state, text, text_field, two_step};
use crate::theme::{Role, Token, space};

/// Lists the installed drivers, or says where a driver folder goes.
pub(super) fn list(ui: &mut Ui, cx: &mut Cx<'_>) {
    section(ui, "Preamp drivers");
    let drivers = cx
        .mirror
        .host()
        .map(|(report, _)| report.drivers.clone())
        .unwrap_or_default();
    if drivers.is_empty() {
        note(
            ui,
            "No driver is installed. To install one, copy its folder into <data directory>/preamp-drivers/.",
            Token::Dim,
        );
        return;
    }
    note(
        ui,
        "A driver is a program that runs with the engine's rights. Turn on only drivers that you trust.",
        Token::Dim,
    );
    let settings = cx
        .mirror
        .host_settings()
        .map(|settings| settings.drivers.clone())
        .unwrap_or_default();
    let armed = &mut cx.view.setup.host.armed;
    if let Some(Armed::DriverOn(name, state)) = armed
        && !(drivers.iter()).any(|driver| driver.name == *name && driver.state == *state)
    {
        *armed = None;
    }
    for driver in &drivers {
        let stored = settings.iter().find(|stored| stored.name == driver.name);
        ui.add_space(space::S4);
        row(ui, cx, driver, stored);
    }
    if matches!(cx.view.setup.host.armed, Some(Armed::DriverOn(..))) {
        note(
            ui,
            "Turning it on runs its program with the engine's rights. Esc cancels.",
            Token::Warn,
        );
    }
    outcome(ui, cx, Group::Drivers);
}

/// The state of a driver in words, with the colour of its dot.
const fn state_words(state: &DriverState) -> (&'static str, Token) {
    match state {
        DriverState::Off | DriverState::Changed => ("Off", Token::Faint),
        DriverState::Unusable(_) => ("Cannot run", Token::Fault),
        DriverState::Starting => ("Starting", Token::Warn),
        DriverState::Running => ("Running", Token::Success),
        DriverState::Stopped(_) => ("Stopped", Token::Fault),
    }
}

/// Why a driver does not run, in words. `None` while it is off by choice,
/// starts or runs.
fn reason(state: &DriverState) -> Option<String> {
    match state {
        DriverState::Changed => Some(
            "Changed since it was turned on: turn it on again to run the new files.".to_owned(),
        ),
        DriverState::Unusable(why) => Some(format!("Not for this platform or protocol: {why}.")),
        DriverState::Stopped(why) => Some(format!("Stopped: {why}.")),
        DriverState::Off | DriverState::Starting | DriverState::Running => None,
    }
}

/// The counters of a driver that are not 0 (the starts above 1), in
/// words, and true if one is a fault.
fn counters(driver: &DriverReport) -> Option<(String, bool)> {
    let mut parts = Vec::new();
    if driver.dropped > 0 {
        parts.push(format!("{} dropped", driver.dropped));
    }
    if driver.off_offer > 0 {
        parts.push(format!("{} gains off the offer", driver.off_offer));
    }
    let faults = !parts.is_empty();
    if driver.starts > 1 {
        parts.push(format!("started {} times", driver.starts));
    }
    (!parts.is_empty()).then(|| (parts.join(" · "), faults))
}

/// One driver: its names, state and switch, why it does not run, its
/// counters and its settings.
fn row(ui: &mut Ui, cx: &mut Cx<'_>, driver: &DriverReport, stored: Option<&DriverSettings>) {
    let name = &driver.name;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        let title = if driver.title.is_empty() {
            name
        } else {
            &driver.title
        };
        cell(ui, title, LABEL, Role::Body, Token::Text);
        text(
            ui,
            format!("{name} {}", driver.version).trim_end(),
            Role::Body,
            Token::Dim,
        );
    });
    // A driver whose turn-on failed (its package did not hash) reads
    // Stopped with the reason, and the settings do not have it on: it gets
    // "Turn on" again, not "Start again", which the host refuses.
    let on = match driver.state {
        DriverState::Off | DriverState::Changed => false,
        DriverState::Starting | DriverState::Running => true,
        DriverState::Stopped(_) | DriverState::Unusable(_) => {
            stored.is_some_and(|stored| stored.on.is_some())
        }
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        cell(ui, "", LABEL, Role::Body, Token::Dim);
        let (word, dot) = state_words(&driver.state);
        state(ui, dot, word, Token::Text);
        if on {
            if action(ui, "Turn off", cx.online, false).clicked() {
                let change = HostChange::DriverOn {
                    name: name.clone(),
                    on: false,
                };
                send(cx, Group::Drivers, vec![change]);
            }
        } else if two_step(
            ui,
            &mut cx.view.setup.host.armed,
            Armed::DriverOn(name.clone(), driver.state.clone()),
            "Turn on",
            "Confirm turn on",
            cx.online && !matches!(driver.state, DriverState::Unusable(_)),
        ) {
            let change = HostChange::DriverOn {
                name: name.clone(),
                on: true,
            };
            send(cx, Group::Drivers, vec![change]);
        }
        if on
            && matches!(driver.state, DriverState::Stopped(_))
            && action(ui, "Start again", cx.online, false).clicked()
        {
            cx.view.setup.host.sent = Some(Group::Drivers);
            cx.commands
                .push(Command::Request(Request::Host(HostRequest::StartDriver(
                    name.clone(),
                ))));
        }
    });
    if let Some(words) = reason(&driver.state) {
        note(ui, &words, Token::Warn);
    }
    if let Some((words, faults)) = counters(driver) {
        note(ui, &words, if faults { Token::Warn } else { Token::Dim });
    }
    // The manifest's settings, then stored values that it does not name
    // (a manifest that does not read, or an older version's key).
    let values = stored.map_or(&[][..], |stored| &stored.values[..]);
    let saved = |key: &str| {
        (values.iter())
            .find(|value| value.key == key)
            .map_or("", |value| value.value.as_str())
    };
    for entry in &driver.settings {
        setting(ui, cx, name, &entry.key, &entry.title, saved(&entry.key));
    }
    let named = |key: &str| driver.settings.iter().any(|entry| entry.key == key);
    for value in values.iter().filter(|value| !named(&value.key)) {
        setting(ui, cx, name, &value.key, &value.key, &value.value);
    }
}

/// A text field, labelled `title`, for the setting `key` of driver `name`.
/// Its draft is sent when the field is committed with a new text.
fn setting(ui: &mut Ui, cx: &mut Cx<'_>, name: &str, key: &str, title: &str, saved: &str) {
    let id = (name.to_owned(), key.to_owned());
    let drafts = &mut cx.view.setup.host.driver_values;
    let mut value = drafts.get(&id).cloned().unwrap_or_else(|| saved.to_owned());
    let field = ui
        .horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::S8;
            cell(ui, title, LABEL, Role::Body, Token::Dim);
            text_field(ui, &mut value, key, COLUMN - LABEL - space::S8)
        })
        .inner;
    if !field.lost_focus() {
        if value == saved {
            drafts.remove(&id);
        } else {
            drafts.insert(id, value);
        }
        return;
    }
    drafts.remove(&id);
    let escape = ui.input(|input| input.key_pressed(egui::Key::Escape));
    if !escape && value != saved {
        let change = HostChange::DriverSetting {
            name: name.to_owned(),
            key: key.to_owned(),
            value,
        };
        send(cx, Group::Drivers, vec![change]);
    }
}
