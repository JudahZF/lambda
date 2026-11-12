//! The mixer: one layer of strips, chosen on the layer rail at the left,
//! and the main section (Add bus, the main buses and the cue bus) at the
//! right. When the show has no bus, or no bus feeds an output, a state over
//! the strips says so and offers the one action that fixes it.
//!
//! As on a console, the operator makes layers and puts any strip on any of
//! their columns. The show keeps them ([`lambda_model::Layers`]). A
//! surface shows the layer size of columns (8, 12 or 16), so a layer never
//! scrolls. A show with no layers shows automatic layers: the channels in
//! order, then the buses that are not main buses, each with an "Add" column
//! at its end, then the DCA and mute groups when the show has any. The
//! first change to a layer makes the automatic layers the show's own
//! ([`crate::edits::own_layers`]).
//!
//! A DCA or mute group shows as a column of its own kind
//! ([`crate::screens::strip::group_column`]). Its Mix makes it the active
//! group mix: the strip columns then show a Member switch.
//!
//! A DCA spill ([`crate::app::Spill`]) shows the DCA's members in place
//! of the shown layer, page by page ([`spill_pages`]); the layer stepper
//! and Page Up and Page Down walk the pages ([`step_layer`]).
//!
//! The strip names are in the name bar ([`super::names`]), which shows the
//! same layer and lines up with these columns through [`split`] and
//! [`column_rect`].

use egui::{Align2, Color32, Id, Pos2, Rect, Sense, Ui, UiBuilder, Vec2};
use lambda_model::{
    Bus, BusPreset, CueParam, CueSource, DcaId, Edit, GroupRef, LayerId, LayerItem, LayerSize,
    MAX_DCAS, MAX_LAYERS, MAX_MUTE_GROUPS, OutputSource, ParamRef, ParamValue, Show, Solo,
    SoloMode, Strip, StripRef,
};
use lambda_protocol::Request;

use crate::app::{Command, Cx, Overlay, Screen, View};
use crate::edits::{NewBus, NewChannels, new_dca, new_layer, new_mute_group};
use crate::meters::{MeterId, Peak};
use crate::screens::meters;
use crate::screens::strip::{
    Bound, FaderLook, STRIP_WIDTH, StripView, column, fader, fader_move, group_column,
    level_reading, move_fader, rail_colour,
};
use crate::theme::widgets::{
    ChipTone, card, chip_at, chip_width, dashed_rect, galley, paint_state, paint_text, picker,
    toggle_at,
};
use crate::theme::{CHIP, HAIRLINE, LINE, ROW, Role, Token, radius, space};

/// The width of the layer rail.
pub const RAIL: f32 = 72.0;

/// The strips of automatic layers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StripGroup {
    /// Channels.
    Channels,
    /// Buses that are not main buses.
    Buses,
    /// DCA groups, then mute groups.
    Groups,
}

/// A layer as the mixer shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShownLayer {
    /// The show's layer; `None` for an automatic layer.
    pub id: Option<LayerId>,
    /// The columns, exactly the layer size of them.
    pub columns: Vec<Option<LayerItem>>,
    /// An automatic layer's "Add" column and what it adds.
    pub add: Option<(usize, StripGroup)>,
}

/// One column of a layer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Slot {
    /// A strip and its operator number, such as `01` or `B2`.
    Strip(StripRef, String),
    /// A DCA or mute group and its number, such as `D1` or `MG2`.
    Group(GroupRef, String),
    /// The dashed "Add channels" or "Add bus" column of an automatic layer.
    Add(StripGroup),
    /// No strip. A click puts one there.
    Empty,
}

/// The buses that automatic layers hold: every bus but the main buses.
fn layer_buses(show: &Show) -> impl Iterator<Item = &Bus> {
    show.buses
        .iter()
        .filter(|bus| bus.preset != BusPreset::Main)
}

/// The items of a group, in order, with their operator numbers.
fn items_of(show: &Show, group: StripGroup) -> Vec<(LayerItem, String)> {
    match group {
        StripGroup::Channels => (1..)
            .zip(&show.channels)
            .map(|(number, ch)| (LayerItem::Channel(ch.id), format!("{number:02}")))
            .collect(),
        StripGroup::Buses => (1..)
            .zip(layer_buses(show))
            .map(|(number, bus)| (LayerItem::Bus(bus.id), format!("B{number}")))
            .collect(),
        StripGroup::Groups => {
            let dcas = (1..)
                .zip(&show.dcas)
                .map(|(number, dca)| (LayerItem::Dca(dca.id), format!("D{number}")));
            let mutes = (1..)
                .zip(&show.mute_groups)
                .map(|(number, group)| (LayerItem::MuteGroup(group.id), format!("MG{number}")));
            dcas.chain(mutes).collect()
        }
    }
}

/// The letter of the layer at `index`: `A` to `Z`, then `AA`, `AB` and on.
pub fn letter(index: usize) -> String {
    const LETTERS: &[u8; 26] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    let mut letters = Vec::new();
    let mut rest = index + 1;
    while rest > 0 {
        rest -= 1;
        letters.push(char::from(LETTERS[rest % 26]));
        rest /= 26;
    }
    letters.iter().rev().collect()
}

