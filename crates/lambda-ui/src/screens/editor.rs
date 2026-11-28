//! The strip page: one strip in full, after the processing view of a
//! console such as the A&H Avantis or SQ.
//!
//! The header names the strip (a click on the name edits it in place) and
//! opens its settings popover (name, colour, place, removal). Under it, the
//! blocks follow the signal, as a console's processing tabs do: the input,
//! then the eight insert positions, the same eight that a mixer column
//! shows. On a tall page they are a row across the top ([`grid_rects`]:
//! two rows where a block would be too narrow) with the card under them,
//! as on an Avantis; on a shorter page a column at the left
//! ([`column_rects`]) with the card beside them, as on an SQ, so an effect
//! editor keeps its height. An insert block drags onto an empty position
//! of the strip. The selected block opens its card with a caret at the
//! block; the mix column ([`mix_column`]) keeps the whole height at the
//! right (on a wide page with the pinned main strip's column,
//! [`pinned_column`], beside it). A second click on an insert's block shows the
//! input card again. The input block shows a channel's preamp gain (or its
//! source), trim and polarity over its input meter. A channel's input card
//! has framed zones in signal order, side by side where they fit
//! ([`zone`]): the preamp ([`preamp::part`]) and the source; the input
//! (trim and delay knobs, polarity, the delay unit, a stereo channel's
//! stereo mode and width); and the input meters. Under them are its direct
//! outputs and object. A bus's input card has its input profile, trim,
//! polarity and delay, where its pre-fader sends are taken, follow pan
//! (stereo), and lists its sources: the strips that send to it, each with
//! its send. [`View::insert`](crate::app::View::insert) selects the block:
//! `None` is the input. On a phone the card and the mix column stack under
//! the blocks.

use egui::{Align2, Id, Pos2, Rect, Sense, Ui, UiBuilder, Vec2};
use lambda_model::{
    BusId, BusParam, BusProfile, BusSend, ChannelParam, Colour, Edit, FxInstance, FxKind,
    InsertSlot, ObjectRef, ParamRef, ParamValue, PreFaderPoint, SendParam, Show, SourceSide,
    StereoMode, Strip, StripRef, Tap, Width, range,
};

use crate::app::{Armed, Cx, Overlay, Target};
use crate::edits::{can_send, fx_safe, sources};
use crate::scale::{Curve, DelayUnit, Format, Scale};
use crate::screens::mixer::{self, strip_label};
use crate::screens::notice::reason_text;
use crate::screens::strip::{
    SlotState, find_send, fx_label, input_label, no_runtime_hover, peaks, placeholder_text,
    rail_colour, reduction, rejected, safe_mark, verb_target, width_name,
};
use crate::screens::{fx, inserts, plugin, preamp};
use crate::theme::widgets::{
    ButtonKind, ChipTone, button, card, chip, chip_width, choice, dashed_rect, galley, note,
    paint_state, paint_text, segmented, slider, text, text_field, toggle, toggle_at, two_step,
    vertical_meter,
};
use crate::theme::{DOT, Density, HAIRLINE, LINE, ROW, Role, Token, radius, shadow, space};

/// The width of the mix column at the right.
const MIX: f32 = 150.0;
/// The width of the mix column on a page narrower than [`WIDE_PAGE`] (a
/// tablet), so the card keeps its room.
const NARROW_SIDE: f32 = 112.0;
/// From this page width the mix column is [`MIX`] wide.
const WIDE_PAGE: f32 = 1200.0;
/// From this page width the pinned main strip's column shows beside the
/// mix column ([`pinned_column`]); narrower, the card keeps the room.
const PINNED_PAGE: f32 = 1440.0;
/// The height of a block.
const BLOCK: f32 = 80.0;
/// Under this height an insert block is compact: two rows.
const FULL_BLOCK: f32 = 72.0;
/// The least height of an insert block with an FX in the column.
const LEAST_BLOCK: f32 = 52.0;
/// The height of an empty insert in the column, with a mouse.
const THIN_BLOCK: f32 = 30.0;
/// The least height of the input block in the column.
const INPUT_BLOCK: f32 = 60.0;
/// Under this page height the blocks stand in a column, so an effect
/// editor keeps its room and does not scroll.
const TALL_PAGE: f32 = 900.0;
/// The least width of an insert block in one row; narrower, they take two
/// rows.
const MIN_BLOCK: f32 = 72.0;
/// The widest an insert block gets when few show.
const MAX_BLOCK: f32 = 180.0;
/// The least page width with the mix column beside the chain and the
/// card; under it the page stacks ([`page`]).
const STACK_UNDER: f32 = 744.0;
/// The height of a stacked page, and of its mix column.
const STACKED_HEIGHT: f32 = 1280.0;
const STACKED_MIX: f32 = 520.0;
/// The stacked page's height while an insert card is open.
const STACKED_FX_HEIGHT: f32 = 1960.0;
/// The gap between the popout and its block, where the caret is.
const CARET: f32 = 8.0;
/// The narrowest inside of an insert block that draws the small curve.
const BLOCK_CURVE_MIN: f32 = 72.0;
/// The stereo width of a channel.
const STEREO_WIDTH: Scale = Scale {
    min: *range::STEREO_WIDTH.start(),
    max: *range::STEREO_WIDTH.end(),
    curve: Curve::Linear,
    format: Format::Percent,
};

/// Strip colours: muted tones that read on graphite. The first is "none".
pub const PALETTE: [Colour; 9] = [
    Colour { r: 0, g: 0, b: 0 },
    Colour {
        r: 0x8A,
        g: 0x8E,
        b: 0x96,
    },
    Colour {
        r: 0xB0,
        g: 0x8D,
        b: 0x57,
    },
    Colour {
        r: 0x7E,
        g: 0x9A,
        b: 0x6E,
    },
    Colour {
        r: 0x5F,
        g: 0x9C,
        b: 0x96,
    },
    Colour {
        r: 0x6C,
        g: 0x8C,
        b: 0xBF,
    },
    Colour {
        r: 0x96,
        g: 0x7A,
        b: 0xB0,
    },
    Colour {
        r: 0xB0,
        g: 0x6E,
        b: 0x86,
    },
    Colour {
        r: 0xB4,
        g: 0x6A,
        b: 0x58,
    },
];

/// Draws the strip page.
pub fn show(ui: &mut Ui, cx: &mut Cx<'_>) {
    let mirror = cx.mirror;
    let Some(show) = mirror.show() else {
        text(ui, "No show yet.", Role::Body, Token::Dim);
        return;
    };
    let full = ui.available_rect_before_wrap();
    ui.allocate_rect(full, Sense::hover());
    let area = mixer::area(full);
    let selected = cx
        .view
        .selected
        .filter(|strip| show.strip(*strip).is_ok())
        .or_else(|| show.strips().next().map(Strip::strip_ref));
    let Some(strip) = selected else {
        paint_text(
            ui,
            area.center(),
            Align2::CENTER_CENTER,
            "No strips yet. Add channels on the mixer.",
            Role::Body,
            Token::Dim,
            area.width(),
        );
        return;
    };
    cx.view.select(strip);
    let card = (cx.view.insert)
        .and_then(|index| *show.strip(strip).ok()?.inserts().get(usize::from(index))?)
        .filter(|id| show.fx(*id).is_ok_and(|fx| fx.kind == FxKind::Plugin));
    plugin::follow_card(cx, card);
    // Narrower than the two columns and a card between them (a phone): the
    // page stacks the blocks, the card and the mix column, and scrolls.
    if area.width() >= STACK_UNDER {
        let pinned = (area.width() >= PINNED_PAGE)
            .then(|| pinned_strip(show, cx, strip))
            .flatten();
        page(ui, cx, show, strip, pinned, area, false);
        return;
    }
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area));
    egui::ScrollArea::vertical()
        .id_salt("strip-page")
        .auto_shrink(false)
        .show(&mut child, |ui| {
            // An open insert page takes its whole height, so an effect's
            // controls do not scroll inside the page's scroll.
            let height = if cx.view.insert.is_some() {
                STACKED_FX_HEIGHT
            } else {
                STACKED_HEIGHT
            };
            let size = Vec2::new(ui.available_width(), height);
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            page(ui, cx, show, strip, None, rect, true);
        });
}

/// The strip page in `area`: the header, then the row of blocks across the
/// top, the mix column ([`mix_column`]) and the `pinned` main strip's
/// column ([`pinned_column`]) at the right, and the open card under the
/// blocks, with a caret up at its block. When `stacked` (a phone), the
/// card is under the blocks and the mix column under the card.
fn page(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    strip: StripRef,
    pinned: Option<StripRef>,
    area: Rect,
    stacked: bool,
) {
    let height = crate::theme::Density::of(ui.ctx()).control();
    let header = Rect::from_min_size(area.min, Vec2::new(area.width(), height));
    header_row(ui, cx, show, strip, header);
    let top = reasons(
        ui,
        cx,
        show,
        strip,
        Pos2::new(area.left(), header.bottom() + space::S10),
        area.width(),
    );
    let below = Rect::from_min_max(Pos2::new(area.left(), top), area.max);
    if stacked {
        let mix = below.with_min_y(area.bottom() - STACKED_MIX);
        let (selected, bottom) = blocks(ui, cx, show, strip, (below, Flow::Row));
        let card = Rect::from_min_max(
            Pos2::new(below.left(), bottom + CARET + space::S4),
            Pos2::new(below.right(), mix.top() - space::S12),
        );
        popout(ui, cx, show, strip, card, Caret::Up(selected.center().x));
        mix_column(ui, cx, show, strip, mix);
        return;
    }
    // As on the Avantis and SQ processing screens: the signal chain is one
    // row of blocks across the top, and the open block's card is under it.
    // The mix column (and the pinned main strip's) keeps the whole height
    // at the right.
    let side = if area.width() < WIDE_PAGE {
        NARROW_SIDE
    } else {
        MIX
    };
    let width = if pinned.is_some() {
        2.0 * side + space::S6
    } else {
        side
    };
    let mix = below.with_min_x(below.right() - width);
    let chain = below.with_max_x(mix.left() - space::S12);
    // On a tall page the blocks are a row over the card, as on an Avantis.
    // An effect editor needs the height of a short page: there the blocks
    // stand in a column at the left, as an SQ keeps the channel overview
    // beside a block's page. The flow follows the page alone, so a click
    // that opens or closes a card does not move the blocks.
    if area.height() < TALL_PAGE {
        let list = chain.with_max_x(chain.left() + NARROW_SIDE);
        let (selected, _) = blocks(ui, cx, show, strip, (list, Flow::Column));
        let card = chain.with_min_x(list.right() + CARET + space::S4);
        popout(ui, cx, show, strip, card, Caret::Left(selected.center().y));
    } else {
        let (selected, bottom) = blocks(ui, cx, show, strip, (chain, Flow::Row));
        let card = chain.with_min_y(bottom + CARET + space::S4);
        popout(ui, cx, show, strip, card, Caret::Up(selected.center().x));
    }
    side_columns(ui, cx, show, strip, pinned, mix, side);
}

