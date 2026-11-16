//! Remote preamps on the strip page and the mixer column.
//!
//! A channel's preamp is the one of the input of its active source: the
//! host report says which engine inputs each known target feeds, a driver
//! preamp's link in the show names them too, and the show holds at most
//! one preamp per target. A stereo channel uses the preamp of its first
//! input. The values shown are the device's true values from the host
//! report, also a gain that is not one of the offered steps; offline, the
//! show's values, faint.
//!
//! A driver preamp that the host does not report stays in the show and
//! reads why ([`driver_why`]): its driver is not installed, does not run,
//! or does not find the device.
//!
//! Only the owner changes a preamp (decision 11). Elsewhere the part is
//! read-only and the channel's trim is the control.
//!
//! The analogue gain, the gain compensation offset of the input (plan F2:
//! the opposite of the steps that another controller made, shown while it
//! is not 0) and the channel's trim are three separate values. "Clear
//! compensation" makes the gain now the reference
//! (`HostRequest::ClearCompensation`). Phantom power needs a
//! held press of [`HOLD`] seconds, with its progress on the button; a
//! click alone does nothing (decision 10). The press counts only while the
//! pointer stays on the button: leaving it cancels the press. A key never
//! holds it. The held press sends one phantom edit as a transaction of its
//! own, the only change that makes the host switch phantom power.
//!
//! The host switches no phantom power for a show load, a recall or an
//! ownership change: while the device's differs from the show's, the part
//! reads "48 V differs", and the held press applies the show's value.
//! "Keep the device's 48 V" sets the show to the device's value instead,
//! which switches nothing. A value that the device has not confirmed reads
//! "Not confirmed".

use egui::{Id, Pos2, Rect, Sense, Ui, UiBuilder, Vec2};
use lambda_model::{
    Channel, Edit, IoChannel, Preamp, PreampTarget, PreampValue, PreampValues, Show, StripRef,
};
use lambda_protocol::{
    CompensationReport, DriverReport, DriverState, HostReport, HostRequest, PreampOffer,
    PreampReport, Request,
};

use crate::app::{Command, Cx};
use crate::theme::widgets::{ButtonKind, button, note, paint_text, text, toggle, toggle_at};
use crate::theme::{ROW, Role, Token, radius, space};

/// How long phantom power needs a press, in seconds.
pub const HOLD: f64 = 1.0;

/// The high-pass frequencies that − and + step through, Hz. A device's
/// range limits them.
const HIGH_PASS_STEPS: [f32; 13] = [
    20.0, 30.0, 40.0, 50.0, 60.0, 80.0, 100.0, 120.0, 150.0, 200.0, 250.0, 300.0, 400.0,
];

/// The width of a row label, as on the input popout.
const LABEL: f32 = 96.0;

/// The preamp of a channel, as the strip page shows it.
pub struct ChannelPreamp<'a> {
    /// The show's preamp.
    pub preamp: &'a Preamp,
    /// The host's report of its target.
    pub report: &'a PreampReport,
    /// The channels that the input feeds, this one too.
    pub channels: usize,
    /// The channel's input.
    pub input: IoChannel,
    /// The gain compensation offset of the input, dB. `None`: 0.
    pub offset: Option<f32>,
}

impl ChannelPreamp<'_> {
    /// True if the device answers.
    pub const fn online(&self) -> bool {
        self.report.state.is_some()
    }

    /// The values to show: the device's, or the show's while offline.
    pub fn values(&self) -> PreampValues {
        self.report.state.unwrap_or(self.preamp.values)
    }
}

/// The first engine input of a channel's active source.
fn active_input(show: &Show, channel: &Channel) -> Option<IoChannel> {
    show.patch
        .inputs
        .iter()
        .find(|input| input.channel == channel.id && input.side == channel.source)
        .map(|input| input.input)
}

/// True if `preamp`, with its target's `report`, feeds `input`: the host
/// says so, or the preamp's link names it.
fn feeds(preamp: &Preamp, report: &PreampReport, input: IoChannel) -> bool {
    report.inputs.contains(&input) || preamp.link.contains(&input)
}

