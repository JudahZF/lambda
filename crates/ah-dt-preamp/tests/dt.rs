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
