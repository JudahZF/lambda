//! One strip column of the mixer, and the parts that the strip page shares
//! with it.
//!
//! A column is a card. Top to bottom: the colour rail, the input chips,
//! the input meter, the eight insert slots, Mute, PFL and AFL, pan, and the
//! fader with its segmented post-fader meter and the meter's dBFS scale.
//! Over the fader, a line holds the strip's clip latch while it is latched.
//! The name is in the name bar under the screen.
//!
//! Under PFL and AFL, Mix makes the strip the active mix. While a mix is
//! active, a column's [`MixRole`] says what its lower part shows: the
//! strip's own pan and fader, a send in a frame of the mix's colour, or
//! nothing (the column is dim). While a DCA or mute group is the active
//! group mix, the lower part is a Member switch.
//!
//! A strip that a group mutes says so over its fader: `Muted` and the
//! group's name beside a warn dot. Its own Mute stays as it is.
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

use crate::app::{Armed, Command, Cx, Overlay, Screen, Target, View, act};
use crate::edits::{
    Gang, MIDI_FLOOR_DB, can_send, fx_safe, ganged_level, ganged_mute, ganged_solo, set_send_levels,
};
use crate::meters::{MeterId, Peak, fraction};
use crate::mirror::Mirror;
use crate::scale::{Scale, fader_label};
use crate::screens::mixer::click_select;
use crate::screens::patch::io_label;
use crate::screens::{fx, inserts, meters, plugin};
use crate::theme::widgets::{
    ChipTone, Typed, card, caused_at, chip_at, chip_width, dashed_rect, dot, drag_position,
    drag_speed, focus_outline, galley, horizontal_meter, inline_slider, keep_drag, open_typing,
    paint_state, paint_text, parse_value, segmented_at, toggle_at, touch_drag, two_step, typed,
    typed_reset, typing_open, vertical_meter,
};
use crate::theme::{CHIP, Density, HAIRLINE, LINE, ROW, Role, TOUCH, Token, radius, space};

/// The width of a strip column.
pub const STRIP_WIDTH: f32 = 112.0;
/// The height of an insert slot in a column.
const SLOT: f32 = 19.0;
/// The width of the small curve in an insert slot, and the narrowest slot
/// that draws it.
const SLOT_CURVE: f32 = 28.0;
const SLOT_CURVE_MIN: f32 = 120.0;
/// Below this width, a column or a name tile leaves out words that do not
/// fit.
pub const NARROW: f32 = 96.0;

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
                response.on_hover_text(plugin::runtime_text(rack.runtime))
            } else if let Some((line, _)) = plugin::rack_state_text(rack) {
                response.on_hover_text(line)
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
    body.spacing_mut().item_spacing = Vec2::new(space::S4, space::S6);
    let [input, _, _] = peaks(cx, view.strip, view.channels);
    chips(&mut body, cx, show, &view);
    // In a mix on a touch screen or a short window the send fader keeps
    // the room: the input meter and the insert summary fold (the fader
    // shows the post meter).
    let touch_mix =
        (Density::of(body.ctx()) == Density::Touch || short(body.ctx())) && cx.view.mix.is_some();
    if !touch_mix {
        input_meter(&mut body, cx, show, view.strip, &input);
        crate::screens::loudness::column_readings(&mut body, cx, show, view.strip);
    }
    // A mix client changes no processing: its inserts show, off. In touch
    // mode a mix folds them away: the send fader keeps the room.
    if !touch_mix {
        body.add_enabled_ui(cx.mirror.access().is_full(), |ui| {
            slots(ui, cx, show, &view);
        });
    }
    // In touch mode the name tile's Mix chip is the one way into a mix: the
    // fader keeps the room.
    let mix_key = Density::of(body.ctx()) == Density::Mouse;
    let place = MixPlace {
        card: rect,
        inner,
        id,
        mixer: true,
    };
    mix_part(&mut body, cx, show, &view, &place, mix_key);
}

/// Where [`mix_part`] draws.
pub struct MixPlace {
    /// The strip's card.
    pub card: Rect,
    /// The inside of the card.
    pub inner: Rect,
    /// The column's ID.
    pub id: Id,
    /// A mixer column, which folds in a short window; not the strip page's
    /// mix column.
    pub mixer: bool,
}

