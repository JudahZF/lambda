//! One strip column of the mixer, and the parts that the strip page shares
//! with it.
//!
//! A column is a card. Top to bottom: the colour rail, the input chips,
//! the input meter, the eight insert slots, Mute, PFL and AFL, pan, and the
//! fader with its segmented post-fader meter and the meter's dBFS scale.
//! The name is in the name bar under the screen.
//!
//! The column always shows eight insert slots, so every strip has the same
//! rhythm. A slot for a position that the strip does not have (a channel
//! with four inserts, or a bus) is hatched.

use egui::{Align2, Id, Pos2, Rect, Sense, Ui, UiBuilder, Vec2};
use lambda_model::{
    Bus, BusParam, Channel, ChannelParam, Colour, FxId, FxInstance, FxKind, InsertSlot, ParamRef,
    ParamValue, Show, Solo, SourceSide, StripRef, Width, channel_count,
};

use crate::app::{Cx, Overlay, Screen};
use crate::meters::{Peak, fraction};
use crate::scale::{Scale, fader_label};
use crate::screens::fx::reduces_gain;
use crate::screens::patch::io_label;
use crate::theme::widgets::{
    ChipTone, card, chip_at, chip_width, dashed_rect, dot, drag_position, focus_outline, galley,
    hatched_rect, horizontal_meter, inline_slider, keep_drag, paint_state, paint_text, toggle_at,
    vertical_meter,
};
use crate::theme::{CHIP, HAIRLINE, LINE, ROW, Role, Token, radius, space};

/// The width of a strip column.
pub const STRIP_WIDTH: f32 = 112.0;
/// The insert slots that a column and the strip page always show.
pub const SLOTS: u8 = 8;
/// The height of an insert slot in a column.
const SLOT: f32 = 19.0;
/// Below this width, a column leaves out words that do not fit.
const NARROW: f32 = 96.0;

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
    /// Mono or stereo.
    pub width: Width,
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
            width: bus.width,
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
        rail_colour(colour),
    );
}

/// The input peaks, pre-fader and post-fader peaks of a strip; silence
/// when no frame came yet.
pub fn peaks(cx: &Cx<'_>, strip: StripRef, width: Width) -> [Vec<Peak>; 3] {
    let silent = || vec![Peak::default(); usize::from(channel_count(width))];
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
    /// The strip has no such position.
    Absent,
    /// No FX.
    Empty,
    /// The FX runs.
    Ready,
    /// The FX is bypassed.
    Bypassed,
    /// The engine does not run the FX kind: a placeholder.
    NotRunning,
    /// The latest rejection names the position.
    Rejected,
    /// The position names an FX that the show does not have.
    Missing,
}

impl SlotState {
    /// The state of position `index` of `strip`, and its FX.
    pub fn of<'a>(
        cx: &Cx<'_>,
        show: &'a Show,
        strip: StripRef,
        inserts: &[Option<FxId>],
        index: u8,
    ) -> (Self, Option<&'a FxInstance>) {
        let Some(position) = inserts.get(usize::from(index)) else {
            return (Self::Absent, None);
        };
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
        let Ok(instance) = show.fx(*fx) else {
            return (Self::Missing, None);
        };
        let state = if rejected {
            Self::Rejected
        } else if !cx.mirror.runs_fx(instance.kind) {
            Self::NotRunning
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
            Self::Absent => (Token::Faint, "No position"),
            Self::Empty => (Token::Faint, "Empty"),
            Self::Ready => (Token::Success, "Ready"),
            Self::Bypassed => (Token::Faint, "Bypassed"),
            Self::NotRunning => (Token::Faint, "Not running"),
            Self::Rejected => (Token::Fault, "Rejected"),
            Self::Missing => (Token::Fault, "Missing"),
        }
    }

    /// The colour of the FX name in this state.
    pub const fn name_token(self) -> Token {
        match self {
            Self::Ready => Token::Text,
            Self::Bypassed => Token::Dim,
            Self::Missing | Self::Rejected => Token::Fault,
            Self::Absent | Self::Empty | Self::NotRunning => Token::Faint,
        }
    }
}