/// The preamp of `channel`'s active source, if its input has one that the
/// host reports, with the input's offset from `compensation`.
pub fn of_channel<'a>(
    show: &'a Show,
    reports: &'a [PreampReport],
    compensation: Option<&CompensationReport>,
    channel: &Channel,
) -> Option<ChannelPreamp<'a>> {
    let input = active_input(show, channel)?;
    let (preamp, report) = reports.iter().find_map(|report| {
        let preamp = show.preamp_for(&report.target)?;
        feeds(preamp, report, input).then_some((preamp, report))
    })?;
    let channels = show
        .channels
        .iter()
        .filter(|other| active_input(show, other).is_some_and(|io| feeds(preamp, report, io)))
        .count();
    let offset = compensation
        .and_then(|report| report.offsets.iter().find(|offset| offset.input == input))
        .map(|offset| offset.db);
    Some(ChannelPreamp {
        preamp,
        report,
        channels,
        input,
        offset,
    })
}

/// The driver preamp that `channel`'s input links to while the host reports
/// no target for it, and why.
fn away<'a>(
    show: &'a Show,
    host: Option<&HostReport>,
    channel: &Channel,
) -> Option<(&'a Preamp, String)> {
    let input = active_input(show, channel)?;
    let preamp = show
        .preamps
        .iter()
        .find(|preamp| preamp.link.contains(&input))?;
    let drivers = host.map_or(&[][..], |host| host.drivers.as_slice());
    Some((preamp, driver_why(drivers, &preamp.target)?))
}

/// Why the host has no report of a driver `target`, in words: "Driver
/// ah-dt is not installed", "is off" (also changed since it was turned
/// on), "cannot run here", "is starting", "has stopped", or, while it runs,
/// "does not find" the device. `None` for a target of another kind.
pub fn driver_why(drivers: &[DriverReport], target: &PreampTarget) -> Option<String> {
    let PreampTarget::Driver { driver, device, .. } = target else {
        return None;
    };
    let state = match drivers.iter().find(|report| report.name == *driver) {
        None => "is not installed",
        Some(report) => match report.state {
            DriverState::Off | DriverState::Changed => "is off",
            DriverState::Unusable(_) => "cannot run here",
            DriverState::Starting => "is starting",
            DriverState::Stopped(_) => "has stopped",
            DriverState::Running => return Some(format!("Driver {driver} does not find {device}")),
        },
    };
    Some(format!("Driver {driver} {state}"))
}

/// The name of a preamp target: the host's name, after the driver's title
/// for a driver target (`Example · Box 1 · In 3`). A target that the host
/// does not report: a driver's name, device ID and input
/// (`ah-dt · 1234 · In 3`), else "Preamp".
pub fn target_name(host: Option<&HostReport>, target: &PreampTarget) -> String {
    let report = host.and_then(|host| host.preamps.iter().find(|report| report.target == *target));
    let PreampTarget::Driver {
        driver,
        device,
        input,
    } = target
    else {
        return report.map_or_else(|| "Preamp".to_owned(), |report| report.name.clone());
    };
    let title = host
        .and_then(|host| host.drivers.iter().find(|report| report.name == *driver))
        .map(|report| report.title.as_str())
        .filter(|title| !title.is_empty())
        .unwrap_or(driver);
    match report {
        Some(report) => format!("{title} · {}", report.name),
        None => format!("{title} · {device} · In {}", u32::from(*input) + 1),
    }
}

/// A gain in words: `39.6 dB`.
pub fn gain_text(db: f32) -> String {
    format!("{db:.1} dB")
}

/// The gain next to `db` in the device's steps, one step up or down.
fn gain_step(offer: &PreampOffer, db: f32, up: bool) -> Option<f32> {
    let steps = offer.gain_steps();
    let (index, _) = (steps.iter().enumerate())
        .min_by(|(_, a), (_, b)| (*a - db).abs().total_cmp(&(*b - db).abs()))?;
    let next = if up {
        index.checked_add(1)?
    } else {
        index.checked_sub(1)?
    };
    steps.get(next).copied()
}

