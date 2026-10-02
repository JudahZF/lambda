//! The bottom-dock mini-mixer. A tight row of strips, each with:
//!  - a thin color rail on top (user-assignable)
//!  - strip ID + name
//!  - a tiny 4-segment peak indicator
//!  - a vertical fader + meter pair
//!  - dB readout
//!  - mute / solo buttons
//!
//! Selected strip gets a clear highlight (soft wash in its color + stronger
//! rail) so it visually connects to the stage editor above it.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Pos2, Rect, Response, Sense, Stroke, StrokeKind,
    Vec2,
};

use crate::model::{
    BusId, BusStripState, ChannelId, ChannelStripState, ConsoleState, Selection, StripColor,
    VolumeStage, ViewMode,
};
use crate::ui::{theme, widgets};

pub fn show(ui: &mut egui::Ui, console: &mut ConsoleState) {
    let rect = ui.max_rect();
    ui.painter().rect_filled(rect, 0, theme::PANEL);
    ui.painter().line_segment(
        [
            Pos2::new(rect.left(), rect.top() + 0.5),
            Pos2::new(rect.right(), rect.top() + 0.5),
        ],
        Stroke::new(1.0, theme::HAIRLINE),
    );

    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(18, 14))
        .show(ui, |ui| {
            // Section label + scroll controls row.
            ui.horizontal(|ui| {
                widgets::eyebrow(
                    ui,
                    match console.view_mode {
                        ViewMode::Channels => "Channels",
                        ViewMode::Busses => "Busses",
                    },
                );
                ui.add_space(12.0);
                ui.label(
                    egui::RichText::new(match console.view_mode {
                        ViewMode::Channels => format!("{:03} strips", console.channels.len()),
                        ViewMode::Busses => format!("{:03} strips", console.busses.len()),
                    })
                    .font(theme::mono(10.5))
                    .color(theme::TEXT_MUTED),
                );

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // Peak-hold / reset hint — static for now.
                    ui.label(
                        egui::RichText::new("drag fader · scroll to fine tune")
                            .font(theme::prop(10.5))
                            .color(theme::TEXT_MUTED),
                    );
                });
            });

            ui.add_space(10.0);

            egui::ScrollArea::horizontal()
                .id_salt("mini_mixer_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        match console.view_mode {
                            ViewMode::Channels => {
                                draw_channel_strips(ui, console);
                            }
                            ViewMode::Busses => {
                                draw_bus_strips(ui, console);
                            }
                        }
                    });
                });
        });

    ui.ctx().request_repaint();
}

// =========================================================================
//  Channel strips
// =========================================================================

fn draw_channel_strips(ui: &mut egui::Ui, console: &mut ConsoleState) {
    let time = ui.input(|i| i.time) as f32;
    let selected_id = match console.selection {
        Selection::Channel(id) => Some(id),
        _ => None,
    };

    let mut next_selection: Option<ChannelId> = None;
    for strip in console.channels.iter_mut() {
        let is_selected = selected_id == Some(strip.id);
        let click = channel_strip(ui, strip, is_selected, time);
        if click {
            next_selection = Some(strip.id);
        }
    }
    if let Some(id) = next_selection {
        console.select_channel(id);
    }
}

fn draw_bus_strips(ui: &mut egui::Ui, console: &mut ConsoleState) {
    let time = ui.input(|i| i.time) as f32;
    let selected_id = match console.selection {
        Selection::Bus(id) => Some(id),
        _ => None,
    };

    let mut next_selection: Option<BusId> = None;
    for strip in console.busses.iter_mut() {
        let is_selected = selected_id == Some(strip.id);
        let click = bus_strip(ui, strip, is_selected, time);
        if click {
            next_selection = Some(strip.id);
        }
    }
    if let Some(id) = next_selection {
        console.select_bus(id);
    }
}

// =========================================================================
//  Individual strip
// =========================================================================

struct StripLayout {
    rail: Rect,
    name_band: Rect,
    fader_area: Rect,
    readout: Rect,
    buttons: Rect,
}