/// The automatic layers of `show` at `size`: the channels, then the buses
/// that are not main buses, each group with room for its "Add" column;
/// then the DCA and mute groups, when the show has any.
pub fn automatic_layers(show: &Show, size: LayerSize) -> Vec<ShownLayer> {
    let count = size.columns();
    let mut layers = Vec::new();
    for group in [StripGroup::Channels, StripGroup::Buses, StripGroup::Groups] {
        let items: Vec<LayerItem> = items_of(show, group).into_iter().map(|(s, _)| s).collect();
        let adds = group != StripGroup::Groups;
        let end = if adds { items.len() + 1 } else { items.len() };
        for first in (0..end).step_by(count) {
            let columns = (first..first + count)
                .map(|position| items.get(position).copied())
                .collect();
            let add = (adds && (first..first + count).contains(&items.len()))
                .then_some((items.len() - first, group));
            layers.push(ShownLayer {
                id: None,
                columns,
                add,
            });
        }
    }
    layers
}

/// The layers that the mixer shows: the show's own, or its automatic
/// layers when it has none.
pub fn layers(show: &Show) -> Vec<ShownLayer> {
    let size = show.layers.size;
    if show.layers.layers.is_empty() {
        return automatic_layers(show, size);
    }
    show.layers
        .layers
        .iter()
        .map(|layer| ShownLayer {
            id: Some(layer.id),
            columns: (0..size.columns())
                .map(|index| layer.column(index))
                .collect(),
            add: None,
        })
        .collect()
}

/// The pages of a DCA spill: the DCA's members in show order (channels,
/// then buses), the layer size of them per page. A DCA with no member has
/// one empty page.
pub fn spill_pages(show: &Show, dca: DcaId) -> Vec<ShownLayer> {
    let size = show.layers.size.columns();
    let members = show
        .dca(dca)
        .map(|dca| &dca.members[..])
        .unwrap_or_default();
    let items: Vec<LayerItem> = show
        .strips()
        .map(Strip::strip_ref)
        .filter(|strip| members.contains(strip))
        .map(LayerItem::from)
        .collect();
    let pages = items.len().div_ceil(size).max(1);
    (0..pages)
        .map(|page| ShownLayer {
            id: None,
            columns: (page * size..(page + 1) * size)
                .map(|index| items.get(index).copied())
                .collect(),
            add: None,
        })
        .collect()
}

/// What the mixer and the name bar show: the pages of the spill while one
/// is on, else the layers.
fn shown_layers(show: &Show, view: &View) -> Vec<ShownLayer> {
    match view.spill {
        Some(spill) => spill_pages(show, spill.dca),
        None => layers(show),
    }
}

/// The index of the shown layer, or of the shown page of a spill: the
/// view's, or the last one when there are fewer.
pub fn current_index(show: &Show, view: &View) -> usize {
    view.layer
        .min(shown_layers(show, view).len().saturating_sub(1))
}

/// The shown layer, or the shown page of a spill.
pub fn current(show: &Show, view: &View) -> Option<ShownLayer> {
    shown_layers(show, view)
        .into_iter()
        .nth(current_index(show, view))
}

/// The layer stepper's place: the shown index, the count, and the label
/// (the layer's letter, or the page of a spill, `1/2`).
pub fn layer_position(show: &Show, view: &View) -> (usize, usize, String) {
    let count = shown_layers(show, view).len();
    let shown = current_index(show, view);
    let label = if view.spill.is_some() {
        format!("{}/{count}", shown + 1)
    } else {
        letter(shown)
    };
    (shown, count, label)
}

/// Steps the shown layer, or the page of a spill, to the next one
/// (`forward`) or the previous one; it stays at the ends. The layer
/// stepper and Page Up and Page Down.
pub fn step_layer(show: &Show, view: &mut View, forward: bool) {
    let (shown, count, _) = layer_position(show, view);
    view.layer = if forward {
        (shown + 1).min(count.saturating_sub(1))
    } else {
        shown.saturating_sub(1)
    };
}

/// Selects the next strip (`forward`) or the previous strip of the shown
/// layer, after or before the selected one. With no selected strip on
/// the layer, it selects the first or the last. The arrow keys.
pub fn select_next(show: &Show, view: &mut View, forward: bool) {
    let strips: Vec<StripRef> = current(show, view)
        .map(|layer| {
            layer
                .columns
                .iter()
                .flatten()
                .filter_map(|item| item.strip())
                .collect()
        })
        .unwrap_or_default();
    let at = view
        .selected
        .and_then(|selected| strips.iter().position(|strip| *strip == selected));
    let next = match (at, forward) {
        (Some(at), true) => strips.get(at + 1),
        (Some(at), false) => at.checked_sub(1).and_then(|at| strips.get(at)),
        (None, true) => strips.first(),
        (None, false) => strips.last(),
    };
    if let Some(strip) = next {
        view.select(*strip);
    }
}

/// The strips and groups in the order that the mixer and the name bar show
/// them: the shown layer's columns, then the main section.
pub fn shown_order(show: &Show, view: &View) -> Vec<LayerItem> {
    let mut order: Vec<LayerItem> = current(show, view)
        .map(|layer| layer.columns.into_iter().flatten().collect())
        .unwrap_or_default();
    for (strip, _) in mains(show) {
        if !order.contains(&strip.into()) {
            order.push(strip.into());
        }
    }
    order
}

