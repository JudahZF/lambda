//! Lambda DSP kernels.
//!
//! - [`FxKind`] lists the FX kinds, with wire codes and parameters;
//!   [`FxFamily`] groups them for views and pickers. Both are in
//!   `lambda-catalogue`, which this crate re-exports; [`FxLatency`] adds the
//!   kernel latency of each kind.
//! - [`Kernel`] is the contract for one kernel. [`Fx`] holds an instance of
//!   any FX kind; [`base::Base`] is the base strip kernel.
//! - [`Response`] and [`Transfer`] are the settled frequency response and
//!   static transfer curve of a filter or dynamics kind, for views.
//!   [`FxKind::meters`] describes the meter values that a kernel publishes
//!   for views ([`Fx::meters`]).
//! - Shared helpers: [`SampleRate`], [`Width`], [`KernelConfig`],
//!   [`Smoother`], [`db_to_gain`], [`gain_to_db`], [`flush_subnormal`].
//! - [`preamp_model::PreampModel`] is the colour stage of a channel strip
//!   (`spec/dsp/preamp_model.md`).
//! - [`generator::Generator`] is the signal generator: sine, white or pink
//!   noise.
//! - [`automix::Member`] and [`automix::Sum`] are the gain-sharing
//!   automixer of a group of channels (`spec/dsp/automix.md`).
//! - [`loudness::Loudness`], [`true_peak::TruePeak`] and
//!   [`correlation::Correlation`] are the meters of the metered taps, for the
//!   control thread (`spec/dsp/meters.md`).
//!
//! `spec/dsp/` is the written contract for every kernel. Units, buffers and
//! real-time rules follow `docs/architecture.md` sections 3 and 4.

// Tests print measured values. `clippy.toml` forbids printing in the kernels.
#![cfg_attr(test, allow(clippy::disallowed_macros))]

pub mod automix;
pub mod base;
pub mod correlation;
mod curve;
pub mod fx;
pub mod generator;
mod kernel;
pub mod loudness;
mod math;
mod pan_law;
pub mod preamp_model;
mod smooth;
pub mod surround;
pub mod true_peak;

pub use curve::{Response, Transfer};
pub use fx::{Fx, FxLatency};
pub use kernel::{Kernel, KernelConfig, MAX_BLOCK_FRAMES};
pub use lambda_catalogue::{
    BusFormat, FxFamily, FxKind, MAX_BUS_CHANNELS, MAX_METERS, MeterDesc, MeterId, MeterRead,
    ParamDesc, ParamGroup, ParamId, ParamKind, SampleRate, Taper, Unit, UnknownFxKind,
    UnsupportedRate, Width,
};
pub use math::{SUBNORMAL_FLOOR, db_to_gain, flush_subnormal, gain_to_db};
pub use smooth::{Blend, Crossfade, PARAM_RAMP_MS, Smoother};