/// The lower part of a strip's column, in `body`: Mute, PFL and AFL (and
/// Mix, with `mix_key`), then the strip's part in the active mix
/// ([`MixRole`]): its own pan and fader, its send to the mix bus (or "+
/// Send"), or "No send"; in a group mix, the Member switch. The mixer's
/// columns and the strip page's mix column draw it.
pub fn mix_part(
    body: &mut Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    view: &StripView<'_>,
    place: &MixPlace,
    mix_key: bool,
) {
    let [_, pre, post] = peaks(cx, view.strip, view.channels);
    toggles(body, cx, show, view);
    if mix_key {
        mix_toggle(body, cx, show, view);
    }
    let role = MixRole::of(show, cx.view.mix, view.strip);
    let narrow = place.card.width() < NARROW;
    let short = place.mixer && short(body.ctx());
    let lower = Lower {
        inner: place.inner,
        id: place.id,
        narrow,
        short,
        mixer: place.mixer,
        pre: &pre,
        post: &post,
        strip: view.strip,
        folded: if place.mixer {
            folded_height(
                body.ctx(),
                show,
                cx.view.mix.is_some(),
                role,
                narrow,
                view.strip,
            )
        } else {
            0.0
        },
    };
    if let Some(group) = cx.view.group_mix {
        member_switch(body, cx, show, view.strip, group, &lower);
        return;
    }
    match role {
        MixRole::Own => own_controls(body, cx, show, view, &lower),
        MixRole::Send { from, to } => send_controls(body, cx, show, view, &lower, from, to),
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
    if response.on_hover_text(hint).clicked() {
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
/// the name, the kind and member count; for a DCA, Mute, Mix, Settings…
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
    body.spacing_mut().item_spacing = Vec2::new(space::S4, space::S6);
    let kind = match group {
        GroupRef::Dca(_) => "DCA",
        GroupRef::Mute(_) => "Mute group",
    };
    let count = members.len();
    let lines = [
        (name.to_owned(), Role::Strong, Token::Text),
        (format!("{kind} · {count}"), Role::Label, Token::Dim),
    ];
    for (line, role, token) in lines {
        let (at, _) = body.allocate_exact_size(Vec2::new(inner.width(), LINE), Sense::hover());
        paint_text(
            &body,
            at.left_center(),
            Align2::LEFT_CENTER,
            &line,
            role,
            token,
            at.width(),
        );
    }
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

/// The switches of a group column: a DCA's Mute or a mute group's large
/// On, then Mix (the group mix) and Settings….
fn group_switches(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, group: GroupRef, id: Id) {
    let height = Density::of(ui.ctx()).row();
    let row = |ui: &mut Ui, rows: f32| {
        let size = Vec2::new(ui.available_width(), height * rows);
        ui.allocate_exact_size(size, Sense::hover()).0
    };
    // A DCA's Mute, or a mute group's large On switch.
    let (on, rows, label, hint) = match group {
        GroupRef::Dca(dca) => {
            let muted = show.dca(dca).is_ok_and(|dca| dca.mute);
            (muted, 1.0, "Mute", "Mutes every member")
        }
        GroupRef::Mute(mute) => {
            let on = show.mute_group(mute).is_ok_and(|group| group.on);
            (
                on,
                (ROW * 3.0 / height).max(1.0),
                "On",
                "On mutes every member",
            )
        }
    };
    let rect = row(ui, rows);
    let switch = toggle_at(ui, rect, id.with(label), label, cx.online, on, Token::Warn);
    if switch.on_hover_text(hint).clicked() {
        press_mute(cx, show, group.into());
    }
    let mixing = cx.view.group_mix == Some(group);
    let rect = row(ui, 1.0);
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
        .on_hover_text("Show and set the members on the strip columns")
        .clicked()
    {
        cx.view.toggle_group_mix(group);
    }
    if let Some((dca, rect)) = spill {
        let on = cx.view.spill.is_some_and(|spill| spill.dca == dca);
        let response = toggle_at(ui, rect, id.with("spill"), "Spill", true, on, Token::Accent);
        if response
            .on_hover_text("Show the members on the mixer in place of the layer")
            .clicked()
        {
            cx.view.toggle_spill(dca);
        }
    }
    let rect = row(ui, 1.0);
    let settings = toggle_at(
        ui,
        rect,
        id.with("settings"),
        "Settings…",
        true,
        false,
        Token::Text,
    );
    if settings.on_hover_text("Name, colour and removal").clicked() {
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
/// the strip, and at least the height that the short layout folded away
/// ([`folded_height`]).
struct Lower<'a> {
    inner: Rect,
    id: Id,
    narrow: bool,
    /// The mixer's short layout is on ([`short`]).
    short: bool,
    /// A mixer column: it reports its fader travel ([`report_travel`]).
    mixer: bool,
    pre: &'a [Peak],
    post: &'a [Peak],
    strip: StripRef,
    folded: f32,
}

/// In touch mode the fader has at least this share of the column's height
/// (`docs/ui-design.md` §4, "Touch mode").
pub const FADER_SHARE: f32 = 0.4;
/// In touch mode the pan row shows only while the fader keeps this share
/// of the column with it.
const PAN_SHARE: f32 = 0.5;

impl Lower<'_> {
    /// True when a pan row fits over the fader: always with a mouse; in
    /// touch mode only while the fader keeps half the column with it. The pan is on the strip page and in the typed popover too.
    fn pan_fits(&self, ui: &Ui) -> bool {
        if Density::of(ui.ctx()) == Density::Mouse {
            return true;
        }
        let top = ui.cursor().top() + TOUCH + space::S6;
        let fader = (self.inner.bottom() - LINE - space::S8) - (top + space::S4 + LINE + space::S4);
        fader >= PAN_SHARE * self.inner.height()
    }

    /// The fader area: from under the controls above and the latch line to
    /// over the footer. Paints the strip's clip latch in the latch line, at
    /// the right, over the meter.
    fn fader_area(&self, ui: &Ui, cx: &mut Cx<'_>) -> Rect {
        let top = ui.cursor().top() + space::S4;
        meters::clip_latch(
            ui,
            cx,
            MeterId::Strip(self.strip),
            self.id.with("clip"),
            Pos2::new(self.inner.right(), top + LINE / 2.0),
            Align2::RIGHT_CENTER,
        );
        Rect::from_min_max(
            Pos2::new(self.inner.left(), top + LINE + space::S4),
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
    let line = ui.cursor().top() + space::S4 + LINE / 2.0;
    let area = lower.fader_area(ui, cx);
    if lower.mixer {
        report_travel(ui.ctx(), area.height() - lower.folded);
    }
    if let Some(text) = group_mute_text(show, view.strip).filter(|_| view.mute) {
        // The clip latch keeps the right end of the line.
        let room = (lower.inner.width() - space::S24 * 2.0).max(0.0);
        let state = paint_state(
            ui,
            lower.inner.left(),
            line,
            Token::Warn,
            &text,
            Token::Text,
            room,
        );
        ui.interact(state, lower.id.with("group-mute"), Sense::hover())
            .on_hover_text("A group mutes this strip; its own Mute is apart");
    } else {
        // The mark takes the line; the clip latch, while it shows, keeps
        // the right end.
        let latched = meters::latched(cx, MeterId::Strip(view.strip));
        let room = if latched {
            lower.inner.width() - space::S24 * 2.0
        } else {
            lower.inner.width()
        };
        super::automix::mark(
            ui,
            cx,
            show,
            view.strip,
            lower.inner.left(),
            line,
            room.max(0.0),
        );
    }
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
    let typed = footer(ui, cx, show, view.strip, lower, "fader", (shown, None));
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

/// The footer: `label` (or `Rejected` when the latest rejection names the
/// strip) at the left, the level at the right. A double-click on the level
/// types one, unless `inert` says why not (a send that does not exist);
/// returns it on Enter.
fn footer(
    ui: &mut Ui,
    cx: &Cx<'_>,
    show: &Show,
    strip: StripRef,
    lower: &Lower,
    label: &str,
    (level, inert): (f32, Option<&'static str>),
) -> Option<f32> {
    let inner = lower.inner;
    let at = Pos2::new(inner.left(), inner.bottom() - LINE / 2.0);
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
            .on_hover_text("The engine did not admit the latest change to this strip.");
    } else if !lower.narrow {
        // The label takes what the reading leaves, so "no send" is whole.
        let reading = galley(
            ui,
            fader_label(level),
            Role::Mono,
            Token::Text,
            f32::INFINITY,
        );
        paint_text(
            ui,
            at,
            Align2::LEFT_CENTER,
            label,
            Role::Label,
            Token::Dim,
            (inner.width() - reading.size().x - space::S6).max(inner.width() / 2.0),
        );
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
    // The reading's line; in touch mode the field is a touch row high.
    let row = Density::of(ui.ctx()).row();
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
        ui.interact(rect, id, Sense::hover()).on_hover_text(why);
        return None;
    }
    // While the field is open, Reset sits on a row over it.
    let reset = Rect::from_min_max(
        Pos2::new(
            right - width.max(0.0) - space::S12,
            rect.top() - row - space::S4,
        ),
        Pos2::new(right, rect.top() - space::S4),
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

/// Mix: makes this strip the active mix, or ends it. With Copy or Paste
/// armed, it is the target of the strip's sends.
fn mix_toggle(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, view: &StripView<'_>) {
    let id = ui.id().with(("strip-mix", view.strip));
    let height = Density::of(ui.ctx()).row();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
    let on = cx.view.mix == Some(view.strip);
    let hint = match view.strip {
        StripRef::Channel(_) => "Put the sends of this channel on the bus faders",
        StripRef::Bus(_) => "Put the sends to this bus on the faders",
    };
    let response = toggle_at(ui, rect, id, "Mix", true, on, Token::Accent);
    if verb_target(
        ui,
        cx,
        show,
        Target::Sends(view.strip),
        &response,
        radius::CONTROL,
    ) {
        return;
    }
    if response.on_hover_text(hint).clicked() {
        cx.view.toggle_mix(view.strip);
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
    if response.clone().on_hover_text(Target::hint(verb)).clicked() {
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
    view: &StripView<'_>,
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
    // column is wide enough, else a row each.
    let width = ui.available_width();
    let height = Density::of(ui.ctx()).row();
    let (on_rect, tap_rect) = if width >= 150.0 {
        let (row, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
        let on = Rect::from_min_size(row.min, Vec2::new(width / 3.0 - space::S2, height));
        let tap = Rect::from_min_max(Pos2::new(on.right() + space::S4, row.top()), row.max);
        (on, tap)
    } else {
        let mut row = || {
            ui.allocate_exact_size(Vec2::new(width, height), Sense::hover())
                .0
        };
        (row(), row())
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
        .on_hover_text(format!("Add a send to {} at Off", bus.name))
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
    if segmented_at(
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
    // Remove is not a show-time control: in touch mode or a short window it
    // is on the strip page, and the send fader keeps the room.
    if !lower.narrow
        && Density::of(ui.ctx()) == Density::Mouse
        && !lower.short
        && two_step(
            ui,
            &mut cx.view.armed,
            Armed::RemoveSend(from, to),
            "Remove",
            "Confirm",
            enabled,
        )
    {
        cx.transact(vec![Edit::RemoveSend { from, to }]);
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
    // In a short window the send's LCR share or surround position is on
    // the strip page only: the send fader keeps the room.
    if let Some(send) = &send
        && !lower.short
    {
        crate::screens::surround::send_controls(ui, cx, show, from, send);
    }
    let (shown, moved) = send_fader(ui, cx, lower, send, colour, bus);
    let label = if send.is_some() { "send" } else { "no send" };
    let exists = send.is_some();
    let inert = (!exists).then_some(PRESS_SEND);
    let typed = footer(ui, cx, show, view.strip, lower, label, (shown, inert));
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
    let area = lower.fader_area(ui, cx);
    if lower.mixer {
        report_travel(ui.ctx(), area.height() - lower.folded);
    }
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
    let area = lower.fader_area(ui, cx);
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
        .on_hover_text(why);
}

/// A channel's input chip (which opens the input picker) and its source
/// side; a bus's width.
fn chips(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, view: &StripView<'_>) {
    // In touch mode the row is a touch target high, the chips in its middle.
    let height = Density::of(ui.ctx()).row().max(CHIP);
    let (row, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
    let row = Rect::from_center_size(row.center(), Vec2::new(row.width(), CHIP));
    let id = ui.id().with(("strip-chips", view.strip));
    let channel = match view.strip {
        StripRef::Channel(channel) => show.channel(channel).ok(),
        StripRef::Bus(_) => None,
    };
    let Some(channel) = channel else {
        let text = width_name(view.width);
        let rect = Rect::from_min_size(row.min, Vec2::new(chip_width(ui, text), CHIP));
        chip_at(ui, rect, id, text, ChipTone::Quiet, false);
        return;
    };
    let side = match channel.source {
        SourceSide::A => "A",
        SourceSide::B => "B",
    };
    let ganged = show.gang_of(channel.id).is_some();
    // In touch mode the mark's target is wider than its `G`: the gap keeps
    // it off the input chip's target.
    let g = chip_width(ui, "G");
    let target = Density::of(ui.ctx()).hit(Rect::from_min_size(Pos2::ZERO, Vec2::new(g, CHIP)));
    let pad = (target.width() - g) / 2.0;
    let gang_least = if ganged { g + space::S4 + pad } else { 0.0 };
    // The source side (a channel on B always says so) and the gang mark
    // keep their room; the input takes what is left.
    let room = row.width() - space::S4 - chip_width(ui, side) - gang_least;
    // "No input" where it fits, else "None".
    let missing = if chip_width(ui, "No input") <= room {
        "No input"
    } else {
        "None"
    };
    let (text, tone) = input_label(show, channel).map_or_else(
        || (missing.to_owned(), ChipTone::Warn),
        |label| (label, ChipTone::Neutral),
    );
    // Shorter before cut, as the Patch matrix heads its columns: `In 8–9`
    // reads `8–9`, `Play 3` reads `P3`, then `3`.
    let full = text.clone();
    let text = match text.split_once(' ') {
        Some((word, number)) if chip_width(ui, &text) > room && tone == ChipTone::Neutral => {
            let short = format!("{}{number}", word.chars().next().unwrap_or_default());
            if word != "In" && chip_width(ui, &short) <= room {
                short
            } else {
                number.to_owned()
            }
        }
        _ => text,
    };
    // Before the input is cut, the gap before the gang mark gives its room
    // (the side chip still keeps the two targets apart), then the side chip,
    // which is then not drawn. The gang mark keeps its own room.
    let width = chip_width(ui, &text);
    let gap = if ganged { pad } else { 0.0 };
    let (pad, borrowed, room) = if width <= room {
        (pad, false, room)
    } else if width <= room + gap {
        (0.0, false, room + gap)
    } else {
        (pad, true, room + space::S4 + chip_width(ui, side))
    };
    // Without its side chip, a channel on B says so in the input chip:
    // `6 B`, or `6B` where the space does not fit.
    let text = if borrowed && channel.source == SourceSide::B {
        let spaced = format!("{text} B");
        if chip_width(ui, &spaced) <= room {
            spaced
        } else {
            format!("{text}B")
        }
    } else {
        text
    };
    let rect = Rect::from_min_size(
        row.min,
        Vec2::new(chip_width(ui, &text).min(room.max(0.0)), CHIP),
    );
    let response = chip_at(ui, rect, id.with("input"), &text, tone, cx.online)
        .on_hover_text(format!("{full}: the input of the active source, {side}"));
    if response.clicked() {
        cx.view.overlay = Some((
            Overlay::InputPicker(channel.id, channel.source),
            response.rect.left_bottom(),
        ));
    }
    let side_rect = Rect::from_min_size(
        Pos2::new(rect.right() + space::S4, row.top()),
        Vec2::new(chip_width(ui, side), CHIP),
    );
    let side_shows = !borrowed && side_rect.right() <= row.right();
    if side_shows {
        chip_at(ui, side_rect, id.with("side"), side, ChipTone::Quiet, false)
            .on_hover_text("The active source");
    }
    let after = if side_shows {
        side_rect.right()
    } else {
        rect.right()
    };
    let gang = Rect::from_min_max(Pos2::new(after + space::S4 + pad, row.top()), row.max);
    if ganged && gang.width() >= g {
        crate::screens::gang::mark(ui, cx, show, channel.id, gang, id);
    }
}

/// `in` and a horizontal segmented meter of the input tap. A channel
/// whose input has a remote preamp reads its gain at the right, in dB
/// (faint while the device is offline); a click, a tap or Enter on it
/// opens the channel's preamp popover.
fn input_meter(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, strip: StripRef, input: &[Peak]) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), LINE), Sense::hover());
    let label = paint_text(
        ui,
        rect.left_center(),
        Align2::LEFT_CENTER,
        "in",
        Role::Label,
        Token::Dim,
        f32::INFINITY,
    );
    let channel = match strip {
        StripRef::Channel(id) => show.channel(id).ok(),
        StripRef::Bus(_) => None,
    };
    let gain = channel.and_then(|channel| {
        crate::screens::preamp::readout(cx, show, channel).map(|readout| (channel.id, readout))
    });
    let right = gain.map_or(rect.right(), |(channel, readout)| {
        let id = ui.id().with(("preamp-gain", strip));
        // The hit area is the whole line's height, wider than the digits.
        let width = galley(ui, &readout.text, Role::Mono, Token::Dim, f32::INFINITY)
            .size()
            .x;
        let target = Rect::from_min_max(
            Pos2::new(rect.right() - width - space::S8, rect.top()),
            rect.max,
        );
        let response = ui.interact(Density::of(ui.ctx()).hit(target), id, Sense::click());
        let token = match (response.hovered(), readout.online) {
            (true, _) => Token::Text,
            (false, true) => Token::Dim,
            (false, false) => Token::Faint,
        };
        let reading = paint_text(
            ui,
            rect.right_center(),
            Align2::RIGHT_CENTER,
            &readout.text,
            Role::Mono,
            token,
            f32::INFINITY,
        );
        focus_outline(ui, &response, target);
        if response.on_hover_text(readout.hover).clicked() {
            cx.view.overlay = Some((Overlay::Preamp(channel), target.left_bottom()));
        }
        reading.left() - space::S4
    });
    let meter = Rect::from_min_max(
        Pos2::new(label.right() + space::S6, rect.center().y - 3.0),
        Pos2::new(right, rect.center().y + 3.0),
    );
    horizontal_meter(ui, meter, input, cx.now, cx.online);
}

/// The eight insert slots. Click a filled slot to open it on the strip
/// page; click an empty one to pick an FX. A secondary click or a long
/// press opens the insert menu; a filled slot drags onto another slot
/// ([`inserts::gestures`]).
fn slots(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, view: &StripView<'_>) {
    if Density::of(ui.ctx()) == Density::Touch || short(ui.ctx()) {
        insert_summary(ui, cx, show, view);
        return;
    }
    let first_empty = view.inserts.iter().position(Option::is_none);
    let width = ui.available_width();
    // The used positions, then the first free one ("+ FX"); the mixer gives
    // every column of the screen the same row count (`slot_rows`), so the
    // controls under the slots line up.
    let rows = ui
        .data(|data| data.get_temp::<usize>(slot_rows_key()))
        .unwrap_or(view.inserts.len());
    let shown: Vec<(u8, &Option<FxId>)> = (0u8..)
        .zip(view.inserts)
        .filter(|(index, position)| position.is_some() || Some(usize::from(*index)) == first_empty)
        .collect();
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = space::S2;
        let blank = rows.saturating_sub(shown.len());
        for (index, position) in shown {
            let (state, instance) = SlotState::of(cx, show, view.strip, *position, index);
            let slot = InsertSlot {
                strip: view.strip,
                index,
            };
            let target = Target::Insert(slot);
            let interactive = state != SlotState::Empty || cx.online || target.armed(cx, show);
            let sense = match (interactive, instance.is_some() && cx.online) {
                (true, true) => Sense::click_and_drag(),
                (true, false) => Sense::click(),
                (false, _) => Sense::hover(),
            };
            let (rect, response) = ui.allocate_exact_size(Vec2::new(width, SLOT), sense);
            let add = first_empty == Some(usize::from(index));
            paint_slot(ui, cx, rect, &response, index, state, instance, add);
            if verb_target(ui, cx, show, target, &response, radius::CONTROL)
                || inserts::gestures(ui, cx, show, &response, (slot, radius::CONTROL))
            {
                continue;
            }
            let response = match (state, instance) {
                (SlotState::NotRunning, Some(fx)) => {
                    response.on_hover_text(placeholder_text(show, fx))
                }
                (SlotState::NoRuntime | SlotState::Fallback, Some(fx)) => {
                    no_runtime_hover(cx, response, fx.id)
                }
                _ => response,
            };
            if response.double_clicked()
                && let Some(fx) = instance
            {
                plugin::open_editor(cx, show, fx);
            }
            if !response.clicked() {
                continue;
            }
            if instance.is_some() {
                cx.view.select(view.strip);
                cx.view.insert = Some(index);
                cx.view.screen = Screen::Strip;
            } else {
                cx.view.overlay = Some((Overlay::FxPicker(slot), response.rect.left_bottom()));
            }
        }
        // Rows that this strip does not need keep the columns aligned.
        for _ in 0..blank {
            ui.allocate_exact_size(Vec2::new(width, SLOT), Sense::hover());
        }
    });
}

/// The egui memory key of the insert row count of the mixer's columns in
/// this frame ([`slot_rows`]).
pub fn slot_rows_key() -> Id {
    Id::new("mixer-slot-rows")
}

/// The insert rows of every column of `strips` (the columns that show): the
/// most FX of one of them, plus one for "+ FX", at least three and at most
/// the insert positions.
pub fn slot_rows(show: &Show, strips: &[StripRef]) -> usize {
    let used = (strips.iter())
        .filter_map(|strip| show.strip(*strip).ok())
        .map(|strip| strip.inserts().iter().flatten().count())
        .max()
        .unwrap_or(0);
    (used + 1).clamp(3, usize::from(lambda_model::STRIP_INSERTS))
}

/// True when the mixer's columns fold, with a mouse ([`decide_fold`]): they
/// give the fader the room that the insert slots would take (one summary
/// row, as in touch mode), and in a mix also the input meter, Remove and
/// the LCR share or surround position.
fn short(ctx: &egui::Context) -> bool {
    Density::of(ctx) == Density::Mouse
        && ctx.data(|data| data.get_temp::<bool>(fold_key()).unwrap_or(false))
}

/// The fader travel that every column keeps unfolded; under it the columns
/// fold ([`decide_fold`]).
pub const LEAST_TRAVEL: f32 = 250.0;

/// The egui memory key of this frame's fold ([`short`]).
fn fold_key() -> Id {
    Id::new("mixer-fold")
}

/// The egui memory key of the least fader travel that the columns of this
/// frame would have unfolded ([`report_travel`]).
fn travel_key() -> Id {
    Id::new("mixer-unfolded-travel")
}

/// Takes `travel`, a column's fader travel as it would be unfolded, into
/// the least of this frame.
fn report_travel(ctx: &egui::Context, travel: f32) {
    ctx.data_mut(|data| {
        let least = data.get_temp_mut_or(travel_key(), f32::INFINITY);
        *least = least.min(travel);
    });
}

/// Decides, once per frame before the mixer's columns draw, whether they
/// fold: when a fader of the last frame would have less than
/// [`LEAST_TRAVEL`] unfolded. A folded column reports its travel less at
/// least the height that it folded away, never more than it would have
/// unfolded, so a fold holds until the room is there: the decision does
/// not flip from frame to frame.
pub fn decide_fold(ctx: &egui::Context) {
    let (least, fold) = ctx.data_mut(|data| {
        (
            data.remove_temp::<f32>(travel_key()),
            data.get_temp::<bool>(fold_key()).unwrap_or(false),
        )
    });
    let next = least.map_or(fold, |least| least < LEAST_TRAVEL);
    if next != fold {
        ctx.data_mut(|data| data.insert_temp(fold_key(), next));
        ctx.request_repaint();
    }
}

/// At least the height that the short layout took out of a column over its
/// fader ([`short`]): the insert slots over their summary row; in a mix
/// the input meter, the loudness lines of a bus, all the slots, Remove and
/// the LCR share (a surround position counts as all the room, so its fold
/// holds). Zero while the columns do not fold.
fn folded_height(
    ctx: &egui::Context,
    show: &Show,
    in_mix: bool,
    role: MixRole,
    narrow: bool,
    strip: StripRef,
) -> f32 {
    if !short(ctx) {
        return 0.0;
    }
    let row = LINE + space::S6;
    let rows = ctx
        .data(|data| data.get_temp::<usize>(slot_rows_key()))
        .unwrap_or(usize::from(lambda_model::STRIP_INSERTS));
    #[allow(clippy::cast_precision_loss, reason = "at most eight rows")]
    let slots = rows as f32 * SLOT + rows.saturating_sub(1) as f32 * space::S2;
    if !in_mix {
        return slots - Density::Mouse.row();
    }
    let bus = if matches!(strip, StripRef::Bus(_)) {
        2.0 * row
    } else {
        0.0
    };
    let send = match role {
        MixRole::Send { from, to } => {
            let remove = if narrow {
                0.0
            } else {
                LINE + space::S4 + space::S6
            };
            let place = match show.bus(to).map(|bus| bus.format) {
                Ok(format) if !format.is_surround() || find_send(show, from, to).is_none() => 0.0,
                Ok(lambda_model::BusFormat::Lcr) => 3.0 * row,
                _ => f32::INFINITY,
            };
            remove + place
        }
        MixRole::Own | MixRole::Out => 0.0,
    };
    row + bus + slots + space::S6 + send
}

/// In touch mode or a short window ([`short`]), the eight insert slots of a column fold to one row of
/// touch height, so a finger does not hit a slot by mistake: the count of
/// FX (`3 FX`), or the first state that needs a word (Rejected, Missing,
/// Fallback, No runtime) beside its dot, or "+ Add FX" with none. A tap
/// opens the strip page at the first FX (the strip page's blocks are the
/// touch targets of each insert), or with none the FX picker.
fn insert_summary(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, view: &StripView<'_>) {
    let height = Density::of(ui.ctx()).row();
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::click());
    let states: Vec<SlotState> = (0u8..)
        .zip(view.inserts)
        .map(|(index, position)| SlotState::of(cx, show, view.strip, *position, index).0)
        .collect();
    let first = view.inserts.iter().position(Option::is_some);
    let count = view.inserts.iter().flatten().count();
    let state = if first.is_some() {
        SlotState::Ready
    } else {
        SlotState::Empty
    };
    slot_background(ui, rect, state, response.hovered(), cx.online);
    let left = rect.left() + space::S8;
    let width = rect.width() - space::S16;
    let fault = states.iter().find(|state| {
        matches!(
            state,
            SlotState::Rejected | SlotState::Missing | SlotState::Fallback | SlotState::NoRuntime
        )
    });
    if let Some(fault) = fault {
        let (token, word) = fault.look();
        paint_state(ui, left, rect.center().y, token, word, token, width);
    } else {
        let (text, token) = match count {
            0 => ("+ Add FX".to_owned(), Token::Faint),
            count => (format!("{count} FX"), Token::Text),
        };
        paint_text(
            ui,
            Pos2::new(left, rect.center().y),
            Align2::LEFT_CENTER,
            text,
            Role::Label,
            token,
            width,
        );
    }
    focus_outline(ui, &response, rect);
    let response = response.on_hover_text("The inserts: open them on the strip page");
    if !response.clicked() || !cx.online && first.is_none() {
        return;
    }
    if let Some(index) = first {
        cx.view.select(view.strip);
        cx.view.insert = u8::try_from(index).ok();
        cx.view.screen = Screen::Strip;
    } else {
        let slot = InsertSlot {
            strip: view.strip,
            index: 0,
        };
        cx.view.overlay = Some((Overlay::FxPicker(slot), rect.left_bottom()));
    }
}

/// The right end of an insert slot in `rect`, whose name starts at
/// `left`: the gain reduction or the state dot. Returns where the rest of
/// the slot ends.
fn slot_state(
    ui: &Ui,
    cx: &Cx<'_>,
    rect: Rect,
    left: f32,
    state: SlotState,
    instance: Option<&FxInstance>,
) -> f32 {
    let mut right = rect.right() - space::S6;
    // A narrow slot keeps the name whole: a running FX there has no dot
    // (its name in the text colour says it runs) and no reduction reading
    // when the short name and the reading do not both fit.
    let narrow = rect.width() < NARROW;
    let short_fits = |room: f32| {
        instance.is_some_and(|fx| {
            let label = fx_label(ui, fx, Role::Label, 0.0);
            galley(ui, label, Role::Label, Token::Text, f32::INFINITY)
                .size()
                .x
                <= room
        })
    };
    let reading = instance
        .and_then(|fx| reduction(cx, fx))
        .filter(|_| state == SlotState::Ready)
        .map(|db| format!("-{db:.0}"))
        .filter(|words| {
            let width = galley(
                ui,
                words.as_str(),
                Role::MonoSmall,
                Token::Dim,
                f32::INFINITY,
            );
            !narrow || short_fits(right - left - width.size().x - space::S4)
        });
    if let Some(words) = reading {
        right = paint_text(
            ui,
            Pos2::new(right, rect.center().y),
            Align2::RIGHT_CENTER,
            words,
            Role::MonoSmall,
            Token::Dim,
            f32::INFINITY,
        )
        .left()
            - space::S4;
    } else if (instance.is_some() && !(narrow && state == SlotState::Ready))
        || matches!(state, SlotState::Rejected | SlotState::Missing)
    {
        let (token, _) = state.look();
        dot(ui, Pos2::new(right - 3.0, rect.center().y), token);
        right -= 3.0 * 2.0 + space::S4;
    }
    right
}

/// Paints one insert slot: the position number, the FX name, and at the
/// right the gain reduction or the state dot.
#[allow(clippy::too_many_arguments, reason = "one slot's facts")]
fn paint_slot(
    ui: &Ui,
    cx: &Cx<'_>,
    rect: Rect,
    response: &egui::Response,
    index: u8,
    state: SlotState,
    instance: Option<&FxInstance>,
    add: bool,
) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    slot_background(ui, rect, state, response.hovered(), cx.online);
    let number = paint_text(
        ui,
        Pos2::new(rect.left() + space::S6, rect.center().y),
        Align2::LEFT_CENTER,
        (index + 1).to_string(),
        Role::MonoSmall,
        Token::Faint,
        f32::INFINITY,
    );
    let left = number.right() + space::S4;
    let mut right = slot_state(ui, cx, rect, left, state, instance);
    if let (Some(fx), Some(show)) = (instance, cx.mirror.show())
        && fx_safe(&show.safes, fx.id)
    {
        right = safe_mark(ui, Pos2::new(right, rect.center().y), "S").left() - space::S4;
    }
    // A wide slot draws the curve of an EQ or dynamics FX before its
    // reading; the name takes the rest.
    if let (Some(fx), Some(show)) = (instance, cx.mirror.show())
        && rect.width() >= SLOT_CURVE_MIN
        && fx::small::has_curve(fx.kind)
        && state != SlotState::Missing
    {
        let curve = Rect::from_min_max(
            Pos2::new(right - SLOT_CURVE, rect.top() + space::S4),
            Pos2::new(right, rect.bottom() - space::S4),
        );
        let token = if state == SlotState::Ready {
            Token::Dim
        } else {
            Token::Faint
        };
        fx::small::paint(ui, curve, fx, show.rate, token);
        right = curve.left() - space::S4;
    }
    let name = match (state, instance) {
        (SlotState::Missing, _) => "Missing".to_owned(),
        (_, Some(fx)) => fx_label(ui, fx, Role::Label, right - left).to_owned(),
        (SlotState::Empty | SlotState::Rejected, None) if add && rect.width() < NARROW => {
            "+ FX".to_owned()
        }
        (SlotState::Empty | SlotState::Rejected, None) if add => "+ Add FX".to_owned(),
        _ => String::new(),
    };
    let token = if instance.is_some() || state == SlotState::Missing {
        state.name_token()
    } else {
        Token::Faint
    };
    paint_text(
        ui,
        Pos2::new(left, rect.center().y),
        Align2::LEFT_CENTER,
        name,
        Role::Label,
        token,
        (right - left).max(0.0),
    );
    focus_outline(ui, response, rect);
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
        .on_hover_text("Recall safe: no scene recall changes this FX");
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

/// Mute on one row; PFL and AFL on the next, or on a row each in a
/// narrow column (see [`pair`]). PFL and AFL act on this client's cue bus;
/// while solo in place is armed there, a channel's buttons read "PFL SIP"
/// and "AFL SIP", because a press mutes the other channels for the
/// audience.
fn toggles(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, view: &StripView<'_>) {
    let width = ui.available_width();
    let id = ui.id().with(("strip-toggles", view.strip));
    let height = Density::of(ui.ctx()).row();
    let (mute, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let cue = cx.view.cue;
    let may = |target| cx.online && cx.mirror.access().allows_param(&target);
    let (mute_on, solo_on) = (
        may(base_param(view.strip, Base::Mute)),
        may(ParamRef::solo(cue, view.strip)),
    );
    // A strip that a group or solo in place mutes, and not its own Mute,
    // says so in its Mute button, in the warn tint: apart from its own
    // Mute, which fills solid.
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
        .on_hover_text(format!(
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
    let sip = show.cue_bus(cue).solo_in_place && matches!(view.strip, StripRef::Channel(_));
    let solos = if sip {
        [("PFL SIP", Solo::Pfl), ("AFL SIP", Solo::Afl)]
    } else {
        [("PFL", Solo::Pfl), ("AFL", Solo::Afl)]
    };
    let current = show.solo(cue, view.strip);
    for (rect, (label, solo)) in pair(ui, [solos[0].0, solos[1].0]).into_iter().zip(solos) {
        let on = current == solo;
        let lit = if sip { Token::Fault } else { Token::Info };
        let response = toggle_at(ui, rect, id.with(label), label, solo_on, on, lit);
        let response = if sip {
            response.on_hover_text(format!(
                "Solo in place on {}: a solo mutes every other channel that is not solo-safe, \
                 for the audience too",
                cue.name()
            ))
        } else {
            response.on_hover_text(format!("Solo on {}", cue.name()))
        };
        if response.clicked() {
            press_solo(cx, show, view.strip, solo);
        }
    }
}

/// The places of two switches labelled `labels`: the halves of one row
/// when both words fit their half, else a row each.
fn pair(ui: &mut Ui, labels: [&str; 2]) -> [Rect; 2] {
    let width = ui.available_width();
    let height = Density::of(ui.ctx()).row();
    let half = (width - space::S4) / 2.0;
    let fits = labels.iter().all(|label| {
        galley(ui, *label, Role::Body, Token::Text, f32::INFINITY)
            .size()
            .x
            + space::S8
            <= half
    });
    let mut row = || {
        ui.allocate_exact_size(Vec2::new(width, height), Sense::hover())
            .0
    };
    if !fits {
        return [row(), row()];
    }
    let row = row();
    let half = Vec2::new((width - space::S4) / 2.0, height);
    [
        Rect::from_min_size(row.min, half),
        Rect::from_min_size(row.min + Vec2::new(half.x + space::S4, 0.0), half),
    ]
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
    // A narrow column keeps room for the fader's marks: a stereo meter is
    // two 4 px bars there.
    let meter_width = match peaks.len() {
        0 => 0.0,
        1 => 6.0,
        2 if area.width() < 64.0 => 8.0,
        2 => 14.0,
        n => n as f32 * 3.0 - 1.0,
    };
    let meter = Rect::from_min_max(
        Pos2::new(area.right() - meter_width, area.top()),
        area.right_bottom(),
    );
    let travel = Rect::from_min_max(
        area.left_top(),
        Pos2::new(meter.left() - space::S8, area.bottom()),
    );
    let sense = if enabled {
        Sense::click_and_drag()
    } else {
        Sense::hover()
    };
    let mut response = ui.interact(travel, id, sense);
    if let FaderLook::Absent(_, hint) = look {
        response = response.on_hover_text(hint);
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
    let labelled = travel.width() >= 52.0;
    let compact = !labelled && travel.width() >= 34.0;
    let thumb_width = if compact { 14.0 } else { 24.0 };
    let track_x = if labelled {
        travel.left() + 34.0
    } else if compact {
        travel.left() + 25.0
    } else {
        travel.center().x
    };
    let label_x = if labelled {
        track_x - space::S16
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
        Vec2::new(thumb_width, 10.0),
    );
    // Offline, an absent send's thumb is faint as every other.
    paint_thumb(ui, thumb, look, enabled || (absent && cx.online));
    if !peaks.is_empty() {
        vertical_meter(ui, meter, peaks, cx.now, cx.online);
        if let FaderLook::Send(_, Some(note)) = look {
            ui.interact(meter, id.with("meter"), Sense::hover())
                .on_hover_text(note)
                .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Other, true, note));
        }
        if travel.width() >= 58.0 {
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
    let corner = egui::CornerRadius::same(3);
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
