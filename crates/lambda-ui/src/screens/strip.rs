//! One strip column of the mixer, and the parts that the strip page shares
//! with it.
//!
//! A column is a card. Top to bottom: the colour rail, the head (number
//! and name), the source row (input, preamp gain and a thin input meter:
//! one target), the processing block ([`processing`]: an EQ picture and a
//! row of insert tiles), Mute, Solo, pan, the fader with its segmented
//! post-fader meter and the meter's dBFS scale, and the footer: the
//! reading, and at its left the clip latch or another state.
//!
//! The name tile's Mix button makes the strip the active mix. While a mix
//! is active, a column's [`MixRole`] says what its lower part shows: the
//! strip's own pan and fader, a send in a frame of the mix's colour, or
//! nothing (the column is dim). While a DCA or mute group is the active
//! group mix, the lower part is a Member switch.
//!
//! A strip that a group mutes says so in its Mute key, in the warn tint.
//! While its own Mute is on as well, the footer names the group.
//!
//! A DCA or mute group has a column of its own kind ([`group_column`]);
//! a DCA's has Spill beside Mix.
//!
//! A fader drag, a typed level ([`level_reading`]) and the Up and Down
//! keys ([`nudge`]) all set what the fader is bound to ([`Bound`]) through
//! [`move_fader`]. While many strips are selected, it, [`press_mute`], the
//! solo switches and a send's On act on every selected column in one
//! request (`docs/ui-design.md`, §3.4).

use egui::{Align2, Color32, Id, Pos2, Rect, Sense, Ui, UiBuilder, Vec2};
use lambda_model::{
    Bus, BusId, BusParam, BusSend, Channel, ChannelParam, Colour, DcaId, Edit, FxId, FxInstance,
    FxKind, GroupRef, InsertSlot, LayerItem, ParamRef, ParamSet, ParamValue, SendParam, Show, Solo,
    SourceSide, StripRef, Tap, Width, channel_count, range,
};
use lambda_protocol::{Request, RuntimeKind};

use crate::app::{Command, Cx, Overlay, Screen, Target, View, act};
use crate::edits::{
    Gang, MIDI_FLOOR_DB, can_send, ganged_level, ganged_mute, ganged_solo, set_send_levels,
};
use crate::meters::{MeterId, Peak, fraction};
use crate::mirror::Mirror;
use crate::scale::{Scale, fader_label};
use crate::screens::mixer::click_select;
use crate::screens::patch::io_label;
use crate::screens::{meters, plugin};
use crate::theme::widgets::Hint as _;
use crate::theme::widgets::{
    ChipTone, Typed, card, caused_at, chip_at, chip_width, dashed_rect, drag_position, drag_speed,
    flash_line, focus_outline, galley, horizontal_meter, inline_slider, keep_drag, open_typing,
    paint_state, paint_text, parse_value, segmented_at, toggle_at, touch_drag, typed, typed_reset,
    typing_open, vertical_meter,
};
use crate::theme::{CHIP, CONTROL, DOT, HAIRLINE, LINE, ROW, Role, Token, radius, space};

/// The width of a strip column.
pub const STRIP_WIDTH: f32 = 132.0;
/// Under this inner height a mixer column is short: it folds the loudness
/// readings and a send's Pre | Post choice (both stay elsewhere), so the
/// fader keeps its share ([`FADER_SHARE`]).
const SHORT_COLUMN: f32 = 600.0;
/// The height of a column's processing block: the EQ picture over a row of
/// insert tiles, each a row high. It is the same on every column.
const PROCESSING: f32 = ROW * 2.0 + space::S8;

/// What the Solo key of a strip sends: PFL or AFL. The switch in the Cue
/// column sets it. It is UI state of this client, as the cue bus is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SoloKey {
    /// Pre-fader listen.
    #[default]
    Pfl,
    /// After-fader listen.
    Afl,
}

impl SoloKey {
    /// The solo that the key sends.
    pub const fn solo(self) -> Solo {
        match self {
            Self::Pfl => Solo::Pfl,
            Self::Afl => Solo::Afl,
        }
    }
}
/// The fader cap: wide and high enough for a finger to find it.
const THUMB: Vec2 = Vec2::new(38.0, 22.0);
/// Below this width, a column or a name tile leaves out words that do not
/// fit.
pub const NARROW: f32 = 108.0;

/// A base parameter that channels and buses share.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Base {
    /// Mute.
    Mute,
    /// Fader.
    Fader,
    /// Pan or balance.
    Pan,
}

/// The parameter reference of a shared base parameter of `strip`.
pub const fn base_param(strip: StripRef, base: Base) -> ParamRef {
    match strip {
        StripRef::Channel(id) => ParamRef::Channel(
            id,
            match base {
                Base::Mute => ChannelParam::Mute,
                Base::Fader => ChannelParam::Fader,
                Base::Pan => ChannelParam::Pan,
            },
        ),
        StripRef::Bus(id) => ParamRef::Bus(
            id,
            match base {
                Base::Mute => BusParam::Mute,
                Base::Fader => BusParam::Fader,
                Base::Pan => BusParam::Pan,
            },
        ),
    }
}

/// What a strip column shows of a channel or a bus.
#[derive(Clone, Copy, Debug)]
pub struct StripView<'a> {
    /// The strip.
    pub strip: StripRef,
    /// The operator name.
    pub name: &'a str,
    /// The colour of the rail.
    pub colour: Colour,
    /// The width of its FX instances: mono or stereo.
    pub width: Width,
    /// The audio channel count: the width of a channel, the format of a
    /// bus.
    pub channels: usize,
    /// The insert positions.
    pub inserts: &'a [Option<FxId>],
    /// Muted.
    pub mute: bool,
    /// The fader, dB.
    pub fader_db: f32,
    /// Pan or balance.
    pub pan: f32,
    /// A channel's active source.
    pub source: Option<SourceSide>,
}

impl<'a> StripView<'a> {
    /// The view of a channel.
    pub fn channel(channel: &'a Channel) -> Self {
        Self {
            strip: StripRef::Channel(channel.id),
            name: &channel.name,
            colour: channel.colour,
            width: channel.width,
            channels: channel.width.channels(),
            inserts: &channel.inserts,
            mute: channel.mute,
            fader_db: channel.fader_db,
            pan: channel.pan,
            source: Some(channel.source),
        }
    }

    /// The view of a bus.
    pub fn bus(bus: &'a Bus) -> Self {
        Self {
            strip: StripRef::Bus(bus.id),
            name: &bus.name,
            colour: bus.colour,
            width: bus.format.kernel_width(),
            channels: bus.format.channels(),
            inserts: &bus.inserts,
            mute: bus.mute,
            fader_db: bus.fader_db,
            pan: bus.pan,
            source: None,
        }
    }
}

/// `mono` or `stereo`.
pub const fn width_name(width: Width) -> &'static str {
    match width {
        Width::Mono => "mono",
        Width::Stereo => "stereo",
    }
}

/// The egui colour of a strip colour. Black (the default) reads as faint.
pub fn rail_colour(colour: Colour) -> egui::Color32 {
    if colour == Colour::default() {
        Token::Faint.color()
    } else {
        egui::Color32::from_rgb(colour.r, colour.g, colour.b)
    }
}

/// Paints the colour rail: a 2 px bar inside the top edge of `rect`.
pub fn paint_rail(ui: &Ui, rect: Rect, colour: Colour) {
    rail_bar(ui, rect, rail_colour(colour));
}

/// The 2 px rail bar of `paint_rail`, in an egui colour.
fn rail_bar(ui: &Ui, rect: Rect, colour: Color32) {
    ui.painter().rect_filled(
        Rect::from_min_max(
            Pos2::new(rect.left() + space::S12, rect.top()),
            Pos2::new(rect.right() - space::S12, rect.top() + space::S2),
        ),
        egui::CornerRadius {
            nw: 0,
            ne: 0,
            sw: 2,
            se: 2,
        },
        colour,
    );
}

/// The input peaks, pre-fader and post-fader peaks of a strip; silence
/// when no frame came yet.
pub fn peaks(cx: &Cx<'_>, strip: StripRef, channels: usize) -> [Vec<Peak>; 3] {
    let silent = || vec![Peak::default(); channels];
    cx.mirror.levels(strip).map_or_else(
        || [silent(), silent(), silent()],
        |levels| {
            [
                levels.input.clone(),
                levels.pre_fader.clone(),
                levels.post_fader.clone(),
            ]
        },
    )
}

/// The input of a channel's active source, such as `In 3` or `In 5–6`;
/// `None` when it is not patched.
pub fn input_label(show: &Show, channel: &Channel) -> Option<String> {
    show.patch
        .inputs
        .iter()
        .find(|input| input.channel == channel.id && input.side == channel.source)
        .map(|input| {
            io_label(
                crate::screens::patch::Port::In,
                input.input,
                channel_count(channel.width),
            )
        })
}

/// True when the latest rejection names `strip`.
pub fn rejected(cx: &Cx<'_>, show: &Show, strip: StripRef) -> bool {
    cx.mirror
        .rejection()
        .is_some_and(|rejection| rejection.strips(show).contains(&strip))
}

/// The state of an insert position, as a dot and a word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotState {
    /// No FX.
    Empty,
    /// The FX runs.
    Ready,
    /// The FX is bypassed: it stays in the chain and keeps its latency.
    Bypassed,
    /// The FX is disabled: it keeps its settings, but has no DSP, no
    /// latency and no rack slot.
    Disabled,
    /// The engine does not run the FX kind: a placeholder.
    NotRunning,
    /// The host runs the plug-in's rack nowhere: it passes dry audio. The
    /// host report gives the reason ([`plugin::runtime_text`]).
    NoRuntime,
    /// The plug-in's rack is in fallback: it passes dry audio. The host
    /// report gives the fault ([`plugin::rack_state_text`]).
    Fallback,
    /// The latest rejection names the position.
    Rejected,
    /// The position names an FX that the show does not have.
    Missing,
}

/// True if the engine runs `fx` in its current place in `show`.
pub fn runs_instance(cx: &Cx<'_>, show: &Show, fx: &FxInstance) -> bool {
    cx.mirror.runs_fx(fx.kind) && !on_surround_bus(show, fx)
}

