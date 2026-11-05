//! The screens and the parts they share.
//!
//! Each screen module has `pub fn show(ui: &mut Ui, cx: &mut Cx<'_>)`.
//! [`overlay`] draws the open popover; [`notice`] the fault line.

pub mod connect;
pub mod editor;
pub mod fx;
pub mod mixer;
pub mod network;
pub mod notice;
pub mod overlay;
pub mod patch;
pub mod plugin;
pub mod scenes;
pub mod setup;
pub mod strip;
