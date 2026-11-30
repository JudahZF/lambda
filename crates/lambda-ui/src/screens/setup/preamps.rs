//! The remote preamps under "Audio and I/O": each target that the host's
//! backends know, with its inputs, whether the device answers, whether the
//! show has a preamp for it, and the owner switch; then the show's preamps
//! that no backend knows, a driver preamp with why.
//!
//! The owner switch is a host setting (`HostChange::PreampOwner`, the whole
//! list): only the owner changes a preamp (decision 11). "Add to show"
//! adds a preamp with the device's true values, so nothing moves; Remove
//! takes it out of the show and its scenes, and the device keeps its
//! state. An input whose offer the host refuses reads its fault and has no
//! "Add to show".
//!
//! A driver preamp has a link: the engine inputs that it feeds, which the
//! operator picks by their patch names (`Edit::SetPreampLink`). "Move to…"
//! gives any preamp a free target (`Edit::MovePreamp`), for example a spare
//! box; its line says what the move does before it is done.

use egui::Ui;
use lambda_model::{Edit, IoChannel, Preamp, PreampId, PreampTarget, Show};
use lambda_protocol::{DriverReport, HostChange, HostReport, OfferFault, PreampReport};

use super::host::{Group, outcome, send};
use crate::app::{Armed, Cx};
use crate::screens::patch::{active_backend, io_label, port_label, port_names};
use crate::screens::preamp::{driver_why, target_name};
use crate::theme::widgets::Hint as _;
use crate::theme::widgets::{
    action, action_toggle, guard_note, list_row, note, picker, text, two_step,
};
use crate::theme::{ROW, Role, Token, space};

/// The width of the link picker.
const PICKER: f32 = 160.0;

/// The pickers of the preamp list that are open.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PreampsView {
    /// The preamp whose link picker is open.
    pub link: Option<PreampId>,
    /// The preamp whose "Move to…" picker is open.
    pub moving: Option<PreampId>,
}

/// An offer fault in words.
const fn fault_text(fault: OfferFault) -> &'static str {
    match fault {
        OfferFault::NotFinite => "a value that is not a number",
        OfferFault::Order => "limits in the wrong order",
        OfferFault::Step => "a gain step that is not valid",
        OfferFault::Spans => "more than 8 gain spans",
        OfferFault::Values => "more than 512 gain values",
    }
}

/// Why the host refuses the offer of `report`'s target: the offer's own
/// check, or the driver's list of bad offers.
fn offer_fault(drivers: &[DriverReport], report: &PreampReport) -> Option<OfferFault> {
    report.offer.check().err().or_else(|| {
        let PreampTarget::Driver {
            driver,
            device,
            input,
        } = &report.target
        else {
            return None;
        };
        (drivers.iter())
            .filter(|report| report.name == *driver)
            .flat_map(|report| &report.bad_offers)
            .find(|bad| bad.device == *device && bad.input == *input)
            .map(|bad| bad.fault)
    })
}