impl SlotState {
    /// The state of position `index` of `strip`, which holds `position`,
    /// and its FX. A rejection comes first, then disabled, then a
    /// placeholder, then a rack with no runtime, then a rack in fallback,
    /// then bypass.
    pub fn of<'a>(
        cx: &Cx<'_>,
        show: &'a Show,
        strip: StripRef,
        position: Option<FxId>,
        index: u8,
    ) -> (Self, Option<&'a FxInstance>) {
        let rejected = cx
            .mirror
            .rejection()
            .is_some_and(|rejection| rejection.slots(show).contains(&(strip, index)));
        let Some(fx) = position else {
            let state = if rejected {
                Self::Rejected
            } else {
                Self::Empty
            };
            return (state, None);
        };
        let Ok(instance) = show.fx(fx) else {
            return (Self::Missing, None);
        };
        let rack = cx.mirror.rack(fx);
        let state = if rejected {
            Self::Rejected
        } else if instance.disabled {
            Self::Disabled
        } else if !runs_instance(cx, show, instance) {
            Self::NotRunning
        } else if matches!(rack.map(|rack| rack.runtime), Some(RuntimeKind::None(_))) {
            Self::NoRuntime
        } else if matches!(
            rack.map(|rack| rack.state),
            Some(lambda_protocol::RackState::Fallback(_))
        ) {
            Self::Fallback
        } else if instance.bypass {
            Self::Bypassed
        } else {
            Self::Ready
        };
        (state, Some(instance))
    }

    /// The dot and the word.
    pub const fn look(self) -> (Token, &'static str) {
        match self {
            Self::Empty => (Token::Faint, "Empty"),
            Self::Ready => (Token::Success, "Ready"),
            Self::Bypassed => (Token::Faint, "Bypassed"),
            Self::Disabled => (Token::Faint, "Disabled"),
            Self::NotRunning => (Token::Faint, "Not running"),
            Self::NoRuntime => (Token::Warn, "No runtime"),
            Self::Fallback => (Token::Fault, "Fallback"),
            Self::Rejected => (Token::Fault, "Rejected"),
            Self::Missing => (Token::Fault, "Missing"),
        }
    }

    /// The word for a small place, such as a mixer column's insert tile.
    /// The hover has the long word.
    pub const fn short(self) -> &'static str {
        match self {
            Self::Empty => "Empty",
            Self::Ready => "Ready",
            Self::Bypassed => "Byp",
            Self::Disabled => "Off",
            Self::NotRunning => "N/A",
            Self::NoRuntime | Self::Fallback => "Dry",
            Self::Rejected => "Rej",
            Self::Missing => "Lost",
        }
    }

    /// The colour of the FX name in this state.
    pub const fn name_token(self) -> Token {
        match self {
            Self::Ready => Token::Text,
            Self::Bypassed | Self::NoRuntime => Token::Dim,
            Self::Fallback => Token::Warn,
            Self::Missing | Self::Rejected => Token::Fault,
            Self::Empty | Self::Disabled | Self::NotRunning => Token::Faint,
        }
    }
}

/// Adds why the rack of `fx` runs nowhere or plays its fallback to a slot's
/// hover text.
pub fn no_runtime_hover(cx: &Cx<'_>, response: egui::Response, fx: FxId) -> egui::Response {
    match cx.mirror.rack(fx) {
        Some(rack) => {
            if matches!(rack.runtime, RuntimeKind::None(_)) {
                response.hint(plugin::runtime_text(rack.runtime))
            } else if let Some((line, _)) = plugin::rack_state_text(rack) {
                response.hint(line)
            } else {
                response
            }
        }
        None => response,
    }
}

/// The gain reduction of a running FX that reports it, in dB, when it is
/// at least half a dB.
pub fn reduction(cx: &Cx<'_>, instance: &FxInstance) -> Option<f32> {
    if !instance.kind.reports_gain_reduction() || instance.bypass {
        return None;
    }
    cx.mirror
        .reduction(instance.id)
        .map(|peak| peak.level(cx.now).max(0.0))
        .filter(|db| *db >= 0.5)
}

/// What a strip shows while a mix is active.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MixRole {
    /// The strip's own fader and pan: no mix is active, or the strip is the
    /// active mix (a bus keeps its master fader).
    Own,
    /// A send: from this strip to the mix bus, or from the mix channel to
    /// this bus.
    Send {
        /// The sending strip.
        from: StripRef,
        /// The bus.
        to: BusId,
    },
    /// Not in this mix: another channel in a channel's mix, or a bus that
    /// the mix bus feeds, as a send back would make a loop.
    Out,
}

impl MixRole {
    /// The role of `strip` in the mix `mix`. A mix whose strip the show
    /// does not hold yet (a new FX return) changes nothing.
    pub fn of(show: &Show, mix: Option<StripRef>, strip: StripRef) -> Self {
        match (mix.filter(|mix| show.strip(*mix).is_ok()), strip) {
            (None, _) => Self::Own,
            (Some(mix), _) if mix == strip => Self::Own,
            (Some(StripRef::Bus(to)), from) if can_send(show, from, to) => Self::Send { from, to },
            (Some(StripRef::Channel(from)), StripRef::Bus(to)) => Self::Send {
                from: StripRef::Channel(from),
                to,
            },
            _ => Self::Out,
        }
    }
}

/// The send from `from` to `to`, if the show has it.
pub fn find_send(show: &Show, from: StripRef, to: BusId) -> Option<BusSend> {
    show.strip(from)
        .ok()?
        .sends()
        .iter()
        .find(|send| send.bus == to)
        .copied()
}

/// True if a transaction in flight adds the send from `from` to `to`.
pub fn adding_send(mirror: &Mirror, from: StripRef, to: BusId) -> bool {
    mirror.in_flight().any(|edit| {
        matches!(edit, Edit::AddSend { from: sender, send } if *sender == from && send.bus == to)
    })
}

