//! The tabbed stage editor occupies the upper half of the app. The tab bar
//! is the processing chain of the selected strip; the content below shows
//! a detailed editor for the active stage.
//!
//! Where the module calls show content, it composes with the custom
//! widgets (knob, readout, meter, etc.) so every stage feels like a
//! physical panel on a hardware module.

use eframe::egui::{self, Align2, Color32, FontId, Pos2, RichText, Sense, Stroke, Vec2};

use crate::model::{
    BusStripState, BusType, ChannelStripState, ConsoleState, InputSlot, Selection, StageTab,
    StripMode, VolumeStage,
};
use crate::ui::{theme, widgets};

pub fn show(ui: &mut egui::Ui, console: &mut ConsoleState) {
    let rect = ui.max_rect();
    // Background — deep surface with a subtle top highlight.
    ui.painter().rect_filled(rect, 0, theme::INK);
    // Very faint top highlight line to separate from the toolbar.
    ui.painter().line_segment(
        [
            Pos2::new(rect.left(), rect.top()),
            Pos2::new(rect.right(), rect.top()),
        ],
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 6)),
    );

    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(24, 20))
        .show(ui, |ui| {
            tab_row(ui, console);
            ui.add_space(16.0);
            stage_body(ui, console);
        });
}

fn tab_row(ui: &mut egui::Ui, console: &mut ConsoleState) {
    let is_bus = console.is_bus_selected();
    let tabs: Vec<(StageTab, String)> = console
        .stage_tabs()
        .iter()
        .map(|t| (*t, t.short_label(is_bus).to_owned()))
        .collect();

    // Build the widget-friendly representation.
    let tabs_ref: Vec<(StageTab, &str)> =
        tabs.iter().map(|(t, l)| (*t, l.as_str())).collect();
    let mut active = console.stage_tab;
    let accent = console.selected_color().rail();

    egui::ScrollArea::horizontal()
        .auto_shrink([false, true])
        .id_salt("stage_tabs_scroll")
        .show(ui, |ui| {
            if widgets::TabBar::new(&mut active, &tabs_ref)
                .accent(accent)
                .ui(ui)
                .changed()
            {
                console.set_stage_tab(active);
            }
        });
}

fn stage_body(ui: &mut egui::Ui, console: &mut ConsoleState) {
    let selection = console.selection;
    let stage = console.stage_tab;
    let bus_summaries = console.selected_bus_summaries();

    match selection {
        Selection::Channel(_) => {
            if let Some(ch) = console.selected_channel_mut() {
                draw_channel_stage(ui, stage, ch, &bus_summaries);
            }
        }
        Selection::Bus(_) => {
            if let Some(bus) = console.selected_bus_mut() {
                draw_bus_stage(ui, stage, bus);
            }
        }
    }
}

// =========================================================================
//  Channel
// =========================================================================

fn draw_channel_stage(
    ui: &mut egui::Ui,
    tab: StageTab,
    ch: &mut ChannelStripState,
    bus_summaries: &[(crate::model::BusId, String)],
) {
    match tab {
        StageTab::Setup => setup_panel_channel(ui, ch),
        StageTab::Input => input_panel(ui, ch),
        StageTab::Head => preamp_panel(ui, ch),
        StageTab::Insert1 => insert_panel(ui, "Insert 1", &mut ch.insert1),
        StageTab::Gate => gate_panel(ui, &mut ch.gate),
        StageTab::DeEsser => de_esser_panel(ui, &mut ch.de_esser),
        StageTab::Insert2 => insert_panel(ui, "Insert 2", &mut ch.insert2),
        StageTab::Eq => eq_panel(ui, &mut ch.eq),
        StageTab::Compressor => comp_panel(ui, &mut ch.compressor),
        StageTab::Insert3 => insert_panel(ui, "Insert 3", &mut ch.insert3),
        StageTab::Pan => pan_panel(ui, ch.mode, &mut ch.pan),
        StageTab::Volume => volume_panel(ui, &mut ch.volume),
        StageTab::Routing => routing_panel(ui, ch, bus_summaries),
    }
}

