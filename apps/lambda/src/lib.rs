//! Desktop adapters between the web/Tauri operator UI and its engines: the local
//! host and remote engines through `lambda-client`, Tunnel routing, and native
//! file dialogs.

pub mod connector;
pub mod files;
pub mod link;
pub mod network;
