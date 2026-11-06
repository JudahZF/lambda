//! One strip column of the mixer, and the parts that the strip editor
//! shares with it.
//!
//! Top to bottom: header (index and name, inverted when selected), colour
//! rail, detail line, input meter, insert summary, mute and solo, pan, and
//! the fader with its segmented post-fader meter and the meter's dBFS
//! scale.

use egui::{Align2, Id, Pos2, Rect, Sense, Ui, UiBuilder, Vec2};
use lambda_model::{
    Bus, BusParam, Channel, ChannelParam, Colour, FxId, FxKind, ParamRef, ParamValue, Show, Solo,
    SourceSide, StripRef, Width,
};

use crate::app::{Cx, Screen};
use crate::meters::{Peak, fraction};
use crate::scale::{Scale, fader_label};
use crate::screens::plugin;
use crate::theme::widgets::{
    drag_position, focus_outline, galley, horizontal_meter, keep_drag, paint_text, slider, toggle,
    vertical_meter,
};
use crate::theme::{LINE, Role, Token, space};

/// The width of a strip column.
pub const STRIP_WIDTH: f32 = 96.0;
/// The most insert rows that a strip column shows.
const INSERT_ROWS: usize = 4;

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
    /// The detail line before a channel's source: `mono` or `stereo`.
    pub detail: &'static str,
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
            detail: width_name(channel.width),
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
            detail: width_name(bus.width),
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

/// The input, pre-fader and post-fader peaks of a strip; silence when no
/// frame came yet.
pub fn peaks(cx: &Cx<'_>, strip: StripRef, width: Width) -> [Vec<Peak>; 3] {
    let silent = || vec![Peak::default(); usize::from(lambda_model::channel_count(width))];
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

/// Draws one strip column. `index` is the operator number, such as `01`.
pub fn column(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, view: StripView<'_>, index: &str) {
    let height = ui.available_height();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(STRIP_WIDTH, height), Sense::hover());
    let id = Id::new(("strip", view.strip));
    ui.painter().vline(
        rect.right() - 0.5,
        rect.y_range(),
        Token::Hairline.hairline(),
    );
    header(ui, cx, id, rect, &view, index);
    let rail = Rect::from_min_size(
        Pos2::new(rect.left(), rect.top() + LINE + space::S4),
        Vec2::new(rect.width() - 1.0, 3.0),
    );
    ui.painter()
        .rect_filled(rail, 0.0, rail_colour(view.colour));
    let inner = Rect::from_min_max(
        Pos2::new(rect.left() + space::S8, rail.bottom() + space::S4),
        Pos2::new(rect.right() - space::S8 - 1.0, rect.bottom() - space::S8),
    );
    let mut body = ui.new_child(
        UiBuilder::new()
            .id_salt(id.with("body"))
            .max_rect(inner)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    body.spacing_mut().item_spacing = Vec2::new(space::S4, space::S4);
    let [input, _, post] = peaks(cx, view.strip, view.width);
    detail_line(&mut body, cx, show, &view);
    input_meter(&mut body, cx, &input);
    insert_summary(&mut body, cx, show, &view);
    toggles(&mut body, cx, &view);
    let pan = base_param(view.strip, Base::Pan);
    if let Some(value) = slider(
        &mut body,
        id.with("pan"),
        "Pan",
        view.pan,
        Scale::PAN,
        0.0,
        cx.online,
    ) {
        cx.set(pan, ParamValue::Number(value));
    }
    body.add_space(space::S4);
    let footer = LINE + space::S4;
    let area = Rect::from_min_max(
        Pos2::new(inner.left(), body.cursor().top() + space::S8),
        Pos2::new(inner.right(), inner.bottom() - footer),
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
    paint_text(
        &body,
        Pos2::new(area.center().x, inner.bottom() - LINE / 2.0),
        Align2::CENTER_CENTER,
        fader_label(shown),
        Role::Body,
        Token::Text,
        inner.width(),
    );
}

/// The header: index and name. Click selects; double-click opens the
/// strip editor.
fn header(ui: &Ui, cx: &mut Cx<'_>, id: Id, rect: Rect, view: &StripView<'_>, index: &str) {
    let header = Rect::from_min_size(rect.min, Vec2::new(rect.width() - 1.0, LINE + space::S4));
    let response = ui.interact(header, id.with("header"), Sense::click());
    let selected = cx.view.selected == Some(view.strip);
    let (fill, index_token, name_token) = match (selected, response.hovered()) {
        (true, _) => (Some(Token::Text), Token::Faint, Token::Base),
        (false, true) => (Some(Token::HoverFill), Token::Dim, Token::Text),
        (false, false) => (None, Token::Dim, Token::Text),
    };
    if let Some(fill) = fill {
        ui.painter().rect_filled(header, 0.0, fill.color());
    }
    let index_rect = paint_text(
        ui,
        Pos2::new(header.left() + space::S8, header.center().y),
        Align2::LEFT_CENTER,
        index,
        Role::Label,
        index_token,
        f32::INFINITY,
    );
    let left = index_rect.right() + space::S4;
    paint_text(
        ui,
        Pos2::new(left, header.center().y),
        Align2::LEFT_CENTER,
        view.name,
        Role::Title,
        name_token,
        header.right() - left - space::S4,
    );
    focus_outline(ui, &response, header);
    if response.clicked() {
        cx.view.select(view.strip);
    }
    if response.double_clicked() {
        cx.view.select(view.strip);
        cx.view.screen = Screen::Strip;
    }
}

/// The detail line: the width and a channel's active source, with `REJ`
/// at the right when the latest rejection names the strip.
fn detail_line(ui: &mut Ui, cx: &Cx<'_>, show: &Show, view: &StripView<'_>) {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), LINE), Sense::hover());
    let source = match view.source {
        Some(SourceSide::A) => "  A",
        Some(SourceSide::B) => "  B",
        None => "",
    };
    let rejected = cx
        .mirror
        .rejection()
        .is_some_and(|rejection| rejection.strips(show).contains(&view.strip));
    let reserved = if rejected { 28.0 } else { 0.0 };
    paint_text(
        ui,
        rect.left_center(),
        Align2::LEFT_CENTER,
        format!("{}{source}", view.detail),
        Role::Body,
        Token::Dim,
        rect.width() - reserved,
    );
    if rejected {
        paint_text(
            ui,
            rect.right_center(),
            Align2::RIGHT_CENTER,
            "REJ",
            Role::Body,
            Token::Fault,
            f32::INFINITY,
        );
        response.on_hover_text("The engine did not admit the latest change to this strip.");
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
        Pos2::new(label.right() + space::S6, rect.top() + space::S4),
        Pos2::new(rect.right(), rect.bottom() - space::S4),
    );
    horizontal_meter(ui, meter, input, cx.now, cx.online);
}

