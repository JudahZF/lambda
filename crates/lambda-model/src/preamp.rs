//! Remote preamps: the analogue gain, pad, phantom power and high-pass
//! filter of a physical input.
//!
//! A preamp names a physical input ([`PreampTarget`]), not a channel and
//! not an engine I/O channel: one input can feed many channels, and the
//! settings follow the socket when a route changes. At most one preamp
//! names a target. No engine runs a preamp; the host pushes its values to
//! the device when this engine owns the target. A preamp whose device is
//! away, or whose target no backend knows, stays in the show with its
//! values.
//!
//! The model keeps a value in a wide range ([`range`]). The device clamps
//! it to what it offers and reports the true value; the show keeps the
//! value that the operator set.
//!
//! Scenes store and recall gain and pad only, in the parameter group
//! [`ParamGroup::Preamps`](crate::ParamGroup::Preamps), which belongs to
//! no strip. Phantom power and the high-pass filter are never in a scene.

use minicbor::{Decode, Encode};

use crate::edit::Edit;
use crate::error::ModelError;
use crate::id::{ObjectRef, PreampId};
use crate::param::ParamGroup;
use crate::scene::{GroupSet, RecallScope, Scene, ScopeRule, StripSet};
use crate::show::Show;

/// The value ranges that the model accepts. A device offers less.
pub mod range {
    use std::ops::RangeInclusive;

    /// Preamp gain, dB.
    pub const GAIN_DB: RangeInclusive<f32> = -30.0..=90.0;
    /// Preamp high-pass frequency, Hz.
    pub const HIGH_PASS_HZ: RangeInclusive<f32> = 10.0..=1000.0;
}

/// A physical input with a preamp. CDDL `preamp-target`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Encode, Decode)]
#[cbor(flat)]
pub enum PreampTarget {
    /// An input of a Tunnel endpoint, for example a Phonon stage box.
    #[n(0)]
    Tunnel {
        /// The Tunnel endpoint ID.
        #[cbor(n(0), with = "minicbor::bytes")]
        endpoint: [u8; 16],
        /// The 0-based input of the endpoint.
        #[n(1)]
        input: u16,
    },
    /// An input of a local audio device.
    #[n(1)]
    Local {
        /// The stable device UID, as in `ClockSource::Local`.
        #[n(0)]
        device: String,
        /// The 0-based input of the device.
        #[n(1)]
        input: u16,
    },
}

/// The values of a preamp. CDDL `preamp-values`.
#[derive(Clone, Copy, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct PreampValues {
    /// Key 0: the gain in dB (see [`range::GAIN_DB`]).
    #[cbor(n(0), with = "crate::cbor::float")]
    pub gain_db: f32,
    /// Key 1: true while the pad is in.
    #[n(1)]
    pub pad: bool,
    /// Key 2: true while phantom power is on.
    #[n(2)]
    pub phantom: bool,
    /// Key 3: the high-pass frequency in Hz (see [`range::HIGH_PASS_HZ`]).
    /// Absent: off.
    #[cbor(n(3), with = "crate::cbor::float_or_nil")]
    pub high_pass_hz: Option<f32>,
}

impl Default for PreampValues {
    /// The safe state, as a device boots: no gain, pad in, phantom off,
    /// high-pass off.
    fn default() -> Self {
        Self {
            gain_db: 0.0,
            pad: true,
            phantom: false,
            high_pass_hz: None,
        }
    }
}

impl PreampValues {
    /// The values with `value` set.
    #[must_use]
    pub const fn with(mut self, value: PreampValue) -> Self {
        match value {
            PreampValue::Gain(db) => self.gain_db = db,
            PreampValue::Pad(on) => self.pad = on,
            PreampValue::Phantom(on) => self.phantom = on,
            PreampValue::HighPass(hz) => self.high_pass_hz = hz,
        }
        self
    }

    /// Each value, in the order that a device gets them: phantom power
    /// last, so it never comes on before the gain and the pad are safe.
    pub const fn in_push_order(self) -> [PreampValue; 4] {
        [
            PreampValue::Gain(self.gain_db),
            PreampValue::Pad(self.pad),
            PreampValue::HighPass(self.high_pass_hz),
            PreampValue::Phantom(self.phantom),
        ]
    }
}

