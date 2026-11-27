//! The multiband view, in the layout of a console's multiband screen: on
//! top, the bands as regions of the frequency axis in their colours, split
//! at the crossovers, each with its gain change from the detail meters as
//! a bar from the top; beside it the selected band's transfer curve (as in
//! the dynamics view) and the meters. Under them one block per band in its
//! colour ([`blocks`](super::blocks)), all in view, each with its In
//! switch, its controls and its gain change as a bar; then a block of the
//! crossovers, the knee and the output. A crossover line drags across. A
//! click on a region or a block selects the band.
//!
//! The crossovers are the whole kind's Hz parameters, in parameter order,
//! as `Transfer::crossovers_hz` lists them: n crossovers split n + 1
//! bands. Band n is parameter group n.

use egui::{Align2, Id, Pos2, Rect, Sense, Ui, Vec2};
use lambda_model::{FxInstance, ParamDesc, ParamKind, Unit};

use super::blocks::{self, Block, Switch};
use super::dynamics::{self, TransferGraph};
use super::{
    Controls, drag_set, in_group, keep_graph, modifiers, part_group, rate, reset, select_part,
    selected_part, value_of, values,
};
use crate::app::Cx;
use crate::theme::graph::{Axis, FREQ_MARKS, Graph, HANDLE, HandleLook, paint_handle};
use crate::theme::value_box;
use crate::theme::widgets::paint_text;
use crate::theme::{Density, LINE, Role, Token, space};

/// The gain change axis of the map, in dB: 0 at the top.
const CHANGE: Axis = Axis::linear(-24.0, 0.0);
/// The lowest band map.
const LEAST: f32 = 80.0;

/// The multiband view of a running instance: on top the band map and the
/// selected band's transfer curve, the meters at their right; a block per
/// band under them ([`super::frame`]).
pub(super) fn view(ui: &mut Ui, cx: &mut Cx<'_>, fx: &FxInstance, editable: bool) {
    let values = values(ui, fx);
    let controls = Controls {
        fx,
        values: &values,
        editable,
    };
    let crossovers: Vec<&ParamDesc> = in_group(fx.kind, None)
        .filter(|desc| desc.unit == Unit::Hz && desc.kind == ParamKind::Continuous)
        .collect();
    let count = crossovers.len() + 1;
    let selected = selected_part(ui, fx.id, count);
    let group = part_group(fx.kind, selected, count);
    let blocks = band_blocks(fx.kind, count);
    let curve = dynamics::cached(ui, (fx.id, 1), fx.kind, selected, &values, rate(cx));
    let graph = curve.as_ref().map(|curve| TransferGraph {
        fx,
        values: &values,
        curve,
        group,
        part: 1,
        detector: None,
        editable,
        colour: Some(value_box::band(selected)),
    });
    let mut top = |ui: &mut Ui, cx: &mut Cx<'_>, rect: Rect| {
        let side = if graph.is_some() {
            rect.height().min(rect.width() * 0.35)
        } else {
            0.0
        };
        let map = Rect::from_min_max(
            rect.min,
            Pos2::new(
                rect.right() - side - if side > 0.0 { space::S16 } else { 0.0 },
                rect.bottom(),
            ),
        );
        if let Some(band) = band_map(ui, cx, fx, &values, &crossovers, map, (selected, editable)) {
            select_part(ui, fx.id, band);
        }
        if let Some(graph) = &graph {
            let square = Rect::from_min_size(
                Pos2::new(rect.right() - side, rect.top()),
                Vec2::splat(side),
            );
            graph.show(ui, cx, square);
        }
    };
    super::frame(
        ui,
        cx,
        &controls,
        (&blocks, Some(selected)),
        (LEAST, f32::INFINITY, &mut top),
    );
}

/// The blocks of a multiband kind: one per band in its colour, with its
/// In switch (lit while the band is not bypassed), its controls and its gain change bar, then the controls
/// of every band (the crossovers, the knee, the output).
fn band_blocks(kind: lambda_model::FxKind, count: usize) -> Vec<Block> {
    let mut blocks: Vec<Block> = (0..count)
        .map(|band| {
            let group = part_group(kind, band, count);
            let bypass = in_group(kind, group).find(|desc| desc.key.ends_with("bypass"));
            let change = kind
                .meters()
                .iter()
                .find(|meter| {
                    group.is_some() && meter.group == group && meter.key.ends_with("change_db")
                })
                .map(|meter| meter.id.0);
            Block {
                title: group.map_or("Band", |group| group.name).into(),
                short: (band + 1).to_string().into(),
                colour: Some(value_box::band(band)),
                part: Some(band),
                switch: bypass.map(|desc| (desc, Switch::Bypass)),
                cells: in_group(kind, group)
                    .filter(|desc| Some(desc.id) != bypass.map(|bypass| bypass.id))
                    .collect(),
                change,
            }
        })
        .collect();
    // The crossovers apart from the controls of the whole output.
    let (crossovers, output): (Vec<_>, Vec<_>) =
        in_group(kind, None).partition(|desc| desc.unit == Unit::Hz);
    blocks.push(Block::section("Crossovers", crossovers));
    blocks.push(Block::section("Output", output));
    blocks
}