/// Draws one strip column, `width` wide. A column narrower than
/// [`STRIP_WIDTH`] leaves out the scale labels and the words that do not
/// fit.
pub fn column(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, view: StripView<'_>, width: f32) {
    let height = ui.available_height();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    // The parent's ID is in it: a main bus may show on a layer as well.
    let id = ui.id().with(("strip", view.strip));
    // Under the controls: a click on the card's free space selects the
    // strip (Ctrl, Cmd or Shift: as [`click_select`]), a double-click
    // opens it.
    let background = ui.interact(rect, id.with("card"), Sense::click());
    if background.clicked() {
        click_select(ui, show, cx.view, view.strip.into());
    }
    if background.double_clicked() {
        cx.view.select(view.strip);
        cx.view.screen = Screen::Strip;
    }
    card(ui, rect, cx.view.is_selected(view.strip.into()));
    paint_rail(ui, rect, view.colour);
    let inner = rect.shrink(space::S8);
    let mut body = ui.new_child(
        UiBuilder::new()
            .id_salt(id.with("body"))
            .max_rect(inner)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    body.spacing_mut().item_spacing = Vec2::new(space::S4, space::S8);
    let [input, _, _] = peaks(cx, view.strip, view.channels);
    head(&mut body, cx, show, &view);
    // In a mix the send keeps the room: the source row and the processing
    // block fold (the send's On, tap and pan take their place; the strip
    // page has them). A short column folds the loudness readings. A mix
    // client changes no processing: its block shows, off.
    if cx.view.mix.is_none() {
        source_row(&mut body, cx, show, &view, &input);
        if inner.height() >= SHORT_COLUMN {
            crate::screens::loudness::column_readings(&mut body, cx, show, view.strip);
        }
        body.add_enabled_ui(cx.mirror.access().is_full(), |ui| {
            processing(ui, cx, show, &view);
        });
    }
    // The name tile's Mix button is the one way into a mix: the fader
    // keeps the room.
    let place = MixPlace {
        card: rect,
        inner,
        id,
    };
    mix_part(&mut body, cx, show, &view, &place);
}

/// Where [`mix_part`] draws.
pub struct MixPlace {
    /// The strip's card.
    pub card: Rect,
    /// The inside of the card.
    pub inner: Rect,
    /// The column's ID.
    pub id: Id,
}

/// The lower part of a strip's column, in `body`: Mute, PFL and AFL, then the strip's part in the active mix
/// ([`MixRole`]): its own pan and fader, its send to the mix bus (or "+
/// Send"), or "No send"; in a group mix, the Member switch. The mixer's
/// columns and the strip page's mix column draw it.
pub fn mix_part(
    body: &mut Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    view: &StripView<'_>,
    place: &MixPlace,
) {
    let [_, pre, post] = peaks(cx, view.strip, view.channels);
    toggles(body, cx, show, view);
    let role = MixRole::of(show, cx.view.mix, view.strip);
    let lower = Lower {
        inner: place.inner,
        id: place.id,
        narrow: place.card.width() < NARROW,
        pre: &pre,
        post: &post,
        strip: view.strip,
    };
    if let Some(group) = cx.view.group_mix {
        member_switch(body, cx, show, view.strip, group, &lower);
        return;
    }
    match role {
        MixRole::Own => own_controls(body, cx, show, view, &lower),
        MixRole::Send { from, to } => send_controls(body, cx, show, &lower, from, to),
        MixRole::Out => out_of_mix(body, cx, show, view, place.card, &lower),
    }
}

/// The Member switch of `strip` in the group mix of `group`, in place of
/// the pan and fader: a click adds the strip to the group or removes it,
/// one edit each.
fn member_switch(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    strip: StripRef,
    group: GroupRef,
    lower: &Lower,
) {
    let member = show
        .members(group)
        .is_ok_and(|members| members.contains(&strip));
    let size = Vec2::new(ui.available_width(), ROW * 2.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let name = show.group_name(group).unwrap_or_default();
    let hint = if member {
        format!("Remove this strip from {name}")
    } else {
        format!("Add this strip to {name}")
    };
    let response = toggle_at(
        ui,
        rect,
        lower.id.with("member"),
        "Member",
        cx.online,
        member,
        Token::Accent,
    );
    if response.hint(hint).clicked() {
        cx.transact(vec![Edit::SetMember {
            group,
            strip,
            member: !member,
        }]);
    }
}

/// The first of `texts` that fits `width` in the body role, else the last.
pub fn fitting(ui: &Ui, texts: &[&str], width: f32) -> String {
    texts
        .iter()
        .find(|text| {
            galley(ui, **text, Role::Body, Token::Text, f32::INFINITY)
                .size()
                .x
                <= width
        })
        .or(texts.last())
        .map_or_else(String::new, |text| (*text).to_owned())
}

/// What mutes `strip` apart from its own Mute, short: its groups by name,
/// and `SIP` when solo in place does; `None` when nothing else does.
pub fn mute_cause_words(show: &Show, strip: StripRef) -> Option<String> {
    let mutes = show.mutes(strip);
    let mut words: Vec<&str> = (mutes.groups.iter())
        .filter_map(|group| show.group_name(*group).ok())
        .collect();
    if mutes.solo_in_place.is_some() {
        words.push("SIP");
    }
    (!words.is_empty()).then(|| words.join(", "))
}

/// `Muted` and what mutes `strip` apart from its own mute (its groups by
/// name, solo in place on a cue bus), or `None` when nothing else does.
pub fn group_mute_text(show: &Show, strip: StripRef) -> Option<String> {
    let names = crate::screens::routing::mute_causes(show, &show.mutes(strip));
    (!names.is_empty()).then(|| format!("Muted · {}", names.join(", ")))
}

/// Draws the column of a DCA or mute group, `width` wide: the colour rail,
/// the head (number and name), the kind and member count; for a DCA, Mute, Mix, Settings…
/// and the fader; for a mute group, a large On switch, Mix and Settings….
pub fn group_column(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, group: GroupRef, width: f32) {
    let (Ok(name), Ok(members)) = (show.group_name(group), show.members(group)) else {
        return;
    };
    let height = ui.available_height();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let id = ui.id().with(("group", group));
    // A group joins the selection by Ctrl, Cmd or Shift and a click on the
    // card's free space; it is never the primary.
    if ui.interact(rect, id.with("card"), Sense::click()).clicked() {
        click_select(ui, show, cx.view, group.into());
    }
    card(ui, rect, cx.view.is_selected(group.into()));
    rail_bar(ui, rect, crate::screens::mixer::group_colour(show, group));
    let inner = rect.shrink(space::S8);
    let mut body = ui.new_child(
        UiBuilder::new()
            .id_salt(id.with("body"))
            .max_rect(inner)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    body.spacing_mut().item_spacing = Vec2::new(space::S4, space::S8);
    let kind = match group {
        GroupRef::Dca(_) => "DCA",
        GroupRef::Mute(_) => "Mute group",
    };
    let count = members.len();
    let (head, _) = body.allocate_exact_size(Vec2::new(inner.width(), LINE), Sense::hover());
    let number = crate::screens::mixer::group_label(show, group);
    paint_head(&body, head, &number, name, head.right());
    let (at, _) = body.allocate_exact_size(Vec2::new(inner.width(), LINE), Sense::hover());
    paint_text(
        &body,
        at.left_center(),
        Align2::LEFT_CENTER,
        format!("{kind} · {count}"),
        Role::Label,
        Token::Dim,
        at.width(),
    );
    group_switches(&mut body, cx, show, group, id);
    if let GroupRef::Dca(dca) = group {
        let top = body.cursor().top() + space::S4;
        dca_fader(
            &mut body,
            cx,
            show,
            dca,
            id,
            Rect::from_min_max(Pos2::new(inner.left(), top), inner.max),
        );
    }
}

/// The switches of a group column: a DCA's Mute (a control high, as a
/// strip's) or a mute group's large On, then Mix (the group mix) and
/// Settings….
fn group_switches(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, group: GroupRef, id: Id) {
    let height = ROW;
    let row = |ui: &mut Ui, high: f32| {
        let size = Vec2::new(ui.available_width(), high);
        ui.allocate_exact_size(size, Sense::hover()).0
    };
    // A DCA's Mute, or a mute group's large On switch.
    let (on, high, label, hint) = match group {
        GroupRef::Dca(dca) => {
            let muted = show.dca(dca).is_ok_and(|dca| dca.mute);
            (muted, CONTROL, "Mute", "Mutes every member")
        }
        GroupRef::Mute(mute) => {
            let on = show.mute_group(mute).is_ok_and(|group| group.on);
            (on, ROW * 3.0, "On", "On mutes every member")
        }
    };
    let rect = row(ui, high);
    let switch = toggle_at(ui, rect, id.with(label), label, cx.online, on, Token::Warn);
    if switch.hint(hint).clicked() {
        press_mute(cx, show, group.into());
    }
    let mixing = cx.view.group_mix == Some(group);
    let rect = row(ui, height);
    // A DCA has Spill beside Mix: its members on the columns.
    let (mix_rect, spill) = match group {
        GroupRef::Dca(dca) => {
            let half = Vec2::new((rect.width() - space::S4) / 2.0, height);
            let spill = Rect::from_min_size(rect.min + Vec2::new(half.x + space::S4, 0.0), half);
            (Rect::from_min_size(rect.min, half), Some((dca, spill)))
        }
        GroupRef::Mute(_) => (rect, None),
    };
    let mix = toggle_at(
        ui,
        mix_rect,
        id.with("mix"),
        "Mix",
        true,
        mixing,
        Token::Accent,
    );
    if mix
        .hint("Show and set the members on the strip columns")
        .clicked()
    {
        cx.view.toggle_group_mix(group);
    }
    if let Some((dca, rect)) = spill {
        let on = cx.view.spill.is_some_and(|spill| spill.dca == dca);
        let response = toggle_at(ui, rect, id.with("spill"), "Spill", true, on, Token::Accent);
        if response
            .hint("Show the members on the mixer in place of the layer")
            .clicked()
        {
            cx.view.toggle_spill(dca);
        }
    }
    let rect = row(ui, height);
    let settings = toggle_at(
        ui,
        rect,
        id.with("settings"),
        "Settings…",
        true,
        false,
        Token::Text,
    );
    if settings.hint("Name, colour and removal").clicked() {
        cx.view.overlay = Some((Overlay::GroupSettings(group), rect.left_bottom()));
    }
}

/// A DCA's fader in `inner` (from its top to the column's foot), and the
/// footer: `fader` and the level.
fn dca_fader(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, dca: DcaId, id: Id, inner: Rect) {
    let fader_db = show.dca(dca).map_or(0.0, |dca| dca.fader_db);
    let area = Rect::from_min_max(
        inner.min,
        Pos2::new(inner.right(), inner.bottom() - LINE - space::S8),
    );
    let (shown, moved) = fader(
        ui,
        cx,
        id.with("fader"),
        area,
        fader_db,
        FaderLook::Plain,
        &[],
        None,
    );
    let at = Pos2::new(inner.left(), inner.bottom() - LINE / 2.0);
    let half = inner.width() / 2.0;
    paint_text(
        ui,
        at,
        Align2::LEFT_CENTER,
        "fader",
        Role::Label,
        Token::Dim,
        half,
    );
    let typed = level_reading(
        ui,
        cx,
        id.with("fader"),
        inner.right(),
        at.y,
        half,
        shown,
        None,
    );
    if let Some((db, gang)) = fader_move(moved, typed) {
        move_fader(cx, show, Bound::Param(ParamRef::DcaFader(dca)), db, gang);
    }
}

/// The parts of a column that its lower controls need: the inner rectangle,
/// the column's ID, the narrow flag, the pre-fader and post-fader peaks,
/// and the strip.
struct Lower<'a> {
    inner: Rect,
    id: Id,
    narrow: bool,
    pre: &'a [Peak],
    post: &'a [Peak],
    strip: StripRef,
}

/// The fader has at least this share of the column's height
/// (`docs/ui-design.md` §4).
pub const FADER_SHARE: f32 = 0.4;

impl Lower<'_> {
    /// True when a pan row fits over the fader: only while the fader keeps
    /// its share of the column ([`FADER_SHARE`]) with it. The pan is on the
    /// strip page too.
    fn pan_fits(&self, ui: &Ui) -> bool {
        let top = ui.cursor().top() + ROW + ui.spacing().item_spacing.y + space::S4;
        let fader = (self.inner.bottom() - LINE - space::S8) - top;
        fader >= FADER_SHARE * self.inner.height()
    }

    /// The fader area: from under the controls above to over the footer.
    /// The gap over it keeps the thumb at +10 dB clear of the key above.
    fn fader_area(&self, ui: &Ui) -> Rect {
        let top = ui.cursor().top() + space::S4;
        Rect::from_min_max(
            Pos2::new(self.inner.left(), top),
            Pos2::new(self.inner.right(), self.inner.bottom() - LINE - space::S8),
        )
    }
}

/// The strip's own pan and fader, and the footer.
fn own_controls(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, view: &StripView<'_>, lower: &Lower) {
    if lower.pan_fits(ui)
        && let Some(value) = inline_slider(
            ui,
            lower.id.with("pan"),
            "Pan",
            view.pan,
            Scale::PAN,
            0.0,
            cx.online && (cx.mirror.access()).allows_param(&base_param(view.strip, Base::Pan)),
        )
    {
        cx.set(base_param(view.strip, Base::Pan), ParamValue::Number(value));
    }
    let area = lower.fader_area(ui);
    let (shown, moved) = fader(
        ui,
        cx,
        lower.id.with("fader"),
        area,
        view.fader_db,
        FaderLook::Plain,
        lower.post,
        None,
    );
    let typed = footer(ui, cx, show, lower, "fader", (shown, None), Some(view.mute));
    if let Some((db, gang)) = fader_move(moved, typed) {
        let bound = Bound::Param(base_param(view.strip, Base::Fader));
        move_fader(cx, show, bound, db, gang);
    }
}

/// The move of a fader in one frame: a drag goes by the same change to
/// the other selected faders, a typed level sets them all to it.
pub fn fader_move(moved: Option<f32>, typed: Option<f32>) -> Option<(f32, Gang)> {
    moved
        .map(|db| (db, Gang::Relative))
        .or_else(|| typed.map(|db| (db, Gang::Absolute)))
}

/// What a column's fader sets: a parameter (a strip's fader, a DCA's
/// fader, the cue level), or a send in a mix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bound {
    /// A level parameter.
    Param(ParamRef),
    /// The send from `from` to `to`, which a move adds if it is missing.
    Send {
        /// The sending strip.
        from: StripRef,
        /// The bus.
        to: BusId,
    },
}

/// What the fader of `strip`'s column sets now, and its level: the
/// strip's own fader, or in a mix the send that the fader shows. `None`
/// when the column has no fader (a group mix, or a strip out of the mix).
pub fn bound_fader(show: &Show, view: &View, strip: StripRef) -> Option<(Bound, f32)> {
    if view.group_mix.is_some() {
        return None;
    }
    match MixRole::of(show, view.mix, strip) {
        MixRole::Own => {
            let target = base_param(strip, Base::Fader);
            match show.param(&target).ok()?.0 {
                ParamValue::Number(db) => Some((Bound::Param(target), db)),
                _ => None,
            }
        }
        MixRole::Send { from, to } => {
            let level = find_send(show, from, to).map_or(f32::NEG_INFINITY, |send| send.level_db);
            Some((Bound::Send { from, to }, level))
        }
        MixRole::Out => None,
    }
}

/// The strip or group of the column whose fader is `bound`: the strip or
/// DCA of a level parameter; the sending strip in a bus's mix, the bus in
/// a channel's mix. `None` for the cue level.
fn bound_item(view: &View, bound: Bound) -> Option<LayerItem> {
    match bound {
        Bound::Param(ParamRef::Channel(id, ChannelParam::Fader)) => Some(LayerItem::Channel(id)),
        Bound::Param(ParamRef::Bus(id, BusParam::Fader)) => Some(LayerItem::Bus(id)),
        Bound::Param(ParamRef::DcaFader(id)) => Some(LayerItem::Dca(id)),
        Bound::Param(_) => None,
        Bound::Send { from, to } if view.mix == Some(StripRef::Bus(to)) => Some(from.into()),
        Bound::Send { to, .. } => Some(LayerItem::Bus(to)),
    }
}

/// What the fader of `item`'s column sets now, and its level: a strip's
/// [`bound_fader`], or a DCA's fader while no mix is active. `None` for a
/// mute group.
fn item_fader(show: &Show, view: &View, item: LayerItem) -> Option<(Bound, f32)> {
    match item {
        LayerItem::Dca(id) if view.mix.is_none() && view.group_mix.is_none() => {
            let dca = show.dca(id).ok()?;
            Some((Bound::Param(ParamRef::DcaFader(id)), dca.fader_db))
        }
        _ => bound_fader(show, view, item.strip()?),
    }
}

