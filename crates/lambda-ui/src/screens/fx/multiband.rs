//! The multiband view: the bands as regions of the frequency axis, split
//! at the crossovers, each with its gain change from the detail meters as
//! a bar from the top. A crossover line drags across. A click on a region
//! (or its tab) selects the band; under the map, the band's transfer curve
//! and controls as in the dynamics view.
//!
//! The crossovers are the whole kind's Hz parameters, in parameter order,
//! as `Transfer::crossovers_hz` lists them: n crossovers split n + 1
//! bands. Band n is parameter group n.

use egui::{Align2, Id, Pos2, Rect, Sense, Ui, Vec2};
use lambda_model::{FxInstance, ParamDesc, ParamKind, ParamRef, ParamValue, Unit};

use super::dynamics::{self, TransferGraph};
use super::{
    controls, drag_set, grouped, in_group, keep_graph, meter_rows, modifiers, part_group,
    part_tabs, rate, select_part, selected_part, value_of, values,
};
use crate::app::Cx;
use crate::theme::graph::{Axis, FREQ_MARKS, Graph, HANDLE, HandleLook, paint_handle};
use crate::theme::widgets::{paint_text, section};
use crate::theme::{LINE, Role, Token, space};

/// The height of the band map.
const MAP: f32 = 120.0;
/// The gain change axis of the map, in dB: 0 at the top.
const CHANGE: Axis = Axis::linear(-24.0, 0.0);
/// The side of the band's transfer graph.
const GRAPH: f32 = 220.0;

/// The multiband view of a running instance.
pub(super) fn view(ui: &mut Ui, cx: &mut Cx<'_>, fx: &FxInstance, editable: bool) {
    meter_rows(ui, cx, fx, None);
    let values = values(ui, fx);
    let crossovers: Vec<&ParamDesc> = in_group(fx.kind, None)
        .filter(|desc| desc.unit == Unit::Hz && desc.kind == ParamKind::Continuous)
        .collect();
    let count = crossovers.len() + 1;
    let mut selected = selected_part(ui, fx.id, count);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), MAP), Sense::hover());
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
    for crossover in &crossovers {
        let last = edges.last().copied().unwrap_or(Axis::FREQ.min);
        edges.push(value_of(&values, crossover).max(last));
    }
    edges.push(
        Axis::FREQ
            .max
            .max(edges.last().copied().unwrap_or(Axis::FREQ.max)),
    );
    for band in 0..count {
        let region = Rect::from_min_max(
            Pos2::new(graph.point(edges[band], 0.0).x, rect.top()),
            Pos2::new(graph.point(edges[band + 1], 0.0).x, rect.bottom()),
        )
        .intersect(rect);
        if region_ui(ui, cx, fx, &graph, region, band, count, band == selected) {
            selected = band;
            select_part(ui, fx.id, band);
        }
    }
    for (index, crossover) in crossovers.iter().enumerate() {
        crossover_handle(ui, cx, fx, &graph, &values, index, crossover, editable);
    }
    let groups: Vec<_> = (0..count)
        .map(|band| part_group(fx.kind, band, count))
        .collect();
    part_tabs(ui, fx.id, &groups, selected);
    ui.add_space(space::S12);
    let group = groups[selected];
    if let Some(curve) = dynamics::cached(ui, (fx.id, 1), fx.kind, selected, &values, rate(cx)) {
        TransferGraph {
            fx,
            values: &values,
            curve: &curve,
            group,
            part: 1,
            detector: None,
            editable,
        }
        .show(ui, cx, GRAPH.min(ui.available_width()));
        ui.add_space(space::S8);
    }
    let members: Vec<&ParamDesc> = in_group(fx.kind, group).collect();
    controls(ui, cx, fx, &members, editable);
    section(ui, "All bands");
    grouped(ui, cx, fx, editable, |desc| desc.group.is_none());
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
    if command && response.clicked() {
        cx.set(
            ParamRef::Fx(fx.id, crossover.id),
            ParamValue::Number(crossover.default),
        );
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