/// The band map in `rect`: the regions of the bands, split at the
/// crossovers, and the crossover handles. Returns the band that a click
/// selects.
fn band_map(
    ui: &Ui,
    cx: &mut Cx<'_>,
    fx: &FxInstance,
    values: &[(lambda_model::ParamId, f32)],
    crossovers: &[&ParamDesc],
    rect: Rect,
    (selected, editable): (usize, bool),
) -> Option<usize> {
    let count = crossovers.len() + 1;
    let graph = Graph {
        rect,
        x: Axis::FREQ,
        y: CHANGE,
    };
    keep_graph(ui, fx.id, 0, graph);
    // The grid lines now; their words after the regions, clear of the
    // crossover lines.
    let lines: Vec<(f32, &str)> = FREQ_MARKS.iter().map(|(hz, _)| (*hz, "")).collect();
    graph.paint_frame(ui, &lines, &[], None);
    // The regions follow the crossovers in order; the kernel does not sort
    // them, so a region never starts left of the one before.
    let mut edges = vec![Axis::FREQ.min];
    for crossover in crossovers {
        let last = edges.last().copied().unwrap_or(Axis::FREQ.min);
        edges.push(value_of(values, crossover).max(last));
    }
    edges.push(
        Axis::FREQ
            .max
            .max(edges.last().copied().unwrap_or(Axis::FREQ.max)),
    );
    let mut picked = None;
    for band in 0..count {
        let region = Rect::from_min_max(
            Pos2::new(graph.point(edges[band], 0.0).x, rect.top()),
            Pos2::new(graph.point(edges[band + 1], 0.0).x, rect.bottom()),
        )
        .intersect(rect);
        if region_ui(ui, cx, fx, region, band, count, band == selected) {
            picked = Some(band);
        }
    }
    let lines: Vec<f32> = (crossovers.iter())
        .map(|crossover| graph.point(value_of(values, crossover), 0.0).x)
        .collect();
    for (hz, words) in FREQ_MARKS {
        let x = graph.point(hz, 0.0).x + space::S2;
        let width = crate::theme::hardware::text_width(ui, words, Role::MonoSmall);
        let clear = lines
            .iter()
            .all(|line| *line < x - HANDLE - 2.0 || *line > x + width + HANDLE + 2.0);
        if clear && x > rect.left() && x + width < rect.right() {
            paint_text(
                ui,
                Pos2::new(x, rect.bottom() - space::S2),
                Align2::LEFT_BOTTOM,
                words,
                Role::MonoSmall,
                Token::Dim,
                f32::INFINITY,
            );
        }
    }
    for (index, crossover) in crossovers.iter().enumerate() {
        // A crossover stays between its neighbours
        // (`spec/dsp/multiband.md`): a drag does not pass one.
        let low = index.checked_sub(1).map_or(Axis::FREQ.min, |before| {
            value_of(values, crossovers[before])
        });
        let high = crossovers
            .get(index + 1)
            .map_or(Axis::FREQ.max, |after| value_of(values, after));
        let handle = Crossover {
            index,
            desc: crossover,
            bounds: (low, high.max(low)),
        };
        crossover_handle(ui, cx, fx, (&graph, values), &handle, editable);
    }
    picked
}