/// Sets what a fader is bound to to `db`: the one path of a fader drag, a
/// typed level and a key nudge. When its column is selected with others,
/// the fader of each other selected column of the same kind (a level, or
/// a send in a mix) moves too, as `gang` says ([`ganged_level`]), in one
/// request. It moves only sends that exist: "+ Send" ([`add_send`]) adds
/// one.
pub fn move_fader(cx: &mut Cx<'_>, show: &Show, bound: Bound, db: f32, gang: Gang) {
    let is_send = |bound: &Bound| matches!(bound, Bound::Send { .. });
    let mut moves = vec![(bound, db)];
    let column = bound_item(cx.view, bound);
    let old = column.and_then(|item| item_fader(show, cx.view, item));
    if let (Some(item), Some((_, old))) = (column, old) {
        for other in cx
            .view
            .gang(item)
            .into_iter()
            .filter(|other| *other != item)
        {
            if let Some((other, level)) = item_fader(show, cx.view, other)
                && is_send(&other) == is_send(&bound)
            {
                moves.push((other, ganged_level(level, old, db, gang)));
            }
        }
    }
    let mut sets = Vec::new();
    let mut levels = Vec::new();
    for (bound, db) in moves {
        match bound {
            Bound::Param(target) => sets.push(ParamSet {
                target,
                value: ParamValue::Number(db),
                ramp: None,
            }),
            Bound::Send { from, to } => levels.push((from, to, db)),
        }
    }
    levels.retain(|&(from, to, _)| find_send(show, from, to).is_some());
    sets.extend(set_send_levels(show, &levels).sets);
    if !sets.is_empty() {
        cx.commands.push(Command::Request(Request::Set(sets)));
    }
}

/// The control in the place of a send's On while the send is missing.
pub const ADD_SEND: &str = "+ Send";
/// [`ADD_SEND`] while its request waits.
pub const ADDING: &str = "Adding…";
/// The hover of a send fader and reading while the send is missing.
pub const PRESS_SEND: &str = "Press + Send first";

/// Adds the send from `from` to `to`, at Off and at the bus's tap, with
/// the missing sends of the selected columns as [`ganged_sends`] pairs
/// them: one transaction of `AddSend` edits and nothing else, so a send
/// that exists never changes. The one way that a mix adds a send ([`ADD_SEND`]).
pub fn add_send(cx: &mut Cx<'_>, show: &Show, from: StripRef, to: BusId) {
    let mut levels: Vec<(StripRef, BusId, f32)> = Vec::new();
    for (strip, bus) in ganged_sends(cx.view, show, from, to) {
        if find_send(show, strip, bus).is_none()
            && !adding_send(cx.mirror, strip, bus)
            && !levels.iter().any(|(s, b, _)| (*s, *b) == (strip, bus))
        {
            levels.push((strip, bus, f32::NEG_INFINITY));
        }
    }
    let changes = set_send_levels(show, &levels);
    if !changes.edits.is_empty() {
        cx.transact(changes.edits);
    }
}

/// Moves the fader of `strip`'s column by `step` dB, as the Up and Down
/// keys do. Down past [`MIDI_FLOOR_DB`] goes to off; Up from off goes to
/// it. The top of the range stops it.
pub fn nudge(cx: &mut Cx<'_>, show: &Show, strip: StripRef, step: f32) {
    let Some((bound, level)) = bound_fader(show, cx.view, strip).filter(|_| cx.online) else {
        return;
    };
    // A missing send stays missing: "+ Send" adds it.
    if let Bound::Send { from, to } = bound
        && find_send(show, from, to).is_none()
    {
        return;
    }
    let db = if level == f32::NEG_INFINITY {
        if step <= 0.0 {
            return;
        }
        MIDI_FLOOR_DB
    } else if level + step < MIDI_FLOOR_DB {
        f32::NEG_INFINITY
    } else {
        (level + step).min(*range::FADER_DB.end())
    };
    if db.total_cmp(&level).is_ne() {
        move_fader(cx, show, bound, db, Gang::Relative);
    }
}

/// Toggles the mute of `item`, and of every selected strip and group when
/// `item` is selected, to the new state of `item` ([`ganged_mute`]): the
/// Mute switch of a column, a DCA's Mute, a mute group's On, and the M key.
pub fn press_mute(cx: &mut Cx<'_>, show: &Show, item: LayerItem) {
    let sets = ganged_mute(show, item, &cx.view.gang(item));
    if cx.online && !sets.is_empty() {
        cx.commands.push(Command::Request(Request::Set(sets)));
    }
}

/// Toggles `solo` (PFL or AFL) of `strip`, and of every selected strip
/// when `strip` is selected, to the new state of `strip` ([`ganged_solo`]).
fn press_solo(cx: &mut Cx<'_>, show: &Show, strip: StripRef, solo: Solo) {
    let sets = ganged_solo(show, cx.view.cue, strip, solo, &cx.view.gang(strip.into()));

    if cx.online && !sets.is_empty() {
        cx.commands.push(Command::Request(Request::Set(sets)));
    }
}

/// Turns the send from `from` to `to` on or off (`on`), and in the same
/// request the send that each other selected column shows in this mix,
/// when the column is selected. A column with no send gets no set.
fn press_send_on(cx: &mut Cx<'_>, show: &Show, from: StripRef, to: BusId, on: bool) {
    let sends = ganged_sends(cx.view, show, from, to);
    let mut sets: Vec<ParamSet> = Vec::new();
    for (from, to) in sends {
        let target = ParamRef::Send {
            from,
            to,
            param: SendParam::On,
        };
        if find_send(show, from, to).is_some() && !sets.iter().any(|set| set.target == target) {
            sets.push(ParamSet {
                target,
                value: ParamValue::Switch(on),
                ramp: None,
            });
        }
    }
    if cx.online && !sets.is_empty() {
        cx.commands.push(Command::Request(Request::Set(sets)));
    }
}

/// The (from, to) pairs of the send columns that act with the column of
/// the send from `from` to `to`: in a bus's mix the selected strips' sends
/// to that bus, in a channel's mix that channel's sends to the selected
/// buses; the clicked pair last.
fn ganged_sends(view: &View, show: &Show, from: StripRef, to: BusId) -> Vec<(StripRef, BusId)> {
    let bound = Bound::Send { from, to };
    let gang = bound_item(view, bound).map_or_else(Vec::new, |item| view.gang(item));
    gang.into_iter()
        .filter_map(|item| item_fader(show, view, item))
        .filter_map(|(bound, _)| match bound {
            Bound::Send { from, to } => Some((from, to)),
            Bound::Param(_) => None,
        })
        .chain([(from, to)])
        .collect()
}