/// The first strip of the mixer's pinned main section ([`mixer::pinned`])
/// that is not `strip`: the strip page shows its fader beside the strip's
/// own mix column.
fn pinned_strip(show: &Show, cx: &Cx<'_>, strip: StripRef) -> Option<StripRef> {
    mixer::pinned(show, cx.view.mix)
        .into_iter()
        .find_map(|(_, place)| match place {
            mixer::Place::Main(found) if found != strip => Some(found),
            _ => None,
        })
}

/// The mix column and, with a `pinned` strip, its column at the right of
/// it, in `rect`. With a pinned strip each is `side` wide; without one the
/// mix column takes `rect`.
fn side_columns(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    strip: StripRef,
    pinned: Option<StripRef>,
    rect: Rect,
    side: f32,
) {
    let Some(pinned) = pinned else {
        mix_column(ui, cx, show, strip, rect);
        return;
    };
    mix_column(ui, cx, show, strip, rect.with_max_x(rect.left() + side));
    pinned_column(ui, cx, show, pinned, rect.with_min_x(rect.right() - side));
}

/// The column of the pinned main strip `pinned` in `rect`, as the mixer's
/// main section draws its lower part ([`strip::mix_part`]): its number and
/// name, Mute, PFL and AFL, then its part in the active mix.
fn pinned_column(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, pinned: StripRef, rect: Rect) {
    let Some(view) = mixer::strip_view(show, pinned) else {
        return;
    };
    card(ui, rect, false);
    crate::screens::strip::paint_rail(ui, rect, view.colour);
    let inner = rect.shrink(space::S8);
    let id = Id::new(("strip-page-pinned", pinned));
    let mut body = ui.new_child(
        UiBuilder::new()
            .id_salt(id.with("body"))
            .max_rect(inner)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    body.spacing_mut().item_spacing = Vec2::new(space::S4, space::S6);
    let name = format!("{} {}", strip_label(show, pinned), view.name);
    text(&mut body, &name, Role::Body, Token::Text);
    let place = crate::screens::strip::MixPlace {
        card: rect,
        inner,
        id,
        mixer: false,
    };
    crate::screens::strip::mix_part(&mut body, cx, show, &view, &place, false);
}

/// How the blocks stand: in rows across the top, or in one column at the
/// left.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Flow {
    Row,
    Column,
}

/// Where the caret of the popout points: up at a block over it, at this x;
/// or left at a block beside it, at this y.
#[derive(Clone, Copy)]
enum Caret {
    Up(f32),
    Left(f32),
}

/// The mix column in `rect`: the strip's part in the mix that is being
/// mixed (`View::mix`), as a mixer column draws it ([`strip::mix_part`]):
/// Mute, PFL and AFL, then its own pan and fader, or its send to the mix
/// bus (or "+ Send"). Its head names the mix and opens the mix picker
/// ([`Overlay::MixPicker`]).
fn mix_column(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, strip: StripRef, rect: Rect) {
    let Some(view) = mixer::strip_view(show, strip) else {
        return;
    };
    card(ui, rect, false);
    let colour = match cx.view.mix {
        Some(mix) if mix != strip => crate::screens::strip::mix_colour(show, Some(mix)),
        _ => rail_colour(view.colour),
    };
    ui.painter().rect_filled(
        Rect::from_min_size(rect.min, Vec2::new(rect.width(), 3.0)),
        radius::SMALL,
        colour,
    );
    let inner = rect.shrink(space::S8);
    let id = Id::new(("strip-page-mix", strip));
    let mut body = ui.new_child(
        UiBuilder::new()
            .id_salt(id.with("body"))
            .max_rect(inner)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    body.spacing_mut().item_spacing = Vec2::new(space::S4, space::S6);
    let name = cx
        .view
        .mix
        .and_then(|mix| show.strip(mix).ok())
        .map_or_else(
            || "Own fader".to_owned(),
            |mix| format!("Mix · {}", mix.name()),
        );
    let head = crate::theme::widgets::picker(&mut body, &name, Token::Text, inner.width())
        .on_hover_text("The mix that this column shows: pick another");
    if head.clicked() {
        cx.view.overlay = Some((
            Overlay::MixPicker(strip),
            Pos2::new(head.rect.right() - 300.0, head.rect.bottom() + space::S6),
        ));
    }
    let place = crate::screens::strip::MixPlace {
        card: rect,
        inner,
        id,
        mixer: false,
    };
    crate::screens::strip::mix_part(&mut body, cx, show, &view, &place, false);
}

/// The kind of a strip in words: `Channel, mono`.
pub fn kind_text(show: &Show, strip: StripRef) -> String {
    match strip {
        StripRef::Channel(id) => show.channel(id).map_or_else(
            |_| String::new(),
            |ch| format!("Channel, {}", width_name(ch.width)),
        ),
        StripRef::Bus(id) => show.bus(id).map_or_else(
            |_| String::new(),
            |bus| {
                format!(
                    "{} bus, {}, {} inputs",
                    bus.preset.default_name(),
                    bus.format.name(),
                    bus.profile.get()
                )
            },
        ),
    }
}

/// The strip before or after `strip` in the show's order, channels then
/// buses.
fn neighbour(show: &Show, strip: StripRef, step: isize) -> Option<StripRef> {
    let strips: Vec<StripRef> = show.strips().map(Strip::strip_ref).collect();
    let index = strips.iter().position(|found| *found == strip)?;
    strips.get(index.checked_add_signed(step)?).copied()
}

/// The header: colour, number, name and chips at the left; the previous
/// and next strip, the strip library and Strip settings at the right.
fn header_row(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, strip: StripRef, rect: Rect) {
    let Ok(view) = show.strip(strip) else { return };
    // The actions first: the name and its chips take what they leave, so
    // nothing paints over them on a narrow screen.
    let actions_left = header_actions(ui, cx, show, strip, rect);
    let left = rect.with_max_x(actions_left - space::S8);
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(left)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    row.set_clip_rect(left.intersect(ui.clip_rect()));
    row.spacing_mut().item_spacing.x = space::S8;
    let (bar, _) = row.allocate_exact_size(Vec2::new(4.0, 22.0), Sense::hover());
    row.painter()
        .rect_filled(bar, radius::SMALL, rail_colour(view.colour()));
    text(&mut row, strip_label(show, strip), Role::Mono, Token::Dim);
    header_name(&mut row, cx, show, strip, view.name());
    row.add_space(space::S4);
    let mut chips = vec![(width_name(view.width()).to_owned(), ChipTone::Quiet)];
    if let StripRef::Channel(id) = strip
        && let Ok(channel) = show.channel(id)
    {
        let side = match channel.source {
            SourceSide::A => "A",
            SourceSide::B => "B",
        };
        chips.push(input_label(show, channel).map_or_else(
            || (format!("No input · {side}"), ChipTone::Warn),
            |label| (format!("{label} · {side}"), ChipTone::Neutral),
        ));
    }
    if rejected(cx, show, strip) {
        chips.insert(0, ("Rejected".to_owned(), ChipTone::Fault));
    }
    // A chip that does not fit whole is left out, not cut.
    for (words, tone) in chips {
        if row.available_width() < chip_width(&row, &words) {
            break;
        }
        chip(&mut row, &words, tone, false);
    }
}

/// The header's actions, right to left in `rect`: Strip settings, the
/// strip library (when the header has room; Strip settings holds it too),
/// and the next and previous strip. Returns the left of the last.
fn header_actions(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, strip: StripRef, rect: Rect) -> f32 {
    let mut actions = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    actions.spacing_mut().item_spacing.x = space::S6;
    let settings = button(&mut actions, "Strip settings…", ButtonKind::Outline, true);
    if settings.clicked() {
        cx.view.overlay = Some((
            Overlay::StripSettings(strip),
            Pos2::new(
                settings.rect.right() - 340.0,
                settings.rect.bottom() + space::S6,
            ),
        ));
    }
    if rect.width() >= NARROW_HEADER {
        let library = button(&mut actions, "Library…", ButtonKind::Outline, cx.online)
            .on_hover_text("Strip presets: recall or save this strip's processing");
        if library.clicked() {
            let pos = Pos2::new(
                library.rect.right() - 340.0,
                library.rect.bottom() + space::S6,
            );
            let overlay = Overlay::StripLibrary(strip);
            let filter = lambda_protocol::PresetFilter::Strip;
            crate::screens::library::open(cx.view, overlay, pos, filter, None, None);
        }
    }
    let next = neighbour(show, strip, 1);
    if button(&mut actions, "›", ButtonKind::Outline, next.is_some())
        .on_hover_text("Next strip")
        .clicked()
        && let Some(next) = next
    {
        cx.view.select(next);
    }
    let previous = neighbour(show, strip, -1);
    if button(&mut actions, "‹", ButtonKind::Outline, previous.is_some())
        .on_hover_text("Previous strip")
        .clicked()
        && let Some(previous) = previous
    {
        cx.view.select(previous);
    }
    actions.min_rect().left()
}

/// Below this width the header leaves out Library… (Strip settings holds
/// it), so the name keeps its room on a phone.
const NARROW_HEADER: f32 = 600.0;

/// The strip's name in the header. A click edits it in place: Enter
/// renames the strip, Esc or a click elsewhere cancels. With a verb armed,
/// the name is the target of the strip's processing.
fn header_name(row: &mut Ui, cx: &mut Cx<'_>, show: &Show, strip: StripRef, name: &str) {
    if let Some(draft) = &mut cx.view.title_edit {
        let response = text_field(row, draft, "Strip name", 240.0);
        if !response.lost_focus() {
            if !response.has_focus() {
                response.request_focus();
            }
            return;
        }
        let draft = draft.trim().to_owned();
        cx.view.title_edit = None;
        let enter = row.input(|input| input.key_pressed(egui::Key::Enter));
        if enter && cx.online && !draft.is_empty() && draft != name {
            cx.transact(vec![Edit::RenameStrip { strip, name: draft }]);
        }
        return;
    }
    let words = galley(row, name, Role::Wordmark, Token::Text, 360.0);
    let size = words.size() + Vec2::new(space::S4 * 2.0, 0.0);
    let density = crate::theme::Density::of(row.ctx());
    let size = density.least(Vec2::new(size.x, density.control()));
    let (rect, response) = row.allocate_exact_size(size, Sense::click());
    if response.hovered() && cx.view.verb.is_none() {
        row.painter().rect_stroke(
            rect,
            radius::CONTROL,
            Token::Dim.hairline(),
            egui::StrokeKind::Inside,
        );
    }
    row.painter().galley(
        Pos2::new(
            rect.left() + space::S4,
            rect.center().y - words.size().y / 2.0,
        ),
        words,
        Token::Text.color(),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, name));
    if verb_target(
        row,
        cx,
        show,
        Target::Strip(strip),
        &response,
        radius::CONTROL,
    ) {
        return;
    }
    if response.on_hover_text("Rename").clicked() && cx.online {
        cx.view.title_edit = Some(name.to_owned());
    }
}