/// The high-pass frequency next to `hz`, one step up or down, inside the
/// device's range.
fn high_pass_step(offer: &PreampOffer, hz: f32, up: bool) -> Option<f32> {
    let range = offer.high_pass?;
    let mut inside = HIGH_PASS_STEPS
        .into_iter()
        .filter(|step| (range.min_hz..=range.max_hz).contains(step));
    if up {
        inside.find(|step| *step > hz + 0.5)
    } else {
        inside.rfind(|step| *step < hz - 0.5)
    }
}

/// Draws the preamp part of the strip page at `at`, `width` wide, for a
/// channel. Returns the top of what comes under it. A bus has no part.
pub fn part(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    strip: StripRef,
    at: Pos2,
    width: f32,
) -> f32 {
    let StripRef::Channel(id) = strip else {
        return at.y;
    };
    let Ok(channel) = show.channel(id) else {
        return at.y;
    };
    let host = cx.mirror.host().map(|(report, _)| report);
    let reports = host.map_or(&[][..], |report| report.preamps.as_slice());
    let compensation = host.and_then(|report| report.compensation.as_ref());
    let found = of_channel(show, reports, compensation, channel);
    let rect = Rect::from_min_size(at, Vec2::new(width, 4.0 * ROW + space::S8));
    let mut inner = ui.new_child(UiBuilder::new().max_rect(rect));
    inner.spacing_mut().item_spacing = Vec2::new(space::S4, space::S4);
    match (found, away(show, host, channel)) {
        (Some(found), _) => controls(&mut inner, cx, &found, channel.trim_db),
        (None, Some((preamp, why))) => {
            let name = target_name(host, &preamp.target);
            away_rows(&mut inner, &name, preamp, &why, channel.trim_db);
        }
        (None, None) => {
            inner.horizontal(|ui| {
                label(ui, "Preamp");
                text(ui, "Digital trim only", Role::Body, Token::Dim);
            });
        }
    }
    inner.min_rect().bottom() + space::S10
}

/// The rows of a driver preamp that the host does not report: its name and
/// why, the show's values in words, faint, and the trim.
fn away_rows(ui: &mut Ui, name: &str, preamp: &Preamp, why: &str, trim_db: f32) {
    ui.horizontal(|ui| {
        label(ui, "Preamp");
        text(ui, name, Role::Body, Token::Text);
        text(ui, why, Role::Body, Token::Warn);
    });
    let values = preamp.values;
    let words = [
        PreampValue::Gain(values.gain_db),
        PreampValue::Pad(values.pad),
        PreampValue::Phantom(values.phantom),
    ]
    .map(value_text)
    .join(", ");
    ui.horizontal(|ui| {
        label(ui, "Show");
        text(ui, words, Role::Body, Token::Faint);
    });
    ui.horizontal(|ui| {
        label(ui, "Trim");
        text(ui, offset_text(trim_db), Role::Mono, Token::Text);
    });
    note(
        ui,
        "The show keeps this preamp and its values. Use the channel's trim here.",
        Token::Dim,
    );
}

fn label(ui: &mut Ui, words: &str) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(LABEL, ROW), Sense::hover());
    paint_text(
        ui,
        rect.left_center(),
        egui::Align2::LEFT_CENTER,
        words,
        Role::Body,
        Token::Dim,
        rect.width(),
    );
}

/// A gain change in words: `+6.0 dB`, `−3.0 dB`.
pub fn offset_text(db: f32) -> String {
    if db < 0.0 {
        format!("−{:.1} dB", -db)
    } else {
        format!("+{db:.1} dB")
    }
}

