//! The bytes of the Mackie Control (MCU) protocol: what a surface sends,
//! and the messages that drive its faders, lamps, rings and displays.
//!
//! Sources: the Logic Pro control surfaces support guide (Mackie Control
//! chapter), the reverse-engineered MCU summary of the `TouchMCU` project
//! (`doc/mackie_control_protocol.md`) and Ardour's Mackie support
//! (`libs/surfaces/mackie/surface.cc`) for the handshake, the challenge
//! response and the seven-segment characters.

/// The Mackie manufacturer ID that starts every surface `SysEx`.
const MACKIE: [u8; 3] = [0x00, 0x00, 0x66];

/// The device ID of a Mackie Control main unit.
pub const MCU: u8 = 0x14;
/// The device ID of a Logic Control main unit (the same surface in Logic
/// mode). It needs the challenge response.
pub const LOGIC_CONTROL: u8 = 0x10;
/// The device ID of a Mackie Control XT extender.
pub const MCU_XT: u8 = 0x15;
/// The device ID of a Logic Control XT extender.
pub const LOGIC_CONTROL_XT: u8 = 0x11;

/// True for a device ID of the Logic Control mode, which needs the
/// challenge response.
pub const fn logic(device: u8) -> bool {
    matches!(device, LOGIC_CONTROL | LOGIC_CONTROL_XT)
}

/// The longest message that the input keeps: the host connection query
/// (`F0 00 00 66 dd 01`, 7 serial and 4 challenge bytes, `F7`) is 18.
pub const PACKET: usize = 24;

/// One complete MIDI message from the surface, without allocation: the
/// MIDI callback copies it here. Longer messages are not kept.
#[derive(Clone, Copy, Debug)]
pub struct Packet {
    len: u8,
    bytes: [u8; PACKET],
}

impl Packet {
    /// A copy of `bytes`, or `None` when it is longer than [`PACKET`].
    pub fn new(bytes: &[u8]) -> Option<Self> {
        let mut packet = Self {
            len: u8::try_from(bytes.len()).ok()?,
            bytes: [0; PACKET],
        };
        packet.bytes.get_mut(..bytes.len())?.copy_from_slice(bytes);
        Some(packet)
    }

    /// The bytes.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes[..usize::from(self.len)]
    }
}

/// Button notes (note on, channel 1: velocity 127 pressed, 0 released; the
/// same note lights its lamp). Each strip row has 8 notes from its first.
pub mod note {
    /// Rec of strip 1.
    pub const REC: u8 = 0x00;
    /// Solo of strip 1.
    pub const SOLO: u8 = 0x08;
    /// Mute of strip 1.
    pub const MUTE: u8 = 0x10;
    /// Select of strip 1.
    pub const SELECT: u8 = 0x18;
    /// The push of V-Pot 1.
    pub const VPOT: u8 = 0x20;
    /// Assign "Track": the V-Pots set the trim.
    pub const TRACK: u8 = 0x28;
    /// Assign "Send": the V-Pots set the send to the selected mix.
    pub const SEND: u8 = 0x29;
    /// Assign "Pan/Surround": the V-Pots set the pan.
    pub const PAN: u8 = 0x2a;
    /// Bank left.
    pub const BANK_LEFT: u8 = 0x2e;
    /// Bank right.
    pub const BANK_RIGHT: u8 = 0x2f;
    /// Channel left.
    pub const CHANNEL_LEFT: u8 = 0x30;
    /// Channel right.
    pub const CHANNEL_RIGHT: u8 = 0x31;
    /// Flip.
    pub const FLIP: u8 = 0x32;
    /// Name/Value.
    pub const NAME_VALUE: u8 = 0x34;
    /// F1; F2 to F8 follow.
    pub const F1: u8 = 0x36;
    /// The first of the eight view buttons (MIDI Tracks, Inputs, Audio
    /// Tracks, Audio Instruments, Aux, Busses, Outputs, User).
    pub const VIEW: u8 = 0x3e;
    /// Shift.
    pub const SHIFT: u8 = 0x46;
    /// Undo.
    pub const UNDO: u8 = 0x51;
    /// Rewind.
    pub const REWIND: u8 = 0x5b;
    /// Fast forward.
    pub const FORWARD: u8 = 0x5c;
    /// Stop.
    pub const STOP: u8 = 0x5d;
    /// Play.
    pub const PLAY: u8 = 0x5e;
    /// Cursor up.
    pub const UP: u8 = 0x60;
    /// Cursor down.
    pub const DOWN: u8 = 0x61;
    /// The touch of fader 1; faders 2 to 8 follow, then the master (0x70).
    pub const TOUCH: u8 = 0x68;
    /// The Rude Solo lamp: a solo is on.
    pub const RUDE_SOLO: u8 = 0x73;
    /// The last note with a lamp or a button.
    pub const LAST: u8 = RUDE_SOLO;
}