fn draw_bus_stage(ui: &mut egui::Ui, tab: StageTab, bus: &mut BusStripState) {
    match tab {
        StageTab::Setup => setup_panel_bus(ui, bus),
        StageTab::Head => trim_panel(ui, bus),
        StageTab::Insert1 => insert_panel(ui, "Insert 1", &mut bus.insert1),
        StageTab::Gate => gate_panel(ui, &mut bus.gate),
        StageTab::DeEsser => de_esser_panel(ui, &mut bus.de_esser),
        StageTab::Insert2 => insert_panel(ui, "Insert 2", &mut bus.insert2),
        StageTab::Eq => eq_panel(ui, &mut bus.eq),
        StageTab::Compressor => comp_panel(ui, &mut bus.compressor),
        StageTab::Insert3 => insert_panel(ui, "Insert 3", &mut bus.insert3),
        StageTab::Pan => pan_panel(ui, bus.mode, &mut bus.pan),
        StageTab::Volume => volume_panel(ui, &mut bus.volume),
        _ => {
            ui.label(RichText::new("Not applicable for a bus.").color(theme::TEXT_MUTED));
        }
    }
}

// =========================================================================
//  Shared helpers
// =========================================================================

fn panel_header(ui: &mut egui::Ui, eyebrow: &str, title: &str, enabled: &mut bool) {
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            widgets::eyebrow(ui, eyebrow);
            ui.add_space(2.0);
            ui.label(
                RichText::new(title)
                    .font(theme::prop(22.0))
                    .color(theme::TEXT_PRIMARY),
            );
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            bypass_toggle(ui, enabled);
        });
    });
    ui.add_space(10.0);
    draw_hairline(ui);
    ui.add_space(12.0);
}

fn bypass_toggle(ui: &mut egui::Ui, enabled: &mut bool) {
    let font = FontId::new(10.5, egui::FontFamily::Proportional);
    let label = if *enabled { "ACTIVE" } else { "BYPASSED" };
    let color = if *enabled {
        theme::ACCENT
    } else {
        theme::TEXT_MUTED
    };

    // Well chip with status text + toggle square.
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), color);
    let width = galley.size().x + 56.0;
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 26.0), Sense::click());
    if response.clicked() {
        *enabled = !*enabled;
    }
    ui.painter().rect(
        rect,
        egui::CornerRadius::same(theme::RADIUS_PILL),
        theme::SURFACE_1,
        Stroke::new(1.0, theme::HAIRLINE),
        egui::StrokeKind::Inside,
    );
    ui.painter().galley(
        Pos2::new(rect.left() + 12.0, rect.center().y - galley.size().y / 2.0),
        galley,
        color,
    );
    // Little indicator circle on the right.
    let dot_center = Pos2::new(rect.right() - 14.0, rect.center().y);
    ui.painter().circle_filled(dot_center, 4.5, color);
}

fn draw_hairline(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().line_segment(
        [rect.left_center(), rect.right_center()],
        Stroke::new(1.0, theme::HAIRLINE),
    );
}

// =========================================================================
//  Setup (Name / Color / Mode / Bus type)
// =========================================================================

fn setup_panel_channel(ui: &mut egui::Ui, ch: &mut ChannelStripState) {
    ui.columns(2, |cols| {
        theme::card_frame().show(&mut cols[0], |ui| {
            widgets::eyebrow(ui, "Identity");
            ui.add_space(6.0);

            label_field(ui, "Name");
            name_edit(ui, &mut ch.name);
            ui.add_space(10.0);

            label_field(ui, "Strip Color");
            ui.add_space(6.0);
            widgets::color_picker(ui, &mut ch.color);
        });

        theme::card_frame().show(&mut cols[1], |ui| {
            widgets::eyebrow(ui, "Configuration");
            ui.add_space(6.0);
            label_field(ui, "Strip Mode");
            ui.add_space(6.0);
            widgets::Segmented::new(
                &mut ch.mode,
                &[(StripMode::Mono, "Mono"), (StripMode::Stereo, "Stereo")],
            )
            .ui(ui);
            ui.add_space(12.0);

            label_field(ui, "Active Input");
            ui.add_space(6.0);
            widgets::Segmented::new(
                &mut ch.active_input,
                &[(InputSlot::A, "Input A"), (InputSlot::B, "Input B")],
            )
            .ui(ui);
        });
    });
}

