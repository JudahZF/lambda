//! Scene actions: what a recall of a scene does besides its values, on the
//! engine in control.
//!
//! An action (`Scene::actions`) is a soft key action that sets a state:
//! set a parameter to a value that is not a number (a switch or a mute on
//! or off, a source side, a tap, a solo), clear every solo, or put every
//! channel on source A or B. An action never sets a level: a scene stores
//! levels itself, in its scope and with its ramp. Nor does it turn on a
//! live switch that only a holder may keep on ([`needs_holder`]: talkback,
//! the signal generator, solo in place), and it changes no recall-safe
//! control. The actions of a
//! scene are a small program with an exact meaning: they run in order
//! against the show as the earlier actions left it, each names its target,
//! and a scene holds at most one action for each target
//! ([`action_target`]), so no two actions of a scene oppose. An action
//! whose value already holds changes nothing. So a second recall of the
//! scene, or a step back and forth, gives the same show. A toggle cannot be
//! an action: it flips on each recall. A scene recall or step cannot be one
//! (no loop), nor can a key of a surface (mix, spill, lock), which has no
//! surface on the engine, nor soundcheck, which changes what a recall does.
//! A show from before these rules may hold a toggle or two actions for one
//! target; it loads without the toggle, and with the last action of each
//! target (`decode_show`), as a recall ran them.
//!
//! A send (`Scene::sends`) is a MIDI message on a named MIDI output of the
//! host, or an OSC message to a named target of the show
//! ([`Show::osc_targets`]). The host of the engine in control sends it once
//! after the commit; a port or target that it cannot reach gives the recall
//! fault, not a refusal of the recall.
//!
//! The actions commit in the recall's own change, at its start, with the
//! gang fan-out and the solo rule that a client's set gets; the sends go
//! after the commit. Neither is in the recall's undo record: an Undo does
//! not take them back and runs none. An engine that follows applies the
//! recall's change as it comes, and sends nothing.

use std::net::IpAddr;
use std::num::NonZeroU16;

use minicbor::{Decode, Encode};

use crate::control::{MidiAction, MidiChannel, U7};
use crate::cue::CueId;
use crate::error::ModelError;
use crate::param::{ChannelParam, CueParam, ParamRef, ParamSet, ParamValue};
use crate::scene::{MAX_SCENE_ACTIONS, Scene};
use crate::show::Show;
use crate::signals::{GeneratorParam, TalkbackParam};
use crate::softkey::SoftKeyAction;
use crate::validate::MAX_TEXT_BYTES;

/// The most OSC targets of a show.
pub const MAX_OSC_TARGETS: usize = 16;

/// The most arguments of one OSC send.
pub const MAX_OSC_ARGS: usize = 8;

/// True if setting `target` to `value` turns on a live switch that only a
/// holder may keep on, so no scene may: talkback on (it opens a microphone
/// to the performers until its holder lets go), the signal generator on
/// (it plays a test tone into the mix until someone stops it), and arming
/// solo in place (it mutes the whole mix but the solos until its holder
/// disarms it).
pub const fn needs_holder(target: &ParamRef, value: &ParamValue) -> bool {
    matches!(value, ParamValue::Switch(true))
        && matches!(
            target,
            ParamRef::Talkback(TalkbackParam::On)
                | ParamRef::Generator(GeneratorParam::On)
                | ParamRef::Cue(CueParam::SoloInPlace)
                | ParamRef::CueB(CueParam::SoloInPlace)
        )
}

/// True if a scene can run `action` with its recall: it sets a state that
/// is not a number (module documentation) and turns on no switch that
/// needs a holder ([`needs_holder`]). Its target is checked apart.
pub const fn scene_can_run(action: &SoftKeyAction) -> bool {
    match action {
        SoftKeyAction::Control(MidiAction::SetTo { target, value }) => {
            !matches!(value, ParamValue::Number(_)) && !needs_holder(target, value)
        }
        SoftKeyAction::ClearSolo | SoftKeyAction::AllSources(_) => true,
        _ => false,
    }
}

/// What an action of a scene sets. A scene holds at most one action for
/// each: so "Mute X" and "Unmute X", or "All to B" and a source of one
/// channel, are never both in one scene.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionTarget {
    /// One parameter.
    Param(ParamRef),
    /// Every solo (clear solo, or a solo of one strip).
    Solo,
    /// Every channel source (all to A or B, or the source of one channel).
    Sources,
}

