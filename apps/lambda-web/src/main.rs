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
mod link;
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod pairing;
#[cfg(target_arch = "wasm32")]
mod store;

#[cfg(target_arch = "wasm32")]
fn main() {
    use lambda_ui::{Connector, LambdaApp, Screen};
    use wasm_bindgen::JsCast;

    /// The UI in the browser's frame loop.
    struct WebApp(LambdaApp);

    impl eframe::App for WebApp {
        fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
            self.0.frame(ui);
        }
    }

    let Some(window) = web_sys::window() else {
        return;
    };
    let host = window.location().host().unwrap_or_default();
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
                        .with_connector(Box::new(connector));
                    let view = app.view_mut();
                    if !paired {
                        view.screen = Screen::Connect;
                    }
                    view.connect.address.clone_from(&host);
                    view.connect.current = Some(host);
                    Ok(Box::new(WebApp(app)))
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