fn setup_panel_bus(ui: &mut egui::Ui, b: &mut BusStripState) {
    ui.columns(2, |cols| {
        theme::card_frame().show(&mut cols[0], |ui| {
            widgets::eyebrow(ui, "Identity");
            ui.add_space(6.0);

            label_field(ui, "Name");
            name_edit(ui, &mut b.name);
            ui.add_space(10.0);

            label_field(ui, "Strip Color");
            ui.add_space(6.0);
            widgets::color_picker(ui, &mut b.color);
        });

        theme::card_frame().show(&mut cols[1], |ui| {
            widgets::eyebrow(ui, "Configuration");
            ui.add_space(6.0);
            label_field(ui, "Strip Mode");
            ui.add_space(6.0);
            widgets::Segmented::new(
                &mut b.mode,
                &[(StripMode::Mono, "Mono"), (StripMode::Stereo, "Stereo")],
            )
            .ui(ui);
            ui.add_space(12.0);

            label_field(ui, "Bus Type");
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for ty in [
                    BusType::Generic,
                    BusType::Main,
                    BusType::Aux,
                    BusType::Fx,
                    BusType::Group,
                    BusType::Matrix,
                    BusType::Etc,
                ] {
                    let label = format!("{:?}", ty);
                    let active = b.bus_type == ty;
                    if widgets::chip(ui, &label, active).clicked() {
                        b.bus_type = ty;
                    }
                }
            });
        });
    });
}

fn label_field(ui: &mut egui::Ui, text: &str) {
    ui.label(
        RichText::new(text)
            .color(theme::TEXT_SECONDARY)
            .size(11.5),
    );
}

fn name_edit(ui: &mut egui::Ui, name: &mut String) {
    ui.add_space(3.0);
    theme::inset_frame().show(ui, |ui| {
        ui.add(
            egui::TextEdit::singleline(name)
                .background_color(egui::Color32::TRANSPARENT)
                .font(theme::prop(13.0))
                .text_color(theme::TEXT_PRIMARY)
                .min_size(Vec2::new(ui.available_width(), 18.0)),
        );
    });
}

// =========================================================================
//  Input
// =========================================================================

fn input_panel(ui: &mut egui::Ui, ch: &mut ChannelStripState) {
    let mut dummy_enabled = true;
    panel_header(ui, "CHANNEL · INPUT", "Input Routing", &mut dummy_enabled);

    ui.columns(2, |cols| {
        theme::card_frame().show(&mut cols[0], |ui| {
            widgets::eyebrow(ui, "Source");
            ui.add_space(6.0);
            ui.label(
                RichText::new("Active slot selects which hardware input feeds the chain.")
                    .color(theme::TEXT_MUTED)
                    .size(11.0),
            );
            ui.add_space(10.0);
            widgets::Segmented::new(
                &mut ch.active_input,
                &[(InputSlot::A, "Input A"), (InputSlot::B, "Input B")],
            )
            .ui(ui);
        });

        theme::card_frame().show(&mut cols[1], |ui| {
            widgets::eyebrow(ui, "Labels");
            ui.add_space(6.0);
            label_row(ui, "A", &mut ch.input_label_a);
            ui.add_space(6.0);
            label_row(ui, "B", &mut ch.input_label_b);
        });
    });
}

fn label_row(ui: &mut egui::Ui, tag: &str, text: &mut String) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(tag)
                .font(theme::mono(11.5))
                .color(theme::TEXT_MUTED),
        );
        ui.add_space(4.0);
        theme::inset_frame().show(ui, |ui| {
            ui.add(
                egui::TextEdit::singleline(text)
                    .background_color(egui::Color32::TRANSPARENT)
                    .font(theme::prop(12.5))
                    .text_color(theme::TEXT_PRIMARY)
                    .min_size(Vec2::new(ui.available_width(), 18.0)),
            );
        });
    });
}

// =========================================================================
//  Preamp (channel) & Trim (bus)
// =========================================================================