/// The title row, the value row, the compensation and trim row and the
/// note of a channel's preamp.
fn controls(ui: &mut Ui, cx: &mut Cx<'_>, found: &ChannelPreamp<'_>, trim_db: f32) {
    let report = found.report;
    let preamp = found.preamp;
    let online = found.online();
    let enabled = cx.online && online && report.owner;
    let values = found.values();
    let value_token = if online { Token::Text } else { Token::Faint };
    let name = target_name(cx.mirror.host().map(|(host, _)| host), &report.target);
    ui.horizontal(|ui| {
        label(ui, "Preamp");
        text(ui, name, Role::Body, Token::Text);
        if !online {
            text(ui, "Offline", Role::Body, Token::Warn);
        } else if !report.owner {
            text(ui, "Read-only", Role::Body, Token::Dim);
        }
        if found.channels > 1 {
            let words = format!("Shared: this input feeds {} channels", found.channels);
            text(ui, words, Role::Body, Token::Dim);
        }
    });
    let set = |cx: &mut Cx<'_>, value| {
        cx.transact(vec![Edit::SetPreamp {
            preamp: preamp.id,
            value,
        }]);
    };
    ui.horizontal(|ui| {
        label(ui, "Gain");
        let offer = &report.offer;
        if !offer.gain.is_empty() {
            let gain = preamp.values.gain_db;
            if let Some(db) = step_button(ui, "−", gain_step(offer, gain, false), enabled) {
                set(cx, PreampValue::Gain(db));
            }
            text(ui, gain_text(values.gain_db), Role::Mono, value_token);
            if let Some(db) = step_button(ui, "+", gain_step(offer, gain, true), enabled) {
                set(cx, PreampValue::Gain(db));
            }
        }
        ui.add_space(space::S8);
        if offer.pad && toggle(ui, "Pad", enabled, values.pad, Token::Text, None).clicked() {
            set(cx, PreampValue::Pad(!preamp.values.pad));
        }
        if offer.phantom && phantom(ui, Id::new(("phantom", preamp.id)), enabled, values.phantom) {
            // While the device differs, the press applies the show's value.
            let on = report.phantom_differs.unwrap_or(!preamp.values.phantom);
            set(cx, PreampValue::Phantom(on));
        }
        if offer.high_pass.is_some() {
            ui.add_space(space::S8);
            let on = values.high_pass_hz.is_some();
            if toggle(ui, "HPF", enabled, on, Token::Text, None).clicked() {
                let hz = match preamp.values.high_pass_hz {
                    Some(_) => None,
                    None => offer.nearest_high_pass(Some(80.0)),
                };
                set(cx, PreampValue::HighPass(hz));
            }
            if let (Some(hz), Some(shown)) = (preamp.values.high_pass_hz, values.high_pass_hz) {
                if let Some(next) = step_button(ui, "−", high_pass_step(offer, hz, false), enabled)
                {
                    set(cx, PreampValue::HighPass(Some(next)));
                }
                text(ui, format!("{shown:.0} Hz"), Role::Mono, value_token);
                if let Some(next) = step_button(ui, "+", high_pass_step(offer, hz, true), enabled) {
                    set(cx, PreampValue::HighPass(Some(next)));
                }
            }
        }
    });
    ui.horizontal(|ui| {
        if let Some(db) = found.offset {
            label(ui, "Compensation");
            text(ui, offset_text(db), Role::Mono, Token::Text);
            if button(ui, "Clear compensation", ButtonKind::Outline, cx.online).clicked() {
                cx.commands.push(Command::Request(Request::Host(
                    HostRequest::ClearCompensation(found.input),
                )));
            }
            ui.add_space(space::S8);
        }
        text(ui, "Trim", Role::Body, Token::Dim);
        text(ui, offset_text(trim_db), Role::Mono, Token::Text);
    });
    if online {
        device_notes(ui, cx, found, enabled);
    }
    if !online {
        note(
            ui,
            "Offline. The show keeps these values; the owner sends them when the device is back.",
            Token::Dim,
        );
    } else if !report.owner {
        note(
            ui,
            "Another controller sets this preamp. Use the channel's trim here.",
            Token::Dim,
        );
    }
}

/// The rows of a device that differs from what the show and the host
/// want: "48 V differs", with "Keep the device's 48 V", and the values that
/// the device has not confirmed.
fn device_notes(ui: &mut Ui, cx: &mut Cx<'_>, found: &ChannelPreamp<'_>, enabled: bool) {
    let report = found.report;
    let values = found.values();
    if let Some(show) = report.phantom_differs {
        ui.horizontal(|ui| {
            label(ui, "");
            let words = format!(
                "48 V differs: show {}, device {}. Hold 48V to apply the show's value.",
                on_off(show),
                on_off(values.phantom)
            );
            text(ui, words, Role::Body, Token::Warn);
            if button(ui, "Keep the device's 48 V", ButtonKind::Outline, enabled).clicked() {
                cx.transact(vec![Edit::SetPreamp {
                    preamp: found.preamp.id,
                    value: PreampValue::Phantom(values.phantom),
                }]);
            }
        });
    }
    if !report.unconfirmed.is_empty() {
        let words: Vec<String> = (report.unconfirmed.iter())
            .map(|value| value_text(*value))
            .collect();
        let words = format!(
            "Not confirmed by the device: {}. The host sends it again.",
            words.join(", ")
        );
        note(ui, &words, Token::Warn);
    }
}