/// The target of `action`, or `None` for an action that a scene cannot
/// run.
pub const fn action_target(action: &SoftKeyAction) -> Option<ActionTarget> {
    Some(match *action {
        SoftKeyAction::Control(MidiAction::SetTo { target, .. }) => match target {
            ParamRef::Solo(_) | ParamRef::SoloB(_) => ActionTarget::Solo,
            ParamRef::Channel(_, ChannelParam::Source) => ActionTarget::Sources,
            target => ActionTarget::Param(target),
        },
        SoftKeyAction::ClearSolo => ActionTarget::Solo,
        SoftKeyAction::AllSources(_) => ActionTarget::Sources,
        _ => return None,
    })
}

/// A message that a scene sends after its recall. CDDL `scene-send`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(flat)]
pub enum SceneSend {
    /// A MIDI message on the host's MIDI output of this name.
    #[n(0)]
    Midi {
        /// The output port, by name (host settings, MIDI outputs).
        #[n(0)]
        port: String,
        /// The MIDI channel.
        #[n(1)]
        channel: MidiChannel,
        /// The message.
        #[n(2)]
        message: MidiSend,
    },
    /// An OSC message to the target of this name.
    #[n(1)]
    Osc {
        /// The target, by name ([`Show::osc_targets`]).
        #[n(0)]
        target: String,
        /// The OSC address, such as `/cue/12/go`.
        #[n(1)]
        address: String,
        /// The arguments, at most [`MAX_OSC_ARGS`].
        #[n(2)]
        args: Vec<OscArg>,
    },
}