/// A click that selects on the tile or the column of `item`. With Ctrl or
/// Cmd held it adds `item` to the selection or removes it; with Shift it
/// selects the range from the primary to `item` in [`shown_order`]; else
/// it selects a strip alone (a group needs a modifier).
pub fn click_select(ui: &Ui, show: &Show, view: &mut View, item: LayerItem) {
    let modifiers = ui.input(|input| input.modifiers);
    if modifiers.command || modifiers.ctrl {
        view.toggle_selected(item);
    } else if modifiers.shift {
        let order = shown_order(show, view);
        view.select_range(&order, item);
    } else if let Some(strip) = item.strip() {
        view.select(strip);
    }
}

/// The columns of `layer`.
pub fn layer_slots(show: &Show, layer: &ShownLayer) -> Vec<Slot> {
    (0..layer.columns.len())
        .map(|index| match (layer.columns[index], layer.add) {
            (Some(item), _) => match (item.strip(), item.group()) {
                (Some(strip), _) => Slot::Strip(strip, strip_label(show, strip)),
                (None, Some(group)) => Slot::Group(group, group_label(show, group)),
                (None, None) => Slot::Empty,
            },
            (None, Some((at, group))) if at == index => Slot::Add(group),
            (None, _) => Slot::Empty,
        })
        .collect()
}

/// Asks for a new layer size. With automatic layers, the view moves to
/// the layer that holds the first strip of the layer that showed.
pub fn set_layer_size(cx: &mut Cx<'_>, show: &Show, size: LayerSize) {
    if show.layers.layers.is_empty() {
        let first =
            current(show, cx.view).and_then(|layer| layer.columns.into_iter().flatten().next());
        cx.view.layer = automatic_layers(show, size)
            .iter()
            .position(|layer| first.is_some_and(|first| layer.columns.contains(&Some(first))))
            .unwrap_or(0);
    }
    cx.transact(vec![lambda_model::Edit::SetLayerSize(size)]);
}

/// The main buses of the main section and their numbers, `M1` on.
pub fn mains(show: &Show) -> Vec<(StripRef, String)> {
    (1..)
        .zip(
            show.buses
                .iter()
                .filter(|bus| bus.preset == BusPreset::Main),
        )
        .map(|(number, bus)| (StripRef::Bus(bus.id), format!("M{number}")))
        .collect()
}

/// The operator number of a strip: `01`, `B1` or `M1`.
pub fn strip_label(show: &Show, strip: StripRef) -> String {
    [StripGroup::Channels, StripGroup::Buses]
        .into_iter()
        .flat_map(|group| items_of(show, group))
        .filter_map(|(item, label)| Some((item.strip()?, label)))
        .chain(mains(show))
        .find_map(|(found, label)| (found == strip).then_some(label))
        .unwrap_or_default()
}

/// The operator number of a group: `D1` for a DCA, `MG1` for a mute group.
pub fn group_label(show: &Show, group: GroupRef) -> String {
    items_of(show, StripGroup::Groups)
        .into_iter()
        .find_map(|(item, label)| (item.group() == Some(group)).then_some(label))
        .unwrap_or_default()
}

/// The colour of a group: a DCA's own, the warn colour for a mute group.
pub fn group_colour(show: &Show, group: GroupRef) -> Color32 {
    match group {
        GroupRef::Dca(id) => show
            .dca(id)
            .map_or(Token::Faint.color(), |dca| rail_colour(dca.colour)),
        GroupRef::Mute(_) => Token::Warn.color(),
    }
}

/// Splits `rect` into the layer rail at the left, the layer's columns, and
/// the main section at the right: the main buses, then the cue column,
/// after a divider.
pub fn split(rect: Rect, show: &Show) -> (Rect, Rect, Rect) {
    #[allow(clippy::cast_precision_loss, reason = "a few main buses")]
    let count = (mains(show).len() + 1) as f32;
    let width = count * STRIP_WIDTH + (count - 1.0) * space::S6;
    let main = Rect::from_min_max(Pos2::new(rect.right() - width, rect.top()), rect.max);
    let rail = Rect::from_min_size(rect.min, Vec2::new(RAIL, rect.height()));
    let strips = Rect::from_min_max(
        Pos2::new(rail.right() + space::S12, rect.top()),
        Pos2::new(main.left() - space::S6 * 2.0 - HAIRLINE, rect.bottom()),
    );
    (rail, strips, main)
}

/// The rectangle of column `index` of a layer of `size` in `strips`.
pub fn column_rect(strips: Rect, size: LayerSize, index: usize) -> Rect {
    #[allow(clippy::cast_precision_loss, reason = "at most 16 columns")]
    let (count, index) = (size.columns() as f32, index as f32);
    let width = (strips.width() - space::S6 * (count - 1.0)) / count;
    Rect::from_min_size(
        Pos2::new(strips.left() + index * (width + space::S6), strips.top()),
        Vec2::new(width, strips.height()),
    )
}

/// The x of the divider between the strips and the main section.
pub fn divider(main: Rect) -> f32 {
    main.left() - space::S6 - HAIRLINE / 2.0
}

