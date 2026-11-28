//! The mixer: one layer of strips, chosen on the layer rail at the left,
//! and the main section at the right: every main bus and the cue column,
//! or the operator's own columns ([`main_columns`]). When the show has no
//! bus, or no bus feeds an output, a state over the strips says so and
//! offers the one action that fixes it.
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
    Bus, BusPreset, CueBus, CueId, CueParam, CueSource, DcaId, Edit, GroupRef, LayerId, LayerItem,
    LayerSize, MAX_DCAS, MAX_LAYERS, MAX_MUTE_GROUPS, MainColumn, OutputSource, ParamRef,
    ParamValue, Show, Solo, SoloMode, Strip, StripRef,
};
use lambda_protocol::Request;

use crate::app::{Command, Cx, Overlay, Screen, View};
use crate::edits::{NewBus, NewChannels, new_dca, new_layer, new_mute_group};
use crate::meters::{MeterId, Peak};
use crate::screens::meters;
use crate::screens::strip::{
    Bound, FaderLook, NARROW, STRIP_WIDTH, StripView, column, fader, fader_move, group_column,
    level_reading, move_fader, rail_colour,
};
use crate::theme::widgets::{
    ChipTone, card, chip_at, chip_width, dashed_rect, galley, list_row, paint_state, paint_text,
    picker, toggle_at,
};
use crate::theme::{CHIP, Density, HAIRLINE, LINE, Role, Token, radius, space};

/// The width of the layer rail: in touch mode wide enough for the name
/// bar's layer steps (each half of the cell under it) to take a finger.
pub const fn rail_width(density: Density) -> f32 {
    match density {
        Density::Mouse => 72.0,
        Density::Touch => 80.0,
    }
}