fn layout_strip(outer: Rect) -> StripLayout {
    let rail_h = 3.0;
    let name_h = 34.0;
    let readout_h = 22.0;
    let buttons_h = 22.0;

    let rail = Rect::from_min_size(outer.min, Vec2::new(outer.width(), rail_h));
    let name_band = Rect::from_min_size(
        Pos2::new(outer.left(), outer.top() + rail_h + 3.0),
        Vec2::new(outer.width(), name_h),
    );
    let buttons = Rect::from_min_size(
        Pos2::new(outer.left() + 6.0, outer.bottom() - buttons_h - 6.0),
        Vec2::new(outer.width() - 12.0, buttons_h),
    );
    let readout = Rect::from_min_size(
        Pos2::new(outer.left() + 6.0, buttons.top() - readout_h - 4.0),
        Vec2::new(outer.width() - 12.0, readout_h),
    );
    let fader_area = Rect::from_min_max(
        Pos2::new(outer.left() + 2.0, name_band.bottom() + 6.0),
        Pos2::new(outer.right() - 2.0, readout.top() - 4.0),
    );

    StripLayout {
        rail,
        name_band,
        fader_area,
        readout,
        buttons,
    }
}

fn strip_background(ui: &egui::Ui, body: Rect, selected: bool, color: StripColor) {
    let painter = ui.painter();
    let bg = if selected {
        let rail = color.rail();
        Color32::from_rgba_unmultiplied(rail.r(), rail.g(), rail.b(), 18)
    } else {
        theme::SURFACE_1
    };
    let stroke = if selected {
        Stroke::new(1.0, color.rail())
    } else {
        Stroke::new(1.0, theme::HAIRLINE)
    };
    painter.rect(
        body,
        CornerRadius::same(theme::RADIUS_CHIP),
        bg,
        stroke,
        StrokeKind::Inside,
    );
}

fn channel_strip(
    ui: &mut egui::Ui,
    strip: &mut ChannelStripState,
    selected: bool,
    time: f32,
) -> bool {
    let size = Vec2::new(theme::STRIP_WIDTH, theme::STRIP_HEIGHT);
    let (outer, click_response) =
        ui.allocate_exact_size(size, Sense::click());

    strip_background(ui, outer, selected, strip.color);
    let layout = layout_strip(outer);

    // Rail.
    ui.painter().rect_filled(layout.rail, CornerRadius::same(1), strip.color.rail());
    // Subtle top edge separator.
    ui.painter().line_segment(
        [
            Pos2::new(outer.left(), layout.rail.bottom() + 1.0),
            Pos2::new(outer.right(), layout.rail.bottom() + 1.0),
        ],
        Stroke::new(1.0, theme::HAIRLINE),
    );

    // Name band.
    let name_rect = layout.name_band;
    ui.painter().text(
        Pos2::new(name_rect.left() + 8.0, name_rect.top() + 4.0),
        Align2::LEFT_TOP,
        format!("{:03}", strip.id.0),
        FontId::new(9.5, egui::FontFamily::Monospace),
        theme::TEXT_MUTED,
    );
    let name_color = if selected {
        theme::TEXT_PRIMARY
    } else {
        theme::TEXT_SECONDARY
    };
    ui.painter().text(
        Pos2::new(name_rect.left() + 8.0, name_rect.top() + 17.0),
        Align2::LEFT_TOP,
        truncate(&strip.name, 9),
        FontId::new(12.0, egui::FontFamily::Proportional),
        name_color,
    );

    // Fader + meter side by side.
    let (level, peak) = simulated_level(strip.id.0 as u32, time, strip.muted, strip.volume.level_db);
    draw_fader_meter_pair(
        ui,
        layout.fader_area,
        &mut strip.volume.level_db,
        strip.volume.enabled && !strip.muted,
        level,
        peak,
    );

    // dB readout.
    draw_strip_readout(ui, layout.readout, strip.volume.level_db);

    // Mute / Solo row.
    draw_mute_solo(ui, layout.buttons, &mut strip.muted, &mut strip.soloed);

    click_response.clicked()
}