/// The mixer's area in the central panel: the gutter at the sides and the
/// top, a smaller one over the name bar.
pub fn area(full: Rect) -> Rect {
    Rect::from_min_max(
        full.min + Vec2::splat(space::S12),
        full.max - Vec2::new(space::S12, space::S10),
    )
}

/// Draws the mixer.
pub fn show(ui: &mut Ui, cx: &mut Cx<'_>) {
    let mirror = cx.mirror;
    let Some(show) = mirror.show() else {
        let message = if cx.online {
            "Waiting for the show."
        } else {
            "No engine. Waiting for the link to open."
        };
        centred(ui, message);
        return;
    };
    let full = ui.available_rect_before_wrap();
    ui.allocate_rect(full, Sense::hover());
    let (rail_rect, strips_rect, main_rect) = split(area(full), show);
    ui.painter().vline(
        divider(main_rect),
        main_rect.y_range(),
        Token::Hairline.hairline(),
    );
    rail(ui, cx, show, rail_rect);
    let strips_rect = no_sound(ui, cx, show, strips_rect);
    let main_rect = add_bus_row(ui, cx, show, main_rect);
    let size = show.layers.size;
    let slots = current(show, cx.view)
        .map(|layer| layer_slots(show, &layer))
        .unwrap_or_default();
    for (index, slot) in slots.into_iter().enumerate() {
        let rect = column_rect(strips_rect, size, index);
        match slot {
            Slot::Strip(strip, _) => {
                if let Some(view) = strip_view(show, strip) {
                    let mut child =
                        ui.new_child(UiBuilder::new().id_salt(("column", index)).max_rect(rect));
                    column(&mut child, cx, show, view, rect.width());
                }
            }
            Slot::Group(group, _) => {
                let mut child =
                    ui.new_child(UiBuilder::new().id_salt(("column", index)).max_rect(rect));
                group_column(&mut child, cx, show, group, rect.width());
            }
            Slot::Add(group) => add_column(ui, cx, show, rect, group),
            Slot::Empty => empty_column(ui, cx, rect, index),
        }
    }
    let mut main = ui.new_child(
        UiBuilder::new()
            .id_salt("main")
            .max_rect(main_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Min)),
    );
    main.spacing_mut().item_spacing.x = space::S6;
    for (strip, _) in mains(show) {
        if let Some(view) = strip_view(show, strip) {
            column(&mut main, cx, show, view, STRIP_WIDTH);
        }
    }
    cue_column(&mut main, cx, show);
}

/// Why the show plays nothing at an output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoSound {
    /// The show has no bus.
    NoMain,
    /// No bus feeds an output.
    NoOutput,
}

impl NoSound {
    /// The reason of `show`, if it has one. A show whose buses reach an
    /// output has none, also with no main bus: a monitor show has only
    /// auxes.
    pub fn of(show: &Show) -> Option<Self> {
        if show.buses.is_empty() {
            Some(Self::NoMain)
        } else if !show
            .patch
            .outputs
            .iter()
            .any(|patch| matches!(patch.source, OutputSource::Bus(_)))
        {
            Some(Self::NoOutput)
        } else {
            None
        }
    }
}

/// The empty state over the strips in `strips`: the state, what it means,
/// and the one action that fixes it. Returns the rectangle left for the
/// strips.
fn no_sound(ui: &Ui, cx: &mut Cx<'_>, show: &Show, strips: Rect) -> Rect {
    let Some(reason) = NoSound::of(show) else {
        return strips;
    };
    let (word, line, fix) = match reason {
        NoSound::NoMain => (
            "No main bus",
            "The channels have no main mix to go to.",
            "Add main bus…",
        ),
        NoSound::NoOutput => ("No output", "No bus is patched to an output.", "Open Patch"),
    };
    let row = Rect::from_min_size(strips.min, Vec2::new(strips.width(), ROW));
    let y = row.center().y;
    let state = paint_state(
        ui,
        row.left(),
        y,
        Token::Warn,
        word,
        Token::Text,
        row.width(),
    );
    let text = paint_text(
        ui,
        Pos2::new(state.right() + space::S12, y),
        Align2::LEFT_CENTER,
        line,
        Role::Body,
        Token::Dim,
        row.width() / 2.0,
    );
    let width = galley(ui, fix, Role::Body, Token::Text, f32::INFINITY)
        .size()
        .x
        + space::S8 * 2.0;
    let button = Rect::from_min_size(
        Pos2::new(text.right() + space::S12, row.top()),
        Vec2::new(width, ROW),
    );
    let response = toggle_at(
        ui,
        button,
        Id::new("no-sound-fix"),
        fix,
        cx.online,
        false,
        Token::Text,
    );
    if response.clicked() {
        match reason {
            NoSound::NoMain => {
                cx.view.overlay = Some((
                    Overlay::AddBus(NewBus::for_show(show)),
                    button.left_bottom() + Vec2::new(0.0, space::S6),
                ));
            }
            NoSound::NoOutput => cx.view.screen = Screen::Patch,
        }
    }
    Rect::from_min_max(
        Pos2::new(strips.left(), row.bottom() + space::S8),
        strips.max,
    )
}