/// Under this width the mixer has no layer rail: a row of layer buttons
/// sits over the columns.
pub const PHONE: f32 = 520.0;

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
    for (_, place) in pinned(show, view.mix) {
        if let Place::Main(strip) = place
            && !order.contains(&strip.into())
        {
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

/// The columns of the main section: the operator's own, or, while the
/// show has none, every main bus and then the cue column.
pub fn main_columns(show: &Show) -> Vec<MainColumn> {
    show.layers.main.clone().unwrap_or_else(|| {
        (mains(show).into_iter())
            .map(|(strip, _)| strip.into())
            .chain([MainColumn::Cue])
            .collect()
    })
}

/// The columns of the main section that show, left to right: each one's
/// index in [`main_columns`] and its place. A Mix column shows the bus of
/// the active mix `mix`, or the first main bus without a bus mix, and
/// nothing when neither exists. A strip shows once, at its first column.
pub fn pinned(show: &Show, mix: Option<StripRef>) -> Vec<(usize, Place)> {
    let mut shown: Vec<(usize, Place)> = Vec::new();
    for (index, column) in main_columns(show).into_iter().enumerate() {
        let place = match column {
            MainColumn::Cue => Some(Place::Cue),
            MainColumn::Mix => match mix {
                Some(StripRef::Bus(bus)) => Some(StripRef::Bus(bus)),
                _ => mains(show).first().map(|(strip, _)| *strip),
            }
            .map(Place::Main),
            MainColumn::Channel(_) | MainColumn::Bus(_) => column.strip().map(Place::Main),
        };
        if let Some(place) = place
            && !shown.iter().any(|(_, seen)| *seen == place)
        {
            shown.push((index, place));
        }
    }
    shown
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

/// The least width of a layer column: under it, the columns page
/// ([`layout`]). A touch column is wide enough for PFL and AFL on one row
/// of touch targets.
pub const fn min_column(density: Density) -> f32 {
    match density {
        Density::Mouse => 56.0,
        Density::Touch => NARROW,
    }
}

/// Where a column of the mixer, and its tile in the name bar, shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// Column `index` of the shown layer.
    Layer(usize),
    /// A strip of the main section.
    Main(StripRef),
    /// The cue column.
    Cue,
}

/// The places of the mixer's parts in a rectangle: the same for the mixer,
/// the name bar and the soft key bar, so their columns line up.
///
/// The main section ([`pinned`], each column [`STRIP_WIDTH`]) is pinned
/// at the right while the layer's columns fit beside it at [`min_column`]
/// or wider. Else it folds to its first and last columns (by default the
/// first main and the cue), and the others page with the layer; when even
/// that leaves room for fewer than two columns, nothing is pinned and every
/// column pages. Columns that do not fit show page by page, as many on
/// each page.
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    /// The layer rail.
    pub rail: Rect,
    /// Everything at the right of the rail.
    pub body: Rect,
    /// The paged columns' part of the body.
    pub strips: Rect,
    /// The pinned main section, after the divider; `None` when nothing is
    /// pinned.
    pub main: Option<Rect>,
    /// The columns that show, left to right, and their rectangles.
    pub columns: Vec<(Place, Rect)>,
    /// The shown page.
    pub page: usize,
    /// The page count; 1 when every column shows.
    pub pages: usize,
    /// The first shown paged column, how many show, and how many page.
    pub span: (usize, usize, usize),
    /// Every paged column in order, on every page.
    pub paged: Vec<Place>,
    /// The paged columns on each page.
    pub per: usize,
}

impl Layout {
    /// The x of the divider between the strips and the pinned main section.
    pub fn divider(&self) -> Option<f32> {
        self.main
            .map(|main| main.left() - space::S6 - HAIRLINE / 2.0)
    }

    /// The layer column under `x`, if one shows there.
    pub fn layer_at(&self, x: f32) -> Option<usize> {
        self.columns.iter().find_map(|(place, rect)| match place {
            Place::Layer(index) if rect.x_range().contains(x) => Some(*index),
            _ => None,
        })
    }
}

/// The [`Layout`] of `show` in `rect` at the view's page (the last one
/// when there are fewer) and `density`. The view's mix picks what a Mix
/// column of the main section shows.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a few dozen columns"
)]
pub fn layout(rect: Rect, show: &Show, view: &View, density: Density) -> Layout {
    // A phone has no rail: a row of layer buttons over the columns
    // ([`layer_row`]) gives its width to the strips.
    let (rail, body) = if rect.width() < PHONE {
        (
            Rect::from_min_size(rect.min, Vec2::new(0.0, rect.height())),
            rect,
        )
    } else {
        let rail = Rect::from_min_size(rect.min, Vec2::new(rail_width(density), rect.height()));
        let body = Rect::from_min_max(Pos2::new(rail.right() + space::S12, rect.top()), rect.max);
        (rail, body)
    };
    let size = show.layers.size.columns();
    let min = min_column(density);
    let fit = |width: f32| ((width + space::S6) / (min + space::S6)).max(0.0).floor() as usize;
    // The width of `count` pinned columns, the gap and the divider.
    let tail = |count: usize| match count {
        0 => 0.0,
        count => count as f32 * (STRIP_WIDTH + space::S6) - space::S6 + space::S6 * 2.0 + HAIRLINE,
    };
    let all: Vec<Place> = pinned(show, view.mix)
        .into_iter()
        .map(|(_, place)| place)
        .collect();
    let folded: Vec<Place> = match all.as_slice() {
        [first, .., last] => vec![*first, *last],
        few => few.to_vec(),
    };
    let kept = if fit(body.width() - tail(all.len())) >= size {
        all.clone()
    } else if fit(body.width() - tail(folded.len())) >= 2 {
        folded
    } else {
        Vec::new()
    };
    let paged: Vec<Place> = (0..size)
        .map(Place::Layer)
        .chain(all.into_iter().filter(|place| !kept.contains(place)))
        .collect();
    let paged_rect = Rect::from_min_max(
        body.min,
        Pos2::new(body.right() - tail(kept.len()), body.bottom()),
    );
    let pinned_rect = (!kept.is_empty()).then(|| {
        Rect::from_min_max(
            Pos2::new(
                body.right() - tail(kept.len()) + space::S6 * 2.0 + HAIRLINE,
                body.top(),
            ),
            body.max,
        )
    });
    let page_count = paged.len().div_ceil(fit(paged_rect.width()).max(1)).max(1);
    let per = paged.len().div_ceil(page_count).max(1);
    let page = view.page.min(page_count - 1);
    let width = (paged_rect.width() - space::S6 * (per as f32 - 1.0)) / per as f32;
    let first = page * per;
    let shown = paged.len().saturating_sub(first).min(per);
    let mut columns: Vec<(Place, Rect)> = (0..shown)
        .map(|at| {
            let left = paged_rect.left() + at as f32 * (width + space::S6);
            let rect = Rect::from_min_size(
                Pos2::new(left, paged_rect.top()),
                Vec2::new(width.max(0.0), paged_rect.height()),
            );
            (paged[first + at], rect)
        })
        .collect();
    if let Some(pinned_rect) = pinned_rect {
        columns.extend(kept.iter().enumerate().map(|(at, place)| {
            let left = pinned_rect.left() + at as f32 * (STRIP_WIDTH + space::S6);
            let rect = Rect::from_min_size(
                Pos2::new(left, pinned_rect.top()),
                Vec2::new(STRIP_WIDTH, pinned_rect.height()),
            );
            (*place, rect)
        }));
    }
    Layout {
        rail,
        body,
        strips: paged_rect,
        main: pinned_rect,
        columns,
        page,
        pages: page_count,
        span: (first, shown, paged.len()),
        paged,
        per,
    }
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
    crate::screens::strip::decide_fold(ui.ctx());
    let layout = layout(area(full), show, cx.view, Density::of(ui.ctx()));
    cx.view.page = layout.page;
    if let (Some(x), Some(main)) = (layout.divider(), layout.main) {
        ui.painter()
            .vline(x, main.y_range(), Token::Hairline.hairline());
    }
    // With a rail, the pages step at the rail's foot, so the columns keep
    // their height; on a phone, a row over the columns.
    let strips_rect = if layout.rail.width() > 0.0 {
        rail(ui, cx, show, &layout);
        no_sound(ui, cx, show, layout.strips)
    } else {
        let strips = layer_row(ui, cx, show, layout.strips, &layout);
        let strips = no_sound(ui, cx, show, strips);
        pager(ui, cx, &layout, strips)
    };
    let main_top = layout.main.map_or(layout.body.top(), |main| main.top());
    let slots = current(show, cx.view)
        .map(|layer| layer_slots(show, &layer))
        .unwrap_or_default();
    let shown: Vec<StripRef> = (layout.columns.iter())
        .filter_map(|(place, _)| match place {
            Place::Layer(index) => match slots.get(*index) {
                Some(Slot::Strip(strip, _)) => Some(*strip),
                _ => None,
            },
            Place::Main(strip) => Some(*strip),
            Place::Cue => None,
        })
        .collect();
    let rows = crate::screens::strip::slot_rows(show, &shown);
    ui.data_mut(|data| {
        data.insert_temp(crate::screens::strip::slot_rows_key(), rows);
        data.insert_temp(shown_key(), shown);
    });
    for (place, rect) in layout.columns {
        let pinned = layout.main.is_some_and(|main| main.contains(rect.center()));
        let top = if pinned { main_top } else { strips_rect.top() };
        let rect = Rect::from_min_max(Pos2::new(rect.left(), top), rect.max);
        let builder = UiBuilder::new().max_rect(rect);
        match place {
            Place::Layer(index) => match slots.get(index).cloned().unwrap_or(Slot::Empty) {
                Slot::Strip(strip, _) => {
                    if let Some(view) = strip_view(show, strip) {
                        let mut child = ui.new_child(builder.id_salt(("column", index)));
                        column(&mut child, cx, show, view, rect.width());
                    }
                }
                Slot::Group(group, _) => {
                    let mut child = ui.new_child(builder.id_salt(("column", index)));
                    group_column(&mut child, cx, show, group, rect.width());
                }
                Slot::Add(group) => add_column(ui, cx, show, rect, group),
                Slot::Empty => empty_column(ui, cx, rect, index),
            },
            Place::Main(strip) => {
                if let Some(view) = strip_view(show, strip) {
                    let mut child = ui.new_child(builder.id_salt(("main", strip)));
                    column(&mut child, cx, show, view, rect.width());
                }
            }
            Place::Cue => {
                let mut child = ui.new_child(builder.id_salt("cue"));
                // Solo is one cue for every client: a mix client sees it, off.
                let cue = !matches!(cx.mirror.access(), lambda_protocol::Access::Mix(_));
                child.add_enabled_ui(cue, |ui| cue_column(ui, cx, show, rect.width()));
            }
        }
    }
}