fn bus_strip(
    ui: &mut egui::Ui,
    strip: &mut BusStripState,
    selected: bool,
    time: f32,
) -> bool {
    let size = Vec2::new(theme::STRIP_WIDTH, theme::STRIP_HEIGHT);
    let (outer, click_response) =
        ui.allocate_exact_size(size, Sense::click());

    strip_background(ui, outer, selected, strip.color);
    let layout = layout_strip(outer);

    ui.painter().rect_filled(layout.rail, CornerRadius::same(1), strip.color.rail());
    ui.painter().line_segment(
        [
            Pos2::new(outer.left(), layout.rail.bottom() + 1.0),
            Pos2::new(outer.right(), layout.rail.bottom() + 1.0),
        ],
        Stroke::new(1.0, theme::HAIRLINE),
    );

    let name_rect = layout.name_band;
    ui.painter().text(
        Pos2::new(name_rect.left() + 8.0, name_rect.top() + 4.0),
        Align2::LEFT_TOP,
        format!("B{:02}", strip.id.0),
        FontId::new(9.5, egui::FontFamily::Monospace),
        theme::TEXT_MUTED,
    );
    let name_color = if selected {
        theme::TEXT_PRIMARY
    } else {
        theme::TEXT_SECONDARY
    };
    ui.painter().text(
        Pos2::new(name_rect.left() + 8.0, name_rect.top() + 17.0),
        Align2::LEFT_TOP,
        truncate(&strip.name, 9),
        FontId::new(12.0, egui::FontFamily::Proportional),
        name_color,
    );

    let (level, peak) =
        simulated_level(strip.id.0 as u32 + 128, time, strip.muted, strip.volume.level_db);
    draw_fader_meter_pair(
        ui,
        layout.fader_area,
        &mut strip.volume.level_db,
        strip.volume.enabled && !strip.muted,
        level,
        peak,
    );

    draw_strip_readout(ui, layout.readout, strip.volume.level_db);
    draw_mute_solo(ui, layout.buttons, &mut strip.muted, &mut strip.soloed);

    click_response.clicked()
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_owned()
    } else {
        let mut s: String = text.chars().take(max.saturating_sub(1)).collect();
        s.push('…');
        s
    }
}

// =========================================================================
//  Readout
// =========================================================================

fn draw_strip_readout(ui: &egui::Ui, rect: Rect, level_db: f32) {
    let painter = ui.painter();
    painter.rect(
        rect,
        CornerRadius::same(4),
        theme::SURFACE_SUNK,
        Stroke::new(1.0, theme::HAIRLINE),
        StrokeKind::Inside,
    );
    painter.text(
        Pos2::new(rect.center().x, rect.center().y),
        Align2::CENTER_CENTER,
        format!("{} dB", readout_compact(level_db)),
        FontId::new(10.5, egui::FontFamily::Monospace),
        theme::TEXT_PRIMARY,
    );
}

fn readout_compact(db: f32) -> String {
    if db <= VolumeStage::MIN_DB + 0.05 {
        "-\u{221E}".to_owned()
    } else if db >= 10.0 {
        format!("{:.0}", db)
    } else if db >= 0.0 {
        format!("+{:.1}", db)
    } else {
        format!("{:.1}", db)
    }
}

// =========================================================================
//  Mute + Solo row
// =========================================================================

fn draw_mute_solo(ui: &mut egui::Ui, rect: Rect, muted: &mut bool, soloed: &mut bool) {
    let btn_w = (rect.width() - 4.0) / 2.0;
    let mute_rect = Rect::from_min_size(rect.min, Vec2::new(btn_w, rect.height()));
    let solo_rect = Rect::from_min_size(
        Pos2::new(mute_rect.right() + 4.0, rect.top()),
        Vec2::new(btn_w, rect.height()),
    );

    draw_mini_button(ui, mute_rect, "M", *muted, theme::DANGER).clicked().then(|| {
        *muted = !*muted;
    });
    draw_mini_button(ui, solo_rect, "S", *soloed, theme::WARN).clicked().then(|| {
        *soloed = !*soloed;
    });
}