/// The "+ Add bus" row at the top of the main section in `main`, and under
/// it "+ DCA" and "+ Mute group", which add one group each. Returns the
/// rectangle left for the main buses and the cue column.
fn add_bus_row(ui: &Ui, cx: &mut Cx<'_>, show: &Show, main: Rect) -> Rect {
    let row = Rect::from_min_size(main.min, Vec2::new(main.width(), ROW));
    let groups = row.translate(Vec2::new(0.0, ROW + space::S4));
    let half = Vec2::new((groups.width() - space::S4) / 2.0, ROW);
    let dca = Rect::from_min_size(groups.min, half);
    let mute = Rect::from_min_size(groups.min + Vec2::new(half.x + space::S4, 0.0), half);
    for (rect, id, label, hint, room, edit) in [
        (
            dca,
            "main-add-dca",
            "+ DCA",
            "Add a DCA group",
            show.dcas.len() < MAX_DCAS,
            new_dca(show),
        ),
        (
            mute,
            "main-add-mute",
            "+ Mute group",
            "Add a mute group",
            show.mute_groups.len() < MAX_MUTE_GROUPS,
            new_mute_group(show),
        ),
    ] {
        let response = toggle_at(
            ui,
            rect,
            Id::new(id),
            label,
            cx.online && room,
            false,
            Token::Text,
        );
        if response.on_hover_text(hint).clicked() {
            cx.transact(vec![edit]);
        }
    }
    let response = toggle_at(
        ui,
        row,
        Id::new("main-add-bus"),
        "+ Add bus",
        cx.online,
        false,
        Token::Text,
    );
    if response.clicked() {
        cx.view.overlay = Some((
            Overlay::AddBus(NewBus::for_show(show)),
            row.left_bottom() + Vec2::new(0.0, space::S6),
        ));
    }
    Rect::from_min_max(
        Pos2::new(main.left(), groups.bottom() + space::S6),
        main.max,
    )
}

/// What a strip column shows of `strip`.
pub fn strip_view(show: &Show, strip: StripRef) -> Option<StripView<'_>> {
    match strip {
        StripRef::Channel(id) => show.channel(id).ok().map(StripView::channel),
        StripRef::Bus(id) => show.bus(id).ok().map(StripView::bus),
    }
}

/// A dim message in the middle of the screen.
fn centred(ui: &mut Ui, message: &str) {
    let rect = ui.available_rect_before_wrap();
    paint_text(
        ui,
        rect.center(),
        Align2::CENTER_CENTER,
        message,
        Role::Body,
        Token::Dim,
        rect.width(),
    );
    ui.allocate_rect(rect, Sense::hover());
}

/// An empty column: dashed. A click opens the strip picker for it;
/// "+ Assign" shows on hover and in edit mode.
fn empty_column(ui: &Ui, cx: &mut Cx<'_>, rect: Rect, index: usize) {
    if cx.view.spill.is_some() {
        dashed_rect(ui, rect, Token::HoverFill, radius::CARD);
        return;
    }
    let sense = if cx.online {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(rect, Id::new(("empty-column", index)), sense);
    let hovered = cx.online && response.hovered();
    if hovered {
        ui.painter()
            .rect_filled(rect, radius::CARD, Token::HoverFill.color());
    }
    let border = match (cx.view.layer_edit, hovered) {
        (true, _) => Token::Accent,
        (false, true) => Token::Dim,
        (false, false) => Token::HoverFill,
    };
    dashed_rect(ui, rect, border, radius::CARD);
    if hovered || cx.view.layer_edit {
        paint_text(
            ui,
            rect.center(),
            Align2::CENTER_CENTER,
            "+ Assign",
            Role::Label,
            Token::Dim,
            rect.width(),
        );
    }
    if response.clicked() {
        cx.view.overlay = Some((
            Overlay::AssignColumn {
                column: index,
                fill: false,
            },
            Pos2::new(rect.left(), rect.top() + 80.0),
        ));
    }
}

/// The layer rail: a button per layer, then in edit mode New; at the foot,
/// Layer… (in edit mode), Edit and the layer size.
fn rail(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, rect: Rect) {
    card(ui, rect, false);
    let inner = rect.shrink(space::S6);
    let edit = cx.view.layer_edit;
    let foot_height =
        LINE + space::S2 + ROW + space::S6 + ROW + if edit { ROW + space::S4 } else { 0.0 };
    let foot = Rect::from_min_max(
        Pos2::new(inner.left(), inner.bottom() - foot_height),
        inner.max,
    );
    rail_foot(ui, cx, show, rect, foot);
    let list = Rect::from_min_max(inner.min, Pos2::new(inner.right(), foot.top() - space::S8));
    let mut child = ui.new_child(
        UiBuilder::new()
            .id_salt("layers")
            .max_rect(list)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    egui::ScrollArea::vertical()
        .id_salt("layers-scroll")
        .auto_shrink(false)
        .show(&mut child, |ui| {
            ui.spacing_mut().item_spacing.y = space::S4;
            let (title_rect, title) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), LINE), Sense::hover());
            paint_text(
                ui,
                title_rect.center(),
                Align2::CENTER_CENTER,
                "Layers",
                Role::Label,
                Token::Dim,
                title_rect.width(),
            );
            if show.layers.layers.is_empty() {
                title.on_hover_text(
                    "Automatic layers: the first change makes them this show's own.",
                );
            }
            // A spill is not a layer: no layer is lit, and a click on one
            // ends the spill and shows that layer.
            let shown = cx
                .view
                .spill
                .is_none()
                .then(|| current_index(show, cx.view));
            let count = layers(show).len();
            for index in 0..count {
                if layer_button(ui, &letter(index), Some(index) == shown).clicked() {
                    cx.view.spill = None;
                    cx.view.layer = index;
                }
            }
            if edit
                && layer_button(ui, "+ New", false).clicked()
                && cx.online
                && show.layers.layers.len() < MAX_LAYERS
            {
                // Automatic layers become the show's own first, in the same
                // order, so the new layer comes after `count` of them.
                cx.transact(new_layer(show));
                cx.view.layer = count;
            }
        });
}

