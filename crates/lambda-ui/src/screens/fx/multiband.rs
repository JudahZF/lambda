//! The multiband view: the bands as regions of the frequency axis, split
//! at the crossovers, each with its gain change from the detail meters as
//! a bar from the top; beside it the selected band's transfer curve (as in
//! the dynamics view) and the meters; under them the band's controls and
//! those of every band in one strip. A crossover line drags across. A
//! click on a region (or the band choice) selects the band.
//!
//! The crossovers are the whole kind's Hz parameters, in parameter order,
//! as `Transfer::crossovers_hz` lists them: n crossovers split n + 1
//! bands. Band n is parameter group n.

use egui::{Align2, Id, Pos2, Rect, Sense, Ui, Vec2};
use lambda_model::{FxInstance, ParamDesc, ParamKind, Unit};

use super::dynamics::{self, TransferGraph};
use super::{
    Controls, ROW_GAP, STACK, drag_set, flow, flow_height, groups, in_group, keep_graph,
    meter_column, meter_width, modifiers, part_group, rate, reset, select_part, selected_part,
    value_of, values,
};
use crate::app::Cx;
use crate::theme::graph::{Axis, FREQ_MARKS, Graph, HANDLE, HandleLook, paint_handle};
use crate::theme::widgets::paint_text;
use crate::theme::{LINE, Role, Token, space};

/// The lowest and the highest band map, and the band's curve beside it.
const MAP: (f32, f32) = (90.0, 300.0);
/// The gain change axis of the map, in dB: 0 at the top.
const CHANGE: Axis = Axis::linear(-24.0, 0.0);
/// The smallest and the largest side of the band's transfer graph on a
/// phone.
const GRAPH: (f32, f32) = (140.0, 300.0);

/// The multiband view of a running instance.
pub(super) fn view(ui: &mut Ui, cx: &mut Cx<'_>, fx: &FxInstance, editable: bool) {
    let values = values(ui, fx);
    let controls = Controls::new(ui, fx, &values, editable);
    let crossovers: Vec<&ParamDesc> = in_group(fx.kind, None)
        .filter(|desc| desc.unit == Unit::Hz && desc.kind == ParamKind::Continuous)
        .collect();
    let count = crossovers.len() + 1;
    let selected = selected_part(ui, fx.id, count);
    let group = part_group(fx.kind, selected, count);
    let mut strip = groups(in_group(fx.kind, group), group);
    strip.extend(groups(in_group(fx.kind, None), None));
    let curve = dynamics::cached(ui, (fx.id, 1), fx.kind, selected, &values, rate(cx));
    let graph = curve.as_ref().map(|curve| TransferGraph {
        fx,
        values: &values,
        curve,
        group,
        part: 1,
        detector: None,
        editable,
        history: (&[], 0.0),
    });
    let width = ui.available_width();
    let meters = meter_width(ui, fx);
    // A phone: the map across, the band's curve, the controls, the meters.
    if width < STACK {
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, MAP.0), Sense::hover());
        if let Some(band) = band_map(ui, cx, fx, &values, &crossovers, rect, (selected, editable)) {
            select_part(ui, fx.id, band);
        }
        ui.add_space(ROW_GAP);
        if let Some(graph) = &graph {
            graph.show(ui, cx, (width * 0.7).clamp(GRAPH.0, GRAPH.1), &[]);
            ui.add_space(ROW_GAP);
        }
        flow(ui, cx, &controls, &strip);
        ui.add_space(ROW_GAP);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(meters, 150.0), Sense::hover());
        meter_column(ui, cx, &controls, rect);
        return;
    }
    // The map, the band's curve and the meters side by side as high as the
    // controls under them leave.
    let room = ui.available_height() - flow_height(ui, &controls, &strip, width) - ROW_GAP;
    let height = room.clamp(MAP.0, MAP.1);
    let side = if graph.is_some() { height } else { 0.0 };
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let map = width - side - meters - space::S16 * 2.0;
        let (rect, _) = ui.allocate_exact_size(Vec2::new(map, height), Sense::hover());
        if let Some(band) = band_map(ui, cx, fx, &values, &crossovers, rect, (selected, editable)) {
            select_part(ui, fx.id, band);
        }
        if let Some(graph) = &graph {
            ui.add_space(space::S16);
            graph.show(ui, cx, side, &[]);
        }
        ui.add_space(space::S16);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(meters, height), Sense::hover());
        meter_column(ui, cx, &controls, rect);
    });
    ui.add_space(ROW_GAP);
    flow(ui, cx, &controls, &strip);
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
    graph.paint_frame(ui, &FREQ_MARKS, &[], None);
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
        if region_ui(ui, cx, fx, &graph, region, band, count, band == selected) {
            picked = Some(band);
        }
    }
    for (index, crossover) in crossovers.iter().enumerate() {
        crossover_handle(ui, cx, fx, &graph, values, index, crossover, editable);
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
    graph: &Graph,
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
    if selected {
        painter.rect_filled(region, 0.0, Token::Accent.color().gamma_multiply(0.12));
    } else if response.hovered() {
        painter.rect_filled(region, 0.0, Token::HoverFill.color());
    }
    let group = part_group(fx.kind, band, count);
    let name = group.map_or("Band", |group| group.name);
    paint_text(
        ui,
        region.left_top() + Vec2::new(space::S6, space::S4),
        Align2::LEFT_TOP,
        name,
        Role::Label,
        if selected { Token::Text } else { Token::Dim },
        (region.width() - space::S8).max(0.0),
    );
    let change = fx
        .kind
        .meters()
        .iter()
        .find(|meter| group.is_some() && meter.group == group && meter.key.ends_with("change_db"))
        .and_then(|meter| cx.mirror.fx_levels(fx.id)?.value(meter.id.0, cx.now));
    if let Some(db) = change {
        let bar = Rect::from_min_max(
            Pos2::new(region.center().x - 6.0, graph.point(Axis::FREQ.min, 0.0).y),
            Pos2::new(
                region.center().x + 6.0,
                graph.point(Axis::FREQ.min, db.clamp(CHANGE.min, 0.0)).y,
            ),
        );
        painter.rect_filled(bar, 0.0, Token::Warn.color());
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

/// A crossover line with a handle in the middle of the map. It drags
/// across (Shift: finely); Ctrl or Cmd and a click resets it.
#[allow(clippy::too_many_arguments, reason = "one handle's facts")]
fn crossover_handle(
    ui: &Ui,
    cx: &mut Cx<'_>,
    fx: &FxInstance,
    graph: &Graph,
    values: &[(lambda_model::ParamId, f32)],
    index: usize,
    crossover: &ParamDesc,
    editable: bool,
) {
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
    let response = ui.interact(
        Rect::from_center_size(center, Vec2::new(HANDLE * 2.0 + 4.0, graph.rect.height())),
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
        reset(cx, fx.id, &[crossover]);
    } else if response.dragged() {
        let (across, _) = graph.travel(response.drag_delta() * fine);
        drag_set(
            ui,
            cx,
            fx.id,
            crossover,
            graph.x.value(graph.x.fraction(hz) + across),
        );
    }
}
