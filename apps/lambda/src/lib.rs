//! Desktop adapters between the operator UI and its engines: the local host
//! and remote engines through `lambda-client`, and the operator's files.

pub mod connector;
pub mod files;
pub mod link;
pub mod network;
