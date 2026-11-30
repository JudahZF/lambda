//! Remote preamps on the strip page, in the mixer's preamp popover and in
//! the mixer column's gain reading.
//!
//! A channel's preamps are the ones of the inputs of its active source:
//! one for a mono channel, one for each side of a stereo channel when the
//! two sides resolve to different preamps ([`sides`]). The host report says
//! which engine inputs each known target feeds, a driver preamp's link in
//! the show names them too, and the show holds at most one preamp per
//! target. The values shown are the device's true values from the host
//! report, also a gain that is not one of the offered steps; offline, the
//! show's values, faint.
//!
//! The strip page part ([`part`]) and the popover that a click on the
//! mixer's gain reading opens ([`popover`]) draw the same rows ([`rows`]).
//!
//! Gain and the high-pass frequency are stepped controls ([`stepped`]): a
//! drag on the track moves the value along the device's steps (relative, so
//! a press does not jump it), − and + and the arrow keys move one step, and
//! a double-click on the reading types one. A drag sends at most one value
//! per [`SEND_INTERVAL`] and the last value on release ([`Throttle`]); a
//! large reading shows the value while it moves. The two preamps of a
//! stereo channel move together while "Link" is on (UI state, on by
//! default): the gain by the same change, each to its nearest step.
//!
//! A driver preamp that the host does not report stays in the show and
//! reads why ([`driver_why`]): its driver is not installed, does not run,
//! does not find the device, or sends an offer that the host refuses.
//!
//! Only the owner changes a preamp (decision 11). Elsewhere the part is
//! read-only and the channel's trim is the control. A disabled control says
//! why on hover.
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
//! own, the only change that makes the host switch phantom power; linked
//! preamps get one such transaction each.
//!
//! The host switches no phantom power for a show load, a recall or an
//! ownership change: while the device's differs from the show's, the part
//! reads "48 V differs", and the held press applies the show's value.
//! "Keep the device's 48 V" sets the show to the device's value instead,
//! which switches nothing. A value that the device has not confirmed reads
//! "Not confirmed".

use std::time::Duration;

use egui::{
    Align2, EventFilter, FontId, Id, Key, LayerId, Order, Pos2, Rect, Sense, Ui, Vec2, WidgetInfo,
};
use lambda_model::{
    Channel, ChannelId, Edit, IoChannel, Preamp, PreampTarget, PreampValue, PreampValues, Show,
    channel_count,
};
use lambda_protocol::{
    CompensationReport, DriverReport, DriverState, HostReport, HostRequest, PreampOffer,
    PreampReport, Request,
};

use crate::app::{Command, Cx};
use crate::scale::{Curve, Format, Scale};
use crate::theme::widgets::Hint as _;
use crate::theme::widgets::{
    ButtonKind, button, focus_outline, note, paint_text, popover_title, text, toggle, toggle_at,
    typed_reading,
};
use crate::theme::{CONTROL, ROW, Role, TARGET, Token, least, radius, space};

/// How long phantom power needs a press, in seconds.
pub const HOLD: f64 = 1.0;
/// How long "Hold for 1 s" shows after a press that was too short, in
/// seconds.
const TAP_HINT: f64 = 3.0;

/// The shortest time between two values that one drag sends, in seconds.
/// The host sends each to the device and waits for its confirmation; a
/// driver replaces a value that waits with a newer one.
pub const SEND_INTERVAL: f64 = 0.1;

/// The high-pass frequencies that a drag, − and + step through, Hz. A
/// device's range limits them and adds its ends.
const HIGH_PASS_STEPS: [f32; 13] = [
    20.0, 30.0, 40.0, 50.0, 60.0, 80.0, 100.0, 120.0, 150.0, 200.0, 250.0, 300.0, 400.0,
];

/// The width of a row label, as on the input popout.
const LABEL: f32 = 96.0;
/// The width of the preamp popover.
const POPOVER: f32 = 400.0;
/// The width of a stepped control's reading.
const READING: f32 = 60.0;

/// The preamp of one input of a channel, as the host reports it.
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

/// One preamp of a channel.
pub enum Side<'a> {
    /// A preamp that the host reports.
    Found(ChannelPreamp<'a>),
    /// A driver preamp that the host does not report, and why.
    Away(&'a Preamp, String),
}

impl Side<'_> {
    const fn preamp(&self) -> &Preamp {
        match self {
            Self::Found(found) => found.preamp,
            Self::Away(preamp, _) => preamp,
        }
    }
}