/// The foot of the layer rail in `foot`: Layer… in edit mode, Edit, and
/// the layer size. `rail` places the layer popover beside the rail.
fn rail_foot(ui: &Ui, cx: &mut Cx<'_>, show: &Show, rail: Rect, foot: Rect) {
    let edit = cx.view.layer_edit;
    let mut y = foot.top();
    if edit {
        let settings = Rect::from_min_size(Pos2::new(foot.left(), y), Vec2::new(foot.width(), ROW));
        let response = toggle_at(
            ui,
            settings,
            Id::new("layer-settings"),
            "Layer…",
            cx.online,
            false,
            Token::Text,
        )
        .on_hover_text("Move or remove this layer");
        if response.clicked() {
            cx.view.overlay = Some((
                Overlay::LayerSettings,
                Pos2::new(rail.right() + space::S6, settings.top() - 200.0),
            ));
        }
        y += ROW + space::S4;
    }
    let edit_rect = Rect::from_min_size(Pos2::new(foot.left(), y), Vec2::new(foot.width(), ROW));
    if toggle_at(
        ui,
        edit_rect,
        Id::new("layer-edit"),
        "Edit",
        true,
        edit,
        Token::Accent,
    )
    .on_hover_text("Edit layers: a click on a column picks its strip")
    .clicked()
    {
        cx.view.layer_edit = !edit;
        if !edit {
            cx.view.end_spill();
        }
    }
    y += ROW + space::S6;
    paint_text(
        ui,
        Pos2::new(foot.center().x, y + LINE / 2.0),
        Align2::CENTER_CENTER,
        "Size",
        Role::Label,
        Token::Dim,
        foot.width(),
    );
    let width = (foot.width() - space::S2 * 2.0) / 3.0;
    for (index, size) in (0u8..).zip(LayerSize::ALL.iter().copied()) {
        let toggle = Rect::from_min_size(
            Pos2::new(
                foot.left() + f32::from(index) * (width + space::S2),
                foot.bottom() - ROW,
            ),
            Vec2::new(width, ROW),
        );
        let label = size.get().to_string();
        let on = show.layers.size == size;
        let response = toggle_at(
            ui,
            toggle,
            Id::new(("layer-size", index)),
            &label,
            cx.online,
            on,
            Token::Accent,
        )
        .on_hover_text(format!("{label} columns per layer"));
        if response.clicked() && !on {
            set_layer_size(cx, show, size);
        }
    }
}

/// One layer's button: the accent when it shows.
fn layer_button(ui: &mut Ui, label: &str, selected: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), ROW + space::S6),
        Sense::click(),
    );
    let painter = ui.painter();
    let (fill, token) = match (selected, response.hovered()) {
        (true, _) => (Some(Token::Accent), Token::AccentText),
        (false, true) => (Some(Token::HoverFill), Token::Text),
        (false, false) => (None, Token::Text),
    };
    if let Some(fill) = fill {
        painter.rect_filled(rect, radius::CONTROL, fill.color());
    } else {
        painter.rect_stroke(
            rect,
            radius::CONTROL,
            Token::Hairline.hairline(),
            egui::StrokeKind::Inside,
        );
    }
    paint_text(
        ui,
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        Role::Body,
        token,
        rect.width() - space::S8,
    );
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Button, true, selected, label)
    });
    response
}

/// A dashed column in `rect` that opens the form of `kind`: `+`, then
/// "Add" over "channels" or "bus".
fn add_column(ui: &Ui, cx: &mut Cx<'_>, show: &Show, rect: Rect, kind: StripGroup) {
    let (what, form) = match kind {
        StripGroup::Channels => (
            "channels",
            Overlay::AddChannels(NewChannels::for_show(show)),
        ),
        StripGroup::Buses | StripGroup::Groups => ("bus", Overlay::AddBus(NewBus::for_show(show))),
    };
    let sense = if cx.online {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(rect, Id::new(("add-column", what)), sense);
    let hovered = cx.online && response.hovered();
    if hovered {
        ui.painter()
            .rect_filled(rect, radius::CARD, Token::HoverFill.color());
    }
    dashed_rect(
        ui,
        rect,
        if hovered { Token::Dim } else { Token::Faint },
        radius::CARD,
    );
    let text = if cx.online { Token::Dim } else { Token::Faint };
    let center = rect.center();
    paint_text(
        ui,
        center - Vec2::new(0.0, LINE),
        Align2::CENTER_CENTER,
        "+",
        Role::Title,
        Token::Faint,
        rect.width(),
    );
    for (line, word) in ["Add", what].into_iter().enumerate() {
        #[allow(clippy::cast_precision_loss, reason = "two lines")]
        let y = center.y + line as f32 * LINE;
        paint_text(
            ui,
            Pos2::new(center.x, y),
            Align2::CENTER_CENTER,
            word,
            Role::Label,
            text,
            rect.width(),
        );
    }
    let label = format!("Add {what}");
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &label));
    if response.clicked() {
        cx.view.overlay = Some((form, Pos2::new(rect.right() + space::S6, rect.top() + 80.0)));
    }
}

