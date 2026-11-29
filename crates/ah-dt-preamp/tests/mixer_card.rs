//! Mixer to Port B Plus Dante card. Byte vectors written by hand from the stock functions
//! named in each test (M = dLive `MixRack` V2.12, A = Avantis V2.02), not from this crate's
//! encoder.

use ah_dt_preamp::{
    CardCommand, Channel, ChannelStatus, Driver, Error, Event, Gain, MicPre, Preamp, ProgReg,
    Receiver, Reply, Request, Version,
};

fn ch(n: u8) -> Channel {
    Channel::new(n).expect("channel")
}

fn mic_pre(n: u8, gain: u16, pad: bool, phantom: bool) -> MicPre {
    MicPre {
        channel: ch(n),
        preamp: Preamp {
            gain: Gain(gain),
            pad,
            phantom,
        },
    }
}

/// `SendMicPre` (M 002e1c08, store offsets read in the listing; A 004a72b0), port 3, channel
/// 5, record gain 0x9e00, record byte 2 (flags bit 0, pad) set, byte 3 clear.
#[test]
fn set_mic_pre_command() {
    let cmd = CardCommand::Send(Request::SetMicPre(mic_pre(5, 0x9e00, true, false)));
    let want = [
        0x00, 0x1a, 0x02, 0x00, 0x00, 0x00, 0x10, 0x03, 0x15, 0x00, // header
        b'D', b'N', b'T', b'E', 0x00, 0x08, 0x00, 0x01, // magic, length word
        0x00, 0x00, 0x00, 0x00, 0x05, 0x00, 0x9e, 0x01, // body: command 0, ch, gain LE, flags
    ];
    assert_eq!(cmd.encode(3), want);
    assert_eq!(cmd.reply_len(), None);
}

/// `GetDanteChannelStatus` (M 002e1b20, A 004a7200), `SetupProgReg` (M 002e191c),
/// `ReadInternalNetworkBridgeSwitchAndDataAvailable` (M 002e19c8), `DanteSPITransaction`
/// (M 002e1a70).
#[test]
fn other_card_commands() {
    let status = CardCommand::Send(Request::GetChannelStatus).encode(3);
    let want = [
        0x00, 0x16, 0x02, 0x00, 0x00, 0x00, 0x0c, 0x03, 0x15, 0x00, // header
        b'D', b'N', b'T', b'E', 0x00, 0x04, 0x00, 0x01, 0x00, 0x02, 0x00, 0x00,
    ];
    assert_eq!(status, want);

    let open = CardCommand::SetProgReg(ProgReg::Open).encode(1);
    assert_eq!(
        open,
        [
            0x00, 0x0b, 0x02, 0x00, 0x00, 0x00, 0x01, 0x01, 0x15, 0x00, 0x19
        ]
    );
    let read_status = CardCommand::ReadStatus(ProgReg::Close);
    assert_eq!(
        read_status.encode(1),
        [
            0x00, 0x0c, 0x02, 0x00, 0x00, 0x00, 0x02, 0x01, 0x14, 0x00, 0x00, 0x99
        ]
    );
    assert_eq!(read_status.reply_len(), Some(2));
    let word = CardCommand::ReadWord;
    assert_eq!(
        word.encode(3),
        [
            0x00, 0x0e, 0x02, 0x00, 0x00, 0x00, 0x04, 0x03, 0x14, 0x00, 0, 0, 0, 0
        ]
    );
    assert_eq!(word.reply_len(), Some(4));
}

/// The receiver (M 002e904c, A 004ba930) and the handlers for commands 1, 2, 3
/// (M 002e5a2c / 002e5ef4 / 002e598c), data at body offset 4 (A global 0x02ad1a31 = 4).
#[test]
fn card_messages() {
    let mut rx = Receiver::new();
    let mut feed = |words: &[[u8; 4]]| words.iter().filter_map(|w| rx.push(*w)).collect::<Vec<_>>();

    // Mic pre state: a junk word first, gain big-endian, both flag bits.
    let bodies = feed(&[
        [0xff; 4],
        *b"DNTE",
        [0x00, 0x08, 0xaa, 0xbb],
        [0x00, 0x01, 0x00, 0x00],
        [0x05, 0x9e, 0x00, 0x03],
    ]);
    assert_eq!(bodies.len(), 1);
    let want = mic_pre(5, 0x9e00, true, true);
    assert_eq!(Reply::decode(&bodies[0]), Ok(Reply::MicPre(want)));

    // Version 1.7 ("UF V1.7"): body of 6, the last two bytes of its word are dropped.
    let bodies = feed(&[
        *b"DNTE",
        [0x00, 0x06, 0x00, 0x01],
        [0x00, 0x03, 0x00, 0x00],
        [0x01, 0x07, 0xee, 0xee],
    ]);
    let version = Version { major: 1, minor: 7 };
    assert_eq!(Reply::decode(&bodies[0]), Ok(Reply::Version(version)));

    // Channel status: channels 0, 9 and 127 set.
    let mut words = vec![*b"DNTE", [0x00, 0x14, 0x00, 0x01], [0x00, 0x02, 0x00, 0x00]];
    words.extend([[0x01, 0x02, 0, 0], [0; 4], [0; 4], [0, 0, 0, 0x80]]);
    let bodies = feed(&words);
    let Ok(Reply::ChannelStatus(status)) = Reply::decode(&bodies[0]) else {
        panic!("not a channel status: {bodies:?}");
    };
    let set: Vec<u8> = (0..128).filter(|&n| status.has_preamp(ch(n))).collect();
    assert_eq!(set, [0, 9, 127]);
    assert_eq!(
        status,
        ChannelStatus([1, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x80])
    );

    // Command 0 comes only from the host ("Set Micpre Rx'd!").
    assert_eq!(
        Reply::decode(&[0, 0, 0, 0, 0, 0, 0, 0]),
        Err(Error::HostCommand)
    );
}