/// The engine inputs of a channel's active source: one, or two for a
/// stereo channel.
fn active_inputs(show: &Show, channel: &Channel) -> Vec<IoChannel> {
    let Some(first) = (show.patch.inputs.iter())
        .find(|input| input.channel == channel.id && input.side == channel.source)
        .map(|input| input.input)
    else {
        return Vec::new();
    };
    (0..channel_count(channel.width))
        .filter_map(|side| first.0.checked_add(side).map(IoChannel))
        .collect()
}

/// True if `preamp`, with its target's `report`, feeds `input`: the host
/// says so, or the preamp's link names it.
fn feeds(preamp: &Preamp, report: &PreampReport, input: IoChannel) -> bool {
    report.inputs.contains(&input) || preamp.link.contains(&input)
}

/// The preamps of `channel`'s active source, left side first, each once:
/// the ones that the host reports, with the input's offset, and the driver
/// preamps that it does not, with why.
pub fn sides<'a>(show: &'a Show, host: Option<&'a HostReport>, channel: &Channel) -> Vec<Side<'a>> {
    let reports = host.map_or(&[][..], |host| host.preamps.as_slice());
    let drivers = host.map_or(&[][..], |host| host.drivers.as_slice());
    let compensation = host.and_then(|host| host.compensation.as_ref());
    let mut sides: Vec<Side<'a>> = Vec::new();
    for input in active_inputs(show, channel) {
        let side = found(show, reports, compensation, input)
            .map(Side::Found)
            .or_else(|| {
                let preamp = show
                    .preamps
                    .iter()
                    .find(|preamp| preamp.link.contains(&input))?;
                Some(Side::Away(preamp, driver_why(drivers, &preamp.target)?))
            });
        if let Some(side) = side
            && !sides
                .iter()
                .any(|other| other.preamp().id == side.preamp().id)
        {
            sides.push(side);
        }
    }
    sides
}

/// The reported preamp that feeds `input`, if any.
fn found<'a>(
    show: &'a Show,
    reports: &'a [PreampReport],
    compensation: Option<&CompensationReport>,
    input: IoChannel,
) -> Option<ChannelPreamp<'a>> {
    let (preamp, report) = reports.iter().find_map(|report| {
        let preamp = show.preamp_for(&report.target)?;
        feeds(preamp, report, input).then_some((preamp, report))
    })?;
    let channels = (show.channels.iter())
        .filter(|other| {
            (active_inputs(show, other).into_iter()).any(|io| feeds(preamp, report, io))
        })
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

