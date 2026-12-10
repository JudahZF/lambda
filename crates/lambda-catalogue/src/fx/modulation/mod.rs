//! Chorus, flanger and phaser, and the facts that they share.

pub mod chorus;
pub mod flanger;
pub mod phaser;

/// A high cut at this value bypasses the low-pass.
pub const HIGH_CUT_OFF_HZ: f32 = 20_000.0;
/// The shapes of a periodic LFO.
pub const SHAPES: &[&str] = &["Sine", "Triangle"];