/// The footer: the level at the right; at the left the first of
/// `Rejected` (the latest rejection names the strip), the clip latch (a
/// click clears it), and for the strip's own fader (`own` holds its Mute)
/// the group that mutes it while its own Mute is on too, or its automix
/// mark; else `label`. A tap on the level types one, unless `inert` says
/// why not (a send that does not exist); returns it on Enter.
fn footer(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    lower: &Lower,
    label: &str,
    (level, inert): (f32, Option<&'static str>),
    own: Option<bool>,
) -> Option<f32> {
    let strip = lower.strip;
    let inner = lower.inner;
    let at = Pos2::new(inner.left(), inner.bottom() - LINE / 2.0);
    let reading = galley(
        ui,
        fader_label(level),
        Role::Mono,
        Token::Text,
        f32::INFINITY,
    );
    // The label takes what the reading leaves, so "no send" is whole.
    let room = (inner.width() - reading.size().x - space::S6).max(inner.width() / 2.0);
    let group = own
        .filter(|muted| *muted)
        .and_then(|_| group_mute_text(show, strip));
    if rejected(cx, show, strip) {
        let word = if lower.narrow { "" } else { "Rejected" };
        let state = paint_state(
            ui,
            at.x,
            at.y,
            Token::Fault,
            word,
            Token::Fault,
            inner.width() / 2.0 + space::S16,
        );
        ui.interact(state, lower.id.with("rejected"), Sense::hover())
            .hint("The engine did not admit the latest change to this strip.");
    } else if !lower.narrow {
        let clip = lower.id.with("clip");
        let latched = MeterId::Strip(strip);
        if meters::clip_latch(ui, cx, latched, clip, at, Align2::LEFT_CENTER) {
            // The latch says it all.
        } else if let Some(text) = group {
            let state = paint_state(ui, at.x, at.y, Token::Warn, &text, Token::Text, room);
            ui.interact(state, lower.id.with("group-mute"), Sense::hover())
                .hint(format!(
                    "{text}: a group mutes this strip; its own Mute is apart"
                ));
        } else if own.is_none() || !super::automix::mark(ui, cx, show, strip, at.x, at.y, room) {
            paint_text(
                ui,
                at,
                Align2::LEFT_CENTER,
                label,
                Role::Label,
                Token::Dim,
                room,
            );
        }
    }
    let width = if lower.narrow {
        inner.width() - space::S12
    } else {
        inner.width() / 2.0
    };
    level_reading(
        ui,
        cx,
        lower.id.with("fader"),
        inner.right(),
        at.y,
        width,
        level,
        inert,
    )
}

/// The level of the fader `fader` in mono, right-aligned at `right` on the
/// line at `y`, at most `width` wide, as `fader_label` reads it. A click or
/// a tap on it, or Enter while the fader has the keyboard focus, types a
/// level (`-6`, `-6 dB`, `off`); returns it on Enter, in the fader's range.
/// While the field is open, Reset on the line over it sets 0 dB: the touch
/// way to reset, beside the mouse's Ctrl-click (Cmd-click).
#[allow(clippy::too_many_arguments, reason = "one reading's place and state")]
pub fn level_reading(
    ui: &mut Ui,
    cx: &Cx<'_>,
    fader: Id,
    right: f32,
    y: f32,
    width: f32,
    level: f32,
    inert: Option<&'static str>,
) -> Option<f32> {
    let id = fader.with("typed");
    let focused = ui.ctx().memory(|memory| memory.has_focus(fader));
    if cx.online
        && inert.is_none()
        && focused
        && ui.input(|input| input.key_pressed(egui::Key::Enter))
    {
        open_typing(ui.ctx(), id);
    }
    // The reading's line; the field is a row high.
    let row = ROW;
    let rect = Rect::from_center_size(
        Pos2::new(right - width.max(0.0) / 2.0, y),
        Vec2::new(width.max(0.0), row.max(LINE)),
    );
    // An inert fader (a send that does not exist): the reading only reads,
    // and its hover says why, as the thumb's does.
    if let Some(why) = inert {
        paint_text(
            ui,
            rect.right_center(),
            Align2::RIGHT_CENTER,
            fader_label(level),
            Role::Mono,
            Token::Text,
            rect.width(),
        );
        ui.interact(rect, id, Sense::hover()).hint(why);
        return None;
    }
    // While the field is open, Reset sits on a row right over it, so it
    // covers as little of the fader's foot as it can.
    let reset = Rect::from_min_max(
        Pos2::new(right - width.max(0.0) - space::S12, rect.top() - row),
        Pos2::new(right, rect.top()),
    );
    if typed_reset(ui, id, reset, cx.online) {
        return Some(0.0);
    }
    let read = |text: &str| parse_value(&Scale::FADER, text);
    match typed(ui, id, rect, cx.online, &fader_label(level), read) {
        Typed::Closed => {
            paint_text(
                ui,
                rect.right_center(),
                Align2::RIGHT_CENTER,
                fader_label(level),
                Role::Mono,
                Token::Text,
                rect.width(),
            );
            None
        }
        Typed::Open => None,
        Typed::Entered(db) => Some(db),
    }
}

/// While the armed verb acts on `target`, marks `response`'s rectangle (an
/// accent ring, a wash on hover) and does the verb on a click. Returns
/// true while the verb has the target, so the caller skips its usual
/// action.
pub fn verb_target(
    ui: &Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    target: Target,
    response: &egui::Response,
    corner: egui::CornerRadius,
) -> bool {
    let (Some(verb), true) = (cx.view.verb, target.armed(cx, show)) else {
        return false;
    };
    let rect = response.rect;
    let painter = ui.painter();
    if response.hovered() {
        painter.rect_filled(rect, corner, Token::Accent.color().gamma_multiply(0.18));
    }
    painter.rect_stroke(
        rect,
        corner,
        egui::Stroke::new(HAIRLINE, Token::Accent.color()),
        egui::StrokeKind::Inside,
    );
    if response.clone().hint(Target::hint(verb)).clicked() {
        act(cx, show, target);
    }
    true
}

/// The colour of the active mix: its strip's colour.
pub fn mix_colour(show: &Show, mix: Option<StripRef>) -> Color32 {
    mix.and_then(|mix| show.strip(mix).ok())
        .map_or(Token::Faint.color(), |strip| rail_colour(strip.colour()))
}

/// The send from `from` to `to` in place of the strip's own pan and fader,
/// in a frame of the mix's colour: On and Pre, Remove (not in a narrow
/// column), the send pan into a stereo bus, the send level and the footer.
/// The strip's own meter stays. With no send, "+ Send" takes the place of
/// On, the other controls are off and the fader is an outline at the
/// bottom that takes no pointer.
#[allow(clippy::too_many_lines, reason = "one short row per send control")]
fn send_controls(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    lower: &Lower,
    from: StripRef,
    to: BusId,
) {
    let Ok(bus) = show.bus(to) else {
        return;
    };
    let colour = mix_colour(show, cx.view.mix);
    let send = find_send(show, from, to);
    let frame = Rect::from_min_max(
        Pos2::new(
            lower.inner.left() - space::S4,
            ui.cursor().top() - space::S2,
        ),
        Pos2::new(
            lower.inner.right() + space::S4,
            lower.inner.bottom() + space::S4,
        ),
    );
    ui.painter().rect_stroke(
        frame,
        radius::CONTROL,
        egui::Stroke::new(HAIRLINE, colour),
        egui::StrokeKind::Inside,
    );
    ui.add_space(space::S2);
    let enabled = cx.online && send.is_some();
    let target = |param| ParamRef::Send { from, to, param };
    let on = send.is_some_and(|send| send.on);
    let pre = send.map_or(bus.preset.default_tap(), |send| send.tap) == Tap::PreFader;
    let tap = if pre { Tap::PostFader } else { Tap::PreFader };
    // On, then the tap as a choice of two (Pre | Post): on one row when the
    // column is wide enough, else a row each; a short column has On alone.
    let width = ui.available_width();
    let height = ROW;
    let mut row = || {
        ui.allocate_exact_size(Vec2::new(width, height), Sense::hover())
            .0
    };
    let (on_rect, tap_rect) = if width >= 150.0 {
        let row = row();
        let on = Rect::from_min_size(row.min, Vec2::new(width / 3.0 - space::S2, height));
        let tap = Rect::from_min_max(Pos2::new(on.right() + space::S4, row.top()), row.max);
        (on, Some(tap))
    } else if lower.inner.height() < SHORT_COLUMN {
        (row(), None)
    } else {
        (row(), Some(row()))
    };
    let id = lower.id;
    if send.is_none() {
        // No send yet: one clear way to add it, in the place of On; while
        // its request waits, "Adding…". The fader does nothing until the
        // send exists.
        let adding = adding_send(cx.mirror, from, to);
        let label = if adding { ADDING } else { ADD_SEND };
        if toggle_at(
            ui,
            on_rect,
            id.with("send-add"),
            label,
            cx.online && !adding,
            false,
            Token::Text,
        )
        .hint(format!("Add a send to {} at Off", bus.name))
        .clicked()
        {
            add_send(cx, show, from, to);
        }
    } else if toggle_at(
        ui,
        on_rect,
        id.with("send-on"),
        "On",
        enabled,
        on,
        Token::Text,
    )
    .clicked()
    {
        press_send_on(cx, show, from, to, !on);
    }
    let picked = usize::from(!pre);
    if let Some(tap_rect) = tap_rect
        && segmented_at(
            ui,
            tap_rect,
            id.with("send-tap"),
            ["Pre", "Post"],
            picked,
            enabled && cx.mirror.access().allows_param(&target(SendParam::Tap)),
            Token::Accent,
        )
        .is_some()
    {
        cx.set(target(SendParam::Tap), ParamValue::Tap(tap));
    }
    if matches!(
        bus.format,
        lambda_model::BusFormat::Stereo | lambda_model::BusFormat::Lcr
    ) && lower.pan_fits(ui)
        && let Some(value) = inline_slider(
            ui,
            lower.id.with("send-pan"),
            "Send pan",
            send.map_or(0.0, |send| send.pan),
            Scale::PAN,
            0.0,
            enabled,
        )
    {
        cx.set(target(SendParam::Pan), ParamValue::Number(value));
    }
    if let Some(send) = &send {
        crate::screens::surround::send_controls(ui, cx, show, from, send);
    }
    let (shown, moved) = send_fader(ui, cx, lower, send, colour, bus);
    let label = if send.is_some() { "send" } else { "no send" };
    let exists = send.is_some();
    let inert = (!exists).then_some(PRESS_SEND);
    let typed = footer(ui, cx, show, lower, label, (shown, inert), None);
    if let Some((db, gang)) = fader_move(moved, typed).filter(|_| exists) {
        move_fader(cx, show, Bound::Send { from, to }, db, gang);
    }
}

/// The fader of a send into `bus`: its level, or while the send does not
/// exist an inert outline at the bottom. Its meter is the strip's signal at
/// the send's tap: the pre-fader meter for a pre-fader send. Returns the level to
/// show, and the new level while the operator moves it.
fn send_fader(
    ui: &Ui,
    cx: &mut Cx<'_>,
    lower: &Lower,
    send: Option<BusSend>,
    colour: Color32,
    bus: &lambda_model::Bus,
) -> (f32, Option<f32>) {
    let pre = send.map_or(bus.preset.default_tap(), |send| send.tap) == Tap::PreFader;
    let (value, look) = match send {
        Some(send) => (
            send.level_db,
            FaderLook::Send(colour, send_meter_note(bus, send.tap)),
        ),
        None => (f32::NEG_INFINITY, FaderLook::Absent(colour, PRESS_SEND)),
    };
    let area = lower.fader_area(ui);
    fader(
        ui,
        cx,
        lower.id.with("fader"),
        area,
        value,
        look,
        if pre { lower.pre } else { lower.post },
        None,
    )
}

/// A strip that is not in the mix: the column is dim, with no pan and no
/// fader, and says why. Its own switches still work.
fn out_of_mix(
    ui: &Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    view: &StripView<'_>,
    card_rect: Rect,
    lower: &Lower,
) {
    ui.painter().rect_filled(
        card_rect,
        radius::CARD,
        Token::Base.color().gamma_multiply(0.55),
    );
    let mix = cx
        .view
        .mix
        .and_then(|mix| show.strip(mix).ok())
        .map(|strip| strip.name().to_owned())
        .unwrap_or_default();
    let why = match view.strip {
        StripRef::Channel(_) => "A channel sends only to buses.".to_owned(),
        StripRef::Bus(_) => format!("{mix} feeds this bus, so a send to {mix} would make a loop."),
    };
    let area = lower.fader_area(ui);
    let word = paint_text(
        ui,
        area.center(),
        Align2::CENTER_CENTER,
        "No send",
        Role::Label,
        Token::Dim,
        area.width(),
    );
    ui.interact(word, lower.id.with("no-send"), Sense::hover())
        .hint(why);
}

/// Paints a column's head in `rect`: the operator number (`01`, `B1`,
/// `M1`) in mono and the name, cut with an ellipsis before `right`.
pub fn paint_head(ui: &Ui, rect: Rect, number: &str, name: &str, right: f32) {
    let y = rect.center().y;
    let start = if number.is_empty() {
        rect.left()
    } else {
        paint_text(
            ui,
            Pos2::new(rect.left(), y),
            Align2::LEFT_CENTER,
            number,
            Role::Mono,
            Token::Dim,
            f32::INFINITY,
        )
        .right()
            + space::S6
    };
    paint_text(
        ui,
        Pos2::new(start, y),
        Align2::LEFT_CENTER,
        name,
        Role::Strong,
        Token::Text,
        (right - start).max(0.0),
    );
}

/// The head of a strip column, a line high: the number and the name, and
/// at the right a ganged channel's gang mark. The number gives way before
/// the name is cut.
fn head(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, view: &StripView<'_>) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), LINE), Sense::hover());
    let number = crate::screens::mixer::strip_label(show, view.strip);
    let width = |text: &str, role| galley(ui, text, role, Token::Text, f32::INFINITY).size().x;
    let named = width(&number, Role::Mono) + space::S6 + width(view.name, Role::Strong);
    let mut right = rect.right();
    if let StripRef::Channel(channel) = view.strip
        && show.gang_of(channel).is_some()
    {
        // The name comes first: the gang's name shows only in the room
        // that the name leaves, else `G`.
        let room = rect.width() - named - space::S4;
        // The source row starts one gap under the head: the mark's target
        // ends there.
        let floor = rect.bottom() + ui.spacing().item_spacing.y;
        let id = ui.id().with(("strip-gang", view.strip));
        let at = Pos2::new(rect.right(), rect.center().y);
        right = crate::screens::gang::mark(ui, cx, show, channel, at, room, floor, id) - space::S4;
    }
    // The number gives way before the name is cut: the name tile has it.
    let number = if named <= right - rect.left() {
        number
    } else {
        String::new()
    };
    paint_head(ui, rect, &number, view.name, right);
}

/// The source row of a strip column, a row high: a channel's input (`In
/// 3`, with `B` while the B source plays) at the left and its preamp gain
/// at the right, with a thin meter of the input tap along its foot. The
/// row is one target: it opens the preamp popover, or for a channel with
/// no preamp the input picker. A bus shows its width and the meter, and
/// takes no tap.
fn source_row(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, view: &StripView<'_>, input: &[Peak]) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW), Sense::hover());
    let pad = space::S8;
    let y = rect.top() + space::S6 + LINE / 2.0;
    let meter = Rect::from_min_max(
        Pos2::new(rect.left() + pad, rect.bottom() - space::S8 - 3.0),
        Pos2::new(rect.right() - pad, rect.bottom() - space::S8),
    );
    let channel = match view.strip {
        StripRef::Channel(channel) => show.channel(channel).ok(),
        StripRef::Bus(_) => None,
    };
    let Some(channel) = channel else {
        paint_text(
            ui,
            Pos2::new(rect.left() + pad, y),
            Align2::LEFT_CENTER,
            width_name(view.width),
            Role::Mono,
            Token::Dim,
            rect.width() - pad * 2.0,
        );
        horizontal_meter(ui, meter, input, cx.now, cx.online);
        return;
    };
    let readout = crate::screens::preamp::readout(cx, show, channel);
    // The preamp popover opens offline too: it says why it waits.
    let enabled = readout.is_some() || cx.online;
    let id = ui.id().with(("strip-source", view.strip));
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(rect, id, sense);
    let background = if enabled && response.hovered() {
        Token::HoverFill
    } else {
        Token::Base
    };
    let painter = ui.painter();
    painter.rect_filled(rect, radius::CONTROL, background.color());
    painter.rect_stroke(
        rect,
        radius::CONTROL,
        Token::Hairline.hairline(),
        egui::StrokeKind::Inside,
    );
    let mut right = rect.right() - pad;
    if let Some(readout) = &readout {
        let token = if readout.online {
            Token::Dim
        } else {
            Token::Faint
        };
        let gain = paint_text(
            ui,
            Pos2::new(right, y),
            Align2::RIGHT_CENTER,
            &readout.text,
            Role::Mono,
            token,
            f32::INFINITY,
        );
        right = gain.left() - space::S6;
    }
    let (text, full, token) = source_text(ui, show, channel, right - rect.left() - pad);
    paint_text(
        ui,
        Pos2::new(rect.left() + pad, y),
        Align2::LEFT_CENTER,
        &text,
        Role::Mono,
        token,
        (right - rect.left() - pad).max(0.0),
    );
    horizontal_meter(ui, meter, input, cx.now, cx.online);
    focus_outline(ui, &response, rect);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, &full));
    let hint = readout.as_ref().map_or_else(
        || format!("{full}: the input of the active source. Click to pick another."),
        |readout| format!("{full}. {}", readout.hover),
    );
    if response.hint(hint).clicked() {
        let at = rect.left_bottom();
        if readout.is_some() {
            cx.view.overlay = Some((Overlay::Preamp(channel.id), at));
        } else if cx.online {
            cx.view.overlay = Some((Overlay::InputPicker(channel.id, channel.source), at));
        }
    }
}