fn preamp_panel(ui: &mut egui::Ui, ch: &mut ChannelStripState) {
    panel_header(ui, "CHANNEL · HEAD-AMP", "Preamp", &mut ch.preamp.enabled);

    theme::card_frame().show(ui, |ui| {
        ui.horizontal(|ui| {
            widgets::Knob::new(&mut ch.preamp.gain_db, -24.0..=60.0)
                .label("Gain")
                .unit("dB")
                .diameter(76.0)
                .enabled(ch.preamp.enabled)
                .ui(ui);

            ui.add_space(14.0);
            ui.vertical(|ui| {
                widgets::eyebrow(ui, "Switches");
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if widgets::chip(ui, "+48 V", ch.preamp.phantom_power).clicked() {
                        ch.preamp.phantom_power = !ch.preamp.phantom_power;
                    }
                    if widgets::chip(ui, "Pad", ch.preamp.pad_enabled).clicked() {
                        ch.preamp.pad_enabled = !ch.preamp.pad_enabled;
                    }
                    if widgets::chip(ui, "Polarity", ch.preamp.polarity_inverted).clicked() {
                        ch.preamp.polarity_inverted = !ch.preamp.polarity_inverted;
                    }
                });

                ui.add_space(14.0);
                widgets::eyebrow(ui, "High-Pass");
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if widgets::chip(ui, "HPF", ch.preamp.high_pass_enabled).clicked() {
                        ch.preamp.high_pass_enabled = !ch.preamp.high_pass_enabled;
                    }
                });
                ui.add_space(6.0);
                ui.add_enabled_ui(ch.preamp.high_pass_enabled, |ui| {
                    widgets::labeled_slider(
                        ui,
                        "Frequency",
                        &mut ch.preamp.high_pass_frequency_hz,
                        20.0..=300.0,
                        "Hz",
                    );
                });
            });

            ui.add_space(14.0);
            ui.vertical(|ui| {
                widgets::eyebrow(ui, "Input Meter");
                ui.add_space(6.0);
                let size = Vec2::new(14.0, 160.0);
                let t = 0.55 + ((ui.input(|i| i.time) as f32).sin() * 0.22);
                let peak = t + 0.08;
                widgets::vertical_meter(ui, size, t.clamp(0.0, 1.0), peak.clamp(0.0, 1.0));
                ui.ctx().request_repaint();
            });
        });
    });
}

fn trim_panel(ui: &mut egui::Ui, bus: &mut BusStripState) {
    panel_header(ui, "BUS · TRIM", "Trim", &mut bus.trim.enabled);

    theme::card_frame().show(ui, |ui| {
        ui.horizontal(|ui| {
            widgets::Knob::new(&mut bus.trim.gain_db, -24.0..=24.0)
                .label("Trim")
                .unit("dB")
                .diameter(76.0)
                .bipolar(true)
                .enabled(bus.trim.enabled)
                .ui(ui);

            ui.add_space(14.0);
            ui.vertical(|ui| {
                widgets::eyebrow(ui, "Phase");
                ui.add_space(6.0);
                if widgets::chip(ui, "Invert Polarity", bus.trim.polarity_inverted).clicked() {
                    bus.trim.polarity_inverted = !bus.trim.polarity_inverted;
                }
            });
        });
    });
}

// =========================================================================
//  Insert
// =========================================================================

fn insert_panel(ui: &mut egui::Ui, title: &str, stage: &mut crate::model::InsertStage) {
    let eyebrow = format!("CHAIN · {}", title.to_uppercase());
    let mut enabled = stage.enabled;
    panel_header(ui, &eyebrow, title, &mut enabled);
    stage.enabled = enabled;

    theme::card_frame().show(ui, |ui| {
        ui.columns(2, |cols| {
            cols[0].vertical(|ui| {
                widgets::eyebrow(ui, "Insert Label");
                ui.add_space(6.0);
                theme::inset_frame().show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut stage.label)
                            .background_color(egui::Color32::TRANSPARENT)
                            .font(theme::prop(13.0))
                            .text_color(theme::TEXT_PRIMARY)
                            .min_size(Vec2::new(ui.available_width(), 20.0)),
                    );
                });
            });
            cols[1].vertical(|ui| {
                widgets::eyebrow(ui, "Wet / Dry");
                ui.add_space(6.0);
                widgets::Knob::new(&mut stage.mix_percent, 0.0..=100.0)
                    .label("Mix")
                    .unit("%")
                    .diameter(60.0)
                    .enabled(stage.enabled)
                    .ui(ui);
            });
        });
    });
}

// =========================================================================
//  Gate
// =========================================================================

fn gate_panel(ui: &mut egui::Ui, stage: &mut crate::model::GateStage) {
    panel_header(ui, "CHAIN · GATE", "Gate", &mut stage.enabled);

    theme::card_frame().show(ui, |ui| {
        ui.horizontal(|ui| {
            widgets::Knob::new(&mut stage.threshold_db, -60.0..=0.0)
                .label("Threshold")
                .unit("dB")
                .diameter(64.0)
                .enabled(stage.enabled)
                .ui(ui);
            widgets::Knob::new(&mut stage.range_db, 0.0..=60.0)
                .label("Range")
                .unit("dB")
                .diameter(64.0)
                .enabled(stage.enabled)
                .ui(ui);
            widgets::Knob::new(&mut stage.attack_ms, 0.1..=50.0)
                .label("Attack")
                .unit("ms")
                .diameter(64.0)
                .enabled(stage.enabled)
                .ui(ui);
            widgets::Knob::new(&mut stage.hold_ms, 0.0..=500.0)
                .label("Hold")
                .unit("ms")
                .diameter(64.0)
                .enabled(stage.enabled)
                .ui(ui);
            widgets::Knob::new(&mut stage.release_ms, 10.0..=1000.0)
                .label("Release")
                .unit("ms")
                .diameter(64.0)
                .enabled(stage.enabled)
                .ui(ui);
        });
    });
}