/// The reasons of the latest rejection that name this strip or its FX,
/// one line each from `at`. Returns the top of what follows.
fn reasons(ui: &Ui, cx: &Cx<'_>, show: &Show, strip: StripRef, at: Pos2, width: f32) -> f32 {
    let Some(rejection) = cx.mirror.rejection() else {
        return at.y;
    };
    if !rejection.strips(show).contains(&strip) {
        return at.y;
    }
    let mut y = at.y;
    for reason in &rejection.rejected.reasons {
        let state = paint_state(
            ui,
            at.x,
            y + LINE / 2.0,
            Token::Fault,
            "Rejected",
            Token::Fault,
            f32::INFINITY,
        );
        paint_text(
            ui,
            Pos2::new(state.right() + space::S8, y + LINE / 2.0),
            Align2::LEFT_CENTER,
            reason_text(reason),
            Role::Body,
            Token::Text,
            width - state.width() - space::S8,
        );
        y += LINE + space::S4;
    }
    y + space::S6
}

/// The blocks of the strip in `rect`: the input block, then the insert
/// blocks, in rows across the top ([`grid_rects`]) or in one column
/// ([`column_rects`]). A click on a block opens its card;
/// a second click on the open insert card's block shows the input card.
/// Returns the selected block and the bottom of the blocks.
fn blocks(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    strip: StripRef,
    (rect, flow): (Rect, Flow),
) -> (Rect, f32) {
    let Ok(view) = show.strip(strip) else {
        return (rect, rect.top());
    };
    // The blocks: every insert position with a mouse; in touch mode the
    // used ones, the first free one and the selected one, as the mixer
    // folds its slots, so the FX page beside them keeps its room.
    let first_empty = view.inserts().iter().position(Option::is_none);
    let touch = crate::theme::Density::of(ui.ctx()) == crate::theme::Density::Touch;
    let shown: Vec<u8> = (0u8..)
        .zip(view.inserts())
        .filter(|(index, position)| {
            !touch
                || position.is_some()
                || first_empty == Some(usize::from(*index))
                || cx.view.insert == Some(*index)
        })
        .map(|(index, _)| index)
        .collect();
    let tiles = match flow {
        Flow::Row => grid_rects(rect, shown.len() + 1),
        Flow::Column => {
            let empty: Vec<bool> = (shown.iter())
                .map(|index| view.inserts()[usize::from(*index)].is_none())
                .collect();
            column_rects(ui, rect, &empty)
        }
    };
    let bottom = tiles.iter().map(Rect::bottom).fold(rect.top(), f32::max);
    let tile = |place: usize| tiles[place];
    let mut caret = tile(0);
    let input = tile(0);
    if input_block(ui, cx, show, strip, input).clicked() {
        cx.view.insert = None;
    }
    for (place, index) in (1usize..).zip(shown) {
        let position = &view.inserts()[usize::from(index)];
        let rect = tile(place);
        let (state, instance) = SlotState::of(cx, show, strip, *position, index);
        let selected = cx.view.insert == Some(index);
        if selected {
            caret = rect;
        }
        let slot = InsertSlot { strip, index };
        let look = BlockLook {
            state,
            selected,
            add: first_empty == Some(usize::from(index)),
            safe: instance.is_some_and(|fx| fx_safe(&show.safes, fx.id)),
        };
        let response = insert_block(ui, cx, slot, rect, instance, look);
        // The buttons come after the block, so they take their own clicks.
        if let Some(fx) = instance {
            block_buttons(ui, cx, slot, rect, fx, look);
        }
        let target = Target::Insert(slot);
        if verb_target(ui, cx, show, target, &response, radius::CARD)
            || inserts::gestures(ui, cx, show, &response, (slot, radius::CARD))
        {
            continue;
        }
        if response.double_clicked()
            && let Some(fx) = instance
        {
            plugin::open_editor(cx, show, fx);
        }
        if !response.clicked() {
            continue;
        }
        // A second click on the open card's block closes the card; the
        // second click of a double-click does not.
        if selected && !response.double_clicked() {
            cx.view.insert = None;
            continue;
        }
        cx.view.insert = Some(index);
        if instance.is_none() && cx.online {
            cx.view.overlay = Some((Overlay::FxPicker(slot), response.rect.left_bottom()));
        }
    }
    (caret, bottom)
}

/// The places of `count` blocks in rows across the top of `rect` (a
/// phone): one row, or two when a block would be narrower than
/// [`MIN_BLOCK`] (the input and the first half, then the rest), so every
/// name stays readable. A block is never wider than [`MAX_BLOCK`].
fn grid_rects(rect: Rect, count: usize) -> Vec<Rect> {
    #[allow(clippy::cast_precision_loss, reason = "at most nine blocks")]
    let count = count as f32;
    let one_row = (rect.width() - space::S6 * (count - 1.0)) / count;
    let per_row = if one_row >= MIN_BLOCK {
        count
    } else {
        (count / 2.0).ceil()
    };
    let width = ((rect.width() - space::S6 * (per_row - 1.0)) / per_row).min(MAX_BLOCK);
    (0..9u8)
        .map(f32::from)
        .take_while(|index| *index < count)
        .map(|index| {
            let (row, column) = if index < per_row {
                (0.0, index)
            } else {
                (1.0, index - per_row + 1.0)
            };
            Rect::from_min_size(
                Pos2::new(
                    rect.left() + column * (width + space::S6),
                    rect.top() + row * (BLOCK + space::S6),
                ),
                Vec2::new(width, BLOCK),
            )
        })
        .collect()
}

/// The places of the blocks in one column down `rect`: the input block,
/// then an insert block for each of `empty` (true: an empty position, a
/// thin row). The blocks with an FX share the height that is left, from
/// [`BLOCK`] down to [`LEAST_BLOCK`] (a compact block, [`insert_block`]);
/// the input block keeps the height of its three rows.
fn column_rects(ui: &Ui, rect: Rect, empty: &[bool]) -> Vec<Rect> {
    let density = Density::of(ui.ctx());
    let thin = density.row().max(THIN_BLOCK);
    let least = match density {
        Density::Mouse => LEAST_BLOCK,
        Density::Touch => LEAST_BLOCK + space::S8,
    };
    // In touch mode the gap keeps the touch areas of IN and of the menu
    // button of the next block apart.
    let gap = match density {
        Density::Mouse => space::S2,
        Density::Touch => space::S10,
    };
    #[allow(clippy::cast_precision_loss, reason = "at most nine blocks")]
    let (used, thin_count, gaps) = (
        empty.iter().filter(|empty| !**empty).count() as f32,
        empty.iter().filter(|empty| **empty).count() as f32,
        empty.len() as f32 * gap,
    );
    let room = rect.height() - gaps - thin_count * thin;
    let input = (room / (used + 1.0)).clamp(INPUT_BLOCK, BLOCK);
    let block = ((room - input) / used.max(1.0)).clamp(least, BLOCK);
    let mut top = rect.top();
    let mut place = |height: f32| {
        let tile =
            Rect::from_min_size(Pos2::new(rect.left(), top), Vec2::new(rect.width(), height));
        top = tile.bottom() + gap;
        tile
    };
    std::iter::once(place(input))
        .chain(
            empty
                .iter()
                .map(|empty| place(if *empty { thin } else { block })),
        )
        .collect()
}

/// The three rows of the input block: label and value.
fn input_rows(cx: &Cx<'_>, show: &Show, strip: StripRef) -> Vec<(&'static str, String)> {
    match strip {
        StripRef::Channel(id) => show.channel(id).map_or_else(
            |_| Vec::new(),
            |ch| {
                let polarity = match (ch.width, ch.invert) {
                    (_, [false, false]) | (Width::Mono, [false, true]) => "Normal",
                    (Width::Mono, [true, _]) | (Width::Stereo, [true, true]) => "Inverted",
                    (Width::Stereo, [true, false]) => "L inverted",
                    (Width::Stereo, [false, true]) => "R inverted",
                };
                // The preamp gain where the input has a remote preamp, as
                // a console's channel overview shows it; else the source.
                let first = preamp::readout(cx, show, ch).map_or_else(
                    || {
                        (
                            "Source",
                            input_label(show, ch).unwrap_or_else(|| "none".to_owned()),
                        )
                    },
                    |gain| ("Gain", format!("{} dB", gain.text)),
                );
                vec![
                    first,
                    ("Trim", Scale::TRIM.label(ch.trim_db)),
                    ("Polarity", polarity.to_owned()),
                ]
            },
        ),
        StripRef::Bus(id) => show.bus(id).map_or_else(
            |_| Vec::new(),
            |bus| {
                vec![
                    ("Preset", bus.preset.default_name().to_owned()),
                    ("Inputs", bus.profile.get().to_string()),
                    ("Sources", sources(show, id).len().to_string()),
                ]
            },
        ),
    }
}

/// The input block: a channel's preamp gain (or source), trim and
/// polarity over its input meter; the preset, inputs and sources of a bus.
fn input_block(ui: &Ui, cx: &Cx<'_>, show: &Show, strip: StripRef, rect: Rect) -> egui::Response {
    let response = ui.interact(rect, Id::new(("block-input", strip)), Sense::click());
    let selected = cx.view.insert.is_none();
    card(ui, rect, selected);
    if response.hovered() && !selected {
        ui.painter().rect_stroke(
            rect,
            radius::CARD,
            Token::Dim.hairline(),
            egui::StrokeKind::Inside,
        );
    }
    let mut rows = input_rows(cx, show, strip);
    // A compact block keeps its first two rows over the meter.
    let compact = rect.height() < FULL_BLOCK;
    if compact {
        rows.truncate(2);
    }
    let pad = if compact { space::S6 } else { space::S10 };
    let inner = rect.shrink2(Vec2::new(space::S10, pad));
    // A narrow block shows the values alone, whole, in the same order.
    let whole = rows.iter().all(|(label, value)| {
        let label = galley(ui, *label, Role::Label, Token::Dim, f32::INFINITY)
            .size()
            .x;
        let value = galley(ui, value.as_str(), Role::Mono, Token::Text, f32::INFINITY)
            .size()
            .x;
        label + space::S4 + value <= inner.width()
    });
    for (row, (label, value)) in (0u8..).zip(rows) {
        let y = inner.top() + LINE / 2.0 + f32::from(row) * (LINE + space::S4);
        if !whole {
            paint_text(
                ui,
                Pos2::new(inner.left(), y),
                Align2::LEFT_CENTER,
                value,
                Role::Mono,
                Token::Text,
                inner.width(),
            );
            continue;
        }
        let label = paint_text(
            ui,
            Pos2::new(inner.left(), y),
            Align2::LEFT_CENTER,
            label,
            Role::Label,
            Token::Dim,
            inner.width() / 2.0,
        );
        paint_text(
            ui,
            Pos2::new(inner.right(), y),
            Align2::RIGHT_CENTER,
            value,
            Role::Mono,
            Token::Text,
            (inner.right() - label.right() - space::S4).max(0.0),
        );
    }
    // A channel's input level along the foot of the block.
    if let StripRef::Channel(id) = strip
        && let Ok(channel) = show.channel(id)
    {
        let channels = usize::from(lambda_model::channel_count(channel.width));
        let [levels, _, _] = peaks(cx, strip, channels);
        let bar = Rect::from_min_max(
            Pos2::new(rect.left() + space::S10, rect.bottom() - space::S6 - 3.0),
            Pos2::new(rect.right() - space::S10, rect.bottom() - space::S6),
        );
        crate::theme::widgets::horizontal_meter(ui, bar, &levels, cx.now, cx.online);
    }
    response
}

