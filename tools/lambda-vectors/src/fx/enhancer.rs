//! Vector points for `TransientShaper`, `BassEnhancer`. See the specs named in `render`.

use lambda_dsp::{FxKind, SampleRate, Width};

use super::AutomationPoint;
use crate::{
    Error,
    data::{Case, Check},
};

/// The named parameter points. The first point gets every stimulus family.
pub(super) fn points(kind: FxKind) -> Vec<(&'static str, Vec<(u16, f32)>)> {
    match kind {
        FxKind::TransientShaper | FxKind::BassEnhancer => vec![("defaults", vec![])],
        _ => Vec::new(),
    }
}

/// The checks for a case at `changes`.
pub(super) fn checks(_kind: FxKind, _changes: &[(u16, f32)]) -> Vec<Check> {
    Vec::new()
}

/// Extra cases beyond the named points.
#[allow(clippy::unnecessary_wraps, reason = "stub until the kernel lands")]
pub(super) fn special_cases(
    _kind: FxKind,
    _rate: SampleRate,
    _width: Width,
    _cases: &mut Vec<Case>,
) -> Result<(), Error> {
    Ok(())
}

/// The live-automation case, if the kind has one.
pub(super) fn automation(_kind: FxKind) -> Option<AutomationPoint> {
    None
}