/// The input of `channel`'s active source for a place `room` wide in mono,
/// its full words, and its colour: `In 3`, shorter before it is cut (`In
/// 8–9` reads `8–9`, `Play 3` reads `P3`, then `3`), with ` B` while the B
/// source plays; `No input` or `None` in the warn colour when it is not
/// patched.
fn source_text(ui: &Ui, show: &Show, channel: &Channel, room: f32) -> (String, String, Token) {
    let width = |text: &str| {
        galley(ui, text, Role::Mono, Token::Text, f32::INFINITY)
            .size()
            .x
    };
    let side = match channel.source {
        SourceSide::A => "",
        SourceSide::B => " B",
    };
    let room = room - width(side);
    let Some(label) = input_label(show, channel) else {
        let text = if width("No input") <= room {
            "No input"
        } else {
            "None"
        };
        return (
            format!("{text}{side}"),
            format!("No input{side}"),
            Token::Warn,
        );
    };
    let full = format!("{label}{side}");
    let text = match label.split_once(' ') {
        Some((word, number)) if width(&label) > room => {
            let short = format!("{}{number}", word.chars().next().unwrap_or_default());
            if word != "In" && width(&short) <= room {
                short
            } else {
                number.to_owned()
            }
        }
        _ => label,
    };
    (format!("{text}{side}"), full, Token::Text)
}

/// Shows the strip page of `strip` at insert position `index`.
fn open_insert(view: &mut View, strip: StripRef, index: u8) {
    view.select(strip);
    view.insert = Some(index);
    view.screen = Screen::Strip;
}

/// The insert position of the strip's EQ picture: the first EQ or graphic
/// EQ that is not a high and low pass filter, else the first filter.
fn eq_position(show: &Show, inserts: &[Option<FxId>]) -> Option<u8> {
    let kind = |fx: &Option<FxId>| fx.and_then(|fx| show.fx(fx).ok()).map(|fx| fx.kind);
    let is_eq = |kind: FxKind| {
        matches!(
            kind.family(),
            lambda_dsp::FxFamily::Eq | lambda_dsp::FxFamily::GraphicEq
        )
    };
    let find = |filter: bool| {
        (0u8..).zip(inserts).find_map(|(index, fx)| {
            kind(fx)
                .filter(|kind| is_eq(*kind) && (filter || *kind != FxKind::HpLp))
                .map(|_| index)
        })
    };
    find(false).or_else(|| find(true))
}

/// The processing block of a strip column, [`PROCESSING`] high on every
/// column: the EQ picture (or "+ FX" with no EQ), then a row of tiles for
/// the other inserts in order. One FX fills the row; two share it; with
/// more, the second tile is `+N` and opens the strip page. With none, "+
/// FX" opens the FX picker. A tap on an FX opens the strip page on it: one
/// tap from the mixer to the EQ. A tap on an FX or "+ FX" is the target of
/// an armed verb, and a long press or a secondary click opens the insert
/// menu, as on the strip page's blocks.
fn processing(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, view: &StripView<'_>) {
    let (rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), PROCESSING), Sense::hover());
    let id = ui.id().with(("processing", view.strip));
    let top = Rect::from_min_size(rect.min, Vec2::new(rect.width(), ROW));
    let row = Rect::from_min_max(Pos2::new(rect.left(), rect.bottom() - ROW), rect.max);
    let empty = (0u8..)
        .zip(view.inserts)
        .find_map(|(index, fx)| fx.is_none().then_some(index));
    let eq = eq_position(show, view.inserts);
    match eq {
        Some(index) => insert_tile(ui, cx, show, view.strip, index, top, true),
        None => add_tile(ui, cx, show, view.strip, empty, top, id.with("eq")),
    }
    let others: Vec<u8> = (0u8..)
        .zip(view.inserts)
        .filter(|(index, fx)| fx.is_some() && Some(*index) != eq)
        .map(|(index, _)| index)
        .collect();
    let half = Vec2::new((row.width() - space::S6) / 2.0, ROW);
    let left = Rect::from_min_size(row.min, half);
    let right = Rect::from_min_size(row.min + Vec2::new(half.x + space::S6, 0.0), half);
    match others.as_slice() {
        [] => add_tile(ui, cx, show, view.strip, empty, row, id.with("add")),
        [one] => insert_tile(ui, cx, show, view.strip, *one, row, false),
        [first, second] => {
            insert_tile(ui, cx, show, view.strip, *first, left, false);
            insert_tile(ui, cx, show, view.strip, *second, right, false);
        }
        [first, second, ..] => {
            insert_tile(ui, cx, show, view.strip, *first, left, false);
            more_tile(ui, cx, view.strip, (*second, others.len() - 1), right);
        }
    }
}

/// The verb, the insert menu and the tap of a processing tile of `slot`
/// that answered `response`. A tap opens the strip page at an FX, or the
/// FX picker at an empty position. Returns nothing: each path acts.
fn tile_input(ui: &Ui, cx: &mut Cx<'_>, show: &Show, slot: InsertSlot, response: &egui::Response) {
    if verb_target(
        ui,
        cx,
        show,
        Target::Insert(slot),
        response,
        radius::CONTROL,
    ) || crate::screens::inserts::gestures(ui, cx, show, response, (slot, radius::CONTROL))
        || !response.clicked()
    {
        return;
    }
    let filled = (show.strip(slot.strip).ok())
        .and_then(|strip| strip.inserts().get(usize::from(slot.index)).copied())
        .is_some_and(|fx| fx.is_some());
    if filled {
        open_insert(cx.view, slot.strip, slot.index);
    } else if cx.online {
        cx.view.overlay = Some((Overlay::FxPicker(slot), response.rect.left_bottom()));
    }
}

/// The tile of the FX at position `index` in `rect`: the EQ picture
/// (`picture`: the response curve, the short name over it) or a tile with
/// the short name over its gain reduction bar. An FX that does not run
/// says its state beside a dot; a disabled one has a dashed outline.
fn insert_tile(
    ui: &Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    strip: StripRef,
    index: u8,
    rect: Rect,
    picture: bool,
) {
    let position = (show.strip(strip).ok())
        .and_then(|found| found.inserts().get(usize::from(index)).copied())
        .flatten();
    let (state, instance) = SlotState::of(cx, show, strip, position, index);
    let id = ui.id().with(("insert-tile", strip, index));
    let response = ui.interact(rect, id, Sense::click());
    slot_background(ui, rect, state, response.hovered(), true);
    let inner = rect.shrink(space::S4);
    let line = inner.top() + 9.0;
    let (dot, word) = state.look();
    let name = instance.map_or(word, |fx| fx_label(ui, fx, Role::Label, inner.width()));
    let name_token = if instance.is_some() {
        state.name_token()
    } else {
        Token::Fault
    };
    if picture {
        paint_picture(ui, show, rect, (state, instance), name);
    } else {
        paint_text(
            ui,
            Pos2::new(inner.left(), line),
            Align2::LEFT_CENTER,
            name,
            Role::Label,
            name_token,
            inner.width(),
        );
        match instance {
            Some(fx) if state == SlotState::Ready && fx.kind.reports_gain_reduction() => {
                let bar = Rect::from_min_max(
                    Pos2::new(inner.left(), inner.bottom() - 6.0),
                    inner.right_bottom(),
                );
                horizontal_reduction(ui, bar, reduction(cx, fx).unwrap_or(0.0));
            }
            Some(_) if state != SlotState::Ready => {
                let y = inner.bottom() - 9.0;
                paint_state(
                    ui,
                    inner.left(),
                    y,
                    dot,
                    state_word(ui, state, inner.width()),
                    Token::Dim,
                    inner.width(),
                );
            }
            _ => {}
        }
    }
    focus_outline(ui, &response, rect);
    let full = instance.map_or_else(|| word.to_owned(), |fx| fx.name().to_owned());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &full));
    // A finger has no hover: a press on an FX that does not run says its
    // state in the long word, which the tile may show short.
    if instance.is_some()
        && state != SlotState::Ready
        && response.contains_pointer()
        && ui.input(|input| input.pointer.primary_pressed())
    {
        flash_line(ui.ctx(), rect, &format!("{full}: {word}"));
    }
    let hint = format!("{full}: {word}. Tap to open it; hold for its menu.");
    let response = match (state, instance) {
        (SlotState::NotRunning, Some(fx)) => response.hint(placeholder_text(show, fx)),
        (SlotState::NoRuntime | SlotState::Fallback, Some(fx)) => {
            no_runtime_hover(cx, response, fx.id)
        }
        _ => response.hint(hint),
    };
    tile_input(ui, cx, show, InsertSlot { strip, index }, &response);
}

/// The state word of an FX that does not run, for a place `room` wide
/// with its dot: the long word where it fits, else the short one.
fn state_word(ui: &Ui, state: SlotState, room: f32) -> &'static str {
    let (_, word) = state.look();
    [word, state.short()]
        .into_iter()
        .find(|text| {
            DOT + space::S6
                + galley(ui, *text, Role::Label, Token::Text, f32::INFINITY)
                    .size()
                    .x
                <= room
        })
        .unwrap_or_else(|| state.short())
}