/// Why the host has no report of a driver `target`, in words: "Driver
/// ah-dt is not installed", "is off" (also changed since it was turned
/// on), "cannot run here", "is starting", "has stopped", or, while it runs,
/// "sends an offer that is not valid" for the input or "does not find" the
/// device. `None` for a target of another kind.
pub fn driver_why(drivers: &[DriverReport], target: &PreampTarget) -> Option<String> {
    let PreampTarget::Driver {
        driver,
        device,
        input,
    } = target
    else {
        return None;
    };
    let state = match drivers.iter().find(|report| report.name == *driver) {
        None => "is not installed",
        Some(report) => match report.state {
            DriverState::Off | DriverState::Changed => "is off",
            DriverState::Unusable(_) => "cannot run here",
            DriverState::Starting => "is starting",
            DriverState::Stopped(_) => "has stopped",
            DriverState::Running
                if (report.bad_offers.iter())
                    .any(|bad| bad.device == *device && bad.input == *input) =>
            {
                "sends an offer that is not valid for this input"
            }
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

/// The step of `steps` nearest to `value`. `None` without steps.
fn snap(steps: &[f32], value: f32) -> Option<f32> {
    (steps.iter().copied()).min_by(|a, b| (a - value).abs().total_cmp(&(b - value).abs()))
}

/// The step of `steps` (ascending) just above or below `value`. A value
/// between two steps goes to the next one in that direction.
fn next_step(steps: &[f32], value: f32, up: bool) -> Option<f32> {
    const EPSILON: f32 = 0.005;
    let mut steps = steps.iter().copied();
    if up {
        steps.find(|step| *step > value + EPSILON)
    } else {
        steps.rfind(|step| *step < value - EPSILON)
    }
}

/// The high-pass frequencies to step through inside a device's range: the
/// ends of the range and [`HIGH_PASS_STEPS`] between them.
fn high_pass_steps(offer: &PreampOffer) -> Vec<f32> {
    let Some(range) = offer.high_pass else {
        return Vec::new();
    };
    let mut steps = vec![range.min_hz];
    steps.extend(
        HIGH_PASS_STEPS
            .into_iter()
            .filter(|step| *step > range.min_hz && *step < range.max_hz),
    );
    if range.max_hz > range.min_hz {
        steps.push(range.max_hz);
    }
    steps
}

/// The preamp part of a channel's input card: its remote preamps' rows,
/// then a gap. A channel with no preamp has only its digital trim, which
/// the input card shows: no part.
pub fn part(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, channel: &Channel) {
    let host = cx.mirror.host().map(|(report, _)| report);
    if sides(show, host, channel).is_empty() {
        return;
    }
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(space::S4, space::S4);
        rows(ui, cx, show, channel);
    });
    ui.add_space(space::S12);
}

/// The preamp popover of a channel, which a click on the mixer column's
/// gain reading opens: the rows of the strip page part. Esc or a click
/// outside closes it (the overlay's rules). Returns false when the channel
/// is gone.
pub fn popover(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, channel: ChannelId) -> bool {
    let Ok(channel) = show.channel(channel) else {
        return false;
    };
    ui.set_min_width(POPOVER);
    popover_title(ui, "Preamp", &channel.name);
    ui.spacing_mut().item_spacing = Vec2::new(space::S4, space::S4);
    rows(ui, cx, show, channel);
    true
}

/// The egui memory key of the link state of `channel`'s two preamps: true
/// while the operator has unlinked them.
fn unlinked_id(channel: ChannelId) -> Id {
    Id::new(("preamp-unlinked", channel))
}

/// The rows of a channel's preamps: each preamp's rows, then the channel's
/// trim. With none, "Digital trim only".
fn rows(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, channel: &Channel) {
    let mirror = cx.mirror;
    let host = mirror.host().map(|(report, _)| report);
    let sides = sides(show, host, channel);
    if sides.is_empty() {
        ui.horizontal(|ui| {
            label(ui, "Preamp");
            text(ui, "Digital trim only", Role::Body, Token::Dim);
        });
        return;
    }
    let found: Vec<&ChannelPreamp<'_>> = (sides.iter())
        .filter_map(|side| match side {
            Side::Found(found) => Some(found),
            Side::Away(..) => None,
        })
        .collect();
    let link_id = unlinked_id(channel.id);
    let mut linked = !ui.data(|data| data.get_temp::<bool>(link_id).unwrap_or(false));
    let was_linked = linked;
    for (index, side) in sides.iter().enumerate() {
        let title = match (sides.len(), index) {
            (1, _) => "Preamp",
            (_, 0) => "Preamp L",
            _ => "Preamp R",
        };
        match side {
            Side::Found(this) => {
                let partners: Vec<&ChannelPreamp<'_>> = if was_linked {
                    (found.iter().copied())
                        .filter(|other| other.preamp.id != this.preamp.id)
                        .filter(|other| disabled_why(cx.online, other).is_none())
                        .collect()
                } else {
                    Vec::new()
                };
                let link = (found.len() == 2 && index == 0).then_some(&mut linked);
                controls(ui, cx, this, title, link, &partners);
            }
            Side::Away(preamp, why) => {
                let name = target_name(host, &preamp.target);
                away_rows(ui, title, &name, preamp, why);
            }
        }
    }
    if linked != was_linked {
        ui.data_mut(|data| data.insert_temp(link_id, !linked));
    }
    ui.horizontal(|ui| {
        label(ui, "Trim");
        text(ui, offset_text(channel.trim_db), Role::Mono, Token::Text);
    });
}