/// The gain reduction of a running FX that reports it, in dB, when it is
/// at least half a dB.
pub fn reduction(cx: &Cx<'_>, instance: &FxInstance) -> Option<f32> {
    if !reduces_gain(instance.kind) || instance.bypass {
        return None;
    }
    cx.mirror
        .reduction(instance.id)
        .map(|peak| peak.level(cx.now).max(0.0))
        .filter(|db| *db >= 0.5)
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
    // strip, a double-click opens it.
    let background = ui.interact(rect, id.with("card"), Sense::click());
    if background.clicked() {
        cx.view.select(view.strip);
    }
    if background.double_clicked() {
        cx.view.select(view.strip);
        cx.view.screen = Screen::Strip;
    }
    card(ui, rect, cx.view.selected == Some(view.strip));
    paint_rail(ui, rect, view.colour);
    let inner = rect.shrink(space::S8);
    let mut body = ui.new_child(
        UiBuilder::new()
            .id_salt(id.with("body"))
            .max_rect(inner)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    body.spacing_mut().item_spacing = Vec2::new(space::S4, space::S6);
    let [input, _, post] = peaks(cx, view.strip, view.width);
    chips(&mut body, cx, show, &view);
    input_meter(&mut body, cx, &input);
    slots(&mut body, cx, show, &view);
    toggles(&mut body, cx, &view);
    if let Some(value) = inline_slider(
        &mut body,
        id.with("pan"),
        "Pan",
        view.pan,
        Scale::PAN,
        0.0,
        cx.online,
    ) {
        cx.set(base_param(view.strip, Base::Pan), ParamValue::Number(value));
    }
    let footer = Pos2::new(inner.left(), inner.bottom() - LINE / 2.0);
    let area = Rect::from_min_max(
        Pos2::new(inner.left(), body.cursor().top() + space::S8),
        Pos2::new(inner.right(), inner.bottom() - LINE - space::S8),
    );
    let shown = fader(
        &body,
        cx,
        id.with("fader"),
        area,
        view.fader_db,
        base_param(view.strip, Base::Fader),
        &post,
    );
    if rejected(cx, show, view.strip) {
        let word = if narrow { "" } else { "Rejected" };
        let state = paint_state(
            &body,
            footer.x,
            footer.y,
            Token::Fault,
            word,
            Token::Fault,
            inner.width() / 2.0 + space::S16,
        );
        body.interact(state, id.with("rejected"), Sense::hover())
            .on_hover_text("The engine did not admit the latest change to this strip.");
    } else if !narrow {
        paint_text(
            &body,
            footer,
            Align2::LEFT_CENTER,
            "fader",
            Role::Label,
            Token::Dim,
            inner.width() / 2.0,
        );
    }
    paint_text(
        &body,
        Pos2::new(inner.right(), footer.y),
        Align2::RIGHT_CENTER,
        fader_label(shown),
        Role::Mono,
        Token::Text,
        if narrow {
            inner.width() - space::S12
        } else {
            inner.width() / 2.0
        },
    );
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

/// `in` and a horizontal segmented meter of the input tap.
fn input_meter(ui: &mut Ui, cx: &Cx<'_>, input: &[Peak]) {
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
    let meter = Rect::from_min_max(
        Pos2::new(label.right() + space::S6, rect.center().y - 3.0),
        Pos2::new(rect.right(), rect.center().y + 3.0),
    );
    horizontal_meter(ui, meter, input, cx.now, cx.online);
}

/// The eight insert slots. Click a filled slot to open it on the strip
/// page; click an empty one to pick an FX.
fn slots(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, view: &StripView<'_>) {
    let first_empty = view.inserts.iter().position(Option::is_none);
    let width = ui.available_width();
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = space::S2;
        for index in 0..SLOTS {
            let (state, instance) = SlotState::of(cx, show, view.strip, view.inserts, index);
            let interactive = match state {
                SlotState::Absent => false,
                SlotState::Empty => cx.online,
                _ => true,
            };
            let sense = if interactive {
                Sense::click()
            } else {
                Sense::hover()
            };
            let (rect, response) = ui.allocate_exact_size(Vec2::new(width, SLOT), sense);
            let add = first_empty == Some(usize::from(index));
            paint_slot(ui, cx, rect, &response, index, state, instance, add);
            let response = match (state, instance) {
                (SlotState::NotRunning, Some(fx)) => {
                    response.on_hover_text(placeholder_text(fx.kind))
                }
                (SlotState::Absent, _) => {
                    response.on_hover_text(format!("This strip has no insert {}.", index + 1))
                }
                _ => response,
            };
            if !response.clicked() {
                continue;
            }
            if instance.is_some() {
                cx.view.select(view.strip);
                cx.view.insert = Some(index);
                cx.view.screen = Screen::Strip;
            } else {
                let slot = InsertSlot {
                    strip: view.strip,
                    index,
                };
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
    let painter = ui.painter();
    let hovered = response.hovered() && state != SlotState::Absent;
    match state {
        SlotState::Absent => hatched_rect(ui, rect),
        SlotState::Empty => {
            if hovered && cx.online {
                painter.rect_filled(rect, radius::CONTROL, Token::HoverFill.color());
            }
            dashed_rect(ui, rect, Token::Hairline, radius::CONTROL);
        }
        _ => {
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
    }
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
    let name = match (state, instance) {
        (SlotState::Missing, _) => "Missing".to_owned(),
        (_, Some(fx)) => fx.kind.name().to_owned(),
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

/// Why a placeholder does nothing, for operators.
pub fn placeholder_text(kind: FxKind) -> String {
    format!(
        "This engine does not run {}. Audio passes through; the settings are kept.",
        kind.name()
    )
}

/// Mute on one row; PFL and AFL on the next, or on a row each in a
/// narrow column.
fn toggles(ui: &mut Ui, cx: &mut Cx<'_>, view: &StripView<'_>) {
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
        cx.set(
            base_param(view.strip, Base::Mute),
            ParamValue::Switch(!view.mute),
        );
    }
    // In a narrow column, PFL and AFL each take a row.
    let narrow = width < NARROW;
    let half = (width - space::S4) / 2.0;
    let mut row = None;
    for (index, label, solo) in [(0.0, "PFL", Solo::Pfl), (1.0, "AFL", Solo::Afl)] {
        let rect = if narrow {
            ui.allocate_exact_size(Vec2::new(width, ROW), Sense::hover())
                .0
        } else {
            let row = *row.get_or_insert_with(|| {
                ui.allocate_exact_size(Vec2::new(width, ROW), Sense::hover())
                    .0
            });
            Rect::from_min_size(
                row.min + Vec2::new(index * (half + space::S4), 0.0),
                Vec2::new(half, ROW),
            )
        };
        let on = view.solo == solo;
        if toggle_at(ui, rect, id.with(label), label, cx.online, on, Token::Info).clicked() {
            let next = if on { Solo::Off } else { solo };
            cx.set(ParamRef::Solo(view.strip), ParamValue::Solo(next));
        }
    }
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

/// A vertical fader in `area` with its scale at the left and a segmented
/// meter of `peaks` at the right, with the meter's dBFS scale beside it
/// (no meter when `peaks` is empty). Drag moves it (Shift: finely);
/// Ctrl-click (Cmd-click on macOS) sets 0 dB. Offline, it is faint and does
/// not react. Returns the level to show.
pub fn fader(
    ui: &Ui,
    cx: &mut Cx<'_>,
    id: Id,
    area: Rect,
    value: f32,
    target: ParamRef,
    peaks: &[Peak],
) -> f32 {
    let scale = Scale::FADER;
    let enabled = cx.online;
    let meter_width = match peaks.len() {
        0 => 0.0,
        1 => 6.0,
        _ => 14.0,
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
    let thumb_token = if enabled { Token::Text } else { Token::Faint };
    let thumb = Rect::from_center_size(Pos2::new(track_x, y_for(shown)), Vec2::new(24.0, 10.0));
    painter.rect_filled(
        thumb.translate(Vec2::new(0.0, 1.0)),
        egui::CornerRadius::same(3),
        Token::Base.color(),
    );
    painter.rect_filled(thumb, egui::CornerRadius::same(3), thumb_token.color());
    if !peaks.is_empty() {
        vertical_meter(ui, meter, peaks, cx.now, cx.online);
        if travel.width() >= 58.0 {
            meter_scale(ui, meter);
        }
    }
    focus_outline(ui, &response, travel);
    response.widget_info(|| egui::WidgetInfo::slider(enabled, f64::from(shown), "Fader"));
    let (command, fine) = ui.input(|input| (input.modifiers.command, input.modifiers.shift));
    // A reset needs the modifier, so a stray double-click on a pulled-down
    // channel cannot jump it to unity.
    let new = if response.clicked() && command {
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
        Some(db) if db.total_cmp(&shown).is_ne() => {
            cx.set(target, ParamValue::Number(db));
            db
        }
        _ => shown,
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