/// Each time the selection changes (a click, Left or Right, a surface's
/// Select, a soft key), shows the page that holds the selected strip's
/// column, so the column of the strip that the keys act on shows. The
/// operator can page away from it after. Returns true when the page
/// changed.
pub fn follow_selection(show: &Show, view: &mut View, layout: &Layout) -> bool {
    if view.followed == view.selected {
        return false;
    }
    view.followed = view.selected;
    let Some(strip) = view.selected else {
        return false;
    };
    let slots = current(show, view)
        .map(|layer| layer_slots(show, &layer))
        .unwrap_or_default();
    let holds = |place: &Place| match place {
        Place::Layer(index) => {
            matches!(slots.get(*index), Some(Slot::Strip(found, _)) if *found == strip)
        }
        Place::Main(found) => *found == strip,
        Place::Cue => false,
    };
    if layout.columns.iter().any(|(place, _)| holds(place)) {
        return false;
    }
    let Some(at) = layout.paged.iter().position(holds) else {
        return false;
    };
    view.page = at / layout.per;
    view.page != layout.page
}

/// The egui memory key of the strips whose columns the mixer showed in its
/// last frame.
fn shown_key() -> Id {
    Id::new("mixer-shown")
}

/// True if the mixer showed the column of `strip` in its last frame: on
/// the shown layer and page, or in the main section. The fader and mute
/// keys act on the mixer only then, so the operator sees what they do.
pub fn shows(ctx: &egui::Context, strip: StripRef) -> bool {
    ctx.data(|data| data.get_temp::<Vec<StripRef>>(shown_key()))
        .is_some_and(|shown| shown.contains(&strip))
}