/// The cue column: solo state, the idle source, Clear solo, the solo mode
/// ("One solo"), Dim and Mono, "Monitor…" (the dim level and the PFL trim),
/// Clear clips (every clip latch), and the cue level with the cue meter
/// and its latch when the engine sends it.
fn cue_column(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    let (rect, _) = ui.allocate_exact_size(
        Vec2::new(STRIP_WIDTH, ui.available_height()),
        Sense::hover(),
    );
    card(ui, rect, false);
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
        Token::Info.color(),
    );
    let inner = rect.shrink(space::S8);
    let soloed: Vec<StripRef> = show
        .strips()
        .filter(|strip| solo_of(show, strip.strip_ref()) != Solo::Off)
        .map(Strip::strip_ref)
        .collect();
    let (state, tone) = if soloed.is_empty() {
        ("No solo".to_owned(), ChipTone::Quiet)
    } else {
        (format!("Solo · {}", soloed.len()), ChipTone::Info)
    };
    let chip = Rect::from_min_size(inner.min, Vec2::new(chip_width(ui, &state), CHIP));
    chip_at(ui, chip, Id::new("cue-solo"), &state, tone, false);
    let source = idle_source(ui, cx, show, inner, chip.bottom() + space::S6);
    let clear = Rect::from_min_size(
        Pos2::new(inner.left(), source.bottom() + space::S6),
        Vec2::new(inner.width(), ROW),
    );
    let clear = toggle_at(
        ui,
        clear,
        Id::new("cue-clear"),
        "Clear solo",
        cx.online && !soloed.is_empty(),
        false,
        Token::Info,
    );
    if clear.clicked() {
        cx.commands.push(Command::Request(Request::ClearSolo));
    }
    let bottom = monitor_controls(ui, cx, show, inner, clear.rect.bottom());
    let row =
        |top: f32| Rect::from_min_size(Pos2::new(inner.left(), top), Vec2::new(inner.width(), ROW));
    let talk = row(bottom + space::S6);
    crate::screens::signals::talk(ui, cx, show, talk);
    let entries = row(talk.bottom() + space::S4);
    crate::screens::signals::entries(ui, cx, entries);
    let bottom = entries.bottom();
    let silent = [Peak::default(); 2];
    let peaks = match cx.mirror.cue() {
        _ if !meters::cue_and_outputs(cx.mirror) => &[][..],
        cue if cue.peaks.is_empty() => &silent[..],
        cue => &cue.peaks[..],
    };
    let top = clips_and_latch(ui, cx, show, inner, bottom, !peaks.is_empty());
    let area = Rect::from_min_max(
        Pos2::new(inner.left(), top),
        Pos2::new(inner.right(), inner.bottom() - LINE - space::S6),
    );
    let (shown, moved) = fader(
        ui,
        cx,
        Id::new("cue-level"),
        area,
        show.cue.level_db,
        FaderLook::Plain,
        peaks,
    );
    let footer = Pos2::new(inner.left(), inner.bottom() - LINE / 2.0);
    paint_text(
        ui,
        footer,
        Align2::LEFT_CENTER,
        "level",
        Role::Label,
        Token::Dim,
        inner.width(),
    );
    let typed = level_reading(
        ui,
        cx,
        Id::new("cue-level-reading"),
        inner.right(),
        footer.y,
        inner.width() / 2.0,
        shown,
    );
    if let Some((db, gang)) = fader_move(moved, typed) {
        move_fader(cx, show, Bound::Param(ParamRef::CueLevel), db, gang);
    }
}

/// The monitor controls of the cue bus from `top` in `inner`: "One solo"
/// (exclusive solo mode), Dim and Mono, and "Monitor…", which opens the
/// dim level and the PFL trim. Returns the bottom of the last row.
fn monitor_controls(ui: &Ui, cx: &mut Cx<'_>, show: &Show, inner: Rect, top: f32) -> f32 {
    let row =
        |y: f32| Rect::from_min_size(Pos2::new(inner.left(), y), Vec2::new(inner.width(), ROW));
    let mode = row(top + space::S6);
    let exclusive = show.cue.solo_mode == SoloMode::Exclusive;
    let response = toggle_at(
        ui,
        mode,
        Id::new("cue-solo-mode"),
        "One solo",
        cx.online,
        exclusive,
        Token::Info,
    )
    .on_hover_text("On: a new solo clears the other solos. Off: solos add up");
    if response.clicked() {
        let mode = if exclusive {
            SoloMode::Additive
        } else {
            SoloMode::Exclusive
        };
        cx.transact(vec![Edit::SetSoloMode(mode)]);
    }
    let pair = row(mode.bottom() + space::S4);
    let half = Vec2::new((pair.width() - space::S4) / 2.0, ROW);
    let switches = [
        (
            Rect::from_min_size(pair.min, half),
            "Dim",
            CueParam::Dim,
            show.cue.dim,
        ),
        (
            Rect::from_min_size(pair.min + Vec2::new(half.x + space::S4, 0.0), half),
            "Mono",
            CueParam::Mono,
            show.cue.mono,
        ),
    ];
    for (rect, label, param, on) in switches {
        let id = Id::new(("cue-switch", label));
        if toggle_at(ui, rect, id, label, cx.online, on, Token::Warn).clicked() {
            cx.set(ParamRef::Cue(param), ParamValue::Switch(!on));
        }
    }
    let levels = row(pair.bottom() + space::S4);
    let response = toggle_at(
        ui,
        levels,
        Id::new("cue-monitor"),
        "Monitor…",
        cx.online,
        false,
        Token::Text,
    )
    .on_hover_text("The dim level and the PFL trim");
    if response.clicked() {
        cx.view.overlay = Some((Overlay::Monitor, levels.left_bottom()));
    }
    levels.bottom()
}