// =========================================================================
//  De-Esser
// =========================================================================

fn de_esser_panel(ui: &mut egui::Ui, stage: &mut crate::model::DeEsserStage) {
    panel_header(ui, "CHAIN · DE-ESSER", "De-Esser", &mut stage.enabled);

    theme::card_frame().show(ui, |ui| {
        ui.horizontal(|ui| {
            widgets::Knob::new(&mut stage.frequency_hz, 2_000.0..=14_000.0)
                .label("Frequency")
                .unit("Hz")
                .diameter(68.0)
                .enabled(stage.enabled)
                .ui(ui);
            widgets::Knob::new(&mut stage.threshold_db, -60.0..=0.0)
                .label("Threshold")
                .unit("dB")
                .diameter(68.0)
                .enabled(stage.enabled)
                .ui(ui);
            widgets::Knob::new(&mut stage.amount_percent, 0.0..=100.0)
                .label("Amount")
                .unit("%")
                .diameter(68.0)
                .enabled(stage.enabled)
                .ui(ui);
        });
    });
}

// =========================================================================
//  EQ (with a small response curve)
// =========================================================================

fn eq_panel(ui: &mut egui::Ui, stage: &mut crate::model::EqStage) {
    panel_header(ui, "CHAIN · EQUALISER", "Parametric EQ", &mut stage.enabled);

    theme::card_frame().show(ui, |ui| {
        // Curve preview.
        draw_eq_curve(ui, stage);
        ui.add_space(12.0);

        // HPF chip.
        ui.horizontal(|ui| {
            if widgets::chip(ui, "HPF", stage.high_pass_enabled).clicked() {
                stage.high_pass_enabled = !stage.high_pass_enabled;
            }
            ui.add_space(6.0);
            ui.add_enabled_ui(stage.high_pass_enabled, |ui| {
                widgets::labeled_slider(
                    ui,
                    "HPF Cutoff",
                    &mut stage.high_pass_frequency_hz,
                    20.0..=500.0,
                    "Hz",
                );
            });
        });

        ui.add_space(12.0);
        draw_hairline(ui);
        ui.add_space(10.0);

        // Four bands in a row.
        let stage_enabled = stage.enabled;
        let band_count = stage.bands.len();
        ui.horizontal(|ui| {
            for (i, band) in stage.bands.iter_mut().enumerate() {
                theme::inset_frame().show(ui, |ui| {
                    ui.set_min_width(148.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("Band {}", i + 1))
                                .font(theme::prop(11.5))
                                .color(theme::TEXT_SECONDARY),
                        );
                        ui.with_layout(
                            egui::Layout::right_to_left(egui::Align::Center),
                            |ui| {
                                if widgets::chip(ui, "on", band.enabled).clicked() {
                                    band.enabled = !band.enabled;
                                }
                            },
                        );
                    });
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        widgets::Knob::new(&mut band.gain_db, -18.0..=18.0)
                            .label("Gain")
                            .unit("dB")
                            .bipolar(true)
                            .diameter(46.0)
                            .enabled(band.enabled && stage_enabled)
                            .ui(ui);
                        widgets::Knob::new(&mut band.q, 0.2..=12.0)
                            .label("Q")
                            .diameter(46.0)
                            .enabled(band.enabled && stage_enabled)
                            .ui(ui);
                    });
                    ui.add_space(4.0);
                    widgets::labeled_slider(
                        ui,
                        "Freq",
                        &mut band.frequency_hz,
                        20.0..=20_000.0,
                        "Hz",
                    );
                });
                if i != band_count - 1 {
                    ui.add_space(6.0);
                }
            }
        });
    });
}