fn draw_mini_button(ui: &mut egui::Ui, rect: Rect, label: &str, active: bool, on: Color32) -> Response {
    let id = ui.id().with(("mini_btn", rect.min.x as i32, rect.min.y as i32, label));
    let resp = ui.interact(rect, id, Sense::click());

    let (bg, fg, stroke) = if active {
        (
            Color32::from_rgba_unmultiplied(on.r(), on.g(), on.b(), 70),
            on,
            Stroke::new(1.0, on),
        )
    } else if resp.hovered() {
        (theme::SURFACE_2, theme::TEXT_SECONDARY, Stroke::new(1.0, theme::RULE))
    } else {
        (theme::SURFACE_SUNK, theme::TEXT_MUTED, Stroke::new(1.0, theme::HAIRLINE))
    };

    ui.painter().rect(rect, CornerRadius::same(4), bg, stroke, StrokeKind::Inside);
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::new(10.5, egui::FontFamily::Proportional),
        fg,
    );
    resp
}

// =========================================================================
//  Fader + meter pair
// =========================================================================

fn draw_fader_meter_pair(
    ui: &mut egui::Ui,
    area: Rect,
    value_db: &mut f32,
    enabled: bool,
    level: f32,
    peak: f32,
) {
    // Fader takes left 2/3, meter takes right 1/3 — matches the LV1/A&H look.
    let gap = 4.0;
    let meter_w = 8.0;
    let fader_w = area.width() - meter_w - gap;
    let fader_rect = Rect::from_min_size(area.min, Vec2::new(fader_w, area.height()));
    let meter_rect = Rect::from_min_size(
        Pos2::new(fader_rect.right() + gap, area.top()),
        Vec2::new(meter_w, area.height()),
    );

    // Fader (custom widget needs a rect, but it expects `allocate_exact_size`
    // semantics — so we wrap a child ui.)
    let mut fader_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(fader_rect)
            .layout(egui::Layout::left_to_right(egui::Align::TOP)),
    );
    widgets::vertical_fader(&mut fader_ui, fader_rect.size(), value_db, enabled);

    // Meter.
    let mut meter_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(meter_rect)
            .layout(egui::Layout::left_to_right(egui::Align::TOP)),
    );
    widgets::vertical_meter(&mut meter_ui, meter_rect.size(), level, peak);
}

// =========================================================================
//  Simulated signal (placeholder until real audio is wired)
// =========================================================================

/// Produce a pseudo-random meter level/peak from (id, time) so each strip
/// pulses with its own rhythm. Kept deterministic so it doesn't jitter.
fn simulated_level(seed: u32, time: f32, muted: bool, fader_db: f32) -> (f32, f32) {
    if muted || fader_db <= VolumeStage::MIN_DB + 0.5 {
        return (0.0, 0.0);
    }
    let s = seed as f32;
    // Three sines with offset frequencies + phases.
    let a = ((time * 1.3 + s * 0.137).sin() * 0.5 + 0.5) * 0.55;
    let b = ((time * 2.7 + s * 0.411).sin() * 0.5 + 0.5) * 0.35;
    let c = ((time * 5.9 + s * 0.09).sin() * 0.5 + 0.5) * 0.15;
    let base = (a + b + c).clamp(0.0, 1.0);

    // Fader influence: louder fader -> louder meter. Map fader
    // -60..+10 dB to 0..1 scale.
    let fader_norm = ((fader_db - VolumeStage::MIN_DB)
        / (VolumeStage::MAX_DB - VolumeStage::MIN_DB))
        .clamp(0.0, 1.0);
    let level = (base * 0.85 + 0.1) * fader_norm;
    let peak = (level + 0.08).clamp(0.0, 1.0);

    (level, peak)
}
