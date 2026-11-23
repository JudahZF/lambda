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
    GroupRef, InsertSlot, LayerItem, ParamRef, ParamSet, ParamValue, SendParam, Show, Solo,
    SourceSide, StripRef, Tap, Width, channel_count, range,
};
use lambda_protocol::{Request, RuntimeKind};

use crate::app::{Armed, Command, Cx, Overlay, Screen, SendDraft, Target, View, act};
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
    ChipTone, Typed, card, chip_at, chip_width, dashed_rect, dot, drag_position, focus_outline,
    galley, horizontal_meter, inline_slider, keep_drag, paint_state, paint_text, parse_value,
    toggle_at, two_step, typed, vertical_meter,
};
use crate::theme::{CHIP, HAIRLINE, LINE, ROW, Role, Token, radius, space};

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
    /// The solo state.
    pub solo: Solo,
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
            solo: channel.solo,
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
            solo: bus.solo,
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
        .map(|input| io_label("In", input.input, channel_count(channel.width)))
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
    let narrow = width < NARROW;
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
    let [input, _, post] = peaks(cx, view.strip, view.channels);
    chips(&mut body, cx, show, &view);
    input_meter(&mut body, cx, show, view.strip, &input);
    crate::screens::loudness::column_readings(&mut body, cx, show, view.strip);
    slots(&mut body, cx, show, &view);
    toggles(&mut body, cx, show, &view);
    mix_toggle(&mut body, cx, show, &view);
    let lower = Lower {
        inner,
        id,
        narrow,
        post: &post,
        strip: view.strip,
    };
    if let Some(group) = cx.view.group_mix {
        member_switch(&mut body, cx, show, view.strip, group, &lower);
        return;
    }
    match MixRole::of(show, cx.view.mix, view.strip) {
        MixRole::Own => own_controls(&mut body, cx, show, &view, &lower),
        MixRole::Send { from, to } => send_controls(&mut body, cx, show, &view, &lower, from, to),
        MixRole::Out => out_of_mix(&body, cx, show, &view, rect, &lower),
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

/// `Muted` and the names of the groups that mute `strip`, or `None` when
/// no group does.
pub fn group_mute_text(show: &Show, strip: StripRef) -> Option<String> {
    let names: Vec<&str> = show
        .muted_by(strip)
        .into_iter()
        .filter_map(|group| show.group_name(group).ok())
        .collect();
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
    let row = |ui: &mut Ui, rows: f32| {
        let size = Vec2::new(ui.available_width(), ROW * rows);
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
            (on, 3.0, "On", "On mutes every member")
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
            let half = Vec2::new((rect.width() - space::S4) / 2.0, ROW);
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
    let typed = level_reading(ui, cx, id.with("level"), inner.right(), at.y, half, shown);
    if let Some((db, gang)) = fader_move(moved, typed) {
        move_fader(cx, show, Bound::Param(ParamRef::DcaFader(dca)), db, gang);
    }
}

/// The parts of a column that its lower controls need: the inner rectangle,
/// the column's ID, the narrow flag, the post-fader peaks and the strip.
struct Lower<'a> {
    inner: Rect,
    id: Id,
    narrow: bool,
    post: &'a [Peak],
    strip: StripRef,
}

impl Lower<'_> {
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
    if let Some(value) = inline_slider(
        ui,
        lower.id.with("pan"),
        "Pan",
        view.pan,
        Scale::PAN,
        0.0,
        cx.online,
    ) {
        cx.set(base_param(view.strip, Base::Pan), ParamValue::Number(value));
    }
    let line = ui.cursor().top() + space::S4 + LINE / 2.0;
    let area = lower.fader_area(ui, cx);
    if let Some(text) = group_mute_text(show, view.strip) {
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
    }
    let (shown, moved) = fader(
        ui,
        cx,
        lower.id.with("fader"),
        area,
        view.fader_db,
        FaderLook::Plain,
        lower.post,
    );
    let typed = footer(ui, cx, show, view.strip, lower, "fader", shown);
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

/// The draft of the send from `from` to `to`, of the moved fader or of a
/// ganged one, while the show does not hold the send yet.
pub fn send_draft(view: &View, from: StripRef, to: BusId) -> Option<SendDraft> {
    view.send_draft
        .iter()
        .chain(&view.gang_drafts)
        .find(|draft| draft.from == from && draft.to == to)
        .copied()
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
            let draft = send_draft(view, from, to);
            let level = find_send(show, from, to).map_or_else(
                || draft.map_or(f32::NEG_INFINITY, |draft| draft.level_db),
                |send| send.level_db,
            );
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
/// request. A send that is missing is added, all in one transaction, and
/// a [`SendDraft`] keeps its level until the show holds it.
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
    // A send on its way takes the level in its draft; none is added twice.
    levels.retain(|&(from, to, db)| {
        if find_send(show, from, to).is_some() {
            return true;
        }
        let mut drafts = cx
            .view
            .send_draft
            .iter_mut()
            .chain(&mut cx.view.gang_drafts);
        if let Some(draft) = drafts.find(|draft| draft.from == from && draft.to == to) {
            draft.level_db = db;
            return false;
        }
        !adding_send(cx.mirror, from, to)
    });
    let changes = set_send_levels(show, &levels);
    for edit in &changes.edits {
        if let Edit::AddSend { from, send } = edit {
            let draft = SendDraft {
                from: *from,
                to: send.bus,
                level_db: send.level_db,
            };
            if bound
                == (Bound::Send {
                    from: *from,
                    to: send.bus,
                })
            {
                cx.view.send_draft = Some(draft);
            } else {
                cx.view.gang_drafts.push(draft);
            }
        }
    }
    sets.extend(changes.sets);
    if !changes.edits.is_empty() {
        cx.transact(changes.edits);
    }
    if !sets.is_empty() {
        cx.commands.push(Command::Request(Request::Set(sets)));
    }
}

/// Moves the fader of `strip`'s column by `step` dB, as the Up and Down
/// keys do. Down past [`MIDI_FLOOR_DB`] goes to off; Up from off goes to
/// it. The top of the range stops it.
pub fn nudge(cx: &mut Cx<'_>, show: &Show, strip: StripRef, step: f32) {
    let Some((bound, level)) = bound_fader(show, cx.view, strip).filter(|_| cx.online) else {
        return;
    };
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
    let sets = ganged_solo(show, strip, solo, &cx.view.gang(strip.into()));
    if cx.online && !sets.is_empty() {
        cx.commands.push(Command::Request(Request::Set(sets)));
    }
}

/// Turns the send from `from` to `to` on or off (`on`), and in the same
/// request the send that each other selected column shows in this mix,
/// when the column is selected. A column with no send gets no set.
fn press_send_on(cx: &mut Cx<'_>, show: &Show, from: StripRef, to: BusId, on: bool) {
    let bound = Bound::Send { from, to };
    let gang = bound_item(cx.view, bound).map_or_else(Vec::new, |item| cx.view.gang(item));
    let sends = gang
        .into_iter()
        .filter_map(|item| item_fader(show, cx.view, item))
        .filter_map(|(bound, _)| match bound {
            Bound::Send { from, to } => Some((from, to)),
            Bound::Param(_) => None,
        })
        .chain([(from, to)]);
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

/// The footer: `label` (or `Rejected` when the latest rejection names the
/// strip) at the left, the level at the right. A double-click on the level
/// types one; returns it on Enter.
fn footer(
    ui: &mut Ui,
    cx: &Cx<'_>,
    show: &Show,
    strip: StripRef,
    lower: &Lower,
    label: &str,
    level: f32,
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
        paint_text(
            ui,
            at,
            Align2::LEFT_CENTER,
            label,
            Role::Label,
            Token::Dim,
            inner.width() / 2.0,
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
        lower.id.with("level"),
        inner.right(),
        at.y,
        width,
        level,
    )
}

/// A fader's level in mono, right-aligned at `right` on the line at `y`,
/// at most `width` wide, as `fader_label` reads it. A double-click types a
/// level (`-6`, `-6 dB`, `off`); returns it on Enter, in the fader's range.
pub fn level_reading(
    ui: &mut Ui,
    cx: &Cx<'_>,
    id: Id,
    right: f32,
    y: f32,
    width: f32,
    level: f32,
) -> Option<f32> {
    let rect = Rect::from_min_max(
        Pos2::new(right - width.max(0.0), y - LINE / 2.0),
        Pos2::new(right, y + LINE / 2.0),
    );
    match typed(ui, id, rect, cx.online, &fader_label(level)) {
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
        Typed::Entered(text) => parse_value(&Scale::FADER, &text),
    }
}

/// Mix: makes this strip the active mix, or ends it. With Copy or Paste
/// armed, it is the target of the strip's sends.
fn mix_toggle(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, view: &StripView<'_>) {
    let id = ui.id().with(("strip-mix", view.strip));
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW), Sense::hover());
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
/// The strip's own meter stays. With no send, the controls are off and the
/// fader is an outline at the bottom: its first move adds the send.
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
    let [on_rect, pre_rect] = pair(ui);
    let id = lower.id;
    if toggle_at(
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
    if toggle_at(
        ui,
        pre_rect,
        id.with("send-pre"),
        "Pre",
        enabled,
        pre,
        Token::Info,
    )
    .clicked()
    {
        cx.set(target(SendParam::Tap), ParamValue::Tap(tap));
    }
    if !lower.narrow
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
    ) && let Some(value) = inline_slider(
        ui,
        lower.id.with("send-pan"),
        "Send pan",
        send.map_or(0.0, |send| send.pan),
        Scale::PAN,
        0.0,
        enabled,
    ) {
        cx.set(target(SendParam::Pan), ParamValue::Number(value));
    }
    if let Some(send) = &send {
        crate::screens::surround::send_controls(ui, cx, show, from, send);
    }
    let (shown, moved) = send_fader(ui, cx, lower, bus, from, send, colour);
    let label = if send.is_some() { "send" } else { "no send" };
    let typed = footer(ui, cx, show, view.strip, lower, label, shown);
    if let Some((db, gang)) = fader_move(moved, typed) {
        move_fader(cx, show, Bound::Send { from, to }, db, gang);
    }
}

