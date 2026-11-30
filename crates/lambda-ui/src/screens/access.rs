//! What this client may do: its access, and the surface lock.
//!
//! The engine checks every request of a remote client against its access;
//! the UI follows the access so that the operator sees what works
//! (`docs/remote-control.md`, "Client access"):
//!
//! - View: no control works (the frame is not `online`), a banner says
//!   "View only", and a hover over the screen says why.
//! - Mix: the mixer and the meters only, always in the mix of one of its
//!   buses. The engine refuses what the mixer still offers outside the mix.
//!
//! The surface lock blocks every control of this UI until the operator
//! unlocks it, with an optional PIN that only this UI keeps. Meters run on.
//! It guards against a stray touch; it is not a security boundary.

use egui::{Id, Rect, Ui};
use lambda_model::StripRef;
use lambda_protocol::Access;

use crate::app::{HostNotice, NoticeLevel, Screen, View};
use crate::mirror::Mirror;
use crate::theme::widgets::{action, modal, note, text, toggle};
use crate::theme::{Role, Token, space};

/// The width of the lock dialog.
const LOCK_WIDTH: f32 = 420.0;

/// The surface lock, and the PIN draft for the next lock.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SurfaceLock {
    /// The PIN for the next lock. Empty: none.
    pub draft: String,
    /// The lock, while the surface is locked.
    pub locked: Option<Locked>,
}

/// A locked surface.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Locked {
    /// The PIN that unlocks it. `None`: two presses of Unlock do.
    pin: Option<String>,
    /// The PIN as typed.
    entry: String,
    /// True after a wrong PIN.
    wrong: bool,
    /// True after the first press of Unlock without a PIN.
    armed: bool,
}

impl SurfaceLock {
    /// True while the surface is locked.
    pub const fn is_locked(&self) -> bool {
        self.locked.is_some()
    }

    /// Locks the surface, with the PIN draft if there is one.
    pub fn lock(&mut self) {
        let pin = std::mem::take(&mut self.draft);
        self.locked = Some(Locked {
            pin: (!pin.is_empty()).then_some(pin),
            ..Locked::default()
        });
    }
}

/// True if a client with `access` has `screen`: a mix client has the
/// mixer, the meters and Connect; only a full client has Network, which
/// changes the Tunnel routes of this machine.
pub const fn shows(access: &Access, screen: Screen) -> bool {
    match access {
        Access::Full => true,
        Access::View => !matches!(screen, Screen::Network),
        Access::Mix(_) => matches!(screen, Screen::Mixer | Screen::Meters | Screen::Connect),
    }
}

/// True if this frame's controls may change the engine: the surface is
/// not locked, and the client does not only view.
pub const fn may_change(access: &Access, lock: &SurfaceLock) -> bool {
    !lock.is_locked() && !matches!(access, Access::View)
}

/// Keeps a mix client in the mix of one of its buses (the first that the
/// show holds, unless it is in one already) and on a screen that it has.
/// While locked, no overlay stays open.
pub fn follow(view: &mut View, mirror: &Mirror) {
    if view.surface.is_locked() {
        view.overlay = None;
    }
    let access = mirror.access();
    if !shows(access, view.screen) {
        view.screen = Screen::Mixer;
    }
    let (Access::Mix(buses), Some(show)) = (access, mirror.show()) else {
        return;
    };
    let in_mix = matches!(view.mix, Some(StripRef::Bus(bus)) if buses.contains(&bus));
    if !in_mix {
        view.mix = (buses.iter())
            .find(|bus| show.bus(**bus).is_ok())
            .map(|bus| StripRef::Bus(*bus));
    }
    view.group_mix = None;
}

/// What `access` lets a client do, in words, with the names of its buses
/// in `show`.
pub fn words(access: &Access, show: Option<&lambda_model::Show>) -> String {
    match access {
        Access::Full => "full control".into(),
        Access::View => "view only".into(),
        Access::Mix(buses) => {
            let names: Vec<&str> = (buses.iter())
                .map(|bus| {
                    show.and_then(|show| show.bus(*bus).ok())
                        .map_or("a bus that the show does not have", |bus| bus.name.as_str())
                })
                .collect();
            format!("the mix of {}", names.join(", "))
        }
    }
}

/// The access picker: Full, View, and a switch for each bus of `show`
/// (a mix of the buses that are on). A bus switch turns a full or view
/// pick into the mix of that bus; the last bus off is View again. Returns
/// the new access when the operator picks one. Without a show, no buses.
pub fn pick_access(
    ui: &mut Ui,
    access: &Access,
    show: Option<&lambda_model::Show>,
    enabled: bool,
) -> Option<Access> {
    let mut picked = None;
    let choices = [Access::Full, Access::View];
    let at = choices.iter().position(|choice| choice == access);
    if let Some(index) = crate::theme::widgets::choice(ui, &["Full", "View"], at, enabled) {
        picked = Some(choices[index].clone());
    }
    let Some(show) = show.filter(|show| !show.buses.is_empty()) else {
        return picked;
    };
    text(ui, "Or the mix of", Role::Label, Token::Dim);
    let mixed: &[lambda_model::BusId] = match access {
        Access::Mix(buses) => buses,
        Access::Full | Access::View => &[],
    };
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = space::S4;
        for bus in &show.buses {
            let on = mixed.contains(&bus.id);
            if toggle(ui, &bus.name, enabled, on, Token::Info, None).clicked() {
                let mut buses: Vec<_> = (mixed.iter().copied())
                    .filter(|id| *id != bus.id && show.bus(*id).is_ok())
                    .collect();
                if !on {
                    buses.push(bus.id);
                }
                picked = Some(if buses.is_empty() {
                    Access::View
                } else {
                    Access::Mix(buses)
                });
            }
        }
    });
    picked
}