/// A − or + button that gives `next` on a click, if there is one.
fn step_button(ui: &mut Ui, word: &str, next: Option<f32>, enabled: bool) -> Option<f32> {
    let enabled = enabled && next.is_some();
    button(ui, word, ButtonKind::Outline, enabled)
        .clicked()
        .then_some(next)
        .flatten()
}

/// "on" or "off".
const fn on_off(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

/// One preamp value in words: `gain 39.6 dB`, `pad in`, `48 V off`.
fn value_text(value: PreampValue) -> String {
    match value {
        PreampValue::Gain(db) => format!("gain {}", gain_text(db)),
        PreampValue::Pad(on) => format!("pad {}", if on { "in" } else { "out" }),
        PreampValue::Phantom(on) => format!("48 V {}", on_off(on)),
        PreampValue::HighPass(Some(hz)) => format!("HPF {hz:.0} Hz"),
        PreampValue::HighPass(None) => "HPF off".into(),
    }
}

/// The phantom power button: lit while `on`. A press that starts on the
/// button and stays on it for [`HOLD`] seconds returns true once; the
/// button fills as the press goes on. A press that leaves the button (a
/// drag, or a touch that slides off) is cancelled until its release, and
/// its progress goes. A click alone, or a key, returns false.
fn phantom(ui: &mut Ui, id: Id, enabled: bool, on: bool) -> bool {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(56.0, ROW), Sense::hover());
    toggle_at(ui, rect, id, "48V", enabled, on, Token::Warn);
    // Drag sense: egui ends a click-only press after its click time.
    let sense = if enabled {
        Sense::click_and_drag()
    } else {
        Sense::hover()
    };
    let response = ui
        .interact(rect, id.with("hold"), sense)
        .on_hover_text("Hold for 1 s to switch phantom power");
    let now = ui.input(|input| input.time);
    let inside = ui
        .input(|input| input.pointer.interact_pos())
        .is_some_and(|pos| rect.contains(pos));
    // The time the press started, true once it has switched, and true once
    // it left the button.
    let mut press: Option<(f64, bool, bool)> = ui.data(|data| data.get_temp(id));
    let mut switched = false;
    if enabled && response.is_pointer_button_down_on() {
        let (start, done, left) = press.get_or_insert((now, false, false));
        *left |= !inside;
        if !*left {
            let progress = ((now - *start) / HOLD).clamp(0.0, 1.0);
            if progress >= 1.0 && !*done {
                *done = true;
                switched = true;
            }
            #[allow(clippy::cast_possible_truncation, reason = "a fraction from 0 to 1")]
            let fill = Rect::from_min_size(
                rect.left_bottom() - Vec2::new(0.0, 3.0),
                Vec2::new(rect.width() * progress as f32, 3.0),
            );
            ui.painter()
                .rect_filled(fill, radius::SMALL, Token::Accent.color());
            ui.ctx().request_repaint();
        }
    } else {
        press = None;
    }
    ui.data_mut(|data| match press {
        Some(press) => {
            data.insert_temp(id, press);
        }
        None => data.remove::<(f64, bool, bool)>(id),
    });
    switched
}

/// The gain readout of a mixer column, in dB with no unit (`39.6`): the
/// preamp gain of the channel's input, or `None` without a preamp.
/// Offline, or for a driver preamp that the host does not report, the
/// show's value, and false.
pub fn readout(cx: &Cx<'_>, show: &Show, channel: &Channel) -> Option<(String, bool)> {
    let (report, _) = cx.mirror.host()?;
    if let Some(found) = of_channel(show, &report.preamps, None, channel) {
        return Some((format!("{:.1}", found.values().gain_db), found.online()));
    }
    let (preamp, _) = away(show, Some(report), channel)?;
    Some((format!("{:.1}", preamp.values.gain_db), false))
}