fn draw_eq_curve(ui: &mut egui::Ui, stage: &crate::model::EqStage) {
    let avail = ui.available_width();
    let height = 140.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(avail, height), Sense::hover());

    let painter = ui.painter_at(rect);
    painter.rect(
        rect,
        egui::CornerRadius::same(theme::RADIUS_CHIP),
        theme::SURFACE_SUNK,
        Stroke::new(1.0, theme::HAIRLINE),
        egui::StrokeKind::Inside,
    );

    // Horizontal gridlines at +12, +6, 0, -6, -12.
    let db_lines = [-12.0, -6.0, 0.0, 6.0, 12.0];
    for db in db_lines {
        let t = (db + 18.0) / 36.0;
        let y = rect.bottom() - rect.height() * t;
        let color = if db == 0.0 {
            theme::RULE
        } else {
            theme::HAIRLINE
        };
        painter.line_segment(
            [Pos2::new(rect.left() + 6.0, y), Pos2::new(rect.right() - 6.0, y)],
            Stroke::new(1.0, color),
        );
    }

    // Curve: approximate peak responses from the four bands.
    let steps = 240;
    let mut pts = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let x = rect.left() + rect.width() * (i as f32 / steps as f32);
        let freq = 20.0 * 1000f32.powf((i as f32 / steps as f32) * 3.0);
        let mut gain = 0.0_f32;
        for band in &stage.bands {
            if !band.enabled {
                continue;
            }
            let ratio = freq / band.frequency_hz;
            // Rough peaking EQ response.
            let response = band.gain_db
                / (1.0 + (ratio.log10() * band.q * 2.5).powi(2));
            gain += response;
        }
        if stage.high_pass_enabled && freq < stage.high_pass_frequency_hz {
            gain -= (stage.high_pass_frequency_hz / freq).log2() * 12.0;
        }
        let t = ((gain + 18.0) / 36.0).clamp(0.0, 1.0);
        let y = rect.bottom() - rect.height() * t;
        pts.push(Pos2::new(x, y));
    }

    // Fill under curve (subtle).
    let mut fill_pts = pts.clone();
    let zero_y = rect.bottom() - rect.height() * 0.5;
    fill_pts.push(Pos2::new(rect.right(), zero_y));
    fill_pts.push(Pos2::new(rect.left(), zero_y));
    painter.add(egui::Shape::convex_polygon(
        fill_pts,
        Color32::from_rgba_unmultiplied(
            theme::ACCENT.r(),
            theme::ACCENT.g(),
            theme::ACCENT.b(),
            20,
        ),
        Stroke::NONE,
    ));

    // Stroke curve.
    painter.add(egui::Shape::line(
        pts,
        Stroke::new(1.6, theme::ACCENT_GLOW),
    ));

    // Band indicators (small circles).
    for band in &stage.bands {
        if !band.enabled {
            continue;
        }
        let log_norm = (band.frequency_hz / 20.0).log10() / 3.0;
        let x = rect.left() + rect.width() * log_norm.clamp(0.0, 1.0);
        let t = ((band.gain_db + 18.0) / 36.0).clamp(0.0, 1.0);
        let y = rect.bottom() - rect.height() * t;
        painter.circle_filled(Pos2::new(x, y), 4.0, theme::ACCENT);
        painter.circle_stroke(
            Pos2::new(x, y),
            4.0,
            Stroke::new(1.0, theme::ACCENT_GLOW),
        );
    }

    // Frequency ticks.
    for (freq, label) in [
        (100.0_f32, "100"),
        (1000.0, "1k"),
        (10_000.0, "10k"),
    ] {
        let t = (freq / 20.0).log10() / 3.0;
        let x = rect.left() + rect.width() * t;
        painter.text(
            Pos2::new(x, rect.bottom() - 8.0),
            Align2::CENTER_BOTTOM,
            label,
            FontId::new(9.5, egui::FontFamily::Monospace),
            theme::TEXT_MUTED,
        );
    }
}

// =========================================================================
//  Compressor
// =========================================================================