/// The width of a block's IN button.
const IN_WIDTH: f32 = 28.0;

/// How an insert block draws: its state, whether it is the selected
/// block, whether it is the first empty position (which says "+ Add FX"),
/// and whether the recall safes keep its FX safe.
#[derive(Clone, Copy, Debug)]
struct BlockLook {
    state: SlotState,
    selected: bool,
    add: bool,
    safe: bool,
}

impl BlockLook {
    /// True if the block has an IN button: an FX that is not disabled.
    fn has_in(self) -> bool {
        !matches!(
            self.state,
            SlotState::Empty | SlotState::Disabled | SlotState::Missing
        )
    }
}

/// The IN button of a block in `rect`: at the bottom right, in the
/// padding, a row high so that a finger hits it.
fn in_rect(rect: Rect) -> Rect {
    let pad = if rect.height() < FULL_BLOCK {
        space::S4
    } else {
        space::S6
    };
    Rect::from_min_size(
        Pos2::new(
            rect.right() - space::S4 - IN_WIDTH,
            rect.bottom() - pad - ROW,
        ),
        Vec2::new(IN_WIDTH, ROW),
    )
}

/// The menu button of the selected block in `rect`: at the top right.
fn menu_rect(rect: Rect) -> Rect {
    Rect::from_min_size(
        Pos2::new(rect.right() - space::S4 - ROW, rect.top() + space::S4),
        Vec2::splat(ROW),
    )
}

/// One insert block: the position, the safe mark and the state dot, the
/// FX name, and the gain reduction or the state in words. A disabled FX
/// has a dashed outline. A block with an FX also drags
/// ([`inserts::gestures`]).
fn insert_block(
    ui: &Ui,
    cx: &Cx<'_>,
    slot: InsertSlot,
    rect: Rect,
    instance: Option<&FxInstance>,
    look: BlockLook,
) -> egui::Response {
    let sense = if instance.is_some() && cx.online && cx.view.verb.is_none() {
        Sense::click_and_drag()
    } else {
        Sense::click()
    };
    let id = Id::new(("block-insert", slot.strip, slot.index));
    let response = ui.interact(rect, id, sense);
    let hovered = response.hovered();
    let state = look.state;
    let outline = if look.selected {
        Token::Accent
    } else if state == SlotState::Disabled {
        Token::Faint
    } else {
        Token::Hairline
    };
    match (state, instance) {
        (SlotState::Disabled, _) | (SlotState::Empty | SlotState::Rejected, None) => {
            if hovered {
                ui.painter()
                    .rect_filled(rect, radius::CARD, Token::HoverFill.color());
            }
            dashed_rect(ui, rect, outline, radius::CARD);
        }
        _ => {
            card(ui, rect, look.selected);
            if hovered && !look.selected {
                ui.painter().rect_stroke(
                    rect,
                    radius::CARD,
                    Token::Dim.hairline(),
                    egui::StrokeKind::Inside,
                );
            }
        }
    }
    // A compact block (in a short column) has two rows: the position and
    // the state over the name and IN; an empty one is one thin row.
    let compact = rect.height() < FULL_BLOCK;
    let inner = if compact {
        rect.shrink2(Vec2::new(
            space::S8,
            ((rect.height() - LINE) / 2.0).min(space::S6),
        ))
    } else {
        rect.shrink2(Vec2::new(space::S10, space::S10))
    };
    let row_y = inner.top() + LINE / 2.0;
    let (label, right) = top_row(ui, rect, inner, slot.index, instance.is_some(), look);
    let bottom = if look.has_in() {
        in_rect(rect).left() - space::S4
    } else {
        inner.right()
    };
    if compact {
        let top = Rect::from_min_max(
            Pos2::new(label.right() + space::S6, row_y - LINE / 2.0),
            Pos2::new(right - space::S4, row_y + LINE / 2.0),
        );
        compact_content(ui, cx, inner, top, bottom, instance, look);
    } else {
        block_content(ui, cx, inner, bottom, instance, look);
    }
    match (state, instance) {
        (SlotState::NotRunning, Some(fx)) => match cx.mirror.show() {
            Some(show) => response.on_hover_text(placeholder_text(show, fx)),
            None => response,
        },
        (SlotState::NoRuntime | SlotState::Fallback, Some(fx)) => {
            no_runtime_hover(cx, response, fx.id)
        }
        (SlotState::Disabled, Some(_)) => {
            response.on_hover_text("Disabled: it uses no DSP and adds no latency")
        }
        _ => response,
    }
}

/// The top row of an insert block in `rect` (inside `inner`), from the
/// right: the menu button's place, the state dot, the safe mark; then the
/// position, `Insert 2` (or `2` where that does not fit). Returns the
/// position's text rectangle and the right end of the row's free room.
fn top_row(
    ui: &Ui,
    rect: Rect,
    inner: Rect,
    index: u8,
    filled: bool,
    look: BlockLook,
) -> (Rect, f32) {
    let state = look.state;
    let row_y = inner.top() + LINE / 2.0;
    // The top row from the right: the menu button's place, the state dot,
    // the safe mark; the position takes what is left.
    let mut right = if look.selected && filled {
        menu_rect(rect).left() - space::S4
    } else {
        inner.right()
    };
    // The selected block has its menu button there instead of the dot: its
    // state word is on its last line, so "Insert 2" keeps its room.
    if (filled && !look.selected) || state == SlotState::Missing {
        let (dot, _) = state.look();
        ui.painter()
            .circle_filled(Pos2::new(right - 3.0, row_y), 3.0, dot.color());
        right -= DOT + space::S4;
    }
    let wide = inner.width() >= BLOCK_CURVE_MIN;
    if look.safe {
        let mark = if wide { "Safe" } else { "S" };
        right = safe_mark(ui, Pos2::new(right, row_y), mark).left() - space::S4;
    }
    let number = u16::from(index) + 1;
    let label = format!("Insert {number}");
    let room = right - inner.left();
    let label = if galley(ui, &label, Role::Label, Token::Dim, f32::INFINITY)
        .size()
        .x
        <= room
    {
        label
    } else {
        number.to_string()
    };
    let label = paint_text(
        ui,
        Pos2::new(inner.left(), row_y),
        Align2::LEFT_CENTER,
        label,
        Role::Label,
        Token::Dim,
        room.max(0.0),
    );
    (label, right)
}

/// The IN button of a block with an FX that is not disabled: lit while
/// the FX processes; one click bypasses it, or puts it back in. A
/// parameter set, as Bypass on the page. A placeholder's is off: the
/// operator cannot hear it. On the selected block, the menu button.
fn block_buttons(
    ui: &Ui,
    cx: &mut Cx<'_>,
    slot: InsertSlot,
    rect: Rect,
    fx: &FxInstance,
    look: BlockLook,
) {
    let id = Id::new(("block-buttons", slot.strip, slot.index));
    if look.has_in() {
        let enabled = cx.online && look.state != SlotState::NotRunning;
        let hint = if fx.bypass {
            "Bypassed: click to put it in"
        } else {
            "In: click to bypass"
        };
        let button = toggle_at(
            ui,
            in_rect(rect),
            id.with("in"),
            "IN",
            enabled,
            !fx.bypass,
            Token::Text,
        );
        if button.on_hover_text(hint).clicked() {
            cx.set(ParamRef::FxBypass(fx.id), ParamValue::Switch(!fx.bypass));
        }
    }
    if look.selected {
        let open = matches!(cx.view.overlay, Some((Overlay::SlotMenu(at), _)) if at == slot);
        let at = menu_rect(rect);
        let menu = toggle_at(ui, at, id.with("menu"), "…", true, open, Token::Accent);
        if menu.on_hover_text("Insert menu").clicked() {
            inserts::open_menu(cx, slot, at.left_bottom());
        }
    }
}

/// The lower part of an insert block: the FX name and its reading, the
/// state, or Add FX. The last row ends at `bottom`, before the IN button.
/// A reading that does not fit there is left out: the dot still says the
/// state.
fn block_content(
    ui: &Ui,
    cx: &Cx<'_>,
    inner: Rect,
    bottom: f32,
    instance: Option<&FxInstance>,
    look: BlockLook,
) {
    let state = look.state;
    let (dot, word) = state.look();
    let Some(fx) = instance else {
        if state == SlotState::Missing {
            paint_state(
                ui,
                inner.left(),
                inner.bottom() - LINE / 2.0,
                dot,
                word,
                Token::Fault,
                inner.width(),
            );
        } else if look.add {
            paint_text(
                ui,
                Pos2::new(inner.center().x, inner.center().y + space::S6),
                Align2::CENTER_CENTER,
                crate::screens::strip::fitting(ui, &["+ Add FX", "+ FX"], inner.width()),
                Role::Body,
                Token::Dim,
                inner.width(),
            );
        }
        return;
    };
    let (reading, role, token) = match reduction(cx, fx).filter(|_| state == SlotState::Ready) {
        Some(db) => (format!("GR {db:.1} dB"), Role::Mono, Token::Warn),
        None => (word.to_owned(), Role::Label, Token::Dim),
    };
    let last_row = Rect::from_min_max(
        Pos2::new(inner.left(), inner.bottom() - LINE),
        Pos2::new(bottom, inner.bottom()),
    );
    // A curve only for an FX that runs: the word of any other state needs
    // the last row.
    if let Some(show) = cx.mirror.show()
        && state == SlotState::Ready
        && inner.width() >= BLOCK_CURVE_MIN
        && fx::small::has_curve(fx.kind)
    {
        curve_content(ui, inner, last_row, fx, show, (&reading, role, token));
        return;
    }
    paint_text(
        ui,
        Pos2::new(inner.left(), inner.center().y + space::S4),
        Align2::LEFT_CENTER,
        fx_label(ui, fx, Role::Strong, inner.width()),
        Role::Strong,
        state.name_token(),
        inner.width(),
    );
    if fits(ui, &reading, role, last_row.width()) {
        paint_text(
            ui,
            last_row.left_center(),
            Align2::LEFT_CENTER,
            reading,
            role,
            token,
            last_row.width(),
        );
    }
}

/// True if `text` in `role` is at most `width` wide.
fn fits(ui: &Ui, text: &str, role: Role, width: f32) -> bool {
    galley(ui, text, role, Token::Text, f32::INFINITY).size().x <= width
}

/// The lower part of a wide insert block with an EQ or dynamics FX that
/// runs: its small curve, then `last_row` with the name and the reading.
/// The reading gives way to the name.
fn curve_content(
    ui: &Ui,
    inner: Rect,
    last_row: Rect,
    fx: &FxInstance,
    show: &Show,
    (reading, role, token): (&str, Role, Token),
) {
    let curve = Rect::from_min_max(
        Pos2::new(inner.left(), inner.top() + LINE + space::S2),
        Pos2::new(inner.right(), inner.bottom() - LINE - space::S2),
    );
    fx::small::paint(ui, curve, fx, show.rate, Token::Text);
    name_row(ui, last_row, fx, (reading, role, token), Token::Text);
}