/// Lists the preamp targets. Nothing without targets or preamps.
pub(super) fn list(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    let host = cx.mirror.host().map(|(report, _)| report.clone());
    let host = host.as_ref();
    let reports = host.map_or(&[][..], |host| host.preamps.as_slice());
    let drivers = host.map_or(&[][..], |host| host.drivers.as_slice());
    let unknown: Vec<&Preamp> = show
        .preamps
        .iter()
        .filter(|preamp| !reports.iter().any(|report| report.target == preamp.target))
        .collect();
    let bad: Vec<(String, OfferFault)> = (drivers.iter())
        .flat_map(|driver| {
            driver.bad_offers.iter().map(|bad| {
                let target = PreampTarget::Driver {
                    driver: driver.name.clone(),
                    device: bad.device.clone(),
                    input: bad.input,
                };
                (target, bad.fault)
            })
        })
        .filter(|(target, _)| !reports.iter().any(|report| report.target == *target))
        .map(|(target, fault)| (target_name(host, &target), fault))
        .collect();
    if reports.is_empty() && unknown.is_empty() && bad.is_empty() {
        text(
            ui,
            "No remote preamp: no backend knows one, and the show has none.",
            Role::Body,
            Token::Dim,
        );
        return;
    }
    let owners = cx
        .mirror
        .host_settings()
        .map(|settings| settings.preamp_owner.clone());
    for report in reports {
        target_rows(ui, cx, show, host, report, owners.as_deref());
    }
    for (name, fault) in &bad {
        text(ui, name, Role::Body, Token::Text);
        fault_note(ui, *fault);
    }
    for preamp in unknown {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::S8;
            text(
                ui,
                target_name(host, &preamp.target),
                Role::Body,
                Token::Text,
            );
            let why = driver_why(drivers, &preamp.target)
                .unwrap_or_else(|| "Offline: no backend knows its input".to_owned());
            text(ui, why, Role::Body, Token::Warn);
        });
        remove(ui, cx, preamp.id);
        preamp_rows(ui, cx, show, host, preamp);
    }
    if let Some(comp) = host.and_then(|host| host.compensation.as_ref()) {
        let mut parts = Vec::new();
        if comp.late > 0 {
            parts.push(format!("{} late ({} frames)", comp.late, comp.late_frames));
        }
        if comp.rejected > 0 {
            parts.push(format!("{} rejected reports", comp.rejected));
        }
        if !parts.is_empty() {
            note(
                ui,
                &format!("Gain compensation: {}.", parts.join(" · ")),
                Token::Warn,
            );
        }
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

/// The rows of one target that the host reports: its name, inputs and
/// whether it answers; the owner switch and "Add to show" or "Remove from
/// show"; a refused offer; and the rows of its preamp in the show.
fn target_rows(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    host: Option<&HostReport>,
    report: &PreampReport,
    owners: Option<&[PreampTarget]>,
) {
    let drivers = host.map_or(&[][..], |host| host.drivers.as_slice());
    let fault = offer_fault(drivers, report);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        text(
            ui,
            target_name(host, &report.target),
            Role::Body,
            Token::Text,
        );
        // A driver preamp's link row shows what it feeds.
        if !matches!(report.target, PreampTarget::Driver { .. }) {
            let inputs: Vec<String> = (report.inputs.iter())
                .map(|input| io_label(crate::screens::patch::Port::In, *input, 1))
                .collect();
            let feeds = if inputs.is_empty() {
                "no input".to_owned()
            } else {
                inputs.join(", ")
            };
            text(ui, feeds, Role::Body, Token::Dim);
        }
        if report.state.is_none() {
            text(ui, "Offline", Role::Body, Token::Warn);
        }
    });
    let preamp = show.preamp_for(&report.target);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        if let Some(owners) = owners {
            let owned = owners.contains(&report.target);
            // As high as "Move to…" beside it: one height for the row.
            if action_toggle(ui, "Owner", cx.online, owned, Token::Text)
                .hint("This engine sets the gain, pad and phantom power")
                .clicked()
            {
                let mut next = owners.to_vec();
                if owned {
                    next.retain(|target| *target != report.target);
                } else {
                    next.push(report.target.clone());
                }
                send(cx, Group::Preamps, vec![HostChange::PreampOwner(next)]);
            }
        }
        match (preamp, fault) {
            (Some(preamp), _) => {
                // "Move to…" on the same row, so the row's actions line up.
                let moving = cx.view.setup.preamps.moving == Some(preamp.id);
                if action(ui, "Move to…", cx.online, moving)
                    .hint("Give this preamp another input, for example of a spare box")
                    .clicked()
                {
                    cx.view.setup.preamps.moving = (!moving).then_some(preamp.id);
                }
            }
            (None, Some(_)) => {}
            (None, None) => {
                if action(ui, "Add to show", cx.online, false).clicked() {
                    cx.transact(vec![Edit::AddPreamp(Preamp {
                        id: PreampId::generate(),
                        target: report.target.clone(),
                        values: report.state.unwrap_or_default(),
                        link: Vec::new(),
                    })]);
                }
            }
        }
    });
    if let Some(fault) = fault {
        fault_note(ui, fault);
    }
    if let Some(preamp) = preamp {
        remove(ui, cx, preamp.id);
        preamp_rows(ui, cx, show, host, preamp);
    }
}

/// "Remove from show" on a second tap, with what it does: on a line of its
/// own, away from the row's other actions.
fn remove(ui: &mut Ui, cx: &mut Cx<'_>, preamp: PreampId) {
    let this = Armed::RemovePreamp(preamp);
    let armed = cx.view.armed.as_ref() == Some(&this);
    if two_step(
        ui,
        &mut cx.view.armed,
        this,
        "Remove from show",
        "Confirm remove",
        cx.online,
    ) {
        cx.transact(vec![Edit::RemovePreamp(preamp)]);
    }
    guard_note(
        ui,
        "Its scenes forget it, and this engine stops changing it. The device keeps its gain.",
        armed,
    );
}