/// The fader of the send from `from` to `bus`: its level, the level of a
/// [`SendDraft`] while the send is on its way, or an outline at the bottom.
/// Returns the level to show, and the new level while the operator moves
/// it.
fn send_fader(
    ui: &Ui,
    cx: &mut Cx<'_>,
    lower: &Lower,
    bus: &Bus,
    from: StripRef,
    send: Option<BusSend>,
    colour: Color32,
) -> (f32, Option<f32>) {
    let draft = send_draft(cx.view, from, bus.id);
    let (value, look) = match (send, draft) {
        (Some(send), _) => (send.level_db, FaderLook::Send(colour)),
        (None, Some(draft)) => (draft.level_db, FaderLook::NoSend(colour)),
        (None, None) => (f32::NEG_INFINITY, FaderLook::NoSend(colour)),
    };
    let area = lower.fader_area(ui, cx);
    fader(
        ui,
        cx,
        lower.id.with("fader"),
        area,
        value,
        look,
        lower.post,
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
    let (row, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), CHIP), Sense::hover());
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
    let missing = if row.width() < NARROW - space::S16 {
        "None"
    } else {
        "No input"
    };
    let (text, tone) = input_label(show, channel).map_or_else(
        || (missing.to_owned(), ChipTone::Warn),
        |label| (label, ChipTone::Neutral),
    );
    let rect = Rect::from_min_size(
        row.min,
        Vec2::new(chip_width(ui, &text).min(row.width()), CHIP),
    );
    let response = chip_at(ui, rect, id.with("input"), &text, tone, cx.online)
        .on_hover_text("The input of the active source");
    if response.clicked() {
        cx.view.overlay = Some((
            Overlay::InputPicker(channel.id, channel.source),
            response.rect.left_bottom(),
        ));
    }
    let side = match channel.source {
        SourceSide::A => "A",
        SourceSide::B => "B",
    };
    let side_rect = Rect::from_min_size(
        Pos2::new(rect.right() + space::S4, row.top()),
        Vec2::new(chip_width(ui, side), CHIP),
    );
    if side_rect.right() <= row.right() {
        chip_at(ui, side_rect, id.with("side"), side, ChipTone::Quiet, false)
            .on_hover_text("The active source");
    }
}