/// The EQ picture in `rect`: the response curve of `fx` over a 0 dB line
/// (faint while it does not run), `name` at the top left, and at the top
/// right the state of an FX that does not run.
fn paint_picture(
    ui: &Ui,
    show: &Show,
    rect: Rect,
    (state, instance): (SlotState, Option<&FxInstance>),
    name: &str,
) {
    let inner = rect.shrink(space::S4);
    let line = inner.top() + 9.0;
    let (dot, _) = state.look();
    let name_token = if instance.is_some() {
        state.name_token()
    } else {
        Token::Fault
    };
    if let Some(fx) = instance {
        let curve = rect.shrink2(Vec2::new(space::S4, space::S6));
        ui.painter().hline(
            curve.x_range(),
            curve.center().y,
            Token::SegmentOff.hairline(),
        );
        let token = if state == SlotState::Ready {
            Token::Text
        } else {
            Token::Faint
        };
        crate::screens::fx::small::paint(ui, curve, fx, show.rate, token);
    }
    let label = paint_text(
        ui,
        Pos2::new(inner.left(), line),
        Align2::LEFT_CENTER,
        name,
        Role::Label,
        if state == SlotState::Ready {
            Token::Dim
        } else {
            name_token
        },
        inner.width(),
    );
    if state != SlotState::Ready && instance.is_some() {
        let room = inner.right() - label.right() - space::S6;
        let text = state_word(ui, state, room);
        let width = DOT
            + space::S6
            + galley(ui, text, Role::Label, Token::Text, f32::INFINITY)
                .size()
                .x;
        paint_state(
            ui,
            inner.right() - width,
            line,
            dot,
            text,
            Token::Dim,
            width,
        );
    }
}

/// A gain reduction bar in `rect`: a track that fills from the right, 0
/// to 24 dB, in the warn colour.
fn horizontal_reduction(ui: &Ui, rect: Rect, db: f32) {
    let painter = ui.painter();
    painter.rect_filled(rect, radius::SMALL, Token::SegmentOff.color());
    let lit = (db / 24.0).clamp(0.0, 1.0);
    if lit > 0.0 {
        let fill = Rect::from_min_max(
            Pos2::new(rect.right() - rect.width() * lit, rect.top()),
            rect.max,
        );
        painter.rect_filled(fill, radius::SMALL, Token::Warn.color());
    }
}

/// The dashed "+ FX" tile in `rect` for the empty position `empty`: a tap
/// opens the FX picker there. With no empty position, `No EQ` and no
/// target.
fn add_tile(
    ui: &Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    strip: StripRef,
    empty: Option<u8>,
    rect: Rect,
    id: Id,
) {
    let Some(index) = empty else {
        paint_text(
            ui,
            rect.center(),
            Align2::CENTER_CENTER,
            "No EQ",
            Role::Label,
            Token::Faint,
            rect.width(),
        );
        return;
    };
    let response = ui.interact(rect, id, Sense::click());
    slot_background(ui, rect, SlotState::Empty, response.hovered(), cx.online);
    paint_text(
        ui,
        rect.center(),
        Align2::CENTER_CENTER,
        "+ FX",
        Role::Label,
        Token::Dim,
        rect.width(),
    );
    focus_outline(ui, &response, rect);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "+ FX"));
    let response = response.hint("Add an FX");
    tile_input(ui, cx, show, InsertSlot { strip, index }, &response);
}

/// The `+N` tile in `rect`: `count` more FX, from position `first`. A
/// tap opens the strip page at `first`.
fn more_tile(ui: &Ui, cx: &mut Cx<'_>, strip: StripRef, (first, count): (u8, usize), rect: Rect) {
    let id = ui.id().with(("insert-more", strip));
    let response = ui.interact(rect, id, Sense::click());
    slot_background(ui, rect, SlotState::Empty, response.hovered(), true);
    let text = format!("+{count}");
    paint_text(
        ui,
        rect.center(),
        Align2::CENTER_CENTER,
        &text,
        Role::Body,
        Token::Dim,
        rect.width(),
    );
    focus_outline(ui, &response, rect);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &text));
    if response
        .hint(format!("{count} more FX: open them on the strip page"))
        .clicked()
    {
        open_insert(cx.view, strip, first);
    }
}

/// The name of `fx` for a place `width` wide in `role`: its full name
/// when that fits, else the short name that consoles print on a strip
/// (`Comp`, `EQ 4`, `HP/LP`). A plug-in keeps its own name.
pub fn fx_label<'a>(ui: &Ui, fx: &'a FxInstance, role: Role, width: f32) -> &'a str {
    let full = fx.name();
    if fx.plugin.is_some() || galley(ui, full, role, Token::Text, f32::INFINITY).size().x <= width {
        return full;
    }
    match fx.kind {
        FxKind::EqBand => "EQ band",
        FxKind::HpLp => "HP/LP",
        FxKind::Eq4 => "EQ 4",
        FxKind::Eq8 => "EQ 8",
        FxKind::Eq12 => "EQ 12",
        FxKind::Compressor => "Comp",
        FxKind::Gate => "Gate",
        FxKind::Expander => "Exp",
        FxKind::DeEsser => "De-ess",
        FxKind::ToneSaturation => "Valve",
        FxKind::Reverb => "Reverb",
        FxKind::Delay => "Delay",
        FxKind::Plugin => "Plug-in",
        FxKind::GraphicEq => "GEQ",
        FxKind::ConsoleEq => "Ind 73",
        FxKind::DynamicEq => "Dyn EQ",
        FxKind::Multiband => "MB comp",
        FxKind::CharacterCompressor => "Char comp",
        FxKind::DualExpander => "Src exp",
        FxKind::TransientShaper => "Transient",
        FxKind::GatedReverb => "Gate verb",
        FxKind::Chorus => "Chorus",
        FxKind::Flanger => "Flanger",
        FxKind::Phaser => "Phaser",
        FxKind::PitchShift => "Pitch",
        FxKind::Rotary => "Rot 122",
        FxKind::BassEnhancer => "Sub synth",
        FxKind::Limiter => "Limiter",
        FxKind::VocalTuner => "Tuner",
        FxKind::Harmoniser => "Harm",
        FxKind::AmpCab => "Amp",
    }
}

/// The background of an insert slot: a dashed outline for an empty
/// position and for a disabled FX (faint), else a filled slot.
fn slot_background(ui: &Ui, rect: Rect, state: SlotState, hovered: bool, online: bool) {
    let painter = ui.painter();
    if matches!(state, SlotState::Empty | SlotState::Disabled) {
        if hovered && online {
            painter.rect_filled(rect, radius::CONTROL, Token::HoverFill.color());
        }
        let outline = if state == SlotState::Disabled {
            Token::Faint
        } else {
            Token::Hairline
        };
        dashed_rect(ui, rect, outline, radius::CONTROL);
        return;
    }
    let fill = if hovered {
        Token::HoverFill
    } else {
        Token::Base
    };
    painter.rect_filled(rect, radius::CONTROL, fill.color());
    painter.rect_stroke(
        rect,
        radius::CONTROL,
        Token::Hairline.hairline(),
        egui::StrokeKind::Inside,
    );
}

/// The mark of an FX that the recall safes keep safe: `text` (`S` or
/// `Safe`) in a warn chip, its right end at `right_center`. Its hover says
/// what it means. Returns its rectangle.
pub fn safe_mark(ui: &Ui, right_center: Pos2, text: &str) -> Rect {
    let size = Vec2::new(chip_width(ui, text), CHIP - space::S2);
    let rect = Align2::RIGHT_CENTER.anchor_size(right_center, size);
    let id = Id::new(("safe-mark", rect.min.x.to_bits(), rect.min.y.to_bits()));
    chip_at(ui, rect, id, text, ChipTone::Warn, false)
        .hint("Recall safe: no scene recall changes this FX");
    rect
}

/// Why a placeholder does nothing, for operators.
pub fn placeholder_text(show: &Show, fx: &FxInstance) -> String {
    if on_surround_bus(show, fx) {
        return format!(
            "Plug-ins do not run on a surround bus. {} passes audio through; the settings are kept.",
            fx.name()
        );
    }
    format!(
        "This engine does not run {}. Audio passes through; the settings are kept.",
        fx.name()
    )
}

/// True for a plug-in on a surround bus: the engine keeps it as a
/// placeholder (the worker ABI has two channels).
pub fn on_surround_bus(show: &Show, fx: &FxInstance) -> bool {
    fx.plugin.is_some()
        && matches!(
            show.fx_owner(fx.id),
            Some(StripRef::Bus(id)) if show.bus(id).is_ok_and(|bus| bus.format.is_surround())
        )
}

/// Mute and Solo, each a control high and as wide as the column. Solo acts
/// on this client's cue bus: off it reads `Solo` and sends what the Cue
/// column's switch sets ([`SoloKey`]); lit it reads `PFL` or `AFL`, the
/// solo that is on, and a tap clears that solo. While solo in place is
/// armed there, a channel's key adds `SIP` and lights in the fault colour,
/// because a press mutes the other channels for the audience.
fn toggles(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, view: &StripView<'_>) {
    let width = ui.available_width();
    let id = ui.id().with(("strip-toggles", view.strip));
    let (mute, _) = ui.allocate_exact_size(Vec2::new(width, CONTROL), Sense::hover());
    let cue = cx.view.cue;
    let may = |target| cx.online && cx.mirror.access().allows_param(&target);
    let (mute_on, solo_on) = (
        may(base_param(view.strip, Base::Mute)),
        may(ParamRef::solo(cue, view.strip)),
    );
    // A strip that a group or solo in place mutes, and not its own Mute,
    // says so in its Mute key, in the warn tint: apart from its own Mute,
    // which fills solid.
    let caused = mute_cause_words(show, view.strip).filter(|_| !view.mute);
    let response = match &caused {
        Some(words) => caused_at(
            ui,
            mute,
            id.with("mute"),
            &fitting(
                ui,
                &[&format!("Muted · {words}"), words],
                mute.width() - space::S4,
            ),
            mute_on,
            Token::Warn,
        )
        .hint(format!(
            "{words} mutes this strip. A click sets its own Mute"
        )),
        None => toggle_at(
            ui,
            mute,
            id.with("mute"),
            "Mute",
            mute_on,
            view.mute,
            Token::Warn,
        ),
    };
    if response.clicked() {
        press_mute(cx, show, view.strip.into());
    }
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, CONTROL), Sense::hover());
    let sip = show.cue_bus(cue).solo_in_place && matches!(view.strip, StripRef::Channel(_));
    let current = show.solo(cue, view.strip);
    let word = match current {
        Solo::Off => "Solo",
        Solo::Pfl => "PFL",
        Solo::Afl => "AFL",
    };
    let label = if sip {
        format!("{word} SIP")
    } else {
        word.to_owned()
    };
    let lit = if sip { Token::Fault } else { Token::Info };
    let on = current != Solo::Off;
    let sends = match cx.view.solo_key {
        SoloKey::Pfl => "PFL",
        SoloKey::Afl => "AFL",
    };
    let hint = if on {
        format!("{word} on {}. A tap clears it", cue.name())
    } else {
        format!(
            "Solo on {}: sends {sends} (set in the Cue column)",
            cue.name()
        )
    };
    let hint = if sip {
        format!(
            "{hint}. Solo in place: a solo mutes every other channel that is not solo-safe, \
             for the audience too"
        )
    } else {
        hint
    };
    let response = toggle_at(ui, rect, id.with("solo"), &label, solo_on, on, lit).hint(hint);
    if response.clicked() {
        let solo = if on { current } else { cx.view.solo_key.solo() };
        press_solo(cx, show, view.strip, solo);
    }
}