/// `last_row` of a block: the FX's name at the left and `reading` at the
/// right when both fit (the short name if need be); else the name alone.
/// A name is never cut.
fn name_row(
    ui: &Ui,
    last_row: Rect,
    fx: &FxInstance,
    (reading, role, token): (&str, Role, Token),
    name_token: Token,
) {
    let reading = reading.trim_end_matches(" dB");
    let reading_width = galley(ui, reading, role, token, f32::INFINITY).size().x;
    let beside = last_row.width() - reading_width - space::S4;
    let label = fx_label(ui, fx, Role::Strong, beside);
    let label_width = galley(ui, label, Role::Strong, Token::Text, f32::INFINITY)
        .size()
        .x;
    let label = if label_width <= beside {
        paint_text(
            ui,
            last_row.right_center(),
            Align2::RIGHT_CENTER,
            reading,
            role,
            token,
            last_row.width(),
        );
        label
    } else {
        fx_label(ui, fx, Role::Strong, last_row.width())
    };
    paint_text(
        ui,
        last_row.left_center(),
        Align2::LEFT_CENTER,
        label,
        Role::Strong,
        name_token,
        last_row.width(),
    );
}

/// The content of a compact block, after its position: in `top` (the rest
/// of the top row) the small curve of an EQ or dynamics FX that is Ready,
/// else its state word or gain reduction; in the last row, which ends at
/// `bottom` before IN, the name (and the gain reduction beside it when the
/// curve took the top row and it fits). An empty position is a thin row:
/// "+ Add FX" at its right on the first one, `Missing` on a missing one.
fn compact_content(
    ui: &Ui,
    cx: &Cx<'_>,
    inner: Rect,
    top: Rect,
    bottom: f32,
    instance: Option<&FxInstance>,
    look: BlockLook,
) {
    let state = look.state;
    let (_, word) = state.look();
    let Some(fx) = instance else {
        let (text, token) = if state == SlotState::Missing {
            (word.to_owned(), Token::Fault)
        } else if look.add {
            (
                crate::screens::strip::fitting(ui, &["+ Add FX", "+ FX"], top.width()),
                Token::Dim,
            )
        } else {
            return;
        };
        paint_text(
            ui,
            top.right_center(),
            Align2::RIGHT_CENTER,
            text,
            Role::Body,
            token,
            top.width().max(0.0),
        );
        return;
    };
    let (reading, role, token) = match reduction(cx, fx).filter(|_| state == SlotState::Ready) {
        Some(db) => (format!("GR {db:.1} dB"), Role::Mono, Token::Warn),
        None => (word.to_owned(), Role::Label, Token::Dim),
    };
    let last_row = Rect::from_min_max(
        Pos2::new(inner.left(), inner.bottom() - LINE),
        Pos2::new(bottom, inner.bottom()),
    );
    let curve = cx.mirror.show().filter(|_| {
        state == SlotState::Ready && top.width() >= 24.0 && fx::small::has_curve(fx.kind)
    });
    if let Some(show) = curve {
        fx::small::paint(
            ui,
            top.shrink2(Vec2::new(0.0, 2.0)),
            fx,
            show.rate,
            Token::Text,
        );
        name_row(
            ui,
            last_row,
            fx,
            (&reading, role, token),
            state.name_token(),
        );
        return;
    }
    if fits(ui, &reading, role, top.width()) {
        paint_text(
            ui,
            top.right_center(),
            Align2::RIGHT_CENTER,
            reading,
            role,
            token,
            top.width(),
        );
    }
    paint_text(
        ui,
        last_row.left_center(),
        Align2::LEFT_CENTER,
        fx_label(ui, fx, Role::Strong, last_row.width()),
        Role::Strong,
        state.name_token(),
        last_row.width(),
    );
}

/// The popout of the selected block in `rect`, with its caret pointing at
/// the block.
fn popout(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, strip: StripRef, rect: Rect, caret: Caret) {
    let painter = ui.painter();
    painter.add(shadow().as_shape(rect, radius::CARD));
    card(ui, rect, false);
    let clamp = |at: f32, low: f32, high: f32| {
        at.clamp(low + space::S24, (high - space::S24).max(low + space::S24))
    };
    // The tip, then the two ends of the base on the card's edge, and the
    // step from the edge into the card that hides the hairline under it.
    let (tip, a, b, inward) = match caret {
        Caret::Up(x) => {
            let x = clamp(x, rect.left(), rect.right());
            (
                Pos2::new(x, rect.top() - CARET),
                Pos2::new(x - CARET, rect.top() + HAIRLINE),
                Pos2::new(x + CARET, rect.top() + HAIRLINE),
                Vec2::Y * HAIRLINE,
            )
        }
        Caret::Left(y) => {
            let y = clamp(y, rect.top(), rect.bottom());
            (
                Pos2::new(rect.left() - CARET, y),
                Pos2::new(rect.left() + HAIRLINE, y + CARET),
                Pos2::new(rect.left() + HAIRLINE, y - CARET),
                Vec2::X * HAIRLINE,
            )
        }
    };
    painter.add(egui::Shape::convex_polygon(
        vec![a, tip, b],
        Token::Surface.color(),
        egui::Stroke::NONE,
    ));
    painter.line_segment([a - inward, tip], Token::Hairline.hairline());
    painter.line_segment([tip, b - inward], Token::Hairline.hairline());
    let inner = rect.shrink2(Vec2::new(space::S16, space::S12));
    let mut body = ui.new_child(
        UiBuilder::new()
            .id_salt(("popout", strip))
            .max_rect(inner)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    // A finger has no wheel: in touch the bar says that more is below.
    let bar = if Density::of(ui.ctx()) == Density::Touch {
        egui::scroll_area::ScrollBarVisibility::AlwaysVisible
    } else {
        egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded
    };
    egui::ScrollArea::vertical()
        .id_salt(("popout-scroll", strip))
        .auto_shrink(false)
        .scroll_bar_visibility(bar)
        .show(&mut body, |ui| {
            let Ok(view) = show.strip(strip) else { return };
            match cx.view.insert {
                None => input_page(ui, cx, show, strip),
                Some(index) => {
                    let Some(position) = view.inserts().get(usize::from(index)) else {
                        return;
                    };
                    let (state, instance) = SlotState::of(cx, show, strip, *position, index);
                    match instance {
                        Some(fx) => fx_page(ui, cx, show, strip, index, state, fx),
                        None => empty_page(ui, cx, strip, index),
                    }
                }
            }
        });
}

/// The popout's title row: `title` and a dim `detail` at the left, a state
/// at the right.
fn popout_title(ui: &mut Ui, title: &str, detail: &str, state: Option<(Token, &str)>) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, LINE + space::S4), Sense::hover());
    let mut right = rect.right();
    if let Some((dot, word)) = state {
        let word_width = galley(ui, word, Role::Body, Token::Text, f32::INFINITY)
            .size()
            .x;
        right -= word_width + DOT + space::S6;
        paint_state(
            ui,
            right,
            rect.center().y,
            dot,
            word,
            Token::Text,
            f32::INFINITY,
        );
    }
    let title = paint_text(
        ui,
        rect.left_center(),
        Align2::LEFT_CENTER,
        title,
        Role::Title,
        Token::Text,
        right - rect.left(),
    );
    paint_text(
        ui,
        Pos2::new(title.right() + space::S8, rect.center().y),
        Align2::LEFT_CENTER,
        detail,
        Role::Body,
        Token::Dim,
        (right - title.right() - space::S16).max(0.0),
    );
    ui.add_space(space::S8);
    let (rule, _) = ui.allocate_exact_size(Vec2::new(width, HAIRLINE), Sense::hover());
    ui.painter()
        .hline(rule.x_range(), rule.center().y, Token::Hairline.hairline());
    ui.add_space(space::S12);
}

/// The input settings of a channel; the sources of a bus.
fn input_page(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, strip: StripRef) {
    let name = show
        .strip(strip)
        .map(|view| view.name().to_owned())
        .unwrap_or_default();
    popout_title(ui, "Input", &name, None);
    let channel_id = match strip {
        StripRef::Channel(id) => id,
        StripRef::Bus(id) => {
            bus_profile(ui, cx, show, id);
            bus_input(ui, cx, show, id);
            bus_sources(ui, cx, show, id);
            return;
        }
    };
    let Ok(channel) = show.channel(channel_id) else {
        return;
    };
    let id = Id::new(("input", strip));
    // As on the Avantis and SQ preamp pages: framed zones side by side,
    // in signal order, that stack when the card is narrow.
    // Three zones and the meters in one row; or the preamp, input and
    // meters with the preamp model under them; or one column.
    let width = ui.available_width() - space::S12;
    let row_of = |zones: f32| width >= ZONE * zones + METERS + space::S8 * zones;
    let columns = if row_of(3.0) {
        3.0
    } else if row_of(2.0) {
        2.0
    } else {
        1.0
    };
    let zone_width = if columns > 1.0 {
        ((width - METERS - space::S8 * columns) / columns).min(WIDE_ZONE)
    } else {
        width
    };
    let preamp_zone = |ui: &mut Ui, cx: &mut Cx<'_>| {
        zone(ui, "Preamp", zone_width, |ui| {
            let host = cx.mirror.host().map(|(report, _)| report);
            if preamp::sides(show, host, channel).is_empty() {
                note(
                    ui,
                    "No remote preamp: this input has digital trim only.",
                    Token::Dim,
                );
                ui.add_space(space::S8);
            } else {
                preamp::part(ui, cx, show, channel);
            }
            source_row(ui, cx, show, channel);
        });
    };
    let input_zone = |ui: &mut Ui, cx: &mut Cx<'_>| {
        zone(ui, "Input", zone_width, |ui| {
            input_controls(ui, cx, show, channel, id);
        });
    };
    let model_zone = |ui: &mut Ui, cx: &mut Cx<'_>, width: f32| {
        zone(ui, "Preamp model", width, |ui| {
            preamp_model(ui, cx, channel, id);
        });
    };
    if columns > 1.0 {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = space::S8;
            preamp_zone(ui, cx);
            input_zone(ui, cx);
            if columns > 2.0 {
                model_zone(ui, cx, zone_width);
            }
            zone(ui, "Meters", METERS, |ui| {
                input_meters(ui, cx, strip, channel.width);
            });
        });
        if columns < 3.0 {
            ui.add_space(space::S8);
            model_zone(ui, cx, zone_width * 2.0 + space::S8);
        }
    } else {
        preamp_zone(ui, cx);
        ui.add_space(space::S8);
        input_zone(ui, cx);
        ui.add_space(space::S8);
        model_zone(ui, cx, zone_width);
    }
    ui.add_space(space::S12);
    crate::screens::object::controls(ui, cx, show, channel);
}

/// The least width of a zone of a channel's input card; narrower, the
/// zones stack.
const ZONE: f32 = 260.0;
/// The widest zone of a channel's input card.
const WIDE_ZONE: f32 = 440.0;
/// The width of the meter zone of a channel's input card.
const METERS: f32 = 120.0;
/// The size of the dial of a knob on the input card.
const DIAL: f32 = 46.0;