/// What a surface sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    /// A button went down or up, by note.
    Button {
        /// The note.
        note: u8,
        /// True when pressed.
        down: bool,
    },
    /// Fader 0 to 7, or the master (8), moved to a 14-bit position.
    Fader {
        /// The fader.
        fader: u8,
        /// The position, 0 to 16383.
        value: u16,
    },
    /// V-Pot 0 to 7 turned this many steps (negative: counter-clockwise).
    Vpot {
        /// The V-Pot.
        vpot: u8,
        /// The steps.
        steps: i8,
    },
    /// A host connection query: at power-on, and the answer to a device
    /// query. A Logic Control unit waits for the challenge response.
    Query {
        /// The device ID.
        device: u8,
        /// The serial number.
        serial: [u8; 7],
        /// The challenge.
        challenge: [u8; 4],
    },
    /// Another `SysEx` of a unit: a connection confirmation or a version
    /// reply. It shows that the unit is there.
    Answer,
}

/// The surface message `bytes`, or `None` for one that does not matter.
pub fn parse(bytes: &[u8]) -> Option<Input> {
    match *bytes {
        [0xf0, 0x00, 0x00, 0x66, device, 0x01, ref rest @ .., 0xf7]
            if matches!(device, MCU | LOGIC_CONTROL | MCU_XT | LOGIC_CONTROL_XT) =>
        {
            let (serial, challenge) = rest.split_first_chunk::<7>()?;
            Some(Input::Query {
                device,
                serial: *serial,
                challenge: *challenge.first_chunk::<4>()?,
            })
        }
        [
            0xf0,
            0x00,
            0x00,
            0x66,
            MCU | LOGIC_CONTROL | MCU_XT | LOGIC_CONTROL_XT,
            ..,
        ] => Some(Input::Answer),
        [0x90, note, velocity] if note <= note::LAST => Some(Input::Button {
            note,
            down: velocity > 0x40,
        }),
        [0x80, note, _] if note <= note::LAST => Some(Input::Button { note, down: false }),
        [status @ 0xe0..=0xe8, low, high] if low < 0x80 && high < 0x80 => Some(Input::Fader {
            fader: status & 0x0f,
            value: u16::from(low) | u16::from(high) << 7,
        }),
        // Bit 6 is the direction, the low 6 bits the speed.
        [0xb0, cc @ 0x10..=0x17, value] if value & 0x3f > 0 => {
            let speed = i8::try_from(value & 0x3f).ok()?;
            Some(Input::Vpot {
                vpot: cc - 0x10,
                steps: if value & 0x40 == 0 { speed } else { -speed },
            })
        }
        _ => None,
    }
}

/// A `SysEx` for a unit of `device`: the header, then `body`.
fn sysex(device: u8, body: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(body.len() + 6);
    bytes.push(0xf0);
    bytes.extend_from_slice(&MACKIE);
    bytes.push(device);
    bytes.extend_from_slice(body);
    bytes.push(0xf7);
    bytes
}

/// The device query: a unit answers it with [`Input::Query`].
pub fn device_query(device: u8) -> Vec<u8> {
    sysex(device, &[0x00])
}

/// The host connection reply to a Logic Control unit's query: its serial
/// and the response to its challenge (the formula of the Logic manual, as
/// Ardour has it).
pub fn connection_reply(device: u8, serial: [u8; 7], challenge: [u8; 4]) -> Vec<u8> {
    let [c0, c1, c2, c3] = challenge;
    let response = [
        c0.wrapping_add(c1 ^ 0x0a).wrapping_sub(c3),
        c2.checked_shr(u32::from(c3)).unwrap_or(0) ^ c0.wrapping_add(c3),
        c3.wrapping_sub(c2 << 2) ^ (c0 | c1),
        c1.wrapping_sub(c2).wrapping_add(0xf0 ^ (c3 << 4)),
    ]
    .map(|byte| byte & 0x7f);
    let mut body = vec![0x02];
    body.extend_from_slice(&serial);
    body.extend_from_slice(&response);
    sysex(device, &body)
}

/// The characters of one LCD row: 56 (8 cells of 7), offset 0 for the
/// top row and 0x38 for the bottom row.
pub const ROW: usize = 56;

/// Writes `row` (0: top, 1: bottom) of the LCD.
pub fn lcd(device: u8, row: u8, text: &[u8; ROW]) -> Vec<u8> {
    let mut body = Vec::with_capacity(ROW + 2);
    body.push(0x12);
    body.push(if row == 0 { 0x00 } else { 0x38 });
    body.extend_from_slice(text);
    sysex(device, &body)
}

/// Moves fader 0 to 7, or the master (8), to a 14-bit position.
pub fn fader(fader: u8, value: u16) -> [u8; 3] {
    let value = value.min(0x3fff);
    [
        0xe0 | (fader & 0x0f),
        u8::try_from(value & 0x7f).unwrap_or(0),
        u8::try_from(value >> 7).unwrap_or(0x7f),
    ]
}

