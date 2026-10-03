use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Pos2, RichText, Sense, Stroke, StrokeKind, Vec2,
};

use crate::model::{ConsoleState, ViewMode};
use crate::ui::{theme, widgets};

pub fn show(ui: &mut egui::Ui, console: &mut ConsoleState) {
    let rect = ui.max_rect();
    let painter = ui.painter();

    // Background — solid panel, hairline at the bottom.
    painter.rect_filled(rect, CornerRadius::same(0), theme::PANEL);
    painter.line_segment(
        [
            Pos2::new(rect.left(), rect.bottom() - 0.5),
            Pos2::new(rect.right(), rect.bottom() - 0.5),
        ],
        Stroke::new(1.0, theme::HAIRLINE),
    );

    ui.horizontal_centered(|ui| {
        ui.add_space(18.0);

        // Wordmark.
        draw_wordmark(ui);

        ui.add_space(20.0);
        draw_rule(ui);
        ui.add_space(16.0);

        // View mode segmented.
        let mut requested = console.view_mode;
        let options: &[(ViewMode, &str)] = &[
            (ViewMode::Channels, "Channels"),
            (ViewMode::Busses, "Busses"),
        ];
        if widgets::Segmented::new(&mut requested, options).ui(ui).changed()
            && requested != console.view_mode
        {
            console.set_view_mode(requested);
        }

        ui.add_space(16.0);
        draw_rule(ui);
        ui.add_space(16.0);

        // Strip counts — small grouped pills.
        draw_count(ui, "CH", console.channels.len());
        ui.add_space(6.0);
        draw_count(ui, "BUS", console.busses.len());

        // Right-aligned: selected item + placeholder actions.
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(16.0);

            status_chip(ui);

            ui.add_space(12.0);
            draw_rule(ui);
            ui.add_space(16.0);

            let accent = console.selected_color().rail();
            draw_selected_pill(ui, &console.selected_name(), accent);
        });
    });
}

fn draw_wordmark(ui: &mut egui::Ui) {
    let font = FontId::new(16.0, egui::FontFamily::Proportional);
    // We'll render "LAMDA" with letter-spacing, then "CONSOLE" in muted mono.
    let text = "LAMDA";
    let total_w: f32 = text
        .chars()
        .map(|c| {
            ui.painter()
                .layout_no_wrap(c.to_string(), font.clone(), theme::TEXT_PRIMARY)
                .size()
                .x
                + 2.2
        })
        .sum();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(total_w + 70.0, 26.0), Sense::hover());

    // Word.
    let mut cursor = rect.left_top() + Vec2::new(0.0, 4.0);
    for c in text.chars() {
        let g = ui
            .painter()
            .layout_no_wrap(c.to_string(), font.clone(), theme::TEXT_PRIMARY);
        ui.painter().galley(cursor, g.clone(), theme::TEXT_PRIMARY);
        cursor.x += g.size().x + 2.2;
    }
    // Subtitle.
    ui.painter().text(
        Pos2::new(cursor.x + 10.0, rect.center().y),
        Align2::LEFT_CENTER,
        "CONSOLE",
        FontId::new(10.5, egui::FontFamily::Monospace),
        theme::TEXT_MUTED,
    );
    // Accent dot.
    ui.painter().circle_filled(
        Pos2::new(cursor.x + 5.0, rect.center().y),
        1.8,
        theme::ACCENT,
    );
}

fn draw_rule(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(1.0, 22.0), Sense::hover());
    ui.painter().line_segment(
        [
            Pos2::new(rect.center().x, rect.top()),
            Pos2::new(rect.center().x, rect.bottom()),
        ],
        Stroke::new(1.0, theme::HAIRLINE),
    );
}

fn draw_count(ui: &mut egui::Ui, label: &str, count: usize) {
    let label_font = FontId::new(9.5, egui::FontFamily::Proportional);
    let num_font = FontId::new(12.0, egui::FontFamily::Monospace);

    let label_g =
        ui.painter()
            .layout_no_wrap(label.to_owned(), label_font.clone(), theme::TEXT_MUTED);
    let num_text = format!("{count:03}");
    let num_g = ui.painter().layout_no_wrap(num_text.clone(), num_font.clone(), theme::TEXT_PRIMARY);

    let width = label_g.size().x.max(num_g.size().x) + 18.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 28.0), Sense::hover());

    ui.painter().rect(
        rect,
        CornerRadius::same(theme::RADIUS_CHIP),
        theme::SURFACE_1,
        Stroke::new(1.0, theme::HAIRLINE),
        StrokeKind::Inside,
    );

    ui.painter().text(
        Pos2::new(rect.left() + 9.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        label_font,
        theme::TEXT_MUTED,
    );
    ui.painter().text(
        Pos2::new(rect.right() - 9.0, rect.center().y),
        Align2::RIGHT_CENTER,
        num_text,
        num_font,
        theme::TEXT_PRIMARY,
    );
}

fn draw_selected_pill(ui: &mut egui::Ui, text: &str, accent: Color32) {
    let eyebrow_font = FontId::new(9.5, egui::FontFamily::Proportional);
    let name_font = FontId::new(13.0, egui::FontFamily::Proportional);
    let name_g = ui
        .painter()
        .layout_no_wrap(text.to_owned(), name_font.clone(), theme::TEXT_PRIMARY);
    let label_g = ui.painter().layout_no_wrap(
        "SELECTED".to_owned(),
        eyebrow_font.clone(),
        theme::TEXT_MUTED,
    );
    let width = label_g.size().x.max(name_g.size().x) + 32.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 36.0), Sense::hover());

    ui.painter().rect(
        rect,
        CornerRadius::same(theme::RADIUS_CHIP),
        theme::SURFACE_1,
        Stroke::new(1.0, theme::HAIRLINE),
        StrokeKind::Inside,
    );
    // Accent dot on left.
    ui.painter()
        .circle_filled(Pos2::new(rect.left() + 10.0, rect.center().y), 3.0, accent);
    ui.painter().text(
        Pos2::new(rect.left() + 20.0, rect.center().y - 7.0),
        Align2::LEFT_CENTER,
        "SELECTED",
        eyebrow_font,
        theme::TEXT_MUTED,
    );
    ui.painter().text(
        Pos2::new(rect.left() + 20.0, rect.center().y + 7.0),
        Align2::LEFT_CENTER,
        text,
        name_font,
        theme::TEXT_PRIMARY,
    );
}

fn status_chip(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(100.0, 22.0), Sense::hover());
    ui.painter().rect(
        rect,
        CornerRadius::same(theme::RADIUS_PILL),
        theme::SURFACE_1,
        Stroke::new(1.0, theme::HAIRLINE),
        StrokeKind::Inside,
    );
    // Animated pulse dot.
    let t = (ui.input(|i| i.time) as f32).sin().abs();
    let pulse = Color32::from_rgba_unmultiplied(
        theme::ACCENT.r(),
        theme::ACCENT.g(),
        theme::ACCENT.b(),
        (150.0 + 90.0 * t) as u8,
    );
    ui.painter()
        .circle_filled(Pos2::new(rect.left() + 11.0, rect.center().y), 3.5, pulse);
    ui.painter().text(
        Pos2::new(rect.left() + 22.0, rect.center().y),
        Align2::LEFT_CENTER,
        "48 kHz · 24 b",
        FontId::new(10.5, egui::FontFamily::Monospace),
        theme::TEXT_SECONDARY,
    );

    // Keep the UI animating for the pulse.
    ui.ctx().request_repaint();

    // Silence unused import of RichText if needed.
    let _ = RichText::new("");
}