/// `in` and a horizontal segmented meter of the input tap. A channel
/// whose input has a remote preamp reads its gain at the right, in dB
/// (faint while the device is offline).
fn input_meter(ui: &mut Ui, cx: &Cx<'_>, show: &Show, strip: StripRef, input: &[Peak]) {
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
    let gain = channel.and_then(|channel| crate::screens::preamp::readout(cx, show, channel));
    let right = gain.map_or(rect.right(), |(gain, online)| {
        let token = if online { Token::Dim } else { Token::Faint };
        let reading = paint_text(
            ui,
            rect.right_center(),
            Align2::RIGHT_CENTER,
            &gain,
            Role::Mono,
            token,
            f32::INFINITY,
        );
        ui.interact(
            reading,
            ui.id().with(("preamp-gain", strip)),
            Sense::hover(),
        )
        .on_hover_text("Preamp gain, dB");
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
    let first_empty = view.inserts.iter().position(Option::is_none);
    let width = ui.available_width();
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = space::S2;
        for (index, position) in (0u8..).zip(view.inserts) {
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
    });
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
    let mut right = rect.right() - space::S6;
    let reading = instance.and_then(|fx| reduction(cx, fx));
    if let Some(db) = reading.filter(|_| state == SlotState::Ready) {
        right = paint_text(
            ui,
            Pos2::new(right, rect.center().y),
            Align2::RIGHT_CENTER,
            format!("-{db:.0}"),
            Role::MonoSmall,
            Token::Dim,
            f32::INFINITY,
        )
        .left()
            - space::S4;
    } else if instance.is_some() || matches!(state, SlotState::Rejected | SlotState::Missing) {
        let (token, _) = state.look();
        dot(ui, Pos2::new(right - 3.0, rect.center().y), token);
        right -= 3.0 * 2.0 + space::S4;
    }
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
        (_, Some(fx)) => fx.name().to_owned(),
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
/// narrow column (see [`pair`]).
fn toggles(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, view: &StripView<'_>) {
    let width = ui.available_width();
    let id = ui.id().with(("strip-toggles", view.strip));
    let (mute, _) = ui.allocate_exact_size(Vec2::new(width, ROW), Sense::hover());
    if toggle_at(
        ui,
        mute,
        id.with("mute"),
        "Mute",
        cx.online,
        view.mute,
        Token::Warn,
    )
    .clicked()
    {
        press_mute(cx, show, view.strip.into());
    }
    let solos = [("PFL", Solo::Pfl), ("AFL", Solo::Afl)];
    for (rect, (label, solo)) in pair(ui).into_iter().zip(solos) {
        let on = view.solo == solo;
        if toggle_at(ui, rect, id.with(label), label, cx.online, on, Token::Info).clicked() {
            press_solo(cx, show, view.strip, solo);
        }
    }
}

/// The places of two switches: the halves of one row, or in a narrow
/// column a row each, so their words fit.
fn pair(ui: &mut Ui) -> [Rect; 2] {
    let width = ui.available_width();
    let mut row = || {
        ui.allocate_exact_size(Vec2::new(width, ROW), Sense::hover())
            .0
    };
    if width < NARROW {
        return [row(), row()];
    }
    let row = row();
    let half = Vec2::new((width - space::S4) / 2.0, ROW);
    [
        Rect::from_min_size(row.min, half),
        Rect::from_min_size(row.min + Vec2::new(half.x + space::S4, 0.0), half),
    ]
}

/// Fader scale marks: dB and label.
const FADER_MARKS: [(f32, &str); 6] = [
    (10.0, "10"),
    (0.0, "0"),
    (-10.0, "10"),
    (-20.0, "20"),
    (-40.0, "40"),
    (-60.0, "60"),
];

/// Meter scale marks: dBFS and label. The meter is linear in dBFS, so it
/// has its own scale.
const METER_MARKS: [(f32, &str); 5] = [
    (0.0, "0"),
    (-6.0, "6"),
    (-12.0, "12"),
    (-20.0, "20"),
    (-40.0, "40"),
];

/// How a fader draws its thumb.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FaderLook {
    /// A strip fader or the cue level: a light thumb.
    Plain,
    /// A send level in mix mode: a thumb in the mix's colour.
    Send(Color32),
    /// A send that does not exist: an outlined thumb in the mix's colour.
    /// The first move adds the send; a double-click or a modifier click
    /// does not reset it.
    NoSend(Color32),
}

/// A vertical fader in `area` with its scale at the left and a segmented
/// meter of `peaks` at the right, with the meter's dBFS scale beside it
/// (no meter when `peaks` is empty). Drag moves it (Shift: finely); a
/// double-click, or Ctrl-click (Cmd-click on macOS), sets 0 dB. Offline, it
/// is faint and does not react. Returns the level to show, and the new
/// level while the operator moves it.
pub fn fader(
    ui: &Ui,
    cx: &Cx<'_>,
    id: Id,
    area: Rect,
    value: f32,
    look: FaderLook,
    peaks: &[Peak],
) -> (f32, Option<f32>) {
    let scale = Scale::FADER;
    let enabled = cx.online;
    // A surround bus: a narrow bar per channel, 2 px and a 1 px gap.
    #[allow(clippy::cast_precision_loss, reason = "at most 12 channels")]
    let meter_width = match peaks.len() {
        0 => 0.0,
        1 => 6.0,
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
    let response = ui.interact(travel, id, sense);
    // The drag keeps a position, not a level, so it can leave "Off".
    let position = drag_position(ui, &response, id, scale.position(value));
    let shown = scale.value(position);
    let y_for = |db: f32| travel.bottom() - scale.position(db) * travel.height();
    // A narrow travel has no room for the scale: the track goes in the
    // middle and the marks lose their labels.
    let labelled = travel.width() >= 48.0;
    let track_x = if labelled {
        travel.left() + 30.0
    } else {
        travel.center().x
    };
    let painter = ui.painter();
    for (db, label) in FADER_MARKS.into_iter().filter(|_| labelled) {
        let y = y_for(db);
        paint_text(
            ui,
            Pos2::new(track_x - space::S16, y),
            Align2::RIGHT_CENTER,
            label,
            Role::MonoSmall,
            if db == 0.0 { Token::Text } else { Token::Dim },
            f32::INFINITY,
        );
        painter.hline(
            track_x - space::S12..=track_x - space::S8 - HAIRLINE,
            y,
            Token::Faint.hairline(),
        );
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
    let thumb = Rect::from_center_size(Pos2::new(track_x, y_for(shown)), Vec2::new(24.0, 10.0));
    paint_thumb(ui, thumb, look, enabled);
    if !peaks.is_empty() {
        vertical_meter(ui, meter, peaks, cx.now, cx.online);
        if travel.width() >= 58.0 {
            meter_scale(ui, meter);
        }
    }
    focus_outline(ui, &response, travel);
    response.widget_info(|| egui::WidgetInfo::slider(enabled, f64::from(shown), "Fader"));
    let (command, fine) = ui.input(|input| (input.modifiers.command, input.modifiers.shift));
    let resets = !matches!(look, FaderLook::NoSend(_));
    let reset = response.double_clicked() || (response.clicked() && command);
    let new = if reset && resets {
        Some(scale.position(0.0))
    } else if response.dragged() {
        let fine = if fine { 0.1 } else { 1.0 };
        let delta = -response.drag_delta().y / travel.height() * fine;
        Some((position + delta).clamp(0.0, 1.0))
    } else {
        None
    };
    keep_drag(ui, &response, id, new);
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
        (true, FaderLook::Send(colour) | FaderLook::NoSend(colour)) => colour,
    };
    let corner = egui::CornerRadius::same(3);
    if let FaderLook::NoSend(_) = look {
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
