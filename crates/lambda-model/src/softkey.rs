//! Soft keys: the operator's own keys for the actions used most in a show,
//! as on a console.
//!
//! A soft key has a label, an optional colour and one action. No engine
//! runs soft keys: every engine keeps them with the show, so every surface
//! on that engine sees the same keys. A surface turns a press into a
//! request, or into a change of its own state (a mix, a spill).

use minicbor::{Decode, Encode};

use crate::control::MidiAction;
use crate::id::{DcaId, SoftKeyId};
use crate::layer::LayerItem;
use crate::strip::{Colour, SourceSide};

/// The most soft keys in a show.
pub const MAX_SOFT_KEYS: usize = 24;

/// One soft key. CDDL `soft-key`.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct SoftKey {
    /// Key 0: the ID.
    #[n(0)]
    pub id: SoftKeyId,
    /// Key 1: the label. Empty: a surface names the key by its action.
    #[n(1)]
    pub label: String,
    /// Key 2: the colour. Absent: the surface's own key colour.
    #[n(2)]
    pub colour: Option<Colour>,
    /// Key 3: what a press does.
    #[n(3)]
    pub action: SoftKeyAction,
}

/// What a press of a soft key does. CDDL `soft-key-action`.
#[derive(Clone, Copy, Debug, PartialEq, Encode, Decode)]
#[cbor(flat)]
pub enum SoftKeyAction {
    /// A MIDI map action, as one trigger of it: toggle a switch, set a
    /// fixed value, recall a scene or step through the scenes. Not
    /// `SetParam` (a press has no data) and not `ClearSolo` (use
    /// [`SoftKeyAction::ClearSolo`]).
    #[n(0)]
    Control(#[n(0)] MidiAction),
    /// Clears every solo.
    #[n(1)]
    ClearSolo,
    /// Turns mix mode on for a strip, a DCA or a mute group, or off when
    /// it is the active mix. Surface state only.
    #[n(2)]
    Mix(#[n(0)] LayerItem),
    /// Shows the members of a DCA on the surface's columns, or ends the
    /// spill. Surface state only.
    #[n(3)]
    Spill(#[n(0)] DcaId),
    /// Puts every channel on source A or on source B.
    #[n(4)]
    AllSources(#[n(0)] SourceSide),
    /// Locks the surface of the UI that shows the key, with the PIN set
    /// there, if any. Surface state only; a hardware surface ignores it.
    #[n(5)]
    Lock,
    /// The virtual soundcheck: while it is off, a press on a UI opens its
    /// panel, where the operator starts it; while it is on, a press
    /// returns to live. A hardware surface only returns to live.
    #[n(6)]
    Soundcheck,
    /// Tap tempo: a surface times the presses ([`crate::TapEstimator`])
    /// and puts every Delay of the show on the tempo, in one request
    /// ([`crate::Show::tempo_sets`]).
    #[n(7)]
    TapTempo,
}
