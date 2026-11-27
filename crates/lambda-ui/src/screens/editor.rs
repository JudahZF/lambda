//! The strip page: one strip in full, after the processing view of a
//! console such as the A&H Avantis.
//!
//! The header names the strip (a click on the name edits it in place) and
//! opens its settings popover (name, colour, place, removal). A row of
//! blocks follows the signal: the input, then the eight insert positions,
//! the same eight that a mixer column shows. An insert block drags onto an
//! empty position of the strip. The selected block opens in a popout under
//! the row: the input settings, with the sends and the output at the right,
//! or the card of an insert, which takes the whole width; its × or a second
//! click on its block closes it. A bus's input popout has its input profile,
//! its trim, polarity and delay, where its pre-fader sends are taken, follow
//! pan (stereo), and lists its sources: the strips that send to it, each
//! with its send. A stereo channel's input popout also has its stereo mode
//! and width.
//! [`View::insert`](crate::app::View::insert) selects the block: `None` is
//! the input. Under the header, a channel with a remote preamp has its
//! preamp part ([`preamp::part`]).

use egui::{Align2, Id, Pos2, Rect, Sense, Ui, UiBuilder, Vec2};
use lambda_model::{
    BusId, BusParam, BusProfile, BusSend, ChannelParam, Colour, Edit, FxInstance, FxKind,
    InsertSlot, ObjectRef, ParamRef, ParamValue, PreFaderPoint, SendParam, Show, Solo, SourceSide,
    StereoMode, Strip, StripRef, Tap, Width, range,
};

use crate::app::{Armed, Cx, Overlay, Target};
use crate::edits::{can_send, fx_safe, sources};
use crate::scale::{Curve, DelayUnit, Format, Scale, fader_label};
use crate::screens::mixer::{self, strip_label};
use crate::screens::notice::reason_text;
use crate::screens::strip::{
    Base, FaderLook, SlotState, base_param, fader, find_send, fx_label, input_label,
    no_runtime_hover, paint_rail, peaks, placeholder_text, rail_colour, reduction, rejected,
    safe_mark, verb_target, width_name,
};
use crate::screens::{fx, inserts, plugin, preamp};
use crate::theme::widgets::{
    ButtonKind, ChipTone, button, card, chip, chip_width, choice, dashed_rect, galley,
    inline_slider, note, paint_state, paint_text, segmented, slider, text, text_field, toggle,
    toggle_at, two_step, vertical_meter,
};
use crate::theme::{DOT, Density, HAIRLINE, LINE, ROW, Role, Token, radius, shadow, space};

/// The width of the sends card.
const SENDS: f32 = 380.0;
/// The width of the output card.
const OUTPUT: f32 = 136.0;
/// The height of a block.
const BLOCK: f32 = 80.0;
/// The least width of an insert block in one row; narrower, they take two
/// rows.
const MIN_BLOCK: f32 = 72.0;
/// The widest an insert block gets when few show.
const MAX_BLOCK: f32 = 140.0;
/// The least width of the blocks and the popout beside the sends and
/// output cards; under it the page stacks the cards ([`page`]).
const NARROW_PAGE: f32 = 420.0;
/// The height of a stacked page, and of its sends and output cards.
const STACKED_HEIGHT: f32 = 1280.0;
const STACKED_CARDS: f32 = 520.0;
/// The stacked page's height while an insert card is open: the card has no
/// sends and output cards under it.
const STACKED_FX_HEIGHT: f32 = 1430.0;
/// The gap between the popout and its block row, where the caret is.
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
    // Narrower than the sends and output cards beside the blocks (a phone):
    // the page stacks them under the blocks and scrolls.
    if area.width() >= SENDS + OUTPUT + space::S12 + NARROW_PAGE {
        page(ui, cx, show, strip, area, false);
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
            page(ui, cx, show, strip, rect, true);
        });
}

