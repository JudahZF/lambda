//! The Screen panel (`docs/ui-design.md` §3): what belongs to this screen
//! and not to the show. "Screen" at the right end of the top bar opens it:
//! the display scale (§2.1) with its "Keep this size?" prompt, "Lock this
//! screen" and "Set a PIN…" (the surface lock, [`super::access`]), and the
//! engine readouts that the top bar has no room for: the DSP load, the
//! rate and the others. Each is local to this client, so every client has
//! all of it.

use egui::Ui;

use crate::app::{Cx, readout, readouts};
use crate::theme::widgets::{Hint as _, action, choice, note, popover_title, text};
use crate::theme::{DisplayScale, Role, Token, space};

/// The panel. Returns false to close it: after Lock.
pub fn panel(ui: &mut Ui, cx: &mut Cx<'_>) -> bool {
    popover_title(ui, "Screen", "This screen only");
    scale(ui, cx);
    rule(ui);
    let lock = &mut cx.view.surface;
    let mut open = true;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        if action(ui, "Lock this screen", true, false)
            .hint("Block every control until you unlock; meters run on")
            .clicked()
        {
            lock.lock();
            open = false;
        }
        let pin = if lock.draft.is_empty() {
            "Set a PIN…"
        } else {
            "Change the PIN…"
        };
        if action(ui, pin, true, cx.view.screen_pin).clicked() {
            cx.view.screen_pin = !cx.view.screen_pin;
            lock.entry.clear();
        }
    });
    if cx.view.screen_pin && super::access::pin_draft(ui, &mut cx.view.surface) {
        cx.view.screen_pin = false;
    }
    note(
        ui,
        "Lock blocks every control on this screen until you unlock it; meters run on. It guards \
         against a stray touch. It is not a security boundary.",
        Token::Dim,
    );
    rule(ui);
    readings(ui, cx);
    open
}

/// The display scale: every step, those that leave less than
/// [`DisplayScale::LEAST_WIDTH`] of the window faint, with one line that
/// says why. A change asks "Keep this size?" ([`scale_prompt`]).
fn scale(ui: &mut Ui, cx: &mut Cx<'_>) {
    text(ui, "Display scale", Role::Label, Token::Dim);
    // The window's width at a scale of 100 %.
    let pixels = ui.ctx().content_rect().width() * ui.ctx().zoom_factor();
    let offered: Vec<bool> = (DisplayScale::ALL.iter())
        .map(|scale| scale.fits(pixels) || *scale == cx.view.scale)
        .collect();
    let labels = DisplayScale::ALL.map(DisplayScale::word);
    let at = DisplayScale::ALL
        .iter()
        .position(|scale| *scale == cx.view.scale);
    if let Some(index) = choice(ui, &labels, at, offered.as_slice()) {
        let picked = DisplayScale::ALL[index];
        let before = cx
            .view
            .scale_trial
            .map_or(cx.view.scale, |(before, _)| before);
        cx.view.scale = picked;
        cx.view.scale_trial = (picked != before).then_some((before, cx.now));
    }
    let wider: Vec<&str> = (labels.iter().zip(&offered))
        .filter(|(_, offered)| !**offered)
        .map(|(label, _)| *label)
        .collect();
    let line = match wider.as_slice() {
        [] => None,
        [one] => Some(format!("{one} needs a wider window.")),
        [first @ .., last] => Some(format!(
            "{} and {last} need a wider window.",
            first.join(", ")
        )),
    };
    if let Some(line) = line {
        note(ui, &line, Token::Dim);
    }
}

/// A hairline across the panel.
fn rule(ui: &mut Ui) {
    ui.add_space(space::S4);
    ui.separator();
    ui.add_space(space::S4);
}

/// The engine readouts, two to a row: DSP, misses, underruns, a waiting
/// transaction, rate, block, latency and workers.
fn readings(ui: &mut Ui, cx: &Cx<'_>) {
    let cells = readouts(cx.mirror);
    if cells.is_empty() {
        text(ui, "No engine readings yet.", Role::Body, Token::Dim);
        return;
    }
    egui::Grid::new("screen-readouts")
        .num_columns(2)
        .spacing(egui::vec2(space::S24, space::S8))
        .show(ui, |ui| {
            for (index, (label, value, token)) in cells.iter().enumerate() {
                readout(ui, label, value, *token);
                if index % 2 == 1 {
                    ui.end_row();
                }
            }
        });
}

/// The time that the "Keep this size?" prompt waits before it goes back to
/// the scale before the change, in seconds.
const SCALE_TRIAL: f64 = 10.0;

/// "Keep this size?" after a change of the display scale, with Keep and Go
/// back. With no answer in [`SCALE_TRIAL`] seconds, or on Esc, it goes
/// back to the scale before the change.
pub fn scale_prompt(ctx: &egui::Context, cx: &mut Cx<'_>) {
    let Some((before, since)) = cx.view.scale_trial else {
        return;
    };
    let left = SCALE_TRIAL - (cx.now - since);
    if left <= 0.0 {
        cx.view.scale = before;
        cx.view.scale_trial = None;
        return;
    }
    let id = egui::Id::new("scale-prompt");
    let (answer, escape) = crate::theme::widgets::modal(ctx, id, 360.0, |ui| {
        popover_title(ui, "Keep this size?", cx.view.scale.word());
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a few seconds"
        )]
        let seconds = left.ceil() as u32;
        note(
            ui,
            &format!("Goes back to {} in {seconds} s.", before.word()),
            Token::Dim,
        );
        ui.horizontal(|ui| {
            use crate::theme::widgets::{ButtonKind, button};
            if button(ui, "Keep", ButtonKind::Primary, true).clicked() {
                Some(true)
            } else if button(ui, "Go back", ButtonKind::Outline, true).clicked() {
                Some(false)
            } else {
                None
            }
        })
        .inner
    });
    match answer {
        Some(true) => cx.view.scale_trial = None,
        Some(false) => {
            cx.view.scale = before;
            cx.view.scale_trial = None;
        }
        None if escape => {
            cx.view.scale = before;
            cx.view.scale_trial = None;
        }
        None => ctx.request_repaint_after(std::time::Duration::from_millis(250)),
    }
}
