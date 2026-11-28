//! Lambda web client: the operator UI (`lambda-ui`) in a browser. The
//! engine serves this build on its control port (`lambda-engine serve
//! --web DIR`), and the page connects back to the same origin over
//! `wss://`. See "Web client" in `docs/remote-control.md`.
//!
//! Build it for `wasm32-unknown-unknown` and run `wasm-bindgen --target
//! web` on the result (`nix build .#lambda-web`). `wasm-bindgen` runs
//! `main` when the page loads.

#[cfg(target_arch = "wasm32")]
mod connector;
#[cfg(target_arch = "wasm32")]
mod files;
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod heartbeat;
#[cfg(target_arch = "wasm32")]
mod link;
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod pairing;
#[cfg(target_arch = "wasm32")]
mod store;

#[cfg(target_arch = "wasm32")]
fn main() {
    use lambda_ui::screens::personal::{groups_from_text, groups_text};
    use lambda_ui::{Connector, LambdaApp, Screen};
    use wasm_bindgen::JsCast;

    /// The UI in the browser's frame loop, and the touch mode, the display
    /// scale and the personal mix's groups (as text) that the browser keeps.
    struct WebApp(
        LambdaApp,
        lambda_ui::TouchMode,
        lambda_ui::DisplayScale,
        String,
    );

    impl eframe::App for WebApp {
        fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
            self.0.frame(ui);
            let mode = self.0.touch_mode();
            if mode != self.1 {
                self.1 = mode;
                store::save_touch(mode);
            }
            let scale = self.0.display_scale();
            if scale != self.2 {
                self.2 = scale;
                store::save_scale(scale);
            }
            let groups = groups_text(self.0.send_groups());
            if groups != self.3 {
                store::save_groups(&groups);
                self.3 = groups;
            }
        }
    }

    let Some(window) = web_sys::window() else {
        return;
    };
    let host = window.location().host().unwrap_or_default();
    // A tablet or a phone starts in touch sizes, before its first touch.
    let touch_device = window.navigator().max_touch_points() > 0;
    let touch = store::load_touch().unwrap_or_default();
    let scale = store::load_scale().unwrap_or_default();
    let groups = store::load_groups();
    let Some(canvas) = window
        .document()
        .and_then(|document| document.get_element_by_id("lambda"))
        .and_then(|element| element.dyn_into::<web_sys::HtmlCanvasElement>().ok())
    else {
        return;
    };
    wasm_bindgen_futures::spawn_local(async move {
        let started = eframe::WebRunner::new()
            .start(
                canvas,
                eframe::WebOptions::default(),
                Box::new(move |creation| {
                    let ctx = creation.egui_ctx.clone();
                    let mut connector = connector::WebConnector::new(ctx, host.clone());
                    // Without a token the operator pairs on the Connect screen first.
                    let paired = store::load(&host).is_some();
                    let link: Box<dyn lambda_ui::EngineLink> = if paired {
                        connector.connect(&host, None)
                    } else {
                        Box::new(link::NoEngine)
                    };
                    let mut app = LambdaApp::new(&creation.egui_ctx, link, None)
                        .with_connector(Box::new(connector))
                        .with_files(Box::new(files::WebFiles::new(creation.egui_ctx.clone())));
                    let view = app.view_mut();
                    view.touch = touch;
                    view.scale = scale;
                    view.touched = touch_device;
                    view.personal.groups = groups_from_text(&groups);
                    if !paired {
                        view.screen = Screen::Connect;
                    }
                    view.connect.address.clone_from(&host);
                    view.connect.current = Some(host);
                    Ok(Box::new(WebApp(app, touch, scale, groups)))
                }),
            )
            .await;
        if let Err(error) = started {
            web_sys::console::error_1(&error);
        }
    });
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    eprintln!("lambda-web runs in a browser: build it for wasm32-unknown-unknown.");
}
