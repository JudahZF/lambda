//! Direct DT control. Byte vectors written by hand from the code named in each test
//! (P = DT Preamp Control V1.21, D = DT controller firmware V1.4, 1608 board), not from this
//! crate's encoder.

use ah_dt_preamp::dt::{self, Channel, Reply, Request, VENDOR_ID, Version};
use ah_dt_preamp::{Error, Gain, Preamp};

/// P `FUN_1400100d0`: static buffer `00 01 00 …` (0x1405ccb90), byte 0 = 1, channel, gain
/// LE, `pad + 2 * 48v`, sent as 16 bytes. P `FUN_14000fc70` / `FUN_14000fc90`: buffers
/// `00 03 …` with byte 0 = 1, and `00 04 …`, 4 bytes each. P `0x1405c4010`: vendor ID.
#[test]
fn requests() {
    let set = Request::SetMicPre(
        Channel::new(3).expect("channel"),
        Preamp {
            gain: Gain(0x9e00),
            pad: true,
            phantom: false,
        },
    );
    let want = [1, 1, 0, 0, 3, 0x00, 0x9e, 0x01, 0, 0, 0, 0, 0, 0, 0, 0];
    assert_eq!(set.encode(), want);

    let phantom_only = Request::SetMicPre(
        Channel::new(15).expect("channel"),
        Preamp {
            gain: Gain::MAX,
            pad: false,
            phantom: true,
        },
    );
    assert_eq!(&phantom_only.encode()[4..8], [15, 0x00, 0xbc, 0x02]);

    assert_eq!(Request::GetAll.encode(), [1, 3, 0, 0]);
    assert_eq!(Request::GetVersion.encode(), [0, 4, 0, 0]);
    assert_eq!(&VENDOR_ID, b"AllenHth");
}

/// D `FUN_08012ae0`: case 1 echoes the set body; case 3 answers 0x34 bytes (16 x gain LE,
/// flags from offset 4); case 4 answers 8 bytes with `0x0401` (LE) and the board ID at data
/// 0..3. P `FUN_14000fcb0` reads the same offsets.
#[test]
fn replies() {
    let echo = [1, 1, 0, 0, 3, 0x00, 0x9e, 0x01, 0, 0, 0, 0, 0, 0, 0, 0];
    let preamp = Preamp {
        gain: Gain(0x9e00),
        pad: true,
        phantom: false,
    };
    assert_eq!(
        Reply::decode(&echo),
        Ok(Reply::MicPre(Channel::new(3).expect("channel"), preamp))
    );

    let mut all = vec![1, 3, 0, 0];
    for n in 0..16u8 {
        // channel n: (5 + n) dB, pad on odd channels, 48 V from channel 8
        all.extend_from_slice(&[
            0x00,
            0x85 + n,
            u8::from(n % 2 == 1) | (u8::from(n >= 8) << 1),
        ]);
    }
    assert_eq!(all.len(), 0x34);
    let Ok(Reply::All(channels)) = Reply::decode(&all) else {
        panic!("not an all-channels reply");
    };
    assert_eq!(channels[0].gain, Gain::MIN);
    assert_eq!(channels[15].gain.whole_db(), 20);
    assert!(channels[9].pad && channels[9].phantom && !channels[2].pad && !channels[2].phantom);

    let version = [0, 4, 0, 0, 0x01, 0x04, 0x07, 0x00];
    assert_eq!(
        Reply::decode(&version),
        Ok(Reply::Version(Version {
            major: 1,
            minor: 4,
            board_id: 7
        }))
    );

    // Form 0 (one raw byte per channel) and the firmware update commands are not decoded.
    assert_eq!(Reply::decode(&[0, 3, 0, 0]), Err(Error::RawForm(0)));
    assert_eq!(Reply::decode(&[0, 6, 0, 0]), Err(Error::UnknownCommand(6)));
    assert_eq!(dt::Channel::new(16), Err(Error::BadChannel(16)));
}

/// Gain range of P's gain control (`FUN_14000b5b0`: 0x8500..0xbc00) and D's no-state default
/// (`FUN_080112b4`: 0x9c00), read through D's `x ^ 0x8000`, high byte = dB (`FUN_08010ed4`).
#[test]
fn gain_units() {
    assert_eq!(Gain::MIN.whole_db(), 5);
    assert_eq!(Gain::MAX.whole_db(), 60);
    assert_eq!(Gain::DT_DEFAULT.whole_db(), 28);
    assert_eq!(Gain::from_db(5), Gain::MIN);
    // A DT keeps whole dB only: 30.9 dB applies as 30 dB.
    assert_eq!(Gain::from_db_256(30 * 256 + 230).whole_db(), 30);
}

/// Packets from a capture of DT Preamp Control and a DT168 (V1.4), 29 November 2026.
mod captured {
    use ah_dt_preamp::conmon::Packet;
    use ah_dt_preamp::dt::{Channel, Reply, Request, Version};
    use ah_dt_preamp::{Gain, Preamp};

    fn hex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }

    const APP_MAC: [u8; 6] = [0x6c, 0x1f, 0xf7, 0x6e, 0x5c, 0xfa];
    const DT_MAC: [u8; 6] = [0x00, 0x04, 0xc4, 0x17, 0xc7, 0x16];

    #[test]
    fn requests_encode_as_the_app_sent_them() {
        let packet = |sequence, request: Request| {
            Packet {
                sequence,
                mac: APP_MAC,
                body: request.encode(),
            }
            .encode()
        };
        assert_eq!(
            packet(0, Request::GetAll),
            hex("ffff001c000000006c1ff76e5cfa0000416c6c656e48746801030000")
        );
        assert_eq!(
            packet(1, Request::GetVersion),
            hex("ffff001c000100006c1ff76e5cfa0000416c6c656e48746800040000")
        );
        let pad_on = Preamp {
            gain: Gain::DT_DEFAULT,
            pad: true,
            phantom: false,
        };
        assert_eq!(
            packet(2, Request::SetMicPre(Channel::new(0).unwrap(), pad_on)),
            hex("ffff0028000200006c1ff76e5cfa0000416c6c656e4874680101000000009c010000000000000000")
        );
    }

    #[test]
    fn replies_decode() {
        let all = Packet::decode(&hex(concat!(
            "ffff004c005d00000004c417c7160000416c6c656e48746801030000",
            "009c00009c00009c00009c00009c00009c00009c00009c00",
            "009c00009c00009c00009c00009c00009c00009c00009c00"
        )))
        .unwrap();
        assert_eq!((all.sequence, all.mac), (0x5d, DT_MAC));
        let default = Preamp::from_flags(Gain::DT_DEFAULT, 0);
        assert_eq!(Reply::decode(&all.body), Ok(Reply::All([default; 16])));

        let version = Packet::decode(&hex(
            "ffff0020005e00000004c417c7160000416c6c656e4874680004000001040000",
        ))
        .unwrap();
        assert_eq!(
            Reply::decode(&version.body),
            Ok(Reply::Version(Version {
                major: 1,
                minor: 4,
                board_id: 0,
            }))
        );
    }

    #[test]
    fn other_packets_are_refused() {
        // Dante ARC on port 4440 has no ConMon magic.
        assert!(Packet::decode(&hex("2729000a03c500000000")).is_err());
        let mut packet = hex("ffff001c000000006c1ff76e5cfa0000416c6c656e48746801030000");
        packet[16] = b'X';
        assert!(Packet::decode(&packet).is_err());
    }
}