/// The line of an input whose offer the host refuses.
fn fault_note(ui: &mut Ui, fault: OfferFault) {
    let words = format!(
        "Its offer has {}: it takes no value and cannot be added.",
        fault_text(fault)
    );
    note(ui, &words, Token::Warn);
}

/// The rows of a preamp of the show: the link of a driver preamp, and the
/// inputs to move it to while "Move to…" is on.
fn preamp_rows(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    host: Option<&HostReport>,
    preamp: &Preamp,
) {
    if matches!(preamp.target, PreampTarget::Driver { .. }) {
        link_rows(ui, cx, show, host, preamp);
    }
    let moving = cx.view.setup.preamps.moving == Some(preamp.id);
    if !moving {
        return;
    }
    note(
        ui,
        "Lambda then owns the input of the new device and sends gain and pad; 48 V stays as the box has it.",
        Token::Warn,
    );
    // A free target: no preamp names it, its offer is good, and it can
    // take the preamp's link.
    let reports = host.map_or(&[][..], |host| host.preamps.as_slice());
    let drivers = host.map_or(&[][..], |host| host.drivers.as_slice());
    let free: Vec<&PreampReport> = (reports.iter())
        .filter(|report| show.preamp_for(&report.target).is_none())
        .filter(|report| offer_fault(drivers, report).is_none())
        .filter(|report| {
            preamp.link.is_empty() || matches!(report.target, PreampTarget::Driver { .. })
        })
        .collect();
    if free.is_empty() {
        note(ui, "No free input to move to.", Token::Dim);
        return;
    }
    ui.spacing_mut().item_spacing.y = 0.0;
    for report in free {
        let detail = if report.state.is_none() {
            "Offline"
        } else {
            ""
        };
        let name = target_name(host, &report.target);
        if list_row(ui, &name, detail, false, cx.online).clicked() {
            cx.view.setup.preamps.moving = None;
            cx.transact(vec![Edit::MovePreamp {
                preamp: preamp.id,
                target: report.target.clone(),
            }]);
        }
    }
    ui.spacing_mut().item_spacing.y = space::S4;
}

/// The link of a driver preamp: a picker with the linked inputs, the hint
/// while it is empty, and the engine inputs by their patch names while the
/// picker is open. A click on an input adds it to the link or takes it
/// out.
fn link_rows(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    host: Option<&HostReport>,
    preamp: &Preamp,
) {
    let caps = cx.mirror.capabilities();
    let (names, _) = port_names(show, caps);
    let label = |input: IoChannel| port_label(crate::screens::patch::Port::In, input, 1, names);
    let open = cx.view.setup.preamps.link == Some(preamp.id);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        text(ui, "Feeds", Role::Body, Token::Dim);
        let (value, token) = if preamp.link.is_empty() {
            ("Not linked".to_owned(), Token::Dim)
        } else {
            let inputs: Vec<String> = preamp.link.iter().map(|input| label(*input)).collect();
            (inputs.join(", "), Token::Text)
        };
        if picker(ui, &value, token, PICKER).clicked() {
            cx.view.setup.preamps.link = (!open).then_some(preamp.id);
        }
    });
    if preamp.link.is_empty() {
        note(
            ui,
            "Link it to the input that carries its audio.",
            Token::Warn,
        );
    }
    if !open {
        return;
    }
    let inputs = active_backend(show, caps).map_or(0, |backend| backend.inputs);
    if inputs == 0 {
        note(ui, "The engine reports no inputs.", Token::Dim);
        return;
    }
    egui::ScrollArea::vertical()
        .id_salt(("preamp-link", preamp.id))
        .max_height(ROW * 6.0)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for input in (0..inputs).map(IoChannel) {
                let other = (show.preamps.iter())
                    .find(|other| other.id != preamp.id && other.link.contains(&input));
                let detail = match other {
                    Some(other) => format!("linked to {}", target_name(host, &other.target)),
                    None => (show.patch.inputs.iter())
                        .filter(|patch| patch.input == input)
                        .filter_map(|patch| show.channel(patch.channel).ok())
                        .map(|channel| channel.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                };
                let linked = preamp.link.contains(&input);
                if list_row(ui, &label(input), &detail, linked, cx.online).clicked() {
                    let mut link = preamp.link.clone();
                    if linked {
                        link.retain(|other| *other != input);
                    } else {
                        link.push(input);
                    }
                    cx.transact(vec![Edit::SetPreampLink {
                        preamp: preamp.id,
                        link,
                    }]);
                }
            }
        });
}