/// Fader scale marks: dB and label, each with its sign, so a fader mark
/// never reads as the meter's dBFS beside it.
const FADER_MARKS: [(f32, &str); 6] = [
    (10.0, "+10"),
    (0.0, "0"),
    (-10.0, "-10"),
    (-20.0, "-20"),
    (-40.0, "-40"),
    (-60.0, "-60"),
];

/// Meter scale marks: dBFS and label, signed as the fader's. The meter is
/// linear in dBFS, so it has its own scale.
const METER_MARKS: [(f32, &str); 5] = [
    (0.0, "0"),
    (-6.0, "-6"),
    (-12.0, "-12"),
    (-20.0, "-20"),
    (-40.0, "-40"),
];

/// How a fader draws its thumb.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FaderLook {
    /// A strip fader or the cue level: a light thumb.
    Plain,
    /// A send level in mix mode: a thumb in the mix's colour, and the
    /// meter's word when it is not at the send's tap ([`send_meter_note`]).
    Send(Color32, Option<&'static str>),
    /// A send that does not exist: an outlined thumb that takes no pointer,
    /// with its hover ([`PRESS_SEND`] on a strip).
    Absent(Color32, &'static str),
}

/// The word on a send's meter when the meter stream has no meter at the
/// send's tap: a pre-fader send into a bus that takes it before the inserts
/// shows the pre-fader meter, which is after them.
pub fn send_meter_note(bus: &lambda_model::Bus, tap: Tap) -> Option<&'static str> {
    (tap == Tap::PreFader && bus.pre_point == lambda_model::PreFaderPoint::BeforeInserts)
        .then_some("Meter: after the inserts")
}

/// A vertical fader in `area` with its scale at the left and a segmented
/// meter of `peaks` at the right, with the meter's dBFS scale beside it
/// (no meter when `peaks` is empty). A drag moves it relative to its level,
/// finely with Shift or with the finger away from the fader at the side
/// ([`drag_speed`]). Each fader follows its own touch ([`touch_drag`]), so
/// several move at once. Ctrl-click (Cmd-click on macOS) sets 0 dB; a
/// double-click does not, so two quick taps cannot send a strip at Off to
/// unity. Offline, it is faint and does not react. A drag stops at
/// `lowest`, when given. Returns the level to show, and the new level while
/// the operator moves it.
#[allow(clippy::too_many_lines, reason = "one fader: its look and its input")]
#[allow(
    clippy::too_many_arguments,
    reason = "one fader's place, value and look"
)]
pub fn fader(
    ui: &Ui,
    cx: &Cx<'_>,
    id: Id,
    area: Rect,
    value: f32,
    look: FaderLook,
    peaks: &[Peak],
    lowest: Option<f32>,
) -> (f32, Option<f32>) {
    let scale = Scale::FADER;
    // While its level is being typed, the fader waits: Reset and the field
    // sit over its foot.
    let absent = matches!(look, FaderLook::Absent(..));
    let enabled = cx.online && !absent && !typing_open(ui.ctx(), id.with("typed"));
    // A surround bus: a narrow bar per channel, 2 px and a 1 px gap.
    #[allow(clippy::cast_precision_loss, reason = "at most 12 channels")]
    // A mono meter is 10 px, a stereo meter two 8 px bars. A narrow column
    // keeps room for the fader's marks: a stereo meter is two 5 px bars
    // there.
    let meter_width = match peaks.len() {
        0 => 0.0,
        1 => 10.0,
        2 if area.width() < 80.0 => 12.0,
        2 => 18.0,
        n => n as f32 * 3.0 - 1.0,
    };
    let meter = Rect::from_min_max(
        Pos2::new(area.right() - meter_width, area.top()),
        area.right_bottom(),
    );
    let travel = Rect::from_min_max(
        area.left_top(),
        Pos2::new(meter.left() - space::S4, area.bottom()),
    );
    let sense = if enabled {
        Sense::click_and_drag()
    } else {
        Sense::hover()
    };
    let mut response = ui.interact(travel, id, sense);
    if let FaderLook::Absent(_, hint) = look {
        response = response.hint(hint);
    }
    let touch = touch_drag(ui, id, travel, enabled);
    // The drag keeps a position, not a level, so it can leave "Off".
    let position = match touch {
        Some(_) => ui
            .data(|data| data.get_temp::<f32>(id))
            .unwrap_or_else(|| scale.position(value)),
        None => drag_position(ui, &response, id, scale.position(value)),
    };
    let shown = scale.value(position);
    let y_for = |db: f32| travel.bottom() - scale.position(db) * travel.height();
    // A narrow travel has no room for the scale: the track goes in the
    // middle and the marks lose their labels.
    // A narrow travel keeps three marks (the top, 0 and -20) close to the
    // track; a very narrow one keeps the 0 line only.
    // A compact fader has a narrower thumb, so its marks stay clear of it.
    // The labels take 28 px at the left; the thumb is 38 × 22 px.
    let labelled = travel.width() >= 28.0 + space::S4 + THUMB.x;
    let compact = !labelled && travel.width() >= 22.0 + 28.0;
    let thumb_width = if compact {
        28.0
    } else {
        THUMB.x.min(travel.width())
    };
    let track_x = if labelled {
        travel.left() + 28.0 + space::S4 + THUMB.x / 2.0
    } else if compact {
        travel.left() + 22.0 + thumb_width / 2.0
    } else {
        travel.center().x
    };
    let label_x = if labelled {
        travel.left() + 28.0
    } else {
        track_x - thumb_width / 2.0 - 1.0
    };
    let marks = FADER_MARKS
        .into_iter()
        .filter(|(db, _)| labelled || (compact && [10.0, 0.0, -20.0].contains(db)));
    let painter = ui.painter();
    for (db, label) in marks {
        let y = y_for(db);
        paint_text(
            ui,
            Pos2::new(label_x, y),
            Align2::RIGHT_CENTER,
            label,
            Role::MonoSmall,
            if db == 0.0 { Token::Text } else { Token::Dim },
            f32::INFINITY,
        );
        if labelled {
            painter.hline(
                track_x - space::S12..=track_x - space::S8 - HAIRLINE,
                y,
                Token::Faint.hairline(),
            );
        }
    }
    painter.rect_filled(
        Rect::from_center_size(
            Pos2::new(track_x, travel.center().y),
            Vec2::new(4.0, travel.height()),
        ),
        radius::SMALL,
        Token::SegmentOff.color(),
    );
    painter.hline(
        track_x - space::S12..=track_x + space::S12,
        y_for(0.0),
        Token::Faint.hairline(),
    );
    let thumb = Rect::from_center_size(
        Pos2::new(track_x, y_for(shown)),
        Vec2::new(thumb_width, THUMB.y),
    );
    // Offline, an absent send's thumb is faint as every other.
    paint_thumb(ui, thumb, look, enabled || (absent && cx.online));
    if !peaks.is_empty() {
        vertical_meter(ui, meter, peaks, cx.now, cx.online);
        if let FaderLook::Send(_, Some(note)) = look {
            ui.interact(meter, id.with("meter"), Sense::hover())
                .hint(note)
                .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Other, true, note));
        }
        // The meter's scale sits between the thumb and the meter.
        if travel.width() >= 28.0 + space::S4 + THUMB.x + 30.0 {
            meter_scale(ui, meter);
        }
    }
    focus_outline(ui, &response, travel);
    response.widget_info(|| egui::WidgetInfo::slider(enabled, f64::from(shown), "Fader"));
    let (command, shift) = ui.input(|input| (input.modifiers.command, input.modifiers.shift));
    let resets = !matches!(look, FaderLook::Absent(..));
    // The finger's distance from the travel at the side, and its travel.
    let moved = match touch {
        Some(touch) => Some((touch.at, touch.delta)),
        None if response.dragged() => response
            .interact_pointer_pos()
            .map(|at| (at, response.drag_delta())),
        None => None,
    };
    let new = if touch.is_none() && resets && command && response.clicked() {
        Some(scale.position(0.0))
    } else if let Some((at, delta)) = moved.filter(|_| travel.height() > 0.0) {
        let away = (at.x - travel.center().x).abs() - travel.width() / 2.0;
        let delta = -delta.y / travel.height() * drag_speed(away, shift);
        let bottom = lowest.map_or(0.0, |db| scale.position(db));
        Some((position + delta).clamp(bottom.min(position), 1.0))
    } else {
        None
    };
    match touch {
        Some(_) => {
            ui.data_mut(|data| data.insert_temp(id, new.unwrap_or(position)));
        }
        None => keep_drag(ui, &response, id, new),
    }
    match new.map(|position| scale.value(position)) {
        Some(db) if db.total_cmp(&shown).is_ne() => (db, Some(db)),
        _ => (shown, None),
    }
}

/// Paints a fader's thumb in `thumb` as `look` asks; faint when disabled.
fn paint_thumb(ui: &Ui, thumb: Rect, look: FaderLook, enabled: bool) {
    let painter = ui.painter();
    let colour = match (enabled, look) {
        (false, _) => Token::Faint.color(),
        (true, FaderLook::Plain) => Token::Text.color(),
        // A bus in the default dark grey: a thumb that reads on the dark.
        (true, FaderLook::Send(colour, _) | FaderLook::Absent(colour, _))
            if colour.r().max(colour.g()).max(colour.b()) < 0x90 =>
        {
            Token::Text.color()
        }
        (true, FaderLook::Send(colour, _) | FaderLook::Absent(colour, _)) => colour,
    };
    let corner = egui::CornerRadius::same(5);
    if let FaderLook::Absent(..) = look {
        painter.rect_filled(thumb, corner, Token::Base.color());
        painter.rect_stroke(
            thumb,
            corner,
            egui::Stroke::new(HAIRLINE, colour),
            egui::StrokeKind::Inside,
        );
    } else {
        painter.rect_filled(
            thumb.translate(Vec2::new(0.0, 1.0)),
            corner,
            Token::Base.color(),
        );
        painter.rect_filled(thumb, corner, colour);
    }
}

/// The dBFS scale at the left edge of a fader's `meter`: a tick and a
/// label per mark. A label that would overlap the one above it is left
/// out; its tick stays.
fn meter_scale(ui: &Ui, meter: Rect) {
    let painter = ui.painter();
    let mut free_from = f32::NEG_INFINITY;
    for (db, label) in METER_MARKS {
        let y = meter.bottom() - fraction(db) * meter.height();
        painter.hline(
            meter.left() - space::S4..=meter.left() - space::S2,
            y,
            Token::Faint.hairline(),
        );
        let galley = galley(ui, label, Role::MonoSmall, Token::Dim, f32::INFINITY);
        let rect =
            Align2::RIGHT_CENTER.anchor_size(Pos2::new(meter.left() - space::S6, y), galley.size());
        if rect.top() >= free_from {
            free_from = rect.bottom();
            painter.galley(rect.min, galley, Token::Dim.color());
        }
    }
}