fn comp_panel(ui: &mut egui::Ui, stage: &mut crate::model::CompressorStage) {
    panel_header(ui, "CHAIN · COMPRESSOR", "Compressor", &mut stage.enabled);

    theme::card_frame().show(ui, |ui| {
        ui.horizontal(|ui| {
            // Transfer curve preview.
            draw_comp_curve(ui, stage);
            ui.add_space(14.0);

            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    widgets::Knob::new(&mut stage.threshold_db, -60.0..=0.0)
                        .label("Threshold")
                        .unit("dB")
                        .diameter(58.0)
                        .enabled(stage.enabled)
                        .ui(ui);
                    widgets::Knob::new(&mut stage.ratio, 1.0..=20.0)
                        .label("Ratio")
                        .diameter(58.0)
                        .enabled(stage.enabled)
                        .ui(ui);
                    widgets::Knob::new(&mut stage.knee_db, 0.0..=24.0)
                        .label("Knee")
                        .unit("dB")
                        .diameter(58.0)
                        .enabled(stage.enabled)
                        .ui(ui);
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    widgets::Knob::new(&mut stage.attack_ms, 0.1..=200.0)
                        .label("Attack")
                        .unit("ms")
                        .diameter(58.0)
                        .enabled(stage.enabled)
                        .ui(ui);
                    widgets::Knob::new(&mut stage.release_ms, 10.0..=2_000.0)
                        .label("Release")
                        .unit("ms")
                        .diameter(58.0)
                        .enabled(stage.enabled)
                        .ui(ui);
                    widgets::Knob::new(&mut stage.makeup_gain_db, -12.0..=24.0)
                        .label("Makeup")
                        .unit("dB")
                        .diameter(58.0)
                        .bipolar(true)
                        .enabled(stage.enabled)
                        .ui(ui);
                    widgets::Knob::new(&mut stage.mix_percent, 0.0..=100.0)
                        .label("Mix")
                        .unit("%")
                        .diameter(58.0)
                        .enabled(stage.enabled)
                        .ui(ui);
                });
            });
        });
    });
}

fn draw_comp_curve(ui: &mut egui::Ui, stage: &crate::model::CompressorStage) {
    let size = Vec2::new(200.0, 200.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter_at(rect);

    painter.rect(
        rect,
        egui::CornerRadius::same(theme::RADIUS_CHIP),
        theme::SURFACE_SUNK,
        Stroke::new(1.0, theme::HAIRLINE),
        egui::StrokeKind::Inside,
    );

    // Grid.
    for i in 1..5 {
        let t = i as f32 / 5.0;
        let x = rect.left() + rect.width() * t;
        let y = rect.bottom() - rect.height() * t;
        painter.line_segment(
            [Pos2::new(x, rect.top() + 4.0), Pos2::new(x, rect.bottom() - 4.0)],
            Stroke::new(1.0, theme::HAIRLINE),
        );
        painter.line_segment(
            [Pos2::new(rect.left() + 4.0, y), Pos2::new(rect.right() - 4.0, y)],
            Stroke::new(1.0, theme::HAIRLINE),
        );
    }

    // Diagonal reference.
    painter.line_segment(
        [rect.left_bottom(), rect.right_top()],
        Stroke::new(1.0, theme::RULE),
    );

    // Compressor transfer: for input level I in -60..0 dB, output =
    // if I < thresh: I; else thresh + (I - thresh)/ratio (with soft knee).
    let steps = 160;
    let mut pts = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let inp_db = -60.0 + 60.0 * (i as f32 / steps as f32);
        let out_db = comp_transfer(inp_db, stage.threshold_db, stage.ratio, stage.knee_db)
            + stage.makeup_gain_db;
        let tx = (inp_db + 60.0) / 60.0;
        let ty = (out_db + 60.0) / 60.0;
        let x = rect.left() + rect.width() * tx;
        let y = rect.bottom() - rect.height() * ty.clamp(0.0, 1.0);
        pts.push(Pos2::new(x, y));
    }
    painter.add(egui::Shape::line(pts, Stroke::new(1.6, theme::ACCENT_GLOW)));
}

fn comp_transfer(input_db: f32, thresh: f32, ratio: f32, knee: f32) -> f32 {
    let knee_half = knee / 2.0;
    if input_db < thresh - knee_half {
        input_db
    } else if input_db > thresh + knee_half {
        thresh + (input_db - thresh) / ratio
    } else {
        let x = input_db - (thresh - knee_half);
        let k_width = knee.max(0.0001);
        let slope = 1.0 / ratio;
        // Smoothstep blend.
        let t = (x / k_width).clamp(0.0, 1.0);
        let blend = t * t * (3.0 - 2.0 * t);
        let linear = input_db;
        let compressed = thresh + (input_db - thresh) / ratio;
        let _ = (slope, linear);
        linear * (1.0 - blend) + compressed * blend
    }
}

// =========================================================================
//  Pan
// =========================================================================