/// One value of a preamp. CDDL `preamp-value`.
#[derive(Clone, Copy, Debug, PartialEq, Encode, Decode)]
#[cbor(flat)]
pub enum PreampValue {
    /// The gain in dB.
    #[n(0)]
    Gain(#[cbor(n(0), with = "crate::cbor::float")] f32),
    /// The pad.
    #[n(1)]
    Pad(#[n(0)] bool),
    /// Phantom power.
    #[n(2)]
    Phantom(#[n(0)] bool),
    /// The high-pass frequency in Hz, or off.
    #[n(3)]
    HighPass(#[cbor(n(0), with = "crate::cbor::float_or_nil")] Option<f32>),
}

/// A preamp of the show. CDDL `preamp`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct Preamp {
    /// Key 0: the ID.
    #[n(0)]
    pub id: PreampId,
    /// Key 1: the physical input. At most one preamp per target.
    #[n(1)]
    pub target: PreampTarget,
    /// Key 2: the values that the owner pushes.
    #[n(2)]
    pub values: PreampValues,
}

/// The gain and pad of one preamp in a scene. CDDL `preamp-setting`.
#[derive(Clone, Copy, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct PreampSetting {
    /// Key 0: the preamp.
    #[n(0)]
    pub preamp: PreampId,
    /// Key 1: the gain in dB.
    #[cbor(n(1), with = "crate::cbor::float")]
    pub gain_db: f32,
    /// Key 2: the pad.
    #[n(2)]
    pub pad: bool,
}

impl RecallScope {
    /// True if a rule for every strip holds [`ParamGroup::Preamps`]:
    /// preamps belong to no strip.
    pub fn holds_preamps(&self) -> bool {
        self.0
            .iter()
            .any(|rule| rule.strips == StripSet::All && rule.groups.contains(ParamGroup::Preamps))
    }

    /// The recall safes of a new show: every preamp is safe.
    pub fn new_show_safes() -> Self {
        Self(vec![ScopeRule {
            strips: StripSet::All,
            groups: GroupSet::EMPTY.with(ParamGroup::Preamps),
        }])
    }
}

impl Show {
    /// The preamp with `id`.
    ///
    /// # Errors
    ///
    /// [`ModelError::NotFound`].
    pub fn preamp(&self, id: PreampId) -> Result<&Preamp, ModelError> {
        self.preamps
            .iter()
            .find(|preamp| preamp.id == id)
            .ok_or(ModelError::NotFound(ObjectRef::Preamp(id)))
    }

    /// The preamp that names `target`, if any.
    pub fn preamp_for(&self, target: &PreampTarget) -> Option<&Preamp> {
        self.preamps.iter().find(|preamp| preamp.target == *target)
    }

    /// The gain and pad of every preamp, if `scope` holds preamps.
    pub fn capture_preamps(&self, scope: &RecallScope) -> Vec<PreampSetting> {
        if !scope.holds_preamps() {
            return Vec::new();
        }
        self.preamps
            .iter()
            .map(|preamp| PreampSetting {
                preamp: preamp.id,
                gain_db: preamp.values.gain_db,
                pad: preamp.values.pad,
            })
            .collect()
    }

    /// The edits that recall the preamp values of `scene`: a gain or pad
    /// that differs from the show's, when the scene's scope holds preamps
    /// and the recall safes do not. A preamp that no longer exists is
    /// skipped. Phantom power and the high-pass filter never change.
    pub fn plan_preamp_recall(&self, scene: &Scene) -> Vec<Edit> {
        if !scene.scope.holds_preamps() || self.safes.holds_preamps() {
            return Vec::new();
        }
        let mut edits = Vec::new();
        for setting in &scene.preamps {
            let Ok(preamp) = self.preamp(setting.preamp) else {
                continue;
            };
            let changes = [
                (preamp.values.gain_db.to_bits() != setting.gain_db.to_bits())
                    .then_some(PreampValue::Gain(setting.gain_db)),
                (preamp.values.pad != setting.pad).then_some(PreampValue::Pad(setting.pad)),
            ];
            edits.extend(changes.into_iter().flatten().map(|value| Edit::SetPreamp {
                preamp: preamp.id,
                value,
            }));
        }
        edits
    }

    /// Sets one value of a preamp.
    pub(crate) fn set_preamp(
        &mut self,
        id: PreampId,
        value: PreampValue,
    ) -> Result<(), ModelError> {
        let preamp = self
            .preamps
            .iter_mut()
            .find(|preamp| preamp.id == id)
            .ok_or(ModelError::NotFound(ObjectRef::Preamp(id)))?;
        preamp.values = preamp.values.with(value);
        Ok(())
    }

    /// Removes a preamp and its values in every scene.
    pub(crate) fn remove_preamp(&mut self, id: PreampId) -> Result<(), ModelError> {
        let index = self
            .preamps
            .iter()
            .position(|preamp| preamp.id == id)
            .ok_or(ModelError::NotFound(ObjectRef::Preamp(id)))?;
        self.preamps.remove(index);
        for scene in &mut self.scenes {
            scene.preamps.retain(|setting| setting.preamp != id);
        }
        Ok(())
    }

    /// Each preamp names its own target and has values in range; each
    /// scene names each preamp at most once, and only preamps that exist.
    pub(crate) fn check_preamps(&self) -> Result<(), ModelError> {
        for (index, preamp) in self.preamps.iter().enumerate() {
            if self.preamps[..index]
                .iter()
                .any(|other| other.target == preamp.target)
            {
                return Err(ModelError::PreampTarget(preamp.id));
            }
            let values = preamp.values;
            let high_pass = values
                .high_pass_hz
                .is_none_or(|hz| range::HIGH_PASS_HZ.contains(&hz));
            if !range::GAIN_DB.contains(&values.gain_db) || !high_pass {
                return Err(ModelError::PreampRange(preamp.id));
            }
        }
        for scene in &self.scenes {
            for (index, setting) in scene.preamps.iter().enumerate() {
                let from = ObjectRef::Scene(scene.id);
                let preamp = self
                    .preamp(setting.preamp)
                    .map_err(|_| ModelError::Dangling {
                        from,
                        to: ObjectRef::Preamp(setting.preamp),
                    })?;
                if scene.preamps[..index]
                    .iter()
                    .any(|other| other.preamp == setting.preamp)
                {
                    return Err(ModelError::DuplicateId(ObjectRef::Preamp(preamp.id)));
                }
                if !range::GAIN_DB.contains(&setting.gain_db) {
                    return Err(ModelError::PreampRange(preamp.id));
                }
            }
        }
        Ok(())
    }
}