/// One band's region of the map: its name, its gain change as a bar and
/// a reading, an accent wash when selected. Returns true on a click.
#[allow(clippy::too_many_arguments, reason = "one region's facts")]
fn region_ui(
    ui: &Ui,
    cx: &Cx<'_>,
    fx: &FxInstance,
    region: Rect,
    band: usize,
    count: usize,
    selected: bool,
) -> bool {
    let response = ui.interact(
        region,
        Id::new(("fx-mb-region", fx.id, band)),
        Sense::click(),
    );
    let painter = ui.painter();
    let colour = value_box::band(band);
    let lit = response.hovered() || blocks::hovered(ui, fx.id) == Some(band);
    if response.hovered() {
        blocks::hover(ui, fx.id, band);
    }
    let share = if selected {
        0.28
    } else if lit {
        0.2
    } else {
        0.12
    };
    painter.rect_filled(
        region.shrink2(Vec2::new(1.0, 0.0)),
        0.0,
        colour.gamma_multiply(share),
    );
    if selected {
        painter.hline(
            region.x_range(),
            region.bottom() - 1.5,
            egui::Stroke::new(3.0, colour),
        );
    }
    let group = part_group(fx.kind, band, count);
    let name = group.map_or("Band", |group| group.name);
    paint_text(
        ui,
        region.left_top() + Vec2::new(space::S6, space::S4),
        Align2::LEFT_TOP,
        name,
        Role::Label,
        Token::Text,
        (region.width() - space::S8).max(0.0),
    );
    let change = fx
        .kind
        .meters()
        .iter()
        .find(|meter| group.is_some() && meter.group == group && meter.key.ends_with("change_db"))
        .and_then(|meter| super::levels(cx, fx)?.value(meter.id.0, cx.now));
    if let Some(db) = change.map(|db| if db.abs() < 0.05 { 0.0 } else { db }) {
        // The bar hangs under the name and the reading, so it never
        // covers them.
        let top = region.top() + space::S4 + 2.0 * LINE + space::S4;
        let room = (region.bottom() - LINE - space::S4 - top).max(0.0);
        let bar = Rect::from_min_size(
            Pos2::new(region.left() + space::S6, top),
            Vec2::new(10.0, room * (db.clamp(CHANGE.min, 0.0) / CHANGE.min)),
        );
        painter.rect_filled(bar, 0.0, colour);
        paint_text(
            ui,
            region.left_top() + Vec2::new(space::S6, space::S4 + LINE),
            Align2::LEFT_TOP,
            format!("{db:.1} dB"),
            Role::Mono,
            Token::Text,
            (region.width() - space::S8).max(0.0),
        );
    }
    response.clicked()
}

/// One crossover: its number, its parameter, and the values between which
/// it stays (its neighbours').
#[derive(Clone, Copy)]
struct Crossover<'a> {
    index: usize,
    desc: &'a ParamDesc,
    bounds: (f32, f32),
}

/// A crossover line with a handle in the middle of the map. It drags
/// across (Shift: finely); Ctrl or Cmd and a click resets it.
fn crossover_handle(
    ui: &Ui,
    cx: &mut Cx<'_>,
    fx: &FxInstance,
    (graph, values): (&Graph, &[(lambda_model::ParamId, f32)]),
    handle: &Crossover<'_>,
    editable: bool,
) {
    let Crossover {
        index,
        desc: crossover,
        bounds: (low, high),
    } = *handle;
    let hz = value_of(values, crossover);
    let x = graph
        .point(hz, 0.0)
        .x
        .clamp(graph.rect.left(), graph.rect.right());
    ui.painter()
        .vline(x, graph.rect.y_range(), Token::Text.hairline());
    let center = Pos2::new(x, graph.rect.center().y);
    let sense = if editable {
        Sense::click_and_drag()
    } else {
        Sense::hover()
    };
    // A finger's width on a touch screen, but never past half-way to the
    // next crossover.
    let room = [low, high]
        .map(|hz| (graph.point(hz, 0.0).x - x).abs())
        .into_iter()
        .filter(|apart| *apart > 1.0)
        .fold(f32::INFINITY, f32::min);
    let width = Density::of(ui.ctx())
        .hit(Rect::from_center_size(
            center,
            Vec2::splat(HANDLE * 2.0 + 4.0),
        ))
        .width()
        .min(room)
        .max(HANDLE * 2.0);
    let response = ui.interact(
        Rect::from_center_size(center, Vec2::new(width, graph.rect.height())),
        Id::new(("fx-mb-crossover", fx.id, crossover.id)),
        sense,
    );
    let look = if editable {
        HandleLook::On
    } else {
        HandleLook::Out
    };
    paint_handle(
        ui,
        center,
        &(index + 1).to_string(),
        look,
        response.hovered(),
    );
    let response = response.on_hover_text(crossover.name);
    if !editable {
        return;
    }
    let (command, fine, _) = modifiers(ui);
    if response.double_clicked() || (command && response.clicked()) {
        reset(ui, cx, fx.id, &[crossover]);
    } else if response.dragged() {
        let (across, _) = graph.travel(response.drag_delta() * fine);
        drag_set(
            ui,
            cx,
            fx.id,
            crossover,
            graph
                .x
                .value(graph.x.fraction(hz) + across)
                .clamp(low, high),
        );
    }
}