fn pan_panel(ui: &mut egui::Ui, mode: StripMode, stage: &mut crate::model::PanStage) {
    panel_header(ui, "CHAIN · PAN", "Pan", &mut stage.enabled);

    let control_label = stage.control_label(mode);
    let stage_enabled = stage.enabled;
    theme::card_frame().show(ui, |ui| {
        ui.horizontal(|ui| {
            widgets::Knob::new(&mut stage.position, -100.0..=100.0)
                .label(control_label)
                .unit("%")
                .diameter(96.0)
                .bipolar(true)
                .enabled(stage_enabled)
                .ui(ui);
            ui.add_space(18.0);
            ui.vertical(|ui| {
                widgets::eyebrow(ui, "Position");
                ui.add_space(6.0);
                draw_pan_bar(ui, stage.position);
            });
        });
    });
}

fn draw_pan_bar(ui: &mut egui::Ui, pos: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(340.0, 30.0), Sense::hover());
    ui.painter().rect(
        rect,
        egui::CornerRadius::same(theme::RADIUS_CHIP),
        theme::SURFACE_SUNK,
        Stroke::new(1.0, theme::HAIRLINE),
        egui::StrokeKind::Inside,
    );
    // L/C/R marks.
    for (frac, label) in [(0.0, "L"), (0.5, "C"), (1.0, "R")] {
        let x = rect.left() + rect.width() * frac;
        ui.painter().text(
            Pos2::new(x, rect.center().y),
            Align2::CENTER_CENTER,
            label,
            FontId::new(10.0, egui::FontFamily::Monospace),
            theme::TEXT_MUTED,
        );
    }
    // Indicator.
    let t = ((pos + 100.0) / 200.0).clamp(0.0, 1.0);
    let x = rect.left() + rect.width() * t;
    ui.painter().line_segment(
        [
            Pos2::new(x, rect.top() + 3.0),
            Pos2::new(x, rect.bottom() - 3.0),
        ],
        Stroke::new(2.0, theme::ACCENT),
    );
}

// =========================================================================
//  Volume
// =========================================================================

fn volume_panel(ui: &mut egui::Ui, stage: &mut crate::model::VolumeStage) {
    panel_header(ui, "CHAIN · OUTPUT", "Volume", &mut stage.enabled);

    theme::card_frame().show(ui, |ui| {
        ui.horizontal(|ui| {
            let fader_size = Vec2::new(68.0, 260.0);
            widgets::vertical_fader(ui, fader_size, &mut stage.level_db, stage.enabled);

            ui.add_space(14.0);
            ui.vertical(|ui| {
                widgets::eyebrow(ui, "Level");
                ui.add_space(6.0);
                widgets::readout(ui, "FADER", &format!("{} dB", widgets::readout_text(stage.level_db)));
                ui.add_space(8.0);
                widgets::readout(
                    ui,
                    "HEADROOM",
                    &format!("{:>4.1} dB", VolumeStage::MAX_DB - stage.level_db),
                );
                ui.add_space(10.0);
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new("UNITY (0 dB)")
                                .font(theme::prop(10.5))
                                .color(theme::TEXT_PRIMARY),
                        )
                        .fill(theme::SURFACE_2)
                        .stroke(Stroke::new(1.0, theme::HAIRLINE)),
                    )
                    .clicked()
                {
                    stage.level_db = 0.0;
                }
            });
        });
    });
}

// =========================================================================
//  Routing (channel → bus assignments)
// =========================================================================

fn routing_panel(
    ui: &mut egui::Ui,
    ch: &mut ChannelStripState,
    bus_summaries: &[(crate::model::BusId, String)],
) {
    let mut dummy_enabled = true;
    panel_header(ui, "CHANNEL · ROUTING", "Bus Assignments", &mut dummy_enabled);

    theme::card_frame().show(ui, |ui| {
        ui.label(
            RichText::new("Select one or more destination busses for this channel.")
                .color(theme::TEXT_MUTED)
                .size(11.0),
        );
        ui.add_space(10.0);

        // A 4-column grid of bus chips.
        let cols = 4;
        let mut i = 0;
        egui::Grid::new("bus_matrix")
            .num_columns(cols)
            .spacing([10.0, 8.0])
            .show(ui, |ui| {
                for (bus_id, label) in bus_summaries {
                    let assigned = ch.assigned_bus_ids.contains(bus_id);
                    if widgets::chip(ui, label, assigned).clicked() {
                        if assigned {
                            ch.assigned_bus_ids.retain(|id| id != bus_id);
                        } else {
                            ch.assigned_bus_ids.push(*bus_id);
                        }
                    }
                    i += 1;
                    if i % cols == 0 {
                        ui.end_row();
                    }
                }
            });
    });
}