/// "Clear clips" from `top` in `inner`, then the latch line of the cue
/// meter, with its latch when `metered`. Returns the top of the fader.
fn clips_and_latch(
    ui: &Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    inner: Rect,
    top: f32,
    metered: bool,
) -> f32 {
    let rect = Rect::from_min_size(
        Pos2::new(inner.left(), top + space::S6),
        Vec2::new(inner.width(), ROW),
    );
    let clips = toggle_at(
        ui,
        rect,
        Id::new("cue-clear-clips"),
        "Clear clips",
        meters::any_latched(cx, show),
        false,
        Token::Text,
    )
    .on_hover_text("Clear the clip latch of every meter");
    if clips.clicked() {
        cx.view.meters.clips.clear_all(cx.now);
    }
    let latch = rect.bottom() + space::S6 + LINE / 2.0;
    if metered {
        meters::clip_latch(
            ui,
            cx,
            MeterId::Cue,
            Id::new("cue-clip"),
            Pos2::new(inner.right(), latch),
            Align2::RIGHT_CENTER,
        );
    }
    latch + LINE / 2.0 + space::S4
}

/// "When no solo" and the picker of the cue bus's idle source, from `top`
/// in `inner`. Returns the picker's rectangle.
fn idle_source(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, inner: Rect, top: f32) -> Rect {
    paint_text(
        ui,
        Pos2::new(inner.left(), top + LINE / 2.0),
        Align2::LEFT_CENTER,
        "When no solo",
        Role::Label,
        Token::Dim,
        inner.width(),
    );
    let idle = match show.cue.idle {
        CueSource::Silent => "Silent".to_owned(),
        CueSource::Bus(id) => show
            .bus(id)
            .map_or_else(|_| "Missing".to_owned(), |bus| bus.name.clone()),
    };
    let mut source = ui.new_child(UiBuilder::new().max_rect(Rect::from_min_size(
        Pos2::new(inner.left(), top + LINE + space::S2),
        Vec2::new(inner.width(), ROW),
    )));
    let response = picker(&mut source, &idle, Token::Text, inner.width())
        .on_hover_text("What the cue bus plays when no strip is soloed");
    if response.clicked() && cx.online {
        cx.view.overlay = Some((Overlay::CueSource, response.rect.left_bottom()));
    }
    response.rect
}

/// The solo state of a strip; off for a strip that does not exist.
pub fn solo_of(show: &Show, strip: StripRef) -> Solo {
    match strip {
        StripRef::Channel(id) => show.channel(id).map_or(Solo::Off, |ch| ch.solo),
        StripRef::Bus(id) => show.bus(id).map_or(Solo::Off, |bus| bus.solo),
    }
}

#[cfg(test)]
mod tests {
    use lambda_model::{ClockSource, SampleRate, Show, ShowId, Starter};

    use super::{NoSound, letter};

    fn starter(starter: Starter, outputs: u16) -> Show {
        let mut show = Show::new(
            ShowId::generate(),
            "Test",
            SampleRate::Hz48000,
            ClockSource::Tunnel,
        );
        show.apply(&starter.edits(2, outputs).unwrap()).unwrap();
        show
    }

    /// The empty state names what stops the sound, and stays away from a
    /// monitor show, which has patched auxes and no main bus by design.
    #[test]
    fn no_sound_follows_the_buses_and_the_output_patch() {
        assert_eq!(
            NoSound::of(&starter(Starter::Empty, 2)),
            Some(NoSound::NoMain)
        );
        assert_eq!(NoSound::of(&starter(Starter::FrontOfHouse, 2)), None);
        assert_eq!(NoSound::of(&starter(Starter::Monitors, 2)), None);
        // One output: the stereo main bus has no pair to take.
        assert_eq!(
            NoSound::of(&starter(Starter::MainOnly, 1)),
            Some(NoSound::NoOutput)
        );
    }

    /// Layer letters run `A` to `Z`, then go on as `AA`, `AB`, so a show
    /// with more than 26 layers still names each one.
    #[test]
    fn layer_letters_go_past_z() {
        let letters: Vec<String> = [0, 1, 25, 26, 27, 51, 52, 63].map(letter).into();
        assert_eq!(letters, ["A", "B", "Z", "AA", "AB", "AZ", "BA", "BL"]);
    }
}
