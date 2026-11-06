//! The Connect screen's view of the browser: the engine that served the
//! page, and the engines with a saved token. The page's security policy
//! lets it connect only to its own origin.

use lambda_ui::{Connector, EngineLink, FoundEngine, PairingCode, SavedEngine};

use crate::link::{NoEngine, WebLink};
use crate::store;

pub struct WebConnector {
    ctx: egui::Context,
    /// `host:port` of the page.
    host: String,
}

impl WebConnector {
    pub const fn new(ctx: egui::Context, host: String) -> Self {
        Self { ctx, host }
    }
}

impl Connector for WebConnector {
    fn found(&mut self) -> Vec<FoundEngine> {
        vec![FoundEngine {
            name: "The engine of this page".into(),
            address: self.host.clone(),
        }]
    }

    fn saved(&self) -> Vec<SavedEngine> {
        store::saved()
            .into_iter()
            .map(|address| SavedEngine {
                name: address.clone(),
                address,
            })
            .collect()
    }

    fn connect(&mut self, address: &str, code: Option<PairingCode>) -> Box<dyn EngineLink> {
        Box::new(WebLink::open(&self.ctx, address.trim(), code))
    }

    fn local(&mut self) -> Box<dyn EngineLink> {
        Box::new(NoEngine)
    }

    fn has_local(&self) -> bool {
        false
    }

    fn forget(&mut self, address: &str) {
        store::forget(address);
    }
}
