//! The generic FX parameter panel, built from the catalogue's
//! [`ParamDesc`]s: a slider with the taper and unit for a continuous
//! parameter, a toggle for an on/off one, and one action per label for a
//! choice. Bypass and the gain reduction head the panel.
//!
//! A plug-in shows its generic parameter page ([`plugin::page`]) in place
//! of the catalogue parameters.
//!
//! A placeholder (an FX kind that the engine does not run) shows its
//! settings read-only: the operator cannot hear a change, so the panel
//! keeps the values as the show holds them. Remove still works.

use egui::{Align2, Id, Pos2, Rect, Sense, Ui, Vec2};
use lambda_model::{FxInstance, FxKind, ParamDesc, ParamKind, ParamRef, ParamValue};

use crate::app::{Armed, Cx};
use crate::scale::Scale;
use crate::screens::plugin;
use crate::theme::widgets::{action, paint_text, reduction_meter, slider, toggle, two_step};
use crate::theme::{LINE, Role, Token, space};

/// The narrowest column of parameters.
const PARAM_COLUMN: f32 = 240.0;

/// True if the kind reports gain reduction.
pub const fn reduces_gain(kind: FxKind) -> bool {
    matches!(
        kind,
        FxKind::Compressor
            | FxKind::Gate
            | FxKind::Expander
            | FxKind::DeEsser
            | FxKind::DynamicEq
            | FxKind::Multiband
            | FxKind::CharacterCompressor
            | FxKind::DualExpander
            | FxKind::TransientShaper
    )
}

/// The FX panel of one instance: bypass, remove, gain reduction and every
/// parameter. Remove is apart from Bypass and needs a second click. When
/// the engine does not run the kind (not `running`), only Remove works.
/// Returns true when the operator confirms the removal.
pub fn panel(ui: &mut Ui, cx: &mut Cx<'_>, fx: &FxInstance, running: bool) -> bool {
    let editable = cx.online && running;
    let mut remove = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        if toggle(ui, "Bypass", editable, fx.bypass, Token::Info, None).clicked() {
            cx.set(ParamRef::FxBypass(fx.id), ParamValue::Switch(!fx.bypass));
        }
        ui.add_space(space::S24);
        remove = two_step(
            ui,
            &mut cx.view.armed,
            Armed::RemoveFx(fx.id),
            "Remove",
            "Confirm remove",
            cx.online,
        );
    });
    ui.add_space(space::S8);
    if running && reduces_gain(fx.kind) {
        reduction_row(ui, cx, fx);
    }
    if let Some(data) = &fx.plugin {
        plugin::page(ui, cx, fx, data, editable);
        return remove;
    }
    let columns = ((ui.available_width() + space::S24) / (PARAM_COLUMN + space::S24))
        .floor()
        .max(1.0);
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a few columns"
    )]
    let columns = columns as usize;
    let params = fx.kind.params();
    let per_column = params.len().div_ceil(columns);
    ui.columns(columns, |uis| {
        for (ui, chunk) in uis.iter_mut().zip(params.chunks(per_column.max(1))) {
            ui.spacing_mut().item_spacing.y = space::S4;
            for desc in chunk {
                param(ui, cx, fx, desc, editable);
            }
        }
    });
    remove
}

/// `Gain reduction`, a segmented bar and the reading in dB.
fn reduction_row(ui: &mut Ui, cx: &Cx<'_>, fx: &FxInstance) {
    let db = cx
        .mirror
        .reduction(fx.id)
        .map_or(0.0, |peak| peak.level(cx.now).max(0.0));
    let width = ui.available_width().min(PARAM_COLUMN * 2.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, LINE), Sense::hover());
    let label = paint_text(
        ui,
        rect.left_center(),
        Align2::LEFT_CENTER,
        "Gain reduction",
        Role::Body,
        Token::Dim,
        f32::INFINITY,
    );
    let reading = paint_text(
        ui,
        rect.right_center(),
        Align2::RIGHT_CENTER,
        format!("{db:.1} dB"),
        Role::Body,
        Token::Text,
        f32::INFINITY,
    );
    let bar = Rect::from_min_max(
        Pos2::new(label.right() + space::S12, rect.top() + space::S4),
        Pos2::new(reading.left() - space::S12, rect.bottom() - space::S4),
    );
    reduction_meter(ui, bar, db);
    ui.add_space(space::S8);
}

/// One parameter control, read-only unless `editable`.
fn param(ui: &mut Ui, cx: &mut Cx<'_>, fx: &FxInstance, desc: &ParamDesc, editable: bool) {
    let value = fx.params.value(desc);
    let target = ParamRef::Fx(fx.id, desc.id);
    let id = Id::new(("fx-param", fx.id, desc.id));
    match desc.kind {
        ParamKind::Continuous => {
            if let Some(new) = slider(
                ui,
                id,
                desc.name,
                value,
                Scale::fx(desc),
                desc.default,
                editable,
            ) {
                cx.set(target, ParamValue::Number(new));
            }
        }
        ParamKind::Toggle => {
            ui.horizontal(|ui| {
                name(ui, desc.name);
                let on = value >= 0.5;
                if toggle(
                    ui,
                    if on { "On" } else { "Off" },
                    editable,
                    on,
                    Token::Text,
                    None,
                )
                .clicked()
                {
                    cx.set(target, ParamValue::Number(if on { 0.0 } else { 1.0 }));
                }
            });
            ui.add_space(LINE - space::S4);
        }
        ParamKind::Choice(labels) => {
            name(ui, desc.name);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(space::S2, space::S2);
                for (index, label) in (0u8..).zip(labels) {
                    let choice = f32::from(index);
                    let selected = (value - choice).abs() < 0.5;
                    if action(ui, label, editable, selected).clicked() && !selected {
                        cx.set(target, ParamValue::Number(choice));
                    }
                }
            });
            ui.add_space(space::S4);
        }
    }
}

/// A dim parameter name, 96 px wide.
fn name(ui: &mut Ui, text: &str) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(96.0, LINE), Sense::hover());
    paint_text(
        ui,
        rect.left_center(),
        Align2::LEFT_CENTER,
        text,
        Role::Body,
        Token::Dim,
        rect.width(),
    );
}