/// The strip page in `area`: the header, the preamp part, the blocks and
/// the popout. With the input popout, the sends and output cards show at
/// the right or, when `stacked`, under the popout. An insert's card takes
/// the whole width and height, and the cards do not show.
fn page(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, strip: StripRef, area: Rect, stacked: bool) {
    let height = crate::theme::Density::of(ui.ctx()).control();
    let header = Rect::from_min_size(area.min, Vec2::new(area.width(), height));
    header_row(ui, cx, show, strip, header);
    let mut top = header.bottom() + space::S10;
    top = reasons(
        ui,
        cx,
        show,
        strip,
        Pos2::new(area.left(), top),
        area.width(),
    );
    top = preamp::part(
        ui,
        cx,
        show,
        strip,
        Pos2::new(area.left(), top),
        area.width(),
    );
    let below = Rect::from_min_max(Pos2::new(area.left(), top), area.max);
    // An open insert card: the whole room, and no sends or output cards.
    let (left, cards) = if cx.view.insert.is_some() {
        (below, None)
    } else if stacked {
        let cards = area.bottom() - STACKED_CARDS;
        let left = below.with_max_y(cards - space::S12);
        let output_rect = Rect::from_min_max(Pos2::new(area.right() - OUTPUT, cards), area.max);
        let sends_rect = Rect::from_min_max(
            Pos2::new(area.left(), cards),
            Pos2::new(output_rect.left() - space::S12, area.bottom()),
        );
        (left, Some((sends_rect, output_rect)))
    } else {
        let right = below.with_min_x(area.right() - SENDS - space::S12 - OUTPUT);
        let left = below.with_max_x(right.left() - space::S12);
        let sends = Rect::from_min_size(right.min, Vec2::new(SENDS, right.height()));
        let output = right.with_min_x(right.right() - OUTPUT);
        (left, Some((sends, output)))
    };
    let (caret, blocks_bottom) = blocks(ui, cx, show, strip, left);
    let popout_rect = Rect::from_min_max(
        Pos2::new(left.left(), blocks_bottom + CARET + space::S4),
        left.max,
    );
    popout(ui, cx, show, strip, popout_rect, caret);
    if let Some((sends_rect, output_rect)) = cards {
        sends(ui, cx, show, strip, sends_rect);
        output(ui, cx, show, strip, output_rect);
    }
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

/// The block row in the top of `rect`: the input block and the eight insert
/// blocks. A click on a block opens its card; a second click on the open
/// insert card's block closes it. Returns the x of the selected block's
/// centre, for the popout's caret, and the bottom of the row.
fn blocks(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, strip: StripRef, rect: Rect) -> (f32, f32) {
    let Ok(view) = show.strip(strip) else {
        return (rect.left(), rect.top());
    };
    // The blocks: every insert position with a mouse; in touch mode the
    // used ones, the first free one and the selected one, as the mixer
    // folds its slots, so the FX page under them keeps its room.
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
    // One row of blocks; when a block would be narrower than MIN_BLOCK, two
    // rows: the input and the first half, then the rest under them, so
    // every name stays readable. A block is never wider than MAX_BLOCK.
    #[allow(clippy::cast_precision_loss, reason = "at most nine blocks")]
    let count = shown.len() as f32 + 1.0;
    let one_row = (rect.width() - space::S6 * (count - 1.0)) / count;
    let per_row = if one_row >= MIN_BLOCK {
        count
    } else {
        (count / 2.0).ceil()
    };
    let width = ((rect.width() - space::S6 * (per_row - 1.0)) / per_row).min(MAX_BLOCK);
    let tile_top = rect.top();
    let tile = |index: f32| {
        let (row, column) = if index < per_row {
            (0.0, index)
        } else {
            (1.0, index - per_row + 1.0)
        };
        Rect::from_min_size(
            Pos2::new(
                rect.left() + column * (width + space::S6),
                tile_top + row * (BLOCK + space::S6),
            ),
            Vec2::new(width, BLOCK),
        )
    };
    let bottom = tile(count - 1.0).bottom();
    let mut caret = tile(0.0).center().x;
    let input = tile(0.0);
    if input_block(ui, cx, show, strip, input).clicked() {
        cx.view.insert = None;
    }
    for (place, index) in (1u8..).zip(shown) {
        let position = &view.inserts()[usize::from(index)];
        let rect = tile(f32::from(place));
        let (state, instance) = SlotState::of(cx, show, strip, *position, index);
        let selected = cx.view.insert == Some(index);
        if selected {
            caret = rect.center().x;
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

/// The input block: trim, polarity and alignment of a channel; the
/// preset, inputs and width of a bus.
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
    let rows: Vec<(&str, String)> = match strip {
        StripRef::Channel(id) => show.channel(id).map_or_else(
            |_| Vec::new(),
            |ch| {
                let polarity = match (ch.width, ch.invert) {
                    (_, [false, false]) | (Width::Mono, [false, true]) => "Normal",
                    (Width::Mono, [true, _]) | (Width::Stereo, [true, true]) => "Inverted",
                    (Width::Stereo, [true, false]) => "L inverted",
                    (Width::Stereo, [false, true]) => "R inverted",
                };
                vec![
                    ("Trim", Scale::TRIM.label(ch.trim_db)),
                    ("Polarity", polarity.to_owned()),
                    (
                        "Align",
                        Scale::align(cx.mirror.capabilities(), cx.view.delay.format(show.rate))
                            .label(ch.align_ms),
                    ),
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
    };
    let inner = rect.shrink2(Vec2::new(space::S10, space::S10));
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
    Rect::from_min_size(
        Pos2::new(
            rect.right() - space::S4 - IN_WIDTH,
            rect.bottom() - space::S6 - ROW,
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
    let inner = rect.shrink2(Vec2::new(space::S10, space::S10));
    let row_y = inner.top() + LINE / 2.0;
    // The top row from the right: the menu button's place, the state dot,
    // the safe mark; the position takes what is left.
    let mut right = if look.selected && instance.is_some() {
        menu_rect(rect).left() - space::S4
    } else {
        inner.right()
    };
    // The selected block has its menu button there instead of the dot: its
    // state word is on its last line, so "Insert 2" keeps its room.
    if (instance.is_some() && !look.selected) || state == SlotState::Missing {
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
    let number = u16::from(slot.index) + 1;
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
    paint_text(
        ui,
        Pos2::new(inner.left(), row_y),
        Align2::LEFT_CENTER,
        label,
        Role::Label,
        Token::Dim,
        room.max(0.0),
    );
    let bottom = if look.has_in() {
        in_rect(rect).left() - space::S4
    } else {
        inner.right()
    };
    block_content(ui, cx, inner, bottom, instance, look);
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
    let reading = reading.trim_end_matches(" dB");
    let reading_width = galley(ui, reading, role, token, f32::INFINITY).size().x;
    // The name and the reading when both fit (the short name if need be);
    // else the name alone. A name is never cut.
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
        Token::Text,
        last_row.width(),
    );
}

/// The popout of the selected block in `rect`, with its caret at `caret`
/// pointing up at the block.
fn popout(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, strip: StripRef, rect: Rect, caret: f32) {
    let painter = ui.painter();
    painter.add(shadow().as_shape(rect, radius::CARD));
    card(ui, rect, false);
    let x = caret.clamp(
        rect.left() + space::S24,
        (rect.right() - space::S24).max(rect.left() + space::S24),
    );
    let tip = Pos2::new(x, rect.top() - CARET);
    let left = Pos2::new(x - CARET, rect.top() + HAIRLINE);
    let right = Pos2::new(x + CARET, rect.top() + HAIRLINE);
    painter.add(egui::Shape::convex_polygon(
        vec![left, tip, right],
        Token::Surface.color(),
        egui::Stroke::NONE,
    ));
    painter.line_segment([left - Vec2::Y * HAIRLINE, tip], Token::Hairline.hairline());
    painter.line_segment(
        [tip, right - Vec2::Y * HAIRLINE],
        Token::Hairline.hairline(),
    );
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
    let param = |param| ParamRef::Channel(channel_id, param);
    ui.set_max_width(ui.available_width().min(520.0));
    row(ui, "Source", |ui| {
        let sides = [SourceSide::A, SourceSide::B];
        let labels = sides.map(|side| {
            let input = show
                .patch
                .inputs
                .iter()
                .find(|input| input.channel == channel_id && input.side == side)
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
                param(ChannelParam::Source),
                ParamValue::Source(sides[index]),
            );
        }
    });
    if let Some(value) = slider(
        ui,
        id.with("trim"),
        "Trim",
        channel.trim_db,
        Scale::TRIM,
        0.0,
        cx.online,
        None,
    ) {
        cx.set(param(ChannelParam::Trim), ParamValue::Number(value));
    }
    ui.add_space(space::S8);
    row(ui, "Polarity", |ui| {
        let sides: &[(&str, usize, ChannelParam)] = match channel.width {
            Width::Mono => &[("Invert", 0, ChannelParam::InvertLeft)],
            Width::Stereo => &[
                ("Invert L", 0, ChannelParam::InvertLeft),
                ("Invert R", 1, ChannelParam::InvertRight),
            ],
        };
        for (label, index, target) in sides {
            let on = channel.invert[*index];
            if toggle(ui, label, cx.online, on, Token::Text, None).clicked() {
                cx.set(param(*target), ParamValue::Switch(!on));
            }
        }
    });
    if channel.width == Width::Stereo {
        stereo_image(ui, cx, channel, id);
    }
    delay_unit(ui, cx);
    let scale = Scale::align(cx.mirror.capabilities(), cx.view.delay.format(show.rate));
    if let Some(value) = slider(
        ui,
        id.with("align"),
        "Alignment",
        channel.align_ms,
        scale,
        0.0,
        cx.online,
        None,
    ) {
        cx.set(param(ChannelParam::Align), ParamValue::Number(value));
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
    row(ui, "Stereo mode", |ui| {
        let labels = StereoMode::ALL.map(mode_name);
        let at = StereoMode::ALL
            .iter()
            .position(|mode| *mode == channel.stereo_mode);
        if let Some(index) = crate::theme::widgets::choice(ui, &labels, at, cx.online) {
            let code = ParamValue::Number(f32::from(StereoMode::ALL[index].code()));
            cx.set(param(ChannelParam::StereoMode), code);
        }
    });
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
/// warning mark, the state and the close button (×) at the right. The
/// close button closes the card, so the sends and the output show again.
/// A hairline follows.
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
    if button(&mut right, "×", ButtonKind::Outline, true)
        .on_hover_text("Close: show the sends and the output")
        .clicked()
    {
        cx.view.insert = None;
    }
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

/// A card with a title row in `rect`. Returns the rectangle under the
/// title.
fn titled_card(ui: &Ui, rect: Rect, title: &str, detail: &str) -> Rect {
    card(ui, rect, false);
    let row = Rect::from_min_size(rect.min, Vec2::new(rect.width(), 44.0));
    let title = paint_text(
        ui,
        Pos2::new(row.left() + space::S12, row.center().y),
        Align2::LEFT_CENTER,
        title,
        Role::Title,
        Token::Text,
        row.width(),
    );
    paint_text(
        ui,
        Pos2::new(title.right() + space::S6, row.center().y),
        Align2::LEFT_CENTER,
        detail,
        Role::Mono,
        Token::Dim,
        row.width(),
    );
    ui.painter().hline(
        rect.x_range(),
        row.bottom() - HAIRLINE / 2.0,
        Token::Hairline.hairline(),
    );
    Rect::from_min_max(Pos2::new(rect.left(), row.bottom()), rect.max)
}

/// The sends card: each send's on, tap, removal, level and pan, and Add
/// send.
fn sends(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, strip: StripRef, rect: Rect) {
    let Ok(view) = show.strip(strip) else { return };
    let body = titled_card(ui, rect, "Sends", &view.sends().len().to_string());
    let mut head = ui.new_child(
        UiBuilder::new()
            .max_rect(Rect::from_min_max(
                rect.min,
                Pos2::new(rect.right() - space::S8, body.top()),
            ))
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    let add = button(&mut head, "+ Add send", ButtonKind::Ghost, cx.online);
    if add.clicked() {
        cx.view.overlay = Some((Overlay::AddSend(strip), add.rect.left_bottom()));
    }
    let mut list = ui.new_child(
        UiBuilder::new()
            .id_salt(("sends", strip))
            .max_rect(body.shrink2(Vec2::new(space::S12, space::S8)))
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    egui::ScrollArea::vertical()
        .id_salt(("sends-scroll", strip))
        .auto_shrink(false)
        .show(&mut list, |ui| {
            if view.sends().is_empty() {
                text(ui, "No sends.", Role::Body, Token::Dim);
            }
            for send in view.sends() {
                let name = show
                    .bus(send.bus)
                    .map_or_else(|_| "Missing bus".to_owned(), |bus| bus.name.clone());
                let pan = show.bus(send.bus).is_ok_and(|bus| {
                    matches!(
                        bus.format,
                        lambda_model::BusFormat::Stereo | lambda_model::BusFormat::Lcr
                    )
                });
                send_controls(ui, cx, strip, send, &name, None, pan);
                crate::screens::surround::send_controls(ui, cx, show, strip, send);
            }
            if let StripRef::Channel(id) = strip
                && let Ok(channel) = show.channel(id)
            {
                crate::screens::object::controls(ui, cx, show, channel);
            }
        });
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

/// The output card: pan, the fader with its meter, Mute, PFL and AFL.
#[allow(clippy::too_many_lines, reason = "one card, top to bottom")]
fn output(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, strip: StripRef, rect: Rect) {
    let Ok(view) = show.strip(strip) else { return };
    let (mute, fader_db, pan, colour) = match strip {
        StripRef::Channel(id) => show
            .channel(id)
            .map(|ch| (ch.mute, ch.fader_db, ch.pan, ch.colour)),
        StripRef::Bus(id) => show
            .bus(id)
            .map(|bus| (bus.mute, bus.fader_db, bus.pan, bus.colour)),
    }
    .unwrap_or((false, 0.0, 0.0, Colour::default()));
    // PFL and AFL act on this client's cue bus.
    let cue = cx.view.cue;
    let solo = show.solo(cue, strip);
    let body = titled_card(ui, rect, "Out", "");
    paint_rail(ui, rect, colour);
    let inner = body.shrink2(Vec2::new(space::S8, space::S10));
    let id = Id::new(("output", strip));
    let mut column = ui.new_child(
        UiBuilder::new()
            .id_salt(id)
            .max_rect(inner)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    column.spacing_mut().item_spacing.y = space::S6;
    if let Some(value) = inline_slider(
        &mut column,
        id.with("pan"),
        "Pan",
        pan,
        Scale::PAN,
        0.0,
        cx.online,
    ) {
        cx.set(base_param(strip, Base::Pan), ParamValue::Number(value));
    }
    let row_height = crate::theme::Density::of(ui.ctx()).row();
    let controls = row_height * 2.0 + space::S6 * 2.0 + LINE + space::S8;
    let area = Rect::from_min_max(
        Pos2::new(inner.left(), column.cursor().top() + space::S8),
        Pos2::new(inner.right(), inner.bottom() - controls),
    );
    let [_, _, post] = peaks(cx, strip, usize::from(view.channels()));
    let (shown, moved) = fader(
        &column,
        cx,
        id.with("fader"),
        area,
        fader_db,
        FaderLook::Plain,
        &post,
        None,
    );
    if let Some(db) = moved {
        cx.set(base_param(strip, Base::Fader), ParamValue::Number(db));
    }
    let mut y = area.bottom() + space::S8 + LINE / 2.0;
    for (x, align, words, role, token) in [
        (
            inner.left(),
            Align2::LEFT_CENTER,
            "fader".to_owned(),
            Role::Label,
            Token::Dim,
        ),
        (
            inner.right(),
            Align2::RIGHT_CENTER,
            fader_label(shown),
            Role::Mono,
            Token::Text,
        ),
    ] {
        paint_text(
            ui,
            Pos2::new(x, y),
            align,
            words,
            role,
            token,
            inner.width(),
        );
    }
    y += LINE / 2.0 + space::S6;
    let row = |left: f32, y: f32, width: f32| {
        Rect::from_min_size(Pos2::new(left, y), Vec2::new(width, row_height))
    };
    let mute_rect = row(inner.left(), y, inner.width());
    if toggle_at(
        ui,
        mute_rect,
        id.with("mute"),
        "Mute",
        cx.online,
        mute,
        Token::Warn,
    )
    .clicked()
    {
        cx.set(base_param(strip, Base::Mute), ParamValue::Switch(!mute));
    }
    y += row_height + space::S6;
    let half = (inner.width() - space::S4) / 2.0;
    for (offset, label, kind) in [
        (0.0, "PFL", Solo::Pfl),
        (half + space::S4, "AFL", Solo::Afl),
    ] {
        let rect = row(inner.left() + offset, y, half);
        let on = solo == kind;
        if toggle_at(ui, rect, id.with(label), label, cx.online, on, Token::Info).clicked() {
            let next = if on { Solo::Off } else { kind };
            cx.set(ParamRef::solo(cue, strip), ParamValue::Solo(next));
        }
    }
}