/// A zone of a channel's input card, `width` wide: a hairline frame with
/// `title` over its contents.
fn zone(ui: &mut Ui, title: &str, width: f32, add_contents: impl FnOnce(&mut Ui)) {
    let margin = space::S10;
    egui::Frame::new()
        .stroke(Token::Hairline.hairline())
        .corner_radius(radius::TILE)
        .inner_margin(margin)
        .show(ui, |ui| {
            let inner = (width - margin * 2.0 - HAIRLINE * 2.0).max(0.0);
            ui.set_width(inner);
            ui.set_max_width(inner);
            ui.vertical(|ui| {
                text(ui, title, Role::Title, Token::Text);
                ui.add_space(space::S8);
                add_contents(ui);
            });
        });
}

/// The source row of a channel: `A · In 3 | B · none`.
fn source_row(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, channel: &lambda_model::Channel) {
    row(ui, "Source", |ui| {
        let sides = [SourceSide::A, SourceSide::B];
        let labels = sides.map(|side| {
            let input = show
                .patch
                .inputs
                .iter()
                .find(|input| input.channel == channel.id && input.side == side)
                .map_or_else(
                    || "none".to_owned(),
                    |input| {
                        crate::screens::patch::io_label(
                            crate::screens::patch::Port::In,
                            input.input,
                            lambda_model::channel_count(channel.width),
                        )
                    },
                );
            match side {
                SourceSide::A => format!("A · {input}"),
                SourceSide::B => format!("B · {input}"),
            }
        });
        let picked = sides.iter().position(|side| *side == channel.source);
        let labels = labels.each_ref().map(String::as_str);
        if let Some(index) = choice(ui, &labels, picked, cx.online) {
            cx.set(
                ParamRef::Channel(channel.id, ChannelParam::Source),
                ParamValue::Source(sides[index]),
            );
        }
    });
}

/// The digital input of a channel: trim and alignment delay (knobs with a
/// mouse, sliders in touch mode), polarity, the delay unit and a stereo
/// channel's stereo mode and width.
fn input_controls(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    channel: &lambda_model::Channel,
    id: Id,
) {
    let param = |param| ParamRef::Channel(channel.id, param);
    let align = Scale::align(cx.mirror.capabilities(), cx.view.delay.format(show.rate));
    let controls = [
        (
            "Trim",
            "Trim",
            channel.trim_db,
            Scale::TRIM,
            ChannelParam::Trim,
        ),
        (
            "Delay",
            "Alignment delay",
            channel.align_ms,
            align,
            ChannelParam::Align,
        ),
    ];
    if Density::of(ui.ctx()) == Density::Mouse {
        ui.horizontal(|ui| {
            for (name, full, value, scale, target) in controls {
                if let Some(value) = dial(
                    ui,
                    id.with(name),
                    (name, full),
                    (value, 0.0),
                    scale,
                    cx.online,
                ) {
                    cx.set(param(target), ParamValue::Number(value));
                }
            }
        });
        ui.add_space(space::S10);
    } else {
        for (_, full, value, scale, target) in controls {
            if let Some(value) = slider(ui, id.with(full), full, value, scale, 0.0, cx.online, None)
            {
                cx.set(param(target), ParamValue::Number(value));
            }
            ui.add_space(space::S8);
        }
    }
    row(ui, "Polarity", |ui| {
        let sides: &[(&str, usize, ChannelParam)] = match channel.width {
            Width::Mono => &[("Ø Invert", 0, ChannelParam::InvertLeft)],
            Width::Stereo => &[
                ("Ø L", 0, ChannelParam::InvertLeft),
                ("Ø R", 1, ChannelParam::InvertRight),
            ],
        };
        for (label, index, target) in sides {
            let on = channel.invert[*index];
            if toggle(ui, label, cx.online, on, Token::Info, None).clicked() {
                cx.set(param(*target), ParamValue::Switch(!on));
            }
        }
    });
    delay_unit(ui, cx);
    if channel.width == Width::Stereo {
        stereo_image(ui, cx, channel, id);
    }
}

/// A knob of the input card with its reading under it and its name under
/// that, and an accent arc from the start of its sweep (or from 0 on a
/// scale across 0) to its value. Returns the new value while the operator
/// moves it; a reset goes to `reset`.
fn dial(
    ui: &mut Ui,
    id: Id,
    (name, full): (&str, &str),
    (value, reset): (f32, f32),
    scale: Scale,
    enabled: bool,
) -> Option<f32> {
    use crate::theme::hardware::{KnobLook, KnobShape, START, SWEEP};
    const LOOK: KnobLook = KnobLook {
        body: Token::SegmentOff.color(),
        cap: Token::HoverFill.color(),
        pointer: Token::Text.color(),
        shape: KnobShape::Round,
    };
    let width = DIAL + space::S24;
    let size = Vec2::new(width, DIAL + space::S6 + ROW + LINE);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let dial = Rect::from_center_size(
        Pos2::new(rect.center().x, rect.top() + DIAL / 2.0),
        Vec2::splat(DIAL - space::S8),
    );
    let reading = Rect::from_min_size(
        Pos2::new(rect.left(), dial.bottom() + space::S6 + space::S4),
        Vec2::new(width, ROW - space::S4),
    );
    // The track of the sweep, then the value's part of it.
    let arc = |from: f32, to: f32, token: Token| {
        let steps = 32u8;
        let points: Vec<Pos2> = (0..=steps)
            .map(|step| {
                let place = from + (to - from) * f32::from(step) / f32::from(steps);
                dial.center() + Vec2::angled(START + SWEEP * place) * (DIAL / 2.0)
            })
            .collect();
        ui.painter().add(egui::Shape::line(
            points,
            egui::Stroke::new(3.0, token.color()),
        ));
    };
    arc(0.0, 1.0, Token::Faint);
    let place = scale.position(value);
    // A bipolar scale (trim) lights from its centre.
    let origin = if scale.min < 0.0 && scale.max > 0.0 {
        scale.position(0.0)
    } else {
        0.0
    };
    if (place - origin).abs() > f32::EPSILON {
        let token = if enabled { Token::Accent } else { Token::Faint };
        arc(origin.min(place), origin.max(place), token);
    }
    let knob = crate::theme::knob::Knob {
        id,
        pending: id,
        name,
        full,
        value,
        scale,
        reset,
        enabled,
        steps: None,
        words: None,
        over: None,
        active: true,
        reversed: false,
    };
    let turned = crate::theme::knob::knob(ui, dial, reading, &knob, &LOOK);
    paint_text(
        ui,
        Pos2::new(rect.center().x, rect.bottom() - LINE / 2.0),
        Align2::CENTER_CENTER,
        name,
        Role::Label,
        Token::Dim,
        width,
    );
    turned.value
}

/// The preamp model of a channel (`spec/dsp/preamp_model.md`): the model,
/// then In and the controls that the model reads ([`model_controls`]).
/// Each change sets `ParamRef::Preamp`. A change to or from `Off` makes
/// the engine build a new plan, and the strip fades.
fn preamp_model(ui: &mut Ui, cx: &mut Cx<'_>, channel: &lambda_model::Channel, id: Id) {
    use lambda_model::{PREAMP_PARAMS, ParamKind, PreampModelKind};
    let model = &PREAMP_PARAMS[0];
    let mut changes = Vec::new();
    if let ParamKind::Choice(words) = model.kind {
        let kind = PreampModelKind::from_number(channel.preamp.value(model));
        let at = kind.map(|kind| usize::from(kind.code()));
        ui.horizontal_wrapped(|ui| {
            if let Some(index) = choice(ui, words, at, cx.online) {
                #[allow(clippy::cast_precision_loss, reason = "four choices")]
                changes.push((model, index as f32));
            }
        });
    }
    let reads = PreampModelKind::from_number(channel.preamp.value(model))
        .map_or(&[][..], PreampModelKind::reads);
    if reads.is_empty() {
        note(
            ui,
            "Off: no colour stage and no latency. A model adds 15 frames.",
            Token::Dim,
        );
    } else {
        model_controls(ui, cx, channel, (id, reads), &mut changes);
    }
    for (desc, value) in changes {
        cx.set(
            ParamRef::Preamp(channel.id, desc.id),
            ParamValue::Number(value),
        );
    }
}

/// In and the controls of the preamp model whose parameter keys are
/// `reads`: switches as toggles, choices as exclusive choices, values as
/// knobs that reset to their defaults (sliders in touch mode). Pushes each
/// change to `changes`.
fn model_controls(
    ui: &mut Ui,
    cx: &Cx<'_>,
    channel: &lambda_model::Channel,
    (id, reads): (Id, &[&str]),
    changes: &mut Vec<(&'static lambda_model::ParamDesc, f32)>,
) {
    use lambda_model::{PREAMP_PARAMS, ParamKind};
    let value = |desc: &lambda_model::ParamDesc| channel.preamp.value(desc);
    let enabled = cx.online;
    let flip = |desc| if value(desc) == 0.0 { 1.0 } else { 0.0 };
    let in_switch = &PREAMP_PARAMS[1];
    let read: Vec<&'static lambda_model::ParamDesc> = (PREAMP_PARAMS.iter())
        .filter(|desc| reads.contains(&desc.key))
        .collect();
    ui.add_space(space::S8);
    ui.horizontal_wrapped(|ui| {
        let lit = value(in_switch) != 0.0;
        if toggle(ui, "In", enabled, lit, Token::Accent, None).clicked() {
            changes.push((in_switch, flip(in_switch)));
        }
        for &desc in read.iter().filter(|desc| desc.kind == ParamKind::Toggle) {
            let lit = value(desc) != 0.0;
            if toggle(ui, desc.name, enabled, lit, Token::Text, None).clicked() {
                changes.push((desc, flip(desc)));
            }
        }
    });
    ui.add_space(space::S8);
    // Each choice on a line of its own, so its words never wrap apart.
    for &desc in &read {
        let ParamKind::Choice(words) = desc.kind else {
            continue;
        };
        row(ui, desc.name, |ui| {
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "a whole choice index"
            )]
            let at = Some(value(desc) as usize);
            if let Some(index) = choice(ui, words, at, enabled) {
                #[allow(clippy::cast_precision_loss, reason = "a few choices")]
                changes.push((desc, index as f32));
            }
        });
    }
    ui.add_space(space::S10);
    let knobs = read
        .into_iter()
        .filter(|desc| desc.kind == ParamKind::Continuous);
    if Density::of(ui.ctx()) == Density::Mouse {
        ui.horizontal_wrapped(|ui| {
            for desc in knobs {
                let place = id.with(("preamp", desc.id.0));
                let (names, value) = ((desc.name, desc.name), (value(desc), desc.default));
                if let Some(new) = dial(ui, place, names, value, Scale::fx(desc), enabled) {
                    changes.push((desc, new));
                }
            }
        });
        return;
    }
    for desc in knobs {
        let place = id.with(("preamp", desc.id.0));
        let (scale, reset) = (Scale::fx(desc), desc.default);
        if let Some(new) = slider(
            ui,
            place,
            desc.name,
            value(desc),
            scale,
            reset,
            enabled,
            None,
        ) {
            changes.push((desc, new));
        }
        ui.add_space(space::S8);
    }
}