/// The MIDI message of a send. CDDL `midi-send`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(flat)]
pub enum MidiSend {
    /// A program change: the program.
    #[n(0)]
    ProgramChange(#[n(0)] U7),
    /// A control change: the controller and its value.
    #[n(1)]
    ControlChange(#[n(0)] U7, #[n(1)] U7),
    /// A note on: the note and its velocity.
    #[n(2)]
    NoteOn(#[n(0)] U7, #[n(1)] U7),
}

impl MidiSend {
    /// The bytes of the message on `channel`.
    pub fn bytes(self, channel: MidiChannel) -> Vec<u8> {
        let channel = channel.get();
        match self {
            Self::ProgramChange(program) => vec![0xc0 | channel, program.get()],
            Self::ControlChange(controller, value) => {
                vec![0xb0 | channel, controller.get(), value.get()]
            }
            Self::NoteOn(note, velocity) => vec![0x90 | channel, note.get(), velocity.get()],
        }
    }
}

/// One argument of an OSC send. CDDL `osc-arg`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(flat)]
pub enum OscArg {
    /// A 32-bit integer.
    #[n(0)]
    Int(#[n(0)] i32),
    /// A 32-bit float.
    #[n(1)]
    Float(#[cbor(n(0), with = "crate::cbor::float")] f32),
    /// A string.
    #[n(2)]
    Text(#[n(0)] String),
}

/// A place that scenes send OSC to. CDDL `osc-target`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct OscTarget {
    /// Key 0: the name, unique in the show.
    #[n(0)]
    pub name: String,
    /// Key 1: the IP address. An address, not a host name: the host does
    /// no name lookup.
    #[n(1)]
    pub address: IpAddr,
    /// Key 2: the UDP port.
    #[n(2)]
    pub port: NonZeroU16,
}

impl Show {
    /// The OSC target named `name`.
    pub fn osc_target(&self, name: &str) -> Option<&OscTarget> {
        self.osc_targets.iter().find(|target| target.name == name)
    }

    /// The parameter sets of the actions of `scene`: each runs in order
    /// against the show as the earlier ones left it (a staged copy), and a
    /// later set of a target takes the place of an earlier one. A set whose value the
    /// show holds already goes, so a recall that changes nothing commits
    /// nothing. An action whose target is gone gives none. "All channels
    /// to A or B" is [`Show::all_to`]. While the virtual soundcheck is on,
    /// no action changes a source, as a recall does not change sources
    /// then.
    pub fn scene_action_sets(&self, scene: &Scene) -> Vec<ParamSet> {
        let mut sets = self.scene_action_values(scene);
        sets.retain(|set| self.known_value(&set.target) != Some(set.value));
        sets
    }

    /// The sets of [`Show::scene_action_sets`] before it drops those whose
    /// value the show holds already: a recall fans them out first.
    pub fn scene_action_values(&self, scene: &Scene) -> Vec<ParamSet> {
        if scene.actions.is_empty() {
            return Vec::new();
        }
        // The show as the earlier actions left it: "all to A" after "Vox
        // to B" puts Vox on A too.
        let mut staged = self.clone();
        let mut sets: Vec<ParamSet> = Vec::new();
        for action in &scene.actions {
            let new = match *action {
                SoftKeyAction::Control(MidiAction::SetTo { target, value }) => {
                    let known = staged
                        .param(&target)
                        .is_ok_and(|(_, spec)| spec.accepts(value));
                    if known && !staged.soundcheck_holds(&target) {
                        vec![ParamSet {
                            target,
                            value,
                            ramp: None,
                        }]
                    } else {
                        Vec::new()
                    }
                }
                SoftKeyAction::ClearSolo => (CueId::ALL.into_iter())
                    .flat_map(|cue| staged.clear_solo(cue))
                    .collect(),
                SoftKeyAction::AllSources(side) => staged.all_to(side),
                _ => Vec::new(),
            };
            if staged.apply_sets(&new).is_err() {
                continue;
            }
            for set in new {
                sets.retain(|old| old.target != set.target);
                sets.push(set);
            }
        }
        sets
    }

    /// The actions and sends of `scene`: at most [`MAX_SCENE_ACTIONS`]
    /// together, each action a kind that a scene runs (module
    /// documentation) on a target that exists and that it fits (the rules
    /// of the MIDI map), at most one action for each target, and each send
    /// to a named port or an OSC target of the show, with texts within
    /// [`MAX_TEXT_BYTES`], an OSC address that starts with `/`, and at most
    /// [`MAX_OSC_ARGS`] arguments.
    pub(crate) fn check_scene_actions(&self, scene: &Scene) -> Result<(), ModelError> {
        let fault = || ModelError::SceneAction(scene.id);
        if scene.actions.len() + scene.sends.len() > MAX_SCENE_ACTIONS {
            return Err(fault());
        }
        let mut targets = Vec::new();
        for action in &scene.actions {
            if !scene_can_run(action) {
                return Err(fault());
            }
            let target = action_target(action).ok_or_else(fault)?;
            if targets.contains(&target) {
                return Err(fault());
            }
            targets.push(target);
            if let SoftKeyAction::Control(action) = action {
                self.check_midi_action(action).map_err(|_| fault())?;
            }
        }
        for send in &scene.sends {
            let fits = match send {
                SceneSend::Midi { port, .. } => !port.is_empty() && port.len() <= MAX_TEXT_BYTES,
                SceneSend::Osc {
                    target,
                    address,
                    args,
                } => {
                    self.osc_target(target).is_some()
                        && address.starts_with('/')
                        && address.len() <= MAX_TEXT_BYTES
                        && args.len() <= MAX_OSC_ARGS
                        && args.iter().all(|arg| match arg {
                            OscArg::Text(text) => text.len() <= MAX_TEXT_BYTES,
                            OscArg::Float(value) => value.is_finite(),
                            OscArg::Int(_) => true,
                        })
                }
            };
            if !fits {
                return Err(fault());
            }
        }
        Ok(())
    }

    /// The OSC targets: at most [`MAX_OSC_TARGETS`], each name not empty,
    /// within [`MAX_TEXT_BYTES`] and once.
    pub(crate) fn check_osc_targets(&self) -> Result<(), ModelError> {
        let targets = &self.osc_targets;
        let named = |at: usize, target: &OscTarget| {
            !target.name.is_empty()
                && target.name.len() <= MAX_TEXT_BYTES
                && !targets[..at].iter().any(|other| other.name == target.name)
        };
        if targets.len() > MAX_OSC_TARGETS
            || !targets.iter().enumerate().all(|(at, t)| named(at, t))
        {
            return Err(ModelError::OscTargets);
        }
        Ok(())
    }
}

/// The actions of a scene as a show from before the one-action-per-target
/// rule held them, as the rule keeps them: the last action of each target,
/// in place of the first, as a recall ran them.
pub(crate) fn last_of_each_target(actions: &mut Vec<SoftKeyAction>) {
    let mut kept: Vec<SoftKeyAction> = Vec::new();
    for action in actions.drain(..) {
        let target = action_target(&action);
        match kept.iter().position(|old| action_target(old) == target) {
            Some(at) => kept[at] = action,
            None => kept.push(action),
        }
    }
    *actions = kept;
}
