use eframe::egui;
use lambda_ui::ConsoleEditorApp;

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Lambda")
            .with_inner_size([1600.0, 920.0])
            .with_min_inner_size([1200.0, 720.0]),
        ..Default::default()
    };

    eframe::run_native(
        "Lambda",
        options,
        Box::new(|creation_context| Ok(Box::new(ConsoleEditorApp::new(creation_context)))),
    )
}
