use eframe::egui;

use crate::model::ConsoleState;
use crate::ui::{mixer, stage_editor, theme, toolbar};

pub struct ConsoleEditorApp {
    console: ConsoleState,
}

impl ConsoleEditorApp {
    pub fn new(creation_context: &eframe::CreationContext<'_>) -> Self {
        theme::apply(&creation_context.egui_ctx);
        Self::default()
    }

    pub fn console(&self) -> &ConsoleState {
        &self.console
    }

    pub fn console_mut(&mut self) -> &mut ConsoleState {
        &mut self.console
    }
}

impl Default for ConsoleEditorApp {
    fn default() -> Self {
        Self {
            console: ConsoleState::default(),
        }
    }
}

impl eframe::App for ConsoleEditorApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // Top toolbar — fixed height.
        egui::Panel::top("toolbar")
            .resizable(false)
            .min_size(theme::TOPBAR_HEIGHT)
            .max_size(theme::TOPBAR_HEIGHT)
            .show_inside(ui, |ui| {
                toolbar::show(ui, &mut self.console);
            });

        // Bottom mini-mixer — resizable within sensible bounds.
        egui::Panel::bottom("mini_mixer")
            .resizable(true)
            .default_size(320.0)
            .min_size(260.0)
            .max_size(480.0)
            .show_inside(ui, |ui| {
                mixer::show(ui, &mut self.console);
            });

        // Central: tabbed stage editor.
        egui::CentralPanel::default().show_inside(ui, |ui| {
            stage_editor::show(ui, &mut self.console);
        });
    }
}
