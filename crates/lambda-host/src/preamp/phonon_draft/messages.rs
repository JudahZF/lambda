//! DRAFT. Lambda's draft of the Phonon preamp messages on the Tunnel
//! product channel, namespace 6 (the Tunnel and Phonon change proposal of
//! 20 October, change 2, which is not accepted). Phonon's repository will
//! own the real CDDL; these types change with it. `docs/preamp-phonon-draft.md`
//! has the CDDL of this draft and what is open.
//!
//! Every message is one CBOR array `[type, body]` on lane 0 between the
//! controller's "Lambda inputs" endpoint and the Phonon's source endpoint.
//! A gain is in tenths of a dB, as in the proposal's `gain-step` sketch.

use minicbor::{Decode, Encode};

/// The product namespace of the draft: 6, as the proposal asks. Tunnel's
/// registry does not list it yet.
pub const NAMESPACE: u16 = 6;

/// The lane number of every draft message.
pub const LANE: u16 = 0;

/// A gain in tenths of a dB.
pub type Tenths = i32;

/// A controller's message to a Phonon. CDDL `to-phonon`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(flat)]
pub enum ToPhonon {
    /// Asks for reports on the lane back to the sender, and names the
    /// inputs that the sender claims as gain owner. The controller sends
    /// it after the Phonon joins, again about once a second, and when its
    /// claims change. Phonon answers each with a [`FromPhonon::Hello`];
    /// to a new subscriber, and when [`Subscribe::full`] is set, it also
    /// sends a state report of every input.
    #[n(0)]
    Subscribe(#[n(0)] Subscribe),
    /// Sets one value of one input. Only a subscriber whose identity owns
    /// the input may. Phonon answers with a state report of the input once
    /// the value is in effect (a gain: at or after its step's media time),
    /// and at once when it refused or clamped the value.
    #[n(1)]
    Set(#[n(0)] Set),
}

/// CDDL `subscribe`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Subscribe {
    /// Key 0: the inputs that the sender claims as gain owner, ascending.
    #[n(0)]
    pub claims: Vec<u16>,
    /// Key 1: true to get a state report of every input: the sender has
    /// no state of this Phonon.
    #[n(1)]
    pub full: bool,
    /// Key 2: the controller identity under which the sender claims and
    /// sets. Both engines of a protected pair send the same identity, so
    /// that the pair is one owner: the engine in control sets an input
    /// that the pair claimed, with no new claim after a takeover.
    #[cbor(n(2), with = "minicbor::bytes")]
    pub owner: [u8; 16],
}

/// CDDL `set`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Set {
    /// Key 0: the input, from 0.
    #[n(0)]
    pub input: u16,
    /// Key 1: the value.
    #[n(1)]
    pub value: Setting,
}

/// One preamp value. CDDL `setting`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(flat)]
pub enum Setting {
    /// The gain, tenths of a dB. Phonon applies it at a media time that
    /// it picks and reports a [`GainStep`] to every other subscriber.
    #[n(0)]
    Gain(#[n(0)] Tenths),
    /// The pad.
    #[n(1)]
    Pad(#[n(0)] bool),
    /// Phantom power. Phonon ramps it over about 0.5 s.
    #[n(2)]
    Phantom(#[n(0)] bool),
    /// The high-pass filter, Hz, or off.
    #[n(3)]
    HighPass(#[n(0)] Option<u16>),
}

/// A Phonon's message to a subscribed controller. CDDL `from-phonon`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(flat)]
pub enum FromPhonon {
    /// The answer to each subscribe.
    #[n(0)]
    Hello(#[n(0)] Hello),
    /// The true values of one input.
    #[n(1)]
    State(#[n(0)] State),
    /// A gain step that another controller made.
    #[n(2)]
    GainStep(#[n(0)] GainStep),
}

/// CDDL `hello`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct Hello {
    /// Key 0: a number that Phonon picks at random at each boot. A new
    /// number tells the controller that the Phonon booted: it is at its
    /// boot state and has forgotten every subscriber and owner.
    #[n(0)]
    pub boot: u64,
    /// Key 1: the input count.
    #[n(1)]
    pub inputs: u16,
}

/// CDDL `state`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct State {
    /// Key 0: the input.
    #[n(0)]
    pub input: u16,
    /// Key 1: the gain, tenths of a dB.
    #[n(1)]
    pub gain: Tenths,
    /// Key 2: the pad.
    #[n(2)]
    pub pad: bool,
    /// Key 3: phantom power, after its ramp.
    #[n(3)]
    pub phantom: bool,
    /// Key 4: the high-pass frequency, Hz. Absent: off.
    #[n(4)]
    pub high_pass: Option<u16>,
    /// Key 5: the controller identity of the input's gain owner, as its
    /// subscribe named it. Absent: none.
    #[cbor(n(5), with = "minicbor::bytes")]
    pub owner: Option<[u8; 16]>,
}

/// The proposal's `gain-step` sketch. CDDL `gain-step`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct GainStep {
    /// Key 0: the input.
    #[n(0)]
    pub input: u16,
    /// Key 1: the gain before the step, tenths of a dB.
    #[n(1)]
    pub old: Tenths,
    /// Key 2: the gain from the step on, tenths of a dB.
    #[n(2)]
    pub new: Tenths,
    /// Key 3: the media time of the first sample at the new gain (Tunnel
    /// TIME-38).
    #[n(3)]
    pub media_time: u64,
    /// Key 4: true for the first gain set of the input since the Phonon
    /// booted: the owner's push restores the show's gain. Not in the
    /// proposal's sketch; Lambda needs it, because a controller that
    /// compensated a restore would keep the boot level. Another controller
    /// takes the gain after a restore as its new reference.
    #[n(4)]
    pub restore: bool,
}
