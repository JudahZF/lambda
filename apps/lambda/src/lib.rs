//! Desktop adapters between the web/Tauri operator UI and its engines: the local
//! host and remote engines through `lambda-client`, and Tunnel routing.

pub mod connector;
pub mod link;
pub mod network;