/// While the columns page, a row over them in `strips`: the previous page,
/// which columns show (`Columns 1–8 of 16`), and the next page. Returns
/// the rectangle left for the columns.
fn pager(ui: &Ui, cx: &mut Cx<'_>, layout: &Layout, strips: Rect) -> Rect {
    if layout.pages < 2 {
        return strips;
    }
    let height = Density::of(ui.ctx()).row();
    let row = Rect::from_min_size(strips.min, Vec2::new(strips.width(), height));
    let button = Vec2::new(height.max(space::S24 + space::S16), height);
    let steps = [
        (Rect::from_min_size(row.min, button), "‹", false),
        (
            Rect::from_min_size(Pos2::new(row.right() - button.x, row.top()), button),
            "›",
            true,
        ),
    ];
    for (rect, arrow, forward) in steps {
        let enabled = if forward {
            layout.page + 1 < layout.pages
        } else {
            layout.page > 0
        };
        let hint = if forward {
            "Next columns"
        } else {
            "Previous columns"
        };
        let id = Id::new(("mixer-page", forward));
        if toggle_at(ui, rect, id, arrow, enabled, false, Token::Text)
            .on_hover_text(hint)
            .clicked()
        {
            cx.view.page = if forward {
                layout.page + 1
            } else {
                layout.page.saturating_sub(1)
            };
        }
    }
    let (first, shown, count) = layout.span;
    let words = match shown {
        1 => format!("Column {} of {count}", first + 1),
        _ => format!("Columns {}–{} of {count}", first + 1, first + shown),
    };
    paint_text(
        ui,
        row.center(),
        Align2::CENTER_CENTER,
        words,
        Role::Body,
        Token::Dim,
        row.width() - button.x * 2.0 - space::S8,
    );
    Rect::from_min_max(
        Pos2::new(strips.left(), row.bottom() + space::S6),
        strips.max,
    )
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
    let row_height = Density::of(ui.ctx()).row();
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
    let row = Rect::from_min_size(strips.min, Vec2::new(strips.width(), row_height));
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
    let width = galley(ui, fix, Role::Body, Token::Text, f32::INFINITY)
        .size()
        .x
        + space::S8 * 2.0;
    // The line takes the room between the state and the button; in a
    // narrow window it is left out, and the state's hover says it.
    let room = (row.right() - width - state.right() - space::S12 * 2.0).min(row.width() / 2.0);
    let end = if room >= space::S24 * 2.0 {
        paint_text(
            ui,
            Pos2::new(state.right() + space::S12, y),
            Align2::LEFT_CENTER,
            line,
            Role::Body,
            Token::Dim,
            room,
        )
        .right()
    } else {
        ui.interact(state, Id::new("no-sound-line"), Sense::hover())
            .on_hover_text(line);
        state.right()
    };
    let button = Rect::from_min_size(
        Pos2::new(
            (end + space::S12).min(row.right() - width).max(row.left()),
            row.top(),
        ),
        Vec2::new(width.min(row.width()), row_height),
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

/// "+ Add…" in `rect`: a menu with "+ Add bus" (the form), "+ DCA" and
/// "+ Mute group" (one edit each, with the next free name). It sits in the
/// rail or the phone's layer row, so no column gives it height.
fn add_menu(ui: &Ui, cx: &mut Cx<'_>, show: &Show, rect: Rect) {
    let response = toggle_at(
        ui,
        rect,
        Id::new("mixer-add"),
        "+ Add…",
        cx.online,
        false,
        Token::Text,
    )
    .on_hover_text("Add a bus, a DCA or a mute group");
    let mut pick = None;
    egui::Popup::menu(&response).show(|ui| {
        ui.set_min_width(160.0);
        ui.spacing_mut().item_spacing.y = 0.0;
        let items = [
            ("+ Add bus", true, 0),
            ("+ DCA", show.dcas.len() < MAX_DCAS, 1),
            ("+ Mute group", show.mute_groups.len() < MAX_MUTE_GROUPS, 2),
        ];
        for (label, room, which) in items {
            if list_row(ui, label, "", false, cx.online && room).clicked() {
                pick = Some(which);
            }
        }
    });
    match pick {
        Some(0) => {
            cx.view.overlay = Some((
                Overlay::AddBus(NewBus::for_show(show)),
                rect.right_top() + Vec2::new(space::S6, 0.0),
            ));
        }
        Some(1) => cx.transact(vec![new_dca(show)]),
        Some(2) => cx.transact(vec![new_mute_group(show)]),
        _ => {}
    }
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
fn rail(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, layout: &Layout) {
    let rect = layout.rail;
    let row_height = Density::of(ui.ctx()).row();
    card(ui, rect, false);
    let inner = rect.shrink(space::S6);
    let edit = cx.view.layer_edit;
    let foot_height = LINE
        + space::S2
        + row_height
        + space::S6
        + row_height
        + row_height
        + space::S4
        + if edit { row_height + space::S4 } else { 0.0 };
    let foot = Rect::from_min_max(
        Pos2::new(inner.left(), inner.bottom() - foot_height),
        inner.max,
    );
    rail_foot(ui, cx, show, rect, foot);
    let pages = rail_pager(ui, cx, layout, foot.top() - space::S8, inner);
    // The list takes the height above the foot, cut to whole buttons: the
    // layers that do not fit scroll, with the bar in view, and no button is
    // ever cut by the foot.
    let step = row_height + space::S6 + space::S4;
    let room = (pages - space::S8 - inner.top() - LINE - space::S4).max(0.0);
    #[allow(clippy::cast_precision_loss, reason = "a few layers")]
    let items = (layers(show).len() + usize::from(edit)) as f32;
    let mut whole = (room / step).floor();
    // More layers than fit: a line under the list says so.
    let more = items > whole;
    if more {
        whole = ((room - LINE - space::S4) / step).floor().max(0.0);
    }
    let list = Rect::from_min_max(
        inner.min,
        Pos2::new(
            inner.right(),
            inner.top() + LINE + space::S4 + (whole * step - space::S4).max(0.0),
        ),
    );
    if more {
        paint_text(
            ui,
            Pos2::new(list.center().x, list.bottom() + space::S4 + LINE / 2.0),
            Align2::CENTER_CENTER,
            "More ▾",
            Role::Label,
            Token::Dim,
            list.width(),
        );
    }
    let mut child = ui.new_child(
        UiBuilder::new()
            .id_salt("layers")
            .max_rect(list)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    egui::ScrollArea::vertical()
        .id_salt("layers-scroll")
        .auto_shrink(false)
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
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

/// On a phone, one row at the top of `strips` in place of the rail: the
/// layers as buttons in a strip that scrolls sideways (each at least a
/// finger wide), then Main (the first strip of the main section, by its
/// number when it is not a main bus) and Cue, which jump to the page that
/// holds them (lit while it shows), and "+ Add…". A spill lights no layer, and a tap
/// on one ends it. Returns the rectangle left for the columns. Layer
/// editing and the layer size are on a wider screen.
fn layer_row(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, strips: Rect, layout: &Layout) -> Rect {
    let height = Density::of(ui.ctx()).row();
    let row = Rect::from_min_size(strips.min, Vec2::new(strips.width(), height));
    // The jumps and the menu at the right, then the layers in what is left.
    let shown = pinned(show, cx.view.mix);
    let first = shown.iter().find_map(|(_, place)| match place {
        Place::Main(strip) => Some(*strip),
        _ => None,
    });
    let main = first.map(|strip| match strip {
        StripRef::Bus(_) if mains(show).iter().any(|(main, _)| *main == strip) => "Main".to_owned(),
        strip => strip_label(show, strip),
    });
    let cue = shown.iter().any(|(_, place)| *place == Place::Cue);
    let jumps: Vec<(Place, String)> = (first.map(Place::Main).zip(main))
        .into_iter()
        .chain(cue.then(|| (Place::Cue, "Cue".to_owned())))
        .collect();
    let mut right = row.right();
    let add = Rect::from_min_max(
        Pos2::new(right - 64.0, row.top()),
        Pos2::new(right, row.bottom()),
    );
    add_menu(ui, cx, show, add);
    right = add.left() - space::S4;
    for (place, label) in jumps.into_iter().rev() {
        let rect = Rect::from_min_max(
            Pos2::new(right - 48.0, row.top()),
            Pos2::new(right, row.bottom()),
        );
        right = rect.left() - space::S4;
        let at = layout.paged.iter().position(|paged| *paged == place);
        let on = layout.columns.iter().any(|(shown, _)| *shown == place);
        let response = toggle_at(
            ui,
            rect,
            Id::new(("jump", label.as_str())),
            &label,
            at.is_some() || on,
            on,
            Token::Info,
        )
        .on_hover_text(format!("Show the {label} column"));
        if response.clicked()
            && let Some(at) = at
        {
            cx.view.page = at / layout.per.max(1);
        }
    }
    let layers_rect = Rect::from_min_max(row.min, Pos2::new(right - space::S4, row.bottom()));
    let count = layers(show).len().max(1);
    let shown = cx
        .view
        .spill
        .is_none()
        .then(|| current_index(show, cx.view));
    let mut child = ui.new_child(UiBuilder::new().id_salt("layer-row").max_rect(layers_rect));
    egui::ScrollArea::horizontal()
        .id_salt("layer-row-scroll")
        .auto_shrink([false, true])
        .show(&mut child, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = space::S4;
                for index in 0..count {
                    let (rect, _) = ui.allocate_exact_size(Vec2::new(44.0, height), Sense::hover());
                    let on = Some(index) == shown;
                    let id = Id::new(("layer-row", index));
                    if toggle_at(ui, rect, id, &letter(index), true, on, Token::Accent)
                        .on_hover_text("Show this layer")
                        .clicked()
                    {
                        cx.view.spill = None;
                        cx.view.layer = index;
                        cx.view.page = 0;
                    }
                }
            });
        });
    Rect::from_min_max(
        Pos2::new(strips.left(), row.bottom() + space::S6),
        strips.max,
    )
}

/// The pages of the layer, at the rail's foot over `bottom` in `inner`:
/// `1–6 of 12` over ‹ and ›. Nothing when every column shows. Returns
/// its top.
fn rail_pager(ui: &Ui, cx: &mut Cx<'_>, layout: &Layout, bottom: f32, inner: Rect) -> f32 {
    if layout.pages < 2 {
        return bottom + space::S8;
    }
    let height = Density::of(ui.ctx()).row();
    let row = Rect::from_min_max(
        Pos2::new(inner.left(), bottom - height),
        Pos2::new(inner.right(), bottom),
    );
    let half = Vec2::new((row.width() - space::S4) / 2.0, height);
    let steps = [
        (Rect::from_min_size(row.min, half), "‹", false),
        (
            Rect::from_min_size(row.min + Vec2::new(half.x + space::S4, 0.0), half),
            "›",
            true,
        ),
    ];
    for (rect, arrow, forward) in steps {
        let enabled = if forward {
            layout.page + 1 < layout.pages
        } else {
            layout.page > 0
        };
        let hint = if forward {
            "Next columns"
        } else {
            "Previous columns"
        };
        if toggle_at(
            ui,
            rect,
            Id::new(("mixer-page", forward)),
            arrow,
            enabled,
            false,
            Token::Text,
        )
        .on_hover_text(hint)
        .clicked()
        {
            cx.view.page = if forward {
                layout.page + 1
            } else {
                layout.page.saturating_sub(1)
            };
        }
    }
    let (first, shown, count) = layout.span;
    let words = match shown {
        1 => format!("{} of {count}", first + 1),
        _ => format!("{}–{} of {count}", first + 1, first + shown),
    };
    let label = Rect::from_min_max(
        Pos2::new(inner.left(), row.top() - space::S4 - LINE),
        Pos2::new(inner.right(), row.top() - space::S4),
    );
    paint_text(
        ui,
        label.center(),
        Align2::CENTER_CENTER,
        words,
        Role::Label,
        Token::Dim,
        label.width(),
    );
    ui.interact(label, Id::new("mixer-page-words"), Sense::hover())
        .on_hover_text(format!(
            "Columns {}–{} of {count}",
            first + 1,
            first + shown
        ));
    label.top()
}

/// The foot of the layer rail in `foot`: Layer… in edit mode, "+ Add…",
/// Edit, and the layer size. `rail` places the layer popover beside the rail.
fn rail_foot(ui: &Ui, cx: &mut Cx<'_>, show: &Show, rail: Rect, foot: Rect) {
    let row_height = Density::of(ui.ctx()).row();
    let edit = cx.view.layer_edit;
    let mut y = foot.top();
    if edit {
        let settings = Rect::from_min_size(
            Pos2::new(foot.left(), y),
            Vec2::new(foot.width(), row_height),
        );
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
        y += row_height + space::S4;
    }
    add_menu(
        ui,
        cx,
        show,
        Rect::from_min_size(
            Pos2::new(foot.left(), y),
            Vec2::new(foot.width(), row_height),
        ),
    );
    y += row_height + space::S4;
    let edit_rect = Rect::from_min_size(
        Pos2::new(foot.left(), y),
        Vec2::new(foot.width(), row_height),
    );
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
    y += row_height + space::S6;
    paint_text(
        ui,
        Pos2::new(foot.center().x, y + LINE / 2.0),
        Align2::CENTER_CENTER,
        "Size",
        Role::Label,
        Token::Dim,
        foot.width(),
    );
    // In touch mode the rail has no room for three touch targets: one
    // steps to the next size.
    if Density::of(ui.ctx()) == Density::Touch {
        let rect = Rect::from_min_size(
            Pos2::new(foot.left(), foot.bottom() - row_height),
            Vec2::new(foot.width(), row_height),
        );
        size_step(ui, cx, show, rect);
        return;
    }
    let width = (foot.width() - space::S2 * 2.0) / 3.0;
    for (index, size) in (0u8..).zip(LayerSize::ALL.iter().copied()) {
        let toggle = Rect::from_min_size(
            Pos2::new(
                foot.left() + f32::from(index) * (width + space::S2),
                foot.bottom() - row_height,
            ),
            Vec2::new(width, row_height),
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

/// In touch mode, the layer size as one switch in `rect`, `12 cols`: a tap
/// steps to the next size.
fn size_step(ui: &Ui, cx: &mut Cx<'_>, show: &Show, rect: Rect) {
    let now = show.layers.size;
    let at = (LayerSize::ALL.iter())
        .position(|size| *size == now)
        .unwrap_or(0);
    let next = LayerSize::ALL[(at + 1) % LayerSize::ALL.len()];
    let label = format!("{} cols", now.get());
    let hint = format!(
        "{} columns per layer. A tap makes it {}",
        now.get(),
        next.get()
    );
    let id = Id::new("layer-size");
    let response =
        toggle_at(ui, rect, id, &label, cx.online, false, Token::Text).on_hover_text(hint);
    if response.clicked() {
        set_layer_size(cx, show, next);
    }
}

/// One layer's button: the accent when it shows.
fn layer_button(ui: &mut Ui, label: &str, selected: bool) -> egui::Response {
    let row_height = Density::of(ui.ctx()).row();
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), row_height + space::S6),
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

/// The cue column of this client's cue bus: Cue A or Cue B (the choice of
/// this client: its PFL and AFL buttons act on it), the solo state, the
/// idle source, Clear solo, the solo mode ("One solo"), Dim and Mono,
/// "Monitor…" (every other setting of the cue bus), Talk, Clear clips
/// (every clip latch), and the cue level with the cue meter and its latch
/// when the engine sends it.
fn cue_column(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, width: f32) {
    let row_height = Density::of(ui.ctx()).row();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, ui.available_height()), Sense::hover());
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
    let choice = cue_choice(ui, cx, inner);
    let cue = cx.view.cue;
    let bus = show.cue_bus(cue);
    let soloed = (show.strips()).filter(|strip| show.solo(cue, strip.strip_ref()) != Solo::Off);
    let soloed = soloed.count();
    let (state, tone) = solo_state(show, cue, soloed);
    let chip = Rect::from_min_size(
        Pos2::new(inner.left(), choice.bottom() + space::S6),
        Vec2::new(chip_width(ui, &state).min(inner.width()), CHIP),
    );
    chip_at(ui, chip, Id::new("cue-solo"), &state, tone, false);
    // In touch mode the column keeps what a show uses (the cue bus, the
    // solo state, Clear solo, Dim, Talk, the clip latch and the level) and
    // "Monitor…" holds the settings that are set once (`signals::monitor`).
    let compact = Density::of(ui.ctx()) == Density::Touch;
    let source = if compact {
        chip
    } else {
        idle_source(ui, cx, bus, show, inner, chip.bottom() + space::S6)
    };
    let clear = Rect::from_min_size(
        Pos2::new(inner.left(), source.bottom() + space::S6),
        Vec2::new(inner.width(), row_height),
    );
    let clear = toggle_at(
        ui,
        clear,
        Id::new("cue-clear"),
        "Clear solo",
        cx.online && soloed > 0,
        false,
        Token::Info,
    );
    if clear.clicked() {
        cx.commands.push(Command::Request(Request::ClearSolo));
    }
    let bottom = monitor_controls(ui, cx, show, inner, clear.rect.bottom(), compact);
    let row = |top: f32| {
        Rect::from_min_size(
            Pos2::new(inner.left(), top),
            Vec2::new(inner.width(), row_height),
        )
    };
    let talk = row(bottom + space::S6);
    crate::screens::signals::talk(ui, cx, show, talk);
    let bottom = if compact {
        talk.bottom()
    } else {
        crate::screens::signals::entries(ui, cx, row(talk.bottom() + space::S4))
    };
    let silent = [Peak::default(); 2];
    let peaks = match cx.mirror.cue() {
        _ if !meters::cue_and_outputs(cx.mirror) => &[][..],
        cue if cue.peaks.is_empty() => &silent[..],
        cue => &cue.peaks[..],
    };
    let top = clips_and_latch(ui, cx, show, inner, bottom, !peaks.is_empty(), compact);
    cue_level(ui, cx, show, inner, top, peaks);
}

/// The cue level from `top` to the foot of `inner`: the fader with the cue
/// meter of `peaks` (none when the engine sends no cue meter), and under it
/// `level` and the typed reading.
fn cue_level(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, inner: Rect, top: f32, peaks: &[Peak]) {
    let cue = cx.view.cue;
    let bus = show.cue_bus(cue);
    let area = Rect::from_min_max(
        Pos2::new(inner.left(), top),
        Pos2::new(inner.right(), inner.bottom() - LINE - space::S6),
    );
    let (shown, moved) = fader(
        ui,
        cx,
        Id::new("cue-level"),
        area,
        bus.level_db,
        FaderLook::Plain,
        peaks,
        None,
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
        Id::new("cue-level"),
        inner.right(),
        footer.y,
        inner.width() / 2.0,
        shown,
        None,
    );
    if let Some((db, gang)) = fader_move(moved, typed) {
        move_fader(cx, show, Bound::Param(ParamRef::cue_level(cue)), db, gang);
    }
}

/// The solo state of `cue` with `soloed` strips, in words and tone: `No
/// solo`, `No solo · SIP armed`, `Solo · 2`, or `SIP · 2` while solo in
/// place mutes channels.
fn solo_state(show: &Show, cue: CueId, soloed: usize) -> (String, ChipTone) {
    let armed = show.cue_bus(cue).solo_in_place;
    match (soloed, show.solo_in_place(cue), armed) {
        (0, _, false) => ("No solo".to_owned(), ChipTone::Quiet),
        (0, _, true) => ("No solo · SIP armed".to_owned(), ChipTone::Warn),
        (count, true, _) => (format!("SIP · {count}"), ChipTone::Fault),
        (count, false, _) => (format!("Solo · {count}"), ChipTone::Info),
    }
}

/// "Cue A" and "Cue B" side by side at the top of `inner`: the cue bus of
/// this client, UI state that the subscription tells the engine. Returns
/// the row.
fn cue_choice(ui: &Ui, cx: &mut Cx<'_>, inner: Rect) -> Rect {
    let row_height = Density::of(ui.ctx()).row();
    let row = Rect::from_min_size(inner.min, Vec2::new(inner.width(), row_height));
    let half = Vec2::new((row.width() - space::S4) / 2.0, row_height);
    for (index, cue) in CueId::ALL.into_iter().enumerate() {
        #[allow(clippy::cast_precision_loss, reason = "index 0 or 1")]
        let left = row.left() + index as f32 * (half.x + space::S4);
        let rect = Rect::from_min_size(Pos2::new(left, row.top()), half);
        let picked = cx.view.cue == cue;
        let response = toggle_at(ui, rect, Id::new(("cue-bus", index)), cue.name(), true, picked, Token::Info)
            .on_hover_text("The cue bus of this screen: its PFL and AFL buttons, clear solo, meter and talkback dim");
        if response.clicked() {
            cx.view.cue = cue;
        }
    }
    row
}

/// Turns the exclusive solo mode ("One solo") of the shown cue bus over:
/// on, a new solo clears the others; off, solos add up.
pub fn toggle_solo_mode(cx: &mut Cx<'_>, show: &Show) {
    let cue = cx.view.cue;
    let mode = match show.cue_bus(cue).solo_mode {
        SoloMode::Exclusive => SoloMode::Additive,
        SoloMode::Additive => SoloMode::Exclusive,
    };
    cx.transact(vec![Edit::SetSoloMode(mode, cue)]);
}

/// The monitor controls of the cue bus from `top` in `inner`: "One solo"
/// (exclusive solo mode), Dim and Mono, and "Monitor…", which opens the
/// dim level and the PFL trim. A `compact` column (touch mode) has Dim
/// and "Monitor…" on a row each; "One solo" and Mono are in the popover.
/// Returns the bottom of the last row.
fn monitor_controls(
    ui: &Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    inner: Rect,
    top: f32,
    compact: bool,
) -> f32 {
    let row_height = Density::of(ui.ctx()).row();
    let cue = cx.view.cue;
    let bus = show.cue_bus(cue);
    let row = |y: f32| {
        Rect::from_min_size(
            Pos2::new(inner.left(), y),
            Vec2::new(inner.width(), row_height),
        )
    };
    let halves = |row: Rect| {
        let half = Vec2::new((row.width() - space::S4) / 2.0, row_height);
        [
            Rect::from_min_size(row.min, half),
            Rect::from_min_size(row.min + Vec2::new(half.x + space::S4, 0.0), half),
        ]
    };
    let mut y = top + space::S6;
    if !compact {
        let mode = row(y);
        let exclusive = bus.solo_mode == SoloMode::Exclusive;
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
            toggle_solo_mode(cx, show);
        }
        y = mode.bottom() + space::S4;
    }
    // A compact column has Dim alone on its row: its half would cut
    // "Monitor…" in a 96 px column.
    let [half, second] = halves(row(y));
    let dim = if compact { row(y) } else { half };
    let mut switches = vec![(dim, "Dim", CueParam::Dim, bus.dim)];
    if !compact {
        switches.push((second, "Mono", CueParam::Mono, bus.mono));
    }
    for (rect, label, param, on) in switches {
        let id = Id::new(("cue-switch", label));
        if toggle_at(ui, rect, id, label, cx.online, on, Token::Warn).clicked() {
            cx.set(ParamRef::cue_param(cue, param), ParamValue::Switch(!on));
        }
    }
    let levels = row(dim.bottom() + space::S4);
    let response = toggle_at(
        ui,
        levels,
        Id::new("cue-monitor"),
        "Monitor…",
        cx.online,
        false,
        Token::Text,
    )
    .on_hover_text(
        "Dim level, PFL trim, output delay, external input, solo in place, input priority",
    );
    if response.clicked() {
        cx.view.overlay = Some((Overlay::Monitor, levels.left_bottom()));
    }
    levels.bottom()
}

/// "Clear clips" from `top` in `inner` (not in a `compact` column, whose
/// "Monitor…" has it), then the latch line of the cue meter, with its
/// latch when `metered`. Returns the top of the fader.
fn clips_and_latch(
    ui: &Ui,
    cx: &mut Cx<'_>,
    show: &Show,
    inner: Rect,
    top: f32,
    metered: bool,
    compact: bool,
) -> f32 {
    let mut bottom = top;
    if !compact {
        let rect = Rect::from_min_size(
            Pos2::new(inner.left(), top + space::S6),
            Vec2::new(inner.width(), Density::of(ui.ctx()).row()),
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
        bottom = rect.bottom();
    }
    let latch = bottom + space::S6 + LINE / 2.0;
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

/// "When no solo" and the picker of the idle source of `bus`, from `top`
/// in `inner`. Returns the picker's rectangle.
fn idle_source(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    bus: &CueBus,
    show: &Show,
    inner: Rect,
    top: f32,
) -> Rect {
    let row_height = Density::of(ui.ctx()).row();
    paint_text(
        ui,
        Pos2::new(inner.left(), top + LINE / 2.0),
        Align2::LEFT_CENTER,
        "When no solo",
        Role::Label,
        Token::Dim,
        inner.width(),
    );
    let idle = match bus.idle {
        CueSource::Silent => "Silent".to_owned(),
        CueSource::Bus(id) => show
            .bus(id)
            .map_or_else(|_| "Missing".to_owned(), |bus| bus.name.clone()),
    };
    let mut source = ui.new_child(UiBuilder::new().max_rect(Rect::from_min_size(
        Pos2::new(inner.left(), top + LINE + space::S2),
        Vec2::new(inner.width(), row_height),
    )));
    let response = picker(&mut source, &idle, Token::Text, inner.width())
        .on_hover_text("What the cue bus plays when no strip is soloed");
    if response.clicked() && cx.online {
        cx.view.overlay = Some((Overlay::CueSource, response.rect.left_bottom()));
    }
    response.rect
}

#[cfg(test)]
mod tests {
    use lambda_model::{
        BusPreset, ClockSource, Edit, MainColumn, SampleRate, Show, ShowId, Starter, StripRef,
    };

    use super::{NoSound, Place, letter, main_columns, pinned};
    use crate::edits::{pick_main_column, remove_main_column};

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

    /// The main bus and an aux of a front-of-house show.
    fn main_and_aux(show: &Show) -> (StripRef, StripRef) {
        let of = |preset| {
            (show.buses.iter())
                .find(|bus| bus.preset == preset)
                .map(|bus| StripRef::Bus(bus.id))
                .expect("the starter has the bus")
        };
        (of(BusPreset::Main), of(BusPreset::Aux))
    }

    /// A Mix column shows the bus of a bus mix, and Main 1 with no mix or
    /// a channel mix. A strip that two columns name shows once, so the
    /// mixer never draws one strip's fader twice.
    #[test]
    fn mix_column_follows_the_bus_mix() {
        let mut show = starter(Starter::FrontOfHouse, 2);
        let (main, aux) = main_and_aux(&show);
        let channel = StripRef::Channel(show.channels[0].id);
        show.apply(&[Edit::SetMainColumns(Some(vec![
            MainColumn::Mix,
            MainColumn::from(main),
            MainColumn::Cue,
        ]))])
        .unwrap();
        assert_eq!(
            pinned(&show, Some(aux)),
            [
                (0, Place::Main(aux)),
                (1, Place::Main(main)),
                (2, Place::Cue)
            ]
        );
        for mix in [None, Some(channel)] {
            assert_eq!(
                pinned(&show, mix),
                [(0, Place::Main(main)), (2, Place::Cue)],
                "{mix:?}"
            );
        }
    }

    /// A pick on a column takes a column that another one holds by a swap,
    /// so no column repeats; Add puts a new column after this one, up to
    /// four; the last column cannot go.
    #[test]
    fn main_column_picks_keep_each_column_once() {
        fn apply(show: &mut Show, edit: impl FnOnce(&Show) -> Option<Edit>) {
            let edit = edit(show).expect("a change");
            show.apply(&[edit]).unwrap();
        }
        let mut show = starter(Starter::FrontOfHouse, 2);
        let (main, aux) = main_and_aux(&show);
        let (main, aux) = (MainColumn::from(main), MainColumn::from(aux));
        let channel = MainColumn::Channel(show.channels[0].id);
        assert_eq!(main_columns(&show), [main, MainColumn::Cue]);
        apply(&mut show, |show| {
            pick_main_column(show, 0, MainColumn::Cue, false)
        });
        assert_eq!(main_columns(&show), [MainColumn::Cue, main]);
        apply(&mut show, |show| {
            pick_main_column(show, 0, MainColumn::Mix, true)
        });
        apply(&mut show, |show| pick_main_column(show, 2, aux, true));
        assert_eq!(
            main_columns(&show),
            [MainColumn::Cue, MainColumn::Mix, main, aux]
        );
        assert_eq!(pick_main_column(&show, 0, channel, true), None);
        assert_eq!(pick_main_column(&show, 1, MainColumn::Mix, false), None);
        apply(&mut show, |show| {
            pick_main_column(show, 3, MainColumn::Cue, true)
        });
        assert_eq!(
            main_columns(&show),
            [MainColumn::Mix, main, aux, MainColumn::Cue]
        );
        for _ in 0..3 {
            apply(&mut show, |show| remove_main_column(show, 0));
        }
        assert_eq!(main_columns(&show), [MainColumn::Cue]);
        assert_eq!(remove_main_column(&show, 0), None);
    }

    /// Layer letters run `A` to `Z`, then go on as `AA`, `AB`, so a show
    /// with more than 26 layers still names each one.
    #[test]
    fn layer_letters_go_past_z() {
        let letters: Vec<String> = [0, 1, 25, 26, 27, 51, 52, 63].map(letter).into();
        assert_eq!(letters, ["A", "B", "Z", "AA", "AB", "AZ", "BA", "BL"]);
    }
}
