//! The Lambda FX catalogue: the facts about each FX kind that the show
//! model, the protocol, remote clients and the DSP kernels share. It has no
//! DSP; `lambda-dsp` holds the kernels.
//!
//! - [`FxKind`] lists the FX kinds, with wire codes, names and families
//!   ([`FxFamily`]); [`FxKind::params`] and [`FxKind::meters`] give their
//!   parameter and meter descriptors.
//! - [`ParamDesc`] and [`MeterDesc`] describe one parameter or meter value.
//! - [`SampleRate`], [`Width`] and [`BusFormat`] are the system rate, the
//!   width of a strip or FX instance and the format of a bus.
//! - [`base`], [`generator`], [`preamp_model`] and [`automix`] hold the
//!   descriptors and ranges of the parts of a strip that are not FX kinds.
//!
//! `spec/dsp/` is the written contract for every kind.

pub mod audio;
pub mod automix;
pub mod base;
pub mod fx;
pub mod generator;
mod kind;
mod meter;
mod param;
pub mod preamp_model;
pub mod surround;

pub use audio::{SampleRate, UnsupportedRate, Width};
pub use kind::{FxFamily, FxKind, UnknownFxKind};
pub use meter::{MAX_METERS, MeterDesc, MeterId, MeterRead};
pub use param::{ParamDesc, ParamGroup, ParamId, ParamKind, Taper, Unit};
pub use surround::{BusFormat, MAX_BUS_CHANNELS};