/// Lights a lamp on, off or blinking.
pub const fn lamp(note: u8, lamp: Lamp) -> [u8; 3] {
    [
        0x90,
        note,
        match lamp {
            Lamp::Off => 0x00,
            Lamp::Blink => 0x01,
            Lamp::On => 0x7f,
        },
    ]
}

/// The state of a lamp. A velocity of 1 makes it blink.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lamp {
    /// Off.
    Off,
    /// On.
    On,
    /// Blinking: a state that something else holds (a group mute, solo in
    /// place).
    Blink,
}

impl From<bool> for Lamp {
    fn from(on: bool) -> Self {
        if on { Self::On } else { Self::Off }
    }
}

/// Sets the LED ring of V-Pot 0 to 7: bits 4 and 5 the mode, bits 0 to 3
/// the position (0 off, 1 to 11), bit 6 the centre lamp.
pub const fn ring(vpot: u8, value: u8) -> [u8; 3] {
    [0xb0, 0x30 + vpot, value & 0x7f]
}

/// The ring modes.
pub mod ring_mode {
    /// One lamp at the position.
    pub const DOT: u8 = 0x00;
    /// From the centre to the position: a value around a centre.
    pub const BOOST_CUT: u8 = 0x10;
    /// From the left to the position: a level.
    pub const WRAP: u8 = 0x20;
}

/// Sets the meter of strip 0 to 7 to a level of 0 to 12 (0x0c: 0 dBFS). The
/// surface lets it fall by itself, about one step each 300 ms.
pub const fn meter(strip: u8, level: u8) -> [u8; 2] {
    [0xd0, (strip & 0x07) << 4 | (level & 0x0f)]
}

/// The seven-segment code of a character: letters and `@[\]^_` as 0 to
/// 0x1f, space, digits and signs as ASCII, anything else a space.
pub const fn seven_segment(character: u8) -> u8 {
    match character.to_ascii_uppercase() {
        c @ 0x40..=0x5f => c - 0x40,
        c @ 0x20..=0x3f => c,
        _ => 0x20,
    }
}

/// Sets one digit of the timecode display (0: the rightmost of 10) or the
/// two-digit assignment display (10: right, 11: left).
pub const fn digit(index: u8, character: u8) -> [u8; 3] {
    [0xb0, 0x40 + index, seven_segment(character)]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The challenge response of a known Logic Control query, worked by
    /// hand from the formula.
    #[test]
    fn a_logic_control_query_gets_its_challenge_response() {
        let serial = *b"LC12345";
        let bytes = [
            [0xf0, 0x00, 0x00, 0x66, LOGIC_CONTROL, 0x01].as_slice(),
            &serial,
            &[0x01, 0x02, 0x03, 0x04, 0xf7],
        ]
        .concat();
        let Some(Input::Query {
            device,
            serial: got,
            challenge,
        }) = parse(&bytes)
        else {
            panic!("not a query: {bytes:?}");
        };
        assert_eq!(
            (device, got, challenge),
            (LOGIC_CONTROL, serial, [1, 2, 3, 4])
        );
        // r0 = 1 + (2 ^ 0x0a) - 4 = 5; r1 = (3 >> 4) ^ (1 + 4) = 5;
        // r2 = (4 - 12) ^ (1 | 2) = 0xf8 ^ 3 = 0x7b; r3 = 2 - 3 + (0xf0 ^ 0x40) = 0xaf.
        let reply = connection_reply(device, serial, challenge);
        assert_eq!(reply[..6], [0xf0, 0x00, 0x00, 0x66, LOGIC_CONTROL, 0x02]);
        assert_eq!(reply[6..13], serial);
        assert_eq!(reply[13..], [0x05, 0x05, 0x7b, 0x2f, 0xf7]);
    }

    #[test]
    fn surface_input_parses() {
        assert_eq!(
            parse(&[0xe8, 0x7f, 0x7f]),
            Some(Input::Fader {
                fader: 8,
                value: 0x3fff
            })
        );
        assert_eq!(
            parse(&[0xb0, 0x13, 0x43]),
            Some(Input::Vpot { vpot: 3, steps: -3 })
        );
        assert_eq!(
            parse(&[0x90, note::TOUCH, 0x7f]),
            Some(Input::Button {
                note: note::TOUCH,
                down: true
            })
        );
        assert_eq!(
            parse(&[0x90, note::FLIP, 0x00]),
            Some(Input::Button {
                note: note::FLIP,
                down: false
            })
        );
        for ignored in [
            &[0xe9, 0, 0][..],
            &[0xb0, 0x10, 0x40],
            &[0x90, 0x74, 0x7f],
            &[0xf8],
        ] {
            assert_eq!(parse(ignored), None, "{ignored:?}");
        }
        assert_eq!(digit(0, b'a'), [0xb0, 0x40, 0x01], "a letter is 0x40 less");
        assert_eq!(digit(11, b'7'), [0xb0, 0x4b, b'7']);
    }
}