/// The meters of a channel's input card: the input level (before trim)
/// and the level before the fader, one bar for each side.
fn input_meters(ui: &mut Ui, cx: &Cx<'_>, strip: StripRef, width: Width) {
    let [input, pre, _] = peaks(cx, strip, usize::from(lambda_model::channel_count(width)));
    let height = 140.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
    let half = rect.width() / 2.0;
    for (index, (label, levels)) in [("In", &input), ("Pre", &pre)].into_iter().enumerate() {
        #[allow(clippy::cast_precision_loss, reason = "two meters")]
        let centre = rect.left() + half * (index as f32 + 0.5);
        let bar = Rect::from_min_max(
            Pos2::new(centre - 7.0, rect.top()),
            Pos2::new(centre + 7.0, rect.bottom() - LINE - space::S4),
        );
        vertical_meter(ui, bar, levels, cx.now, cx.online);
        paint_text(
            ui,
            Pos2::new(centre, rect.bottom() - LINE / 2.0),
            Align2::CENTER_CENTER,
            label,
            Role::Label,
            Token::Dim,
            half,
        );
    }
}

/// The input profile of a bus: how many sends it can take. A pick sends
/// `SetBusProfile`; the engine admits it or says why not.
fn bus_profile(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, bus: BusId) {
    let Ok(current) = show.bus(bus).map(|bus| bus.profile) else {
        return;
    };
    let profiles = cx.mirror.capabilities().map_or_else(
        || BusProfile::ALL.to_vec(),
        |caps| caps.bus_profiles.clone(),
    );
    row(ui, "Input connections", |ui| {
        let labels: Vec<String> = profiles
            .iter()
            .map(|profile| profile.get().to_string())
            .collect();
        let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
        let picked = profiles.iter().position(|profile| *profile == current);
        let picked = ui.scope(|ui| choice(ui, &labels, picked, cx.online));
        picked
            .response
            .on_hover_text("The most sends that this bus can take");
        if let Some(index) = picked.inner {
            let profile = profiles[index];
            cx.transact(vec![Edit::SetBusProfile { bus, profile }]);
        }
    });
}

/// The stereo mode and width of a stereo channel.
fn stereo_image(ui: &mut Ui, cx: &mut Cx<'_>, channel: &lambda_model::Channel, id: Id) {
    let param = |param| ParamRef::Channel(channel.id, param);
    // Six words do not fit beside a row label in a zone: the choice goes
    // under its label.
    text(ui, "Stereo mode", Role::Body, Token::Dim);
    ui.horizontal_wrapped(|ui| {
        let labels = StereoMode::ALL.map(mode_name);
        let at = StereoMode::ALL
            .iter()
            .position(|mode| *mode == channel.stereo_mode);
        if let Some(index) = crate::theme::widgets::choice(ui, &labels, at, cx.online) {
            let code = ParamValue::Number(f32::from(StereoMode::ALL[index].code()));
            cx.set(param(ChannelParam::StereoMode), code);
        }
    });
    ui.add_space(space::S10);
    if let Some(value) = slider(
        ui,
        id.with("width"),
        "Width",
        channel.stereo_width,
        STEREO_WIDTH,
        100.0,
        cx.online,
        None,
    ) {
        cx.set(param(ChannelParam::StereoWidth), ParamValue::Number(value));
    }
    ui.add_space(space::S8);
}

/// The short name of a stereo mode.
pub(crate) const fn mode_name(mode: StereoMode) -> &'static str {
    match mode {
        StereoMode::LeftRight => "L/R",
        StereoMode::RightLeft => "R/L",
        StereoMode::Mono => "Mono",
        StereoMode::LeftLeft => "L/L",
        StereoMode::RightRight => "R/R",
        StereoMode::MidSide => "M/S",
    }
}

/// The unit of the channel delay and the bus delay, one choice for both,
/// and for a distance the air temperature.
fn delay_unit(ui: &mut Ui, cx: &mut Cx<'_>) {
    let view = &mut cx.view.delay;
    row(ui, "Delay unit", |ui| {
        let labels = DelayUnit::ALL.map(DelayUnit::symbol);
        let at = DelayUnit::ALL.iter().position(|unit| *unit == view.unit);
        if let Some(index) = crate::theme::widgets::choice(ui, &labels, at, true) {
            view.unit = DelayUnit::ALL[index];
        }
    });
    if matches!(view.unit, DelayUnit::Metres | DelayUnit::Feet) {
        if let Some(value) = slider(
            ui,
            Id::new("delay-temperature"),
            "Air temperature",
            view.temperature_c,
            Scale::TEMPERATURE,
            20.0,
            true,
            None,
        ) {
            view.temperature_c = value.round();
        }
        ui.add_space(space::S8);
    }
}

/// The post-fader meter of a surround bus, one bar per channel with its
/// label under it (`L`, `C`, `LFE`, …).
fn channel_meters(ui: &mut Ui, cx: &Cx<'_>, strip: StripRef, format: lambda_model::BusFormat) {
    let [_, _, post] = peaks(cx, strip, format.channels());
    let labels = format.speakers();
    #[allow(clippy::cast_precision_loss, reason = "at most 12 channels")]
    let count = labels.len() as f32;
    let width = ui.available_width().min(count * 28.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 96.0), Sense::hover());
    let column = width / count;
    for (index, speaker) in labels.iter().enumerate() {
        #[allow(clippy::cast_precision_loss, reason = "at most 12 channels")]
        let left = rect.left() + index as f32 * column;
        let bar = Rect::from_min_max(
            Pos2::new(left + column / 2.0 - 3.0, rect.top()),
            Pos2::new(left + column / 2.0 + 3.0, rect.bottom() - LINE),
        );
        vertical_meter(
            ui,
            bar,
            &post[index..=index.min(post.len().saturating_sub(1))],
            cx.now,
            cx.online,
        );
        paint_text(
            ui,
            Pos2::new(left + column / 2.0, rect.bottom()),
            Align2::CENTER_BOTTOM,
            speaker.label,
            Role::Label,
            Token::Dim,
            column,
        );
    }
}

/// The input of a bus: trim and polarity of its sum, its delay (in the unit
/// of [`delay_unit`]), where its pre-fader sends are taken
/// (a pick sends `SetPreFaderPoint`), and follow pan for a stereo bus.
fn bus_input(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, bus_id: BusId) {
    let Ok(bus) = show.bus(bus_id) else {
        return;
    };
    let id = Id::new(("bus-input", bus_id));
    let param = |param| ParamRef::Bus(bus_id, param);
    ui.set_max_width(ui.available_width().min(520.0));
    if let Some(value) = slider(
        ui,
        id.with("trim"),
        "Trim",
        bus.trim_db,
        Scale::TRIM,
        0.0,
        cx.online,
        None,
    ) {
        cx.set(param(BusParam::Trim), ParamValue::Number(value));
    }
    ui.add_space(space::S8);
    bus_format(ui, cx, show, bus_id, bus);
    if bus.format.is_surround() {
        channel_meters(ui, cx, StripRef::Bus(bus_id), bus.format);
    }
    ui.add_space(space::S8);
    row(ui, "Polarity", |ui| {
        let sides: &[(&str, usize, BusParam)] = match bus.format {
            lambda_model::BusFormat::Stereo => &[
                ("Invert L", 0, BusParam::InvertLeft),
                ("Invert R", 1, BusParam::InvertRight),
            ],
            _ => &[("Invert", 0, BusParam::InvertLeft)],
        };
        for (label, index, target) in sides {
            let on = bus.invert[*index];
            if toggle(ui, label, cx.online, on, Token::Text, None).clicked() {
                cx.set(param(*target), ParamValue::Switch(!on));
            }
        }
    });
    delay_unit(ui, cx);
    if let Some(value) = slider(
        ui,
        id.with("delay"),
        "Delay",
        bus.delay_ms,
        Scale::bus_delay(cx.view.delay.format(show.rate)),
        0.0,
        cx.online,
        None,
    ) {
        cx.set(param(BusParam::Delay), ParamValue::Number(value));
    }
    ui.add_space(space::S8);
    row(ui, "Pre-fader sends", |ui| {
        let points = [PreFaderPoint::AfterInserts, PreFaderPoint::BeforeInserts];
        let picked = points.iter().position(|point| *point == bus.pre_point);
        let labels = ["After inserts", "Before inserts"];
        let picked = ui.scope(|ui| choice(ui, &labels, picked, cx.online));
        picked
            .response
            .on_hover_text("Where this bus takes its pre-fader sends on each strip");
        if let Some(index) = picked.inner {
            let point = points[index];
            cx.transact(vec![Edit::SetPreFaderPoint { bus: bus_id, point }]);
        }
    });
    if bus.format != lambda_model::BusFormat::Mono {
        row(ui, "Post-fader sends", |ui| {
            let on = bus.follow_pan;
            if toggle(ui, "Follow pan", cx.online, on, Token::Text, None)
                .on_hover_text("Post-fader sends arrive through each strip's own pan")
                .clicked()
            {
                cx.set(param(BusParam::FollowPan), ParamValue::Switch(!on));
            }
        });
    }
}

/// The format selector for a bus: shows the current format even if the
/// linked engine does not support it, and warns when switching a bus with
/// plug-ins to surround.
fn bus_format(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, bus_id: BusId, bus: &lambda_model::Bus) {
    let formats = cx.mirror.capabilities().map_or_else(
        || lambda_model::BusFormat::ALL.to_vec(),
        |caps| caps.bus_formats.clone(),
    );
    let has_plugins = (bus.inserts.iter().flatten())
        .any(|id| show.fx(*id).is_ok_and(|fx| fx.kind == FxKind::Plugin));
    row(ui, "Format", |ui| {
        if !formats.contains(&bus.format) {
            toggle(ui, bus.format.name(), false, true, Token::Warn, None)
                .on_hover_text("Not supported by this engine");
        }
        let labels: Vec<&str> = formats.iter().map(|format| format.name()).collect();
        let picked = formats.iter().position(|format| *format == bus.format);
        let hint = if has_plugins && !bus.format.is_surround() {
            "A new plan: the bus fades out and back in. Plug-ins become placeholders on a \
             surround format."
        } else {
            "A new plan: the bus fades out and back in"
        };
        let picked = ui.scope(|ui| choice(ui, &labels, picked, cx.online));
        picked.response.on_hover_text(hint);
        if let Some(index) = picked.inner {
            let format = formats[index];
            cx.transact(vec![Edit::SetBusFormat {
                bus: bus_id,
                format,
            }]);
        }
    });
    if has_plugins && !bus.format.is_surround() {
        note(
            ui,
            "Plug-ins do not run on surround formats; changing this bus to surround keeps them as placeholders.",
            Token::Dim,
        );
    }
}