/// The filled insert positions, at most four rows. A row shows the FX
/// kind, `BYP` when bypassed, the gain reduction, and the runtime badge of
/// a plug-in that does not run on Linux, with the reason on hover; a
/// placeholder shows faint with `Not running`, as in the editor. Click
/// opens the strip editor at that position.
fn insert_summary(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, view: &StripView<'_>) {
    let filled: Vec<(u8, FxId)> = (0u8..)
        .zip(view.inserts)
        .filter_map(|(index, fx)| fx.map(|fx| (index, fx)))
        .collect();
    let overflow = filled.len() > INSERT_ROWS;
    let shown = if overflow {
        INSERT_ROWS - 1
    } else {
        filled.len()
    };
    let width = ui.available_width();
    for row in 0..INSERT_ROWS {
        let (rect, response) = ui.allocate_exact_size(Vec2::new(width, LINE), Sense::click());
        let entry = filled.get(row).filter(|_| row < shown);
        let runtime = entry
            .and_then(|(_, fx)| cx.mirror.rack(*fx))
            .map(|rack| rack.runtime);
        if response.hovered() {
            ui.painter()
                .rect_filled(rect, 0.0, Token::HoverFill.color());
        }
        let (text, token, right) = match entry {
            Some((_, fx)) => match show.fx(*fx) {
                Ok(instance) if !cx.mirror.runs_fx(instance.kind) => (
                    instance.kind.name().to_owned(),
                    Token::Faint,
                    Some(("Not running".to_owned(), Token::Dim)),
                ),
                Ok(instance) => {
                    let reduction = cx
                        .mirror
                        .reduction(*fx)
                        .map_or(0.0, |peak| peak.level(cx.now));
                    let right = if instance.bypass {
                        Some(("BYP".to_owned(), Token::Dim))
                    } else if reduction >= 0.5 {
                        Some((format!("-{reduction:.0}"), Token::Dim))
                    } else {
                        runtime
                            .and_then(plugin::runtime_badge)
                            .map(|(badge, token)| (badge.to_owned(), token))
                    };
                    let token = if instance.bypass {
                        Token::Dim
                    } else {
                        Token::Text
                    };
                    (instance.kind.name().to_owned(), token, right)
                }
                Err(_) => ("Missing".to_owned(), Token::Fault, None),
            },
            None if overflow && row == INSERT_ROWS - 1 => {
                (format!("{} more", filled.len() - shown), Token::Dim, None)
            }
            None if row == 0 => ("No inserts".to_owned(), Token::Faint, None),
            None => (String::new(), Token::Faint, None),
        };
        let mut text_right = rect.right();
        if let Some((label, token)) = right {
            text_right = paint_text(
                ui,
                rect.right_center(),
                Align2::RIGHT_CENTER,
                label,
                Role::Label,
                token,
                f32::INFINITY,
            )
            .left()
                - space::S4;
        }
        paint_text(
            ui,
            rect.left_center(),
            Align2::LEFT_CENTER,
            text,
            Role::Body,
            token,
            (text_right - rect.left()).max(0.0),
        );
        let placeholder = entry
            .and_then(|(_, fx)| show.fx(*fx).ok())
            .filter(|instance| !cx.mirror.runs_fx(instance.kind));
        let response = match (placeholder, runtime) {
            (Some(instance), _) => response.on_hover_text(placeholder_text(instance.kind)),
            (None, Some(runtime)) => response.on_hover_text(plugin::runtime_text(runtime)),
            (None, None) => response,
        };
        if response.clicked() {
            cx.view.select(view.strip);
            cx.view.insert = entry.map(|(index, _)| *index);
            cx.view.screen = Screen::Strip;
        }
    }
}

