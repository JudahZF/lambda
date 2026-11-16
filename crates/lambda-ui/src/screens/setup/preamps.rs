//! The remote preamps under "Audio and I/O": each target that the host's
//! backends know, with its inputs, whether the device answers, whether the
//! show has a preamp for it, and the owner switch; then the show's preamps
//! that no backend knows.
//!
//! The owner switch is a host setting (`HostChange::PreampOwner`, the whole
//! list): only the owner changes a preamp (decision 11). "Add to show"
//! adds a preamp with the device's true values, so nothing moves; Remove
//! takes it out of the show and its scenes, and the device keeps its
//! state.

use egui::Ui;
use lambda_model::{Edit, Preamp, PreampId, PreampValues, Show};
use lambda_protocol::HostChange;

use super::LABEL;
use super::host::{Group, outcome, send};
use crate::app::Cx;
use crate::screens::patch::io_label;
use crate::theme::widgets::{action, cell, note, text, toggle};
use crate::theme::{Role, Token, space};

/// Lists the preamp targets. Nothing without targets or preamps.
pub(super) fn list(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    let reports = cx
        .mirror
        .host()
        .map(|(report, _)| report.preamps.clone())
        .unwrap_or_default();
    let unknown: Vec<&Preamp> = show
        .preamps
        .iter()
        .filter(|preamp| !reports.iter().any(|report| report.target == preamp.target))
        .collect();
    if reports.is_empty() && unknown.is_empty() {
        return;
    }
    ui.add_space(space::S8);
    text(ui, "Preamps", Role::Title, Token::Text);
    let owners = cx
        .mirror
        .host_settings()
        .map(|settings| settings.preamp_owner.clone());
    for report in &reports {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::S8;
            cell(ui, &report.name, LABEL, Role::Body, Token::Text);
            let inputs: Vec<String> = (report.inputs.iter())
                .map(|input| io_label("In", *input, 1))
                .collect();
            let feeds = if inputs.is_empty() {
                "no input".to_owned()
            } else {
                inputs.join(", ")
            };
            text(ui, feeds, Role::Body, Token::Dim);
            if report.state.is_none() {
                text(ui, "Offline", Role::Body, Token::Warn);
            }
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::S8;
            cell(ui, "", LABEL, Role::Body, Token::Dim);
            if let Some(owners) = &owners {
                let owned = owners.contains(&report.target);
                if toggle(ui, "Owner", cx.online, owned, Token::Text, None)
                    .on_hover_text("This engine sets the gain, pad and phantom power")
                    .clicked()
                {
                    let mut next = owners.clone();
                    if owned {
                        next.retain(|target| *target != report.target);
                    } else {
                        next.push(report.target.clone());
                    }
                    send(cx, Group::Preamps, vec![HostChange::PreampOwner(next)]);
                }
            }
            match show.preamp_for(&report.target) {
                Some(preamp) => {
                    if action(ui, "Remove from show", cx.online, false).clicked() {
                        cx.transact(vec![Edit::RemovePreamp(preamp.id)]);
                    }
                }
                None => {
                    if action(ui, "Add to show", cx.online, false).clicked() {
                        cx.transact(vec![Edit::AddPreamp(Preamp {
                            id: PreampId::generate(),
                            target: report.target.clone(),
                            values: report.state.unwrap_or_else(PreampValues::default),
                            link: Vec::new(),
                        })]);
                    }
                }
            }
        });
    }
    for preamp in unknown {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::S8;
            cell(ui, "Preamp", LABEL, Role::Body, Token::Dim);
            text(
                ui,
                "Offline: no backend knows its input",
                Role::Body,
                Token::Warn,
            );
            if action(ui, "Remove from show", cx.online, false).clicked() {
                cx.transact(vec![Edit::RemovePreamp(preamp.id)]);
            }
        });
    }
    if owners.as_ref().is_some_and(Vec::is_empty) {
        note(
            ui,
            "No owner set: this engine does not change any preamp.",
            Token::Dim,
        );
    }
    outcome(ui, cx, Group::Preamps);
}