/// One mic pre change, then card data, in the order the send service (M 002e1d38,
/// A 004a73a0) and reply service (M 002e9160, A 004baab0) produce.
#[test]
fn driver_sequence() {
    let mut d = Driver::new();
    assert_eq!(d.poll(), Some(CardCommand::SetProgReg(ProgReg::Close)));
    assert_eq!(d.poll(), None);

    let m = mic_pre(5, 0x9e00, true, false);
    d.set_mic_pre(m);
    d.tick();
    assert_eq!(d.poll(), Some(CardCommand::SetProgReg(ProgReg::Open)));
    assert_eq!(d.poll(), Some(CardCommand::Send(Request::SetMicPre(m))));
    // Nothing left: close next, and end the tick with a status poll.
    assert_eq!(d.poll(), Some(CardCommand::ReadStatus(ProgReg::Open)));
    // Bit 5: data available. Bit 6: bridge switch on.
    assert_eq!(
        d.on_reply(&[0x00, 0x60]),
        Ok(Some(Event::NetworkBridge(true)))
    );
    assert_eq!(d.poll(), Some(CardCommand::SetProgReg(ProgReg::Close)));
    assert_eq!(d.poll(), Some(CardCommand::SetProgReg(ProgReg::Open)));

    // Each word is read, then the status is checked.
    let words = [
        *b"DNTE",
        [0x00, 0x08, 0x00, 0x01],
        [0x00, 0x01, 0x00, 0x00],
        [0x05, 0x9e, 0x00, 0x01],
    ];
    let mut events = Vec::new();
    for w in words {
        assert_eq!(d.poll(), Some(CardCommand::ReadWord));
        events.extend(d.on_reply(&w).expect("word"));
        assert_eq!(d.poll(), Some(CardCommand::ReadStatus(ProgReg::Open)));
        assert_eq!(d.on_reply(&[0x00, 0x60]), Ok(None));
    }
    assert_eq!(events, [Event::Reply(Reply::MicPre(m))]);
    assert_eq!(d.poll(), Some(CardCommand::ReadWord));
    assert_eq!(d.on_reply(&[0xff; 4]), Ok(None));
    assert_eq!(d.poll(), Some(CardCommand::ReadStatus(ProgReg::Open)));
    // No more data: close, then idle until the next tick.
    assert_eq!(d.on_reply(&[0x00, 0x40]), Ok(None));
    assert_eq!(d.poll(), Some(CardCommand::SetProgReg(ProgReg::Close)));
    assert_eq!(d.poll(), None);
}

/// The send service sends at most 8 mic pres per tick (M `+0x35` counter), lowest channel
/// first.
#[test]
fn driver_mic_pre_burst() {
    let mut d = Driver::new();
    assert_eq!(d.poll(), Some(CardCommand::SetProgReg(ProgReg::Close)));
    for n in (0..9).rev() {
        d.set_mic_pre(mic_pre(n * 10, Gain::MIN.0, false, false));
    }
    let sent = |d: &mut Driver| {
        let mut channels = Vec::new();
        while let Some(cmd) = d.poll() {
            if let CardCommand::Send(Request::SetMicPre(m)) = cmd {
                channels.push(m.channel.get());
            }
        }
        channels
    };
    d.tick();
    assert_eq!(sent(&mut d), [0, 10, 20, 30, 40, 50, 60, 70]);
    d.tick();
    assert_eq!(sent(&mut d), [80]);
}

/// Decoders never panic: every short or odd body, and every short status reply.
#[test]
fn no_panics() {
    for len in 0..24 {
        for command in 0..5 {
            let mut body = vec![0xffu8; len];
            if let Some(b) = body.get_mut(1) {
                *b = command;
            }
            let _ = Reply::decode(&body);
        }
    }
    let mut d = Driver::new();
    d.tick();
    while let Some(cmd) = d.poll() {
        if cmd.reply_len().is_some() {
            assert!(matches!(d.on_reply(&[]), Err(Error::TooShort { .. })));
            let _ = d.on_reply(&[0; 4]);
        }
    }
}
