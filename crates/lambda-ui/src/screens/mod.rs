//! The screens and the parts they share.
//!
//! Each screen module has `pub fn show(ui: &mut Ui, cx: &mut Cx<'_>)`.
//! [`overlay`] draws the open popover; [`library`] the preset library
//! popovers; [`notice`] the banners; [`names`] the name bar under every
//! screen; [`softkeys`] the soft key bar over it and its editor;
//! [`signals`] the generator and talkback controls, popovers and states;
//! [`inserts`] the insert menu and the drag of an FX; [`preamp`] the
//! remote preamp part of the strip page and the mixer column.

pub mod connect;
pub mod editor;
pub mod fx;
pub mod inserts;
pub mod library;
pub mod loudness;
pub mod meters;
pub mod mixer;
pub mod names;
pub mod network;
pub mod notice;
pub mod object;
pub mod overlay;
pub mod patch;
pub mod plugin;
pub mod preamp;
pub mod routing;
pub mod scenes;
pub mod setup;
pub mod signals;
pub mod softkeys;
pub mod strip;
pub mod surround;