/// Why a placeholder does nothing, for operators.
pub fn placeholder_text(kind: FxKind) -> String {
    format!(
        "This engine does not run {}. Audio passes through; the settings are kept.",
        kind.name()
    )
}

/// Mute on one row; PFL and AFL on the next.
fn toggles(ui: &mut Ui, cx: &mut Cx<'_>, view: &StripView<'_>) {
    let width = ui.available_width();
    if toggle(ui, "Mute", cx.online, view.mute, Token::Warn, Some(width)).clicked() {
        cx.set(
            base_param(view.strip, Base::Mute),
            ParamValue::Switch(!view.mute),
        );
    }
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S4;
        let half = (width - space::S4) / 2.0;
        for (label, solo) in [("PFL", Solo::Pfl), ("AFL", Solo::Afl)] {
            let on = view.solo == solo;
            if toggle(ui, label, cx.online, on, Token::Info, Some(half)).clicked() {
                let next = if on { Solo::Off } else { solo };
                cx.set(ParamRef::Solo(view.strip), ParamValue::Solo(next));
            }
        }
    });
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
    let track_x = travel.left() + 30.0;
    let painter = ui.painter();
    for (db, label) in FADER_MARKS {
        let y = y_for(db);
        paint_text(
            ui,
            Pos2::new(track_x - space::S12, y),
            Align2::RIGHT_CENTER,
            label,
            Role::Label,
            if db == 0.0 { Token::Text } else { Token::Dim },
            f32::INFINITY,
        );
        painter.hline(
            track_x - space::S8..=track_x - space::S4,
            y,
            Token::Dim.hairline(),
        );
    }
    painter.rect_filled(
        Rect::from_center_size(
            Pos2::new(track_x, travel.center().y),
            Vec2::new(2.0, travel.height()),
        ),
        0.0,
        Token::Faint.color(),
    );
    let marker_token = match (enabled, response.hovered() || response.dragged()) {
        (false, _) => Token::Faint,
        (true, true) => Token::Text,
        (true, false) => Token::Dim,
    };
    painter.rect_filled(
        Rect::from_center_size(Pos2::new(track_x, y_for(shown)), Vec2::new(20.0, 3.0)),
        0.0,
        marker_token.color(),
    );
    if !peaks.is_empty() {
        vertical_meter(ui, meter, peaks, cx.now, cx.online);
        meter_scale(ui, meter);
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
            Token::Dim.hairline(),
        );
        let galley = galley(ui, label, Role::Label, Token::Dim, f32::INFINITY);
        let rect =
            Align2::RIGHT_CENTER.anchor_size(Pos2::new(meter.left() - space::S6, y), galley.size());
        if rect.top() >= free_from {
            free_from = rect.bottom();
            painter.galley(rect.min, galley, Token::Dim.color());
        }
    }
}