/// Why this client's access refuses `request`, in words: "View access
/// cannot `what`". `None` when the access allows it. A control that sends
/// `request` is off with this reason, not "Offline".
pub fn refused(access: &Access, request: &lambda_protocol::Request, what: &str) -> Option<String> {
    let role = match access {
        Access::Full => return None,
        Access::Mix(_) => "Mix",
        Access::View => "View",
    };
    (!access.allows(request)).then(|| format!("{role} access cannot {what}"))
}

/// The banner of a client that only views.
pub fn banner(access: &Access) -> Option<HostNotice> {
    matches!(access, Access::View).then(|| HostNotice {
        level: NoticeLevel::Warn,
        title: "View only",
        message: "This client can see the show and meters but cannot change them.".into(),
        actions: Vec::new(),
    })
}

/// Says why no control works, at the pointer, when it rests over `screen`
/// of a client that only views.
pub fn view_hint(ctx: &egui::Context, screen: Rect, access: &Access) {
    let resting = ctx.input(|input| input.pointer.time_since_last_movement() > 0.5);
    let over = ctx
        .pointer_hover_pos()
        .is_some_and(|at| screen.contains(at));
    if matches!(access, Access::View) && resting && over {
        egui::Tooltip::always_open(
            ctx.clone(),
            egui::LayerId::background(),
            Id::new("view-only"),
            egui::PopupAnchor::Pointer,
        )
        .gap(12.0)
        .show(|ui| {
            text(
                ui,
                "View only: a client with full control can change this client's access in Setup, Clients.",
                Role::Body,
                Token::Text,
            );
        });
    }
}

/// The PIN of the next lock, in the Screen panel ([`crate::screens::screen`]):
/// a hidden field as wide as the panel. Empty: no PIN, and two presses of
/// Unlock unlock.
pub fn pin_draft(ui: &mut Ui, lock: &mut SurfaceLock) {
    pin_field(ui, &mut lock.draft, "PIN for the next lock (optional)");
    note(
        ui,
        "Only this screen keeps the PIN. With no PIN, Unlock takes two presses.",
        Token::Dim,
    );
}

/// A hidden text field for a PIN, [`crate::theme::ROW`] high and as wide
/// as its place.
fn pin_field(ui: &mut Ui, value: &mut String, hint: &str) -> egui::Response {
    let margin = crate::theme::widgets::field_margin(ui);
    ui.add(
        egui::TextEdit::singleline(value)
            .password(true)
            .font(Role::Body.font())
            .hint_text(
                egui::RichText::new(hint)
                    .font(Role::Body.font())
                    .color(Token::Faint.color()),
            )
            .margin(margin)
            .desired_width(ui.available_width()),
    )
}

/// While the surface is locked, a modal over the whole UI: "Locked", and
/// Unlock. The UI under it takes no pointer input and no focus.
pub fn show_lock(ctx: &egui::Context, lock: &mut SurfaceLock) {
    let Some(locked) = &mut lock.locked else {
        return;
    };
    let mut unlock = false;
    // Esc does not unlock.
    let _ = modal(ctx, Id::new("surface-lock"), LOCK_WIDTH, |ui| {
        text(ui, "This screen is locked", Role::Title, Token::Text);
        note(
            ui,
            if locked.pin.is_some() {
                "Enter the PIN to unlock. The audio is not affected."
            } else {
                "Press Unlock twice to unlock. The audio is not affected."
            },
            Token::Dim,
        );
        ui.add_space(space::S8);
        if let Some(pin) = &locked.pin {
            let field = pin_field(ui, &mut locked.entry, "PIN");
            if !field.has_focus() && !field.lost_focus() {
                field.request_focus();
            }
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            ui.add_space(space::S8);
            if action(ui, "Unlock", true, false).clicked() || enter {
                unlock = locked.entry == *pin;
                locked.wrong = !unlock;
                locked.entry.clear();
            }
            if locked.wrong {
                note(ui, "Wrong PIN.", Token::Warn);
            }
        } else {
            let label = if locked.armed {
                "Press again to unlock"
            } else {
                "Unlock"
            };
            if action(ui, label, true, locked.armed).clicked() {
                unlock = locked.armed;
                locked.armed = true;
            }
        }
    });
    if unlock {
        lock.locked = None;
    }
}