/// The sources of a bus: Mix, which puts the sends to the bus on the
/// mixer's faders, and Add source; then each strip that sends to the bus,
/// with its send. A click on a source's name selects that strip.
fn bus_sources(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, bus: BusId) {
    // A stereo or LCR bus takes the send pan.
    let Ok(stereo) = show.bus(bus).map(|bus| {
        matches!(
            bus.format,
            lambda_model::BusFormat::Stereo | lambda_model::BusFormat::Lcr
        )
    }) else {
        return;
    };
    let fed = sources(show, bus);
    let more = show.strips().any(|strip| {
        let from = strip.strip_ref();
        can_send(show, from, bus) && find_send(show, from, bus).is_none()
    });
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S6;
        let mix = StripRef::Bus(bus);
        let on = cx.view.mix == Some(mix);
        let response = toggle(ui, "Mix", true, on, Token::Accent, None);
        if !verb_target(ui, cx, show, Target::Sends(mix), &response, radius::CONTROL)
            && response
                .on_hover_text("Put the sends to this bus on the mixer's faders")
                .clicked()
        {
            cx.view.toggle_mix(mix);
        }
        let add = button(ui, "+ Add source", ButtonKind::Ghost, cx.online && more);
        if add.clicked() {
            cx.view.overlay = Some((Overlay::AddSource(bus), add.rect.left_bottom()));
        }
    });
    ui.add_space(space::S8);
    if fed.is_empty() {
        note(ui, "No strip sends to this bus.", Token::Dim);
        return;
    }
    ui.set_max_width(ui.available_width().min(520.0));
    for (from, send) in fed {
        let name = show
            .strip(from)
            .map(|strip| strip.name().to_owned())
            .unwrap_or_default();
        send_controls(ui, cx, from, &send, &name, Some(from), stereo);
        crate::screens::surround::send_controls(ui, cx, show, from, &send);
    }
}

/// The title row of an insert card ([`card_title`]).
pub(super) struct CardTitle<'a> {
    pub name: &'a str,
    /// Dim, after the name: `Insert 5 · Ch 1`.
    pub detail: String,
    /// The state dot and word, at the right.
    pub state: Option<(Token, &'a str)>,
    /// The name's hover text and accessible description.
    pub about: Option<String>,
    /// A warning mark beside the state, with this hover text.
    pub warning: Option<String>,
}

/// The title row of an insert card: the name, the dim detail and then
/// `items` at the left (they wrap under it when the row is full); the
/// warning mark and the state at the right. A hairline follows.
pub(super) fn card_title<'a>(
    ui: &mut Ui,
    cx: &mut Cx<'a>,
    title: &CardTitle<'_>,
    items: impl FnOnce(&mut Ui, &mut Cx<'a>),
) {
    let width = ui.available_width();
    let origin = ui.cursor().min;
    let row = Rect::from_min_size(origin, Vec2::new(width, Density::of(ui.ctx()).row()));
    let mut right = ui.new_child(
        UiBuilder::new()
            .max_rect(row)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    right.spacing_mut().item_spacing.x = space::S8;
    if let Some((dot, word)) = title.state {
        let size = Vec2::new(
            DOT + space::S6
                + galley(&right, word, Role::Body, Token::Text, f32::INFINITY)
                    .size()
                    .x,
            row.height(),
        );
        let (rect, _) = right.allocate_exact_size(size, Sense::hover());
        paint_state(
            &right,
            rect.left(),
            rect.center().y,
            dot,
            word,
            Token::Text,
            f32::INFINITY,
        );
    }
    if let Some(warning) = &title.warning {
        let (rect, response) =
            right.allocate_exact_size(Vec2::new(16.0, row.height()), Sense::hover());
        let painter = right.painter();
        painter.circle_stroke(
            rect.center(),
            7.0,
            egui::Stroke::new(1.5, Token::Warn.color()),
        );
        paint_text(
            &right,
            rect.center(),
            Align2::CENTER_CENTER,
            "!",
            Role::Label,
            Token::Warn,
            rect.width(),
        );
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Label, true, "Rack faults")
        });
        (right.ctx())
            .accesskit_node_builder(response.id, |node| node.set_description(warning.as_str()));
        response.on_hover_text(warning);
    }
    let left = row.with_max_x(right.min_rect().left() - space::S12);
    let mut row_ui = ui.new_child(
        UiBuilder::new()
            .max_rect(left)
            .layout(egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true)),
    );
    row_ui.spacing_mut().item_spacing = Vec2::new(space::S8, space::S4);
    let words = galley(&row_ui, title.name, Role::Title, Token::Text, left.width());
    let (rect, response) =
        row_ui.allocate_exact_size(Vec2::new(words.size().x, row.height()), Sense::hover());
    row_ui.painter().galley(
        Pos2::new(rect.left(), rect.center().y - words.size().y / 2.0),
        words,
        Token::Text.color(),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, title.name));
    if let Some(about) = &title.about {
        (row_ui.ctx())
            .accesskit_node_builder(response.id, |node| node.set_description(about.as_str()));
        response.on_hover_text(about);
    }
    text(&mut row_ui, title.detail.as_str(), Role::Body, Token::Dim);
    row_ui.add_space(space::S8);
    items(&mut row_ui, cx);
    let bottom = row_ui.min_rect().bottom().max(row.bottom());
    ui.advance_cursor_after_rect(Rect::from_min_max(origin, Pos2::new(row.right(), bottom)));
    ui.add_space(space::S6);
    let (rule, _) = ui.allocate_exact_size(Vec2::new(width, HAIRLINE), Sense::hover());
    ui.painter()
        .hline(rule.x_range(), rule.center().y, Token::Hairline.hairline());
    ui.add_space(space::S8);
}

/// The FX of an insert: the title row with the FX's own actions, its
/// notes, then the effect view.
#[allow(clippy::too_many_arguments, reason = "one insert's facts")]
fn fx_page(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    strip: StripRef,
    index: u8,
    state: SlotState,
    instance: &FxInstance,
) {
    let name = show
        .strip(strip)
        .map(|view| view.name().to_owned())
        .unwrap_or_default();
    let running = super::strip::runs_instance(cx, show, instance);
    let title = CardTitle {
        name: instance.name(),
        detail: format!("Insert {} · {name}", index + 1),
        state: Some(state.look()),
        about: None,
        warning: None,
    };
    let remove = fx::header(ui, cx, instance, running, title);
    if instance.disabled && instance.kind != FxKind::Plugin {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::S12;
            text(
                ui,
                "Disabled: it uses no DSP and adds no latency.",
                Role::Body,
                Token::Text,
            );
            if button(ui, "Enable", ButtonKind::Primary, cx.online)
                .on_hover_text("The engine admits it again, or says why not")
                .clicked()
            {
                cx.transact(vec![Edit::SetFxDisabled {
                    fx: instance.id,
                    disabled: false,
                }]);
            }
        });
        ui.add_space(space::S12);
    }
    if !running {
        note(
            ui,
            &format!("Not running. {}", placeholder_text(show, instance)),
            Token::Warn,
        );
        ui.add_space(space::S8);
    }
    if cx
        .mirror
        .reasons_for(ObjectRef::Fx(instance.id))
        .next()
        .is_some()
    {
        text(
            ui,
            "The latest change to this FX was not admitted.",
            Role::Body,
            Token::Fault,
        );
        ui.add_space(space::S8);
    }
    fx::body(ui, cx, instance, running);
    if remove {
        cx.transact(vec![Edit::RemoveFx(instance.id)]);
        cx.view.insert = None;
    }
}

/// An empty insert: what it is, and Add FX.
fn empty_page(ui: &mut Ui, cx: &mut Cx<'_>, strip: StripRef, index: u8) {
    let title = CardTitle {
        name: &format!("Insert {}", index + 1),
        detail: "Empty".to_owned(),
        state: None,
        about: None,
        warning: None,
    };
    card_title(ui, cx, &title, |_, _| {});
    note(ui, "No FX in this position.", Token::Dim);
    ui.add_space(space::S12);
    let add = button(ui, "Add FX…", ButtonKind::Primary, cx.online);
    if add.clicked() {
        let slot = InsertSlot { strip, index };
        cx.view.overlay = Some((Overlay::FxPicker(slot), add.rect.left_bottom()));
    }
}

/// A dim row label, 96 px wide, then `add_contents` in a row.
fn row(ui: &mut Ui, label: &str, add_contents: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S4;
        let (rect, _) = ui.allocate_exact_size(Vec2::new(96.0, ROW), Sense::hover());
        paint_text(
            ui,
            rect.left_center(),
            Align2::LEFT_CENTER,
            label,
            Role::Body,
            Token::Dim,
            rect.width(),
        );
        add_contents(ui);
    });
    ui.add_space(space::S10);
}

/// One send from `strip`, under `name`: On, Pre fader, Remove, the level,
/// and the pan when `pan`. With `select`, a click on the name selects that
/// strip.
fn send_controls(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    strip: StripRef,
    send: &BusSend,
    name: &str,
    select: Option<StripRef>,
    pan: bool,
) {
    let target = |param| ParamRef::Send {
        from: strip,
        to: send.bus,
        param,
    };
    ui.add_space(space::S4);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S4;
        let sense = if select.is_some() {
            Sense::click()
        } else {
            Sense::hover()
        };
        let size = Vec2::new(120.0, crate::theme::Density::of(ui.ctx()).row());
        let (rect, response) = ui.allocate_exact_size(size, sense);
        let token = match (send.on, select.is_some() && response.hovered()) {
            (_, true) | (true, false) => Token::Text,
            (false, false) => Token::Dim,
        };
        paint_text(
            ui,
            rect.left_center(),
            Align2::LEFT_CENTER,
            name,
            Role::Strong,
            token,
            rect.width(),
        );
        if let Some(select) = select
            && response.on_hover_text("Select this strip").clicked()
        {
            cx.view.select(select);
        }
        if toggle(ui, "On", cx.online, send.on, Token::Text, None).clicked() {
            cx.set(target(SendParam::On), ParamValue::Switch(!send.on));
        }
        // The tap as a choice of two: Pre | Post.
        let pre = send.tap == Tap::PreFader;
        if segmented(
            ui,
            ["Pre", "Post"],
            usize::from(!pre),
            cx.online,
            Token::Accent,
            None,
        )
        .is_some()
        {
            let tap = if pre { Tap::PostFader } else { Tap::PreFader };
            cx.set(target(SendParam::Tap), ParamValue::Tap(tap));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if two_step(
                ui,
                &mut cx.view.armed,
                Armed::RemoveSend(strip, send.bus),
                "Remove",
                "Confirm",
                cx.online,
            ) {
                cx.transact(vec![Edit::RemoveSend {
                    from: strip,
                    to: send.bus,
                }]);
            }
        });
    });
    ui.add_space(space::S4);
    let id = Id::new(("send", strip, send.bus));
    if let Some(value) = slider(
        ui,
        id.with("level"),
        "Level",
        send.level_db,
        Scale::FADER,
        0.0,
        cx.online,
        None,
    ) {
        cx.set(target(SendParam::Level), ParamValue::Number(value));
    }
    if pan {
        ui.add_space(space::S4);
        if let Some(value) = slider(
            ui,
            id.with("pan"),
            "Pan",
            send.pan,
            Scale::PAN,
            0.0,
            cx.online,
            None,
        ) {
            cx.set(target(SendParam::Pan), ParamValue::Number(value));
        }
    }
    ui.add_space(space::S8);
    let (rule, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), HAIRLINE), Sense::hover());
    ui.painter()
        .hline(rule.x_range(), rule.center().y, Token::Hairline.hairline());
}