/// The rows of a driver preamp that the host does not report: its name and
/// why, the show's values in words, faint, and a note.
fn away_rows(ui: &mut Ui, title: &str, name: &str, preamp: &Preamp, why: &str) {
    ui.horizontal_wrapped(|ui| {
        label(ui, title);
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
        Align2::LEFT_CENTER,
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

/// Why the controls of `found` are off, or `None` when they work: no
/// engine link, a device that does not answer, or another owner.
const fn disabled_why(link: bool, found: &ChannelPreamp<'_>) -> Option<&'static str> {
    if !link {
        Some("Not connected to the engine")
    } else if !found.online() {
        Some("The device does not answer")
    } else if !found.report.owner {
        Some("Another controller sets this preamp")
    } else {
        None
    }
}

/// The title row (`title`, and the stereo link toggle `link` on the first
/// preamp of a pair), the gain, input and high-pass rows, the compensation
/// row and the notes of one preamp. A change also moves each of `partners`.
fn controls(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    found: &ChannelPreamp<'_>,
    title: &str,
    link: Option<&mut bool>,
    partners: &[&ChannelPreamp<'_>],
) {
    let report = found.report;
    let online = found.online();
    let why = disabled_why(cx.online, found);
    let enabled = why.is_none();
    let token = if online { Token::Text } else { Token::Faint };
    let name = target_name(cx.mirror.host().map(|(host, _)| host), &report.target);
    ui.horizontal_wrapped(|ui| {
        label(ui, title);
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
        if let Some(linked) = link {
            let words = if *linked { "Linked" } else { "Link" };
            let response = toggle(ui, words, true, *linked, Token::Accent, None)
                .hint("Move both preamps of the stereo channel together");
            if response.clicked() {
                *linked = !*linked;
            }
        }
    });
    let (changes, phantom_on) = value_rows(ui, found, why, token);
    for value in changes {
        cx.transact(linked_edits(found, partners, value));
    }
    // One phantom edit per transaction: only that switches phantom power.
    if let Some(on) = phantom_on {
        for side in std::iter::once(found).chain(partners.iter().copied()) {
            if side.report.offer.phantom {
                cx.transact(vec![Edit::SetPreamp {
                    preamp: side.preamp.id,
                    value: PreampValue::Phantom(on),
                }]);
            }
        }
    }
    if let Some(db) = found.offset {
        ui.horizontal(|ui| {
            label(ui, "Compensation");
            text(ui, offset_text(db), Role::Mono, Token::Text);
            if button(ui, "Clear compensation", ButtonKind::Outline, cx.online).clicked() {
                cx.commands.push(Command::Request(Request::Host(
                    HostRequest::ClearCompensation(found.input),
                )));
            }
        });
    }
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

/// The Gain, Input and HPF rows of one preamp, as far as it offers them.
/// Returns the values that the operator set, and the phantom power that a
/// held press of 48V asks for.
fn value_rows(
    ui: &mut Ui,
    found: &ChannelPreamp<'_>,
    why: Option<&str>,
    token: Token,
) -> (Vec<PreampValue>, Option<bool>) {
    let report = found.report;
    let preamp = found.preamp;
    let offer = &report.offer;
    let enabled = why.is_none();
    let values = found.values();
    let mut changes = Vec::new();
    let gain_steps = offer.gain_steps();
    if let (Some(&min), Some(&max)) = (gain_steps.first(), gain_steps.last()) {
        ui.horizontal(|ui| {
            label(ui, "Gain");
            let control = Stepped {
                id: Id::new(("preamp-gain", preamp.id)),
                name: "Gain",
                steps: &gain_steps,
                scale: Scale {
                    min,
                    max,
                    curve: Curve::Linear,
                    format: Format::Db,
                },
                wanted: preamp.values.gain_db,
                device: values.gain_db,
                why,
                token,
            };
            match stepped(ui, &control) {
                Some(Move::Step(db)) => changes.push(PreampValue::Gain(db)),
                Some(Move::Typed(db)) => changes.push(PreampValue::Gain(offer.nearest_gain(db))),
                None => {}
            }
        });
    }
    let mut phantom_on = None;
    if offer.pad || offer.phantom {
        ui.horizontal(|ui| {
            label(ui, "Input");
            if offer.pad {
                let words = if values.pad { "Pad in" } else { "Pad" };
                let response = toggle(ui, words, enabled, values.pad, Token::Text, None);
                if response.clicked() {
                    changes.push(PreampValue::Pad(!preamp.values.pad));
                }
                hover_why(response, why);
            }
            if offer.phantom && phantom(ui, Id::new(("phantom", preamp.id)), why, values.phantom) {
                // While the device differs, the press applies the show's value.
                phantom_on = Some(report.phantom_differs.unwrap_or(!preamp.values.phantom));
            }
        });
    }
    let high_pass = high_pass_steps(offer);
    if let (Some(&min), Some(&max)) = (high_pass.first(), high_pass.last()) {
        ui.horizontal(|ui| {
            label(ui, "HPF");
            let on = values.high_pass_hz.is_some();
            let response = toggle(
                ui,
                if on { "On" } else { "Off" },
                enabled,
                on,
                Token::Text,
                None,
            );
            if response.clicked() {
                let hz = match preamp.values.high_pass_hz {
                    Some(_) => None,
                    None => offer.nearest_high_pass(Some(80.0)),
                };
                changes.push(PreampValue::HighPass(hz));
            }
            hover_why(response, why);
            if let (Some(hz), Some(shown)) = (preamp.values.high_pass_hz, values.high_pass_hz) {
                let control = Stepped {
                    id: Id::new(("preamp-high-pass", preamp.id)),
                    name: "High-pass frequency",
                    steps: &high_pass,
                    scale: Scale {
                        min,
                        max: max.max(min + 1.0),
                        curve: Curve::Log,
                        format: Format::Hz,
                    },
                    wanted: hz,
                    device: shown,
                    why,
                    token,
                };
                match stepped(ui, &control) {
                    Some(Move::Step(hz)) => changes.push(PreampValue::HighPass(Some(hz))),
                    Some(Move::Typed(hz)) => {
                        changes.push(PreampValue::HighPass(offer.nearest_high_pass(Some(hz))));
                    }
                    None => {}
                }
            }
        });
    }
    (changes, phantom_on)
}

/// Shows `why` on hover of a disabled control.
fn hover_why(response: egui::Response, why: Option<&str>) {
    if let Some(why) = why {
        response.hint(why);
    }
}

/// The edits of one change to `this` preamp: its own, and one for each of
/// `partners` that offers the value and does not have it yet. A linked
/// gain moves by the same change, to each partner's nearest step, so a
/// pair that differs keeps its difference.
fn linked_edits(
    this: &ChannelPreamp<'_>,
    partners: &[&ChannelPreamp<'_>],
    value: PreampValue,
) -> Vec<Edit> {
    let mut edits = vec![Edit::SetPreamp {
        preamp: this.preamp.id,
        value,
    }];
    for other in partners {
        let offer = &other.report.offer;
        let current = other.preamp.values;
        let value = match value {
            PreampValue::Gain(db) if !offer.gain.is_empty() => PreampValue::Gain(
                offer.nearest_gain(current.gain_db + db - this.preamp.values.gain_db),
            ),
            PreampValue::Pad(on) if offer.pad => PreampValue::Pad(on),
            PreampValue::HighPass(hz) if offer.high_pass.is_some() => {
                PreampValue::HighPass(offer.nearest_high_pass(hz))
            }
            _ => continue,
        };
        if value != value_of(current, value) {
            edits.push(Edit::SetPreamp {
                preamp: other.preamp.id,
                value,
            });
        }
    }
    edits
}

/// The value of `values` of the same kind as `like`.
const fn value_of(values: PreampValues, like: PreampValue) -> PreampValue {
    match like {
        PreampValue::Gain(_) => PreampValue::Gain(values.gain_db),
        PreampValue::Pad(_) => PreampValue::Pad(values.pad),
        PreampValue::Phantom(_) => PreampValue::Phantom(values.phantom),
        PreampValue::HighPass(_) => PreampValue::HighPass(values.high_pass_hz),
    }
}

/// The rows of a device that differs from what the show and the host
/// want: "48 V differs", with "Keep the device's 48 V", and the values that
/// the device has not confirmed.
fn device_notes(ui: &mut Ui, cx: &mut Cx<'_>, found: &ChannelPreamp<'_>, enabled: bool) {
    let report = found.report;
    let values = found.values();
    if let Some(show) = report.phantom_differs {
        ui.horizontal_wrapped(|ui| {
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

/// A − or + button that gives `next` on a click, if there is one. A
/// disabled one says `why` on hover.
fn step_button(ui: &mut Ui, word: &str, next: Option<f32>, why: Option<&str>) -> Option<f32> {
    let response = button(
        ui,
        word,
        ButtonKind::Outline,
        why.is_none() && next.is_some(),
    );
    let clicked = response.clicked();
    hover_why(response, why);
    clicked.then_some(next).flatten()
}

/// A value on a grid of steps, such as the gain of a device.
struct Stepped<'a> {
    /// The ID of the track; the drag and the typed value hang off it.
    id: Id,
    /// The name for screen readers.
    name: &'a str,
    /// The values that the device takes, ascending.
    steps: &'a [f32],
    /// The track's mapping and the reading's unit.
    scale: Scale,
    /// The show's value: the thumb.
    wanted: f32,
    /// The device's value: the reading, and a mark on the track while it
    /// differs from the show's.
    device: f32,
    /// Why the control is off. `None`: it works.
    why: Option<&'a str>,
    /// The colour of the reading.
    token: Token,
}

/// What a stepped control did in one frame.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Move {
    /// A value on the grid: from a drag, − or +, or an arrow key.
    Step(f32),
    /// A typed value, in the scale's range: the caller takes the device's
    /// nearest value.
    Typed(f32),
}

/// The sends of one drag: the last value sent and when.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Throttle {
    sent: f32,
    at: f64,
}

impl Throttle {
    /// A drag that starts at `value`, with nothing sent yet.
    const fn new(value: f32) -> Self {
        Self {
            sent: value,
            at: f64::NEG_INFINITY,
        }
    }

    /// The value to send at `now` for the drag's `target`: a new value, at
    /// most once per [`SEND_INTERVAL`]. A value that waits goes on a later
    /// frame or at the end.
    fn next(&mut self, target: f32, now: f64) -> Option<f32> {
        let due = target.total_cmp(&self.sent).is_ne() && now - self.at >= SEND_INTERVAL;
        if due {
            self.sent = target;
            self.at = now;
        }
        due.then_some(target)
    }

    /// The value to send when the drag ends: `target`, unless it was sent.
    fn finish(self, target: f32) -> Option<f32> {
        target.total_cmp(&self.sent).is_ne().then_some(target)
    }
}

/// A drag on a stepped control, kept in egui memory.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Drag {
    /// The pointer's position along the track, 0 to 1, between steps.
    position: f32,
    throttle: Throttle,
}

/// The egui memory key of the stepped control that has the keyboard.
fn keys_id() -> Id {
    Id::new("preamp-keys")
}

/// True while a stepped preamp control has the keyboard focus: its arrow
/// keys step the value, so the mixer's arrow keys do not act.
pub fn holds_keys(ctx: &egui::Context) -> bool {
    ctx.data(|data| data.get_temp::<Id>(keys_id()))
        .is_some_and(|id| ctx.memory(|memory| memory.has_focus(id)))
}

/// The step that an arrow key gives while `response` has the keyboard
/// focus: Up or Right gives `up`, Down or Left gives `down`. The arrows
/// then do not move the focus, and [`holds_keys`] is true.
fn key_step(ui: &Ui, response: &egui::Response, up: Option<f32>, down: Option<f32>) -> Option<f32> {
    if !response.has_focus() {
        return None;
    }
    let filter = EventFilter {
        horizontal_arrows: true,
        vertical_arrows: true,
        ..EventFilter::default()
    };
    ui.memory_mut(|memory| memory.set_focus_lock_filter(response.id, filter));
    ui.data_mut(|data| data.insert_temp(keys_id(), response.id));
    let (raise, lower) = ui.input(|input| {
        (
            input.key_pressed(Key::ArrowUp) || input.key_pressed(Key::ArrowRight),
            input.key_pressed(Key::ArrowDown) || input.key_pressed(Key::ArrowLeft),
        )
    });
    (raise.then_some(up).flatten()).or(lower.then_some(down).flatten())
}

/// A stepped control on one row: −, a track, + and the reading. A drag on
/// the track moves the value by the pointer's travel (Shift: finely), on
/// the grid; a press alone does not move it. While it drags, a large
/// reading shows the value over the track. With the keyboard focus, the
/// arrow keys step it. A tap on the reading opens the number pad. A
/// disabled control is faint and says why on hover.
fn stepped(ui: &mut Ui, control: &Stepped<'_>) -> Option<Move> {
    let enabled = control.why.is_none();
    let scale = control.scale;
    let steps = control.steps;
    let id = control.id;
    let down = next_step(steps, control.wanted, false);
    let up = next_step(steps, control.wanted, true);
    let left = ui.cursor().left();
    let mut moved = step_button(ui, "−", down, control.why).map(Move::Step);
    // The track takes the width that −, + and the reading leave: + is as
    // wide as −. The track, the steps and the reading take a finger.
    let height = CONTROL;
    let step = ui.cursor().left() - left;
    let room = ui.available_width() - READING - step - ui.spacing().item_spacing.x;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(room.max(TARGET), height), Sense::hover());
    let sense = if enabled {
        Sense::click_and_drag()
    } else {
        Sense::hover()
    };
    let response = ui.interact(rect, id, sense);
    if let Some(next) = step_button(ui, "+", up, control.why) {
        moved = Some(Move::Step(next));
    }
    let (reading, _) = ui.allocate_exact_size(Vec2::new(READING, height), Sense::hover());
    let entry = crate::theme::pad::ValueEntry {
        title: control.name,
        scale: &scale,
        shown: control.device,
        default: None,
    };
    let typed = typed_reading(
        ui,
        id.with("typed"),
        reading,
        enabled,
        &entry,
        control.token,
    );
    if let Some(value) = typed {
        moved = Some(Move::Typed(value));
    }
    if enabled && let Some(next) = key_step(ui, &response, up, down) {
        moved = Some(Move::Step(next));
    }
    let now = ui.input(|input| input.time);
    let mut drag: Option<Drag> = ui.data(|data| data.get_temp(id));
    if enabled && response.drag_started() {
        let start = snap(steps, control.wanted).unwrap_or(control.wanted);
        drag = Some(Drag {
            position: scale.position(control.wanted),
            throttle: Throttle::new(start),
        });
    }
    let mut target = None;
    if let Some(state) = drag.as_mut() {
        let fine = if ui.input(|input| input.modifiers.shift) {
            0.1
        } else {
            1.0
        };
        state.position =
            (state.position + response.drag_delta().x / rect.width() * fine).clamp(0.0, 1.0);
        target = snap(steps, scale.value(state.position));
        if enabled && response.dragged() {
            if let Some(value) = target.and_then(|value| state.throttle.next(value, now)) {
                moved = Some(Move::Step(value));
            }
            // A value that waits for its turn goes without more input.
            ui.ctx()
                .request_repaint_after(Duration::from_secs_f64(SEND_INTERVAL));
        } else {
            if enabled && let Some(value) = target.and_then(|value| state.throttle.finish(value)) {
                moved = Some(Move::Step(value));
            }
            drag = None;
            target = None;
        }
    }
    ui.data_mut(|data| match drag {
        Some(drag) => {
            data.insert_temp(id, drag);
        }
        None => data.remove::<Drag>(id),
    });
    let thumb = target.unwrap_or(control.wanted);
    paint_stepped(ui, rect, control, thumb, &response);
    if let Some(value) = target {
        paint_large_reading(ui, rect, &scale, value, control.device);
    }
    let response = response.hint(
        control
            .why
            .unwrap_or("Drag, or use the arrow keys, to step the value"),
    );
    response.widget_info(|| WidgetInfo::slider(enabled, f64::from(control.wanted), control.name));
    moved.filter(|change| match change {
        Move::Step(value) | Move::Typed(value) => value.total_cmp(&control.wanted).is_ne(),
    })
}

/// The track of a stepped control: a rail filled up to the thumb at
/// `thumb`, and a mark at the device's value while it differs.
fn paint_stepped(
    ui: &Ui,
    rect: Rect,
    control: &Stepped<'_>,
    thumb: f32,
    response: &egui::Response,
) {
    let enabled = control.why.is_none();
    let scale = &control.scale;
    let painter = ui.painter();
    let track = Rect::from_center_size(rect.center(), Vec2::new(rect.width() - 10.0, 4.0));
    let x = |value: f32| track.left() + track.width() * scale.position(value);
    painter.rect_filled(track, radius::SMALL, Token::SegmentOff.color());
    let lit = if enabled {
        Token::Dim
    } else {
        Token::HoverFill
    };
    let fill = Rect::from_min_max(track.min, Pos2::new(x(thumb), track.max.y));
    painter.rect_filled(fill, radius::SMALL, lit.color());
    if (control.device - control.wanted).abs() > 0.05 {
        let mark = Rect::from_center_size(
            Pos2::new(x(control.device), track.center().y),
            Vec2::new(2.0, 12.0),
        );
        painter.rect_filled(mark, 0.0, Token::Warn.color());
    }
    let token = match (enabled, response.hovered() || response.dragged()) {
        (false, _) => Token::Faint,
        (true, true) => Token::Accent,
        (true, false) => Token::Text,
    };
    let knob = Rect::from_center_size(Pos2::new(x(thumb), track.center().y), Vec2::new(10.0, 18.0));
    painter.rect_filled(knob, egui::CornerRadius::same(3), token.color());
    focus_outline(ui, response, rect);
}

/// The large reading over a stepped control while it drags: the value that
/// goes to the device, and under it the device's value now.
fn paint_large_reading(ui: &Ui, rect: Rect, scale: &Scale, value: f32, device: f32) {
    let painter = ui.ctx().layer_painter(LayerId::new(
        Order::Tooltip,
        Id::new("preamp-large-reading"),
    ));
    let big = painter.layout_no_wrap(
        scale.label(value),
        FontId::monospace(22.0),
        Token::Text.color(),
    );
    let small = painter.layout_no_wrap(
        format!("device {}", scale.label(device)),
        Role::Mono.font(),
        Token::Dim.color(),
    );
    let inner = Vec2::new(
        big.size().x.max(small.size().x),
        big.size().y + small.size().y,
    );
    let size = inner + Vec2::splat(space::S8 * 2.0);
    let card = Rect::from_min_size(
        Pos2::new(
            rect.center().x - size.x / 2.0,
            rect.top() - size.y - space::S4,
        ),
        size,
    );
    painter.rect_filled(card, radius::CONTROL, Token::Surface.color());
    painter.rect_stroke(
        card,
        radius::CONTROL,
        Token::Hairline.hairline(),
        egui::StrokeKind::Inside,
    );
    let top = card.min + Vec2::splat(space::S8);
    let big_height = big.size().y;
    painter.galley(top, big, Token::Text.color());
    painter.galley(top + Vec2::new(0.0, big_height), small, Token::Dim.color());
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
/// its progress goes. A click alone, or a key, returns false, and "Hold for
/// 1 s" shows beside the button for a few seconds. A disabled button says
/// `why` on hover and on a press.
fn phantom(ui: &mut Ui, id: Id, why: Option<&str>, on: bool) -> bool {
    let enabled = why.is_none();
    let size = least(Vec2::new(56.0, ROW));
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    toggle_at(ui, rect, id, "48V", enabled, on, Token::Warn);
    // Drag sense: egui ends a click-only press after its click time.
    let sense = if enabled {
        Sense::click_and_drag()
    } else {
        Sense::hover()
    };
    let response = ui
        .interact(rect, id.with("hold"), sense)
        .hint(why.unwrap_or("Hold for 1 s to switch phantom power"));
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
        // A press that ended before the hold: say that it is a hold.
        if matches!(press, Some((_, false, _))) {
            ui.data_mut(|data| data.insert_temp(id.with("tap"), now));
        }
        press = None;
    }
    let tapped = ui.data(|data| data.get_temp::<f64>(id.with("tap")));
    if let Some(left) = tapped
        .map(|at| TAP_HINT - (now - at))
        .filter(|left| *left > 0.0)
    {
        text(ui, "Hold for 1 s", Role::Body, Token::Warn);
        #[allow(clippy::cast_possible_truncation, reason = "a few seconds")]
        ui.ctx().request_repaint_after_secs(left as f32);
    }
    ui.data_mut(|data| match press {
        Some(press) => {
            data.insert_temp(id, press);
        }
        None => data.remove::<(f64, bool, bool)>(id),
    });
    switched
}

/// The gain reading of a mixer column.
pub struct Readout {
    /// The gain in dB with its sign and no unit (`+38`, `+39.6`): of the
    /// first preamp.
    pub text: String,
    /// False while the device is offline, or for a driver preamp that the
    /// host does not report: the reading is then the show's value.
    pub online: bool,
    /// The hover text: each preamp's gain, and what a click does.
    pub hover: String,
}

/// The gain reading of a mixer column: the preamp gain of the channel's
/// input, or `None` without a preamp.
pub fn readout(cx: &Cx<'_>, show: &Show, channel: &Channel) -> Option<Readout> {
    let (host, _) = cx.mirror.host()?;
    let sides = sides(show, Some(host), channel);
    let gain = |side: &Side<'_>| match side {
        Side::Found(found) => (found.values().gain_db, found.online()),
        Side::Away(preamp, _) => (preamp.values.gain_db, false),
    };
    let (db, online) = gain(sides.first()?);
    let words: Vec<String> = (sides.iter())
        .zip(["L ", "R "])
        .map(|(side, prefix)| {
            let prefix = if sides.len() > 1 { prefix } else { "" };
            format!("{prefix}{}", gain_text(gain(side).0))
        })
        .collect();
    // `+38`, or `+39.6` off the whole dB.
    let text = format!("{db:+.1}");
    let text = text
        .strip_suffix(".0")
        .map_or_else(|| text.clone(), str::to_owned);
    Some(Readout {
        text,
        online,
        hover: format!("Preamp gain {}. Click to change it.", words.join(", ")),
    })
}

#[cfg(test)]
mod tests {
    use super::{SEND_INTERVAL, Throttle, next_step, snap};

    /// A drag snaps to the device's grid, also across a gap between two
    /// spans, and − and + step from a value off the grid to the next step.
    #[test]
    fn a_value_snaps_to_the_nearest_step_and_steps_from_off_the_grid() {
        let steps = [5.6, 13.6, 14.6, 15.6];
        assert_eq!(snap(&steps, 9.0), Some(5.6));
        assert_eq!(snap(&steps, 10.0), Some(13.6));
        assert_eq!(snap(&steps, 14.2), Some(14.6));
        assert_eq!(snap(&[], 1.0), None);
        assert_eq!(next_step(&steps, 14.2, true), Some(14.6));
        assert_eq!(next_step(&steps, 14.2, false), Some(13.6));
        assert_eq!(next_step(&steps, 15.6, true), None);
    }

    /// A drag sends a new value at most once per interval, never the same
    /// value twice, and the last value when it ends.
    #[test]
    fn a_drag_sends_at_most_once_per_interval_and_its_last_value() {
        let mut throttle = Throttle::new(40.0);
        assert_eq!(throttle.next(40.0, 0.0), None, "no move, no send");
        assert_eq!(throttle.next(41.0, 0.0), Some(41.0));
        assert_eq!(throttle.next(42.0, SEND_INTERVAL / 2.0), None, "too soon");
        assert_eq!(throttle.next(43.0, SEND_INTERVAL), Some(43.0));
        assert_eq!(throttle.next(43.0, SEND_INTERVAL * 3.0), None, "sent");
        assert_eq!(throttle.finish(43.0), None);
        assert_eq!(throttle.next(44.0, SEND_INTERVAL * 3.5), Some(44.0));
        assert_eq!(throttle.next(45.0, SEND_INTERVAL * 3.6), None);
        assert_eq!(throttle.finish(45.0), Some(45.0), "the end sends the rest");
    }
}
