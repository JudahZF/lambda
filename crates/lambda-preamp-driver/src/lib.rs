//! The Lambda preamp driver protocol, for driver authors and for the host.
//!
//! A preamp driver is a program in a package folder (`driver.json` and its
//! program, [`Manifest`]). The host starts it and talks to it over the
//! driver's standard input and output: one CBOR map after a 4-byte
//! big-endian length ([`read_frame`], [`write_frame`]), at most
//! [`MAX_MESSAGE_BYTES`]. The schema is `spec/preamp-driver.cddl`; the
//! rules are in plan `2026-11-16-lambda-preamp-driver-packages`, section 03.
//!
//! A driver author implements [`Driver`] and calls [`run`] from `main`.
//! The crate owns the order of reads and writes, the checks before a write
//! and the messages ([`driver`] lists what it enforces and what the author
//! must still do). [`harness`] plays the host in a test.
//!
//! The crate depends on no other Lambda crate: its types are its own, and
//! the host maps them.

mod clock;
pub mod driver;
mod frame;
pub mod harness;
mod manifest;
mod message;

pub use clock::Clock;
pub use driver::{Driver, Found, MUTE_MARGIN, POLL_EVERY, SET_LIFE, run, serve};
pub use frame::{Error, read_frame, read_message, write_frame, write_message};
pub use manifest::{
    MANIFEST_FILE, MAX_NAME_BYTES, MAX_SETTINGS, Manifest, ManifestError, Platform, Setting,
};
pub use message::{
    Device, DriverHello, DriverMessage, GainSpan, HighPass, HostHello, HostMessage, Input,
    InputState, MAX_DEVICES, MAX_GAIN_SPANS, MAX_INPUTS, MAX_MESSAGE_BYTES, MAX_TEXT_BYTES,
    Message, Offer, PROTOCOL, Route, Set, SettingValue, State, Value, Values,
};
