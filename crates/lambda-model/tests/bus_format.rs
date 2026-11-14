//! Bus formats (`Edit::SetBusFormat`, `spec/dsp/base.md`, "Bus formats"):
//! the document keeps the old width codes, a format change keeps the bus,
//! and validation refuses a pair of formats that no rule feeds.

#![allow(clippy::float_cmp, reason = "the tests check exact stored values")]

#[path = "support/example.rs"]
mod example;

use lambda_model::{
    Bus, BusFormat, BusId, BusParam, BusPreset, BusProfile, BusSend, ChannelParam, Edit,
    ModelError, ParamRef, ParamSet, ParamValue, Position, SendParam, StripRef, Tap, cbor,
};
use uuid::Uuid;

use example::*;

const SURROUND: BusId = BusId(Uuid::from_u128(0x29));

fn format(bus: BusId, format: BusFormat) -> Edit {
    Edit::SetBusFormat { bus, format }
}

/// A show before formats has only widths 1 and 2 and no new key: its
/// bytes do not change, and a format code is the channel count.
#[test]
fn old_documents_keep_their_bytes_and_codes() {
    let show = example_show();
    let bytes = cbor::encode(&show);
    let loaded: lambda_model::Show = cbor::decode(&bytes).unwrap();
    assert_eq!(loaded, show);
    assert_eq!(cbor::encode(&loaded), bytes);
    // A default position and an LFE level that is off leave no key.
    let send = BusSend::new(MAIN, Tap::PostFader);
    let send_bytes = cbor::encode(&send);
    assert_eq!(send_bytes[0], 0xa5, "a send map keeps its five keys");
    for format in BusFormat::ALL {
        let bus = Bus::new(SURROUND, BusPreset::Main, format, BusProfile::In64);
        let bytes = cbor::encode(&bus);
        let back: Bus = cbor::decode(&bytes).unwrap();
        assert_eq!(back.format, format);
        assert_eq!(format.code(), u8::try_from(format.channels()).unwrap());
    }
    // An unknown code fails loudly.
    let mut bus = cbor::encode(&Bus::new(
        SURROUND,
        BusPreset::Main,
        BusFormat::Surround51,
        BusProfile::In64,
    ));
    let code = bus
        .windows(2)
        .position(|pair| pair == [0x04, 0x06])
        .unwrap();
    bus[code + 1] = 0x04;
    assert!(cbor::decode::<Bus>(&bus).is_err());
}

/// A stereo bus goes to 5.1 and back: its ID, values, sends and FX stay;
/// the right polarity goes; the surround values of the sends to it go
/// when it leaves the surround formats.
#[test]
fn a_format_change_keeps_the_bus_and_clears_what_the_format_lacks() {
    let mut show = example_show();
    // The 5.1 patch would overlap the other outputs.
    show.patch.outputs.clear();
    show.buses[0].invert[1] = true;
    show.validate().unwrap();
    show.apply(&[format(MAIN, BusFormat::Surround51)]).unwrap();
    let main = show.bus(MAIN).unwrap();
    assert_eq!(main.format, BusFormat::Surround51);
    assert!(!main.invert[1], "a surround bus has one polarity switch");
    assert!(main.follow_pan, "follow pan stays");
    assert!(
        show.param(&ParamRef::Bus(MAIN, BusParam::FollowPan))
            .is_ok(),
        "a surround bus has follow pan"
    );
    assert!(
        show.param(&ParamRef::Bus(MAIN, BusParam::InvertRight))
            .is_err()
    );
    // The channels that send to it have positions; the sends have their own.
    let azimuth = ParamRef::Channel(KICK, ChannelParam::Azimuth);
    let lfe = ParamRef::Send {
        from: StripRef::Channel(KICK),
        to: MAIN,
        param: SendParam::Lfe,
    };
    show.apply_sets(&[
        ParamSet {
            target: azimuth,
            value: ParamValue::Number(-110.0),
            ramp: None,
        },
        ParamSet {
            target: lfe,
            value: ParamValue::Number(-6.0),
            ramp: None,
        },
    ])
    .unwrap();
    assert_eq!(show.channel(KICK).unwrap().position.azimuth, -110.0);
    assert_eq!(show.channel(KICK).unwrap().sends[0].lfe_db, -6.0);
    let bytes = cbor::encode(&show);
    assert_eq!(cbor::decode::<lambda_model::Show>(&bytes).unwrap(), show);

    // To LCR: no LFE; to stereo: no surround send values.
    show.apply(&[format(MAIN, BusFormat::Lcr)]).unwrap();
    assert_eq!(
        show.channel(KICK).unwrap().sends[0].lfe_db,
        f32::NEG_INFINITY
    );
    assert!(show.param(&lfe).is_err());
    show.channels[0].sends[0].position.azimuth = 45.0;
    show.validate().unwrap();
    show.apply(&[format(MAIN, BusFormat::Stereo)]).unwrap();
    let kick = show.channel(KICK).unwrap();
    assert_eq!(kick.sends[0].position, Position::DEFAULT);
    assert!(
        show.param(&azimuth).is_err(),
        "no surround send: no position"
    );
    assert_eq!(kick.position.azimuth, -110.0, "the channel keeps its value");
}

/// A surround bus feeds a bus of its own format, a stereo bus or a mono
/// bus. Any other pair is refused.
#[test]
fn validation_refuses_a_surround_send_to_another_surround_format() {
    let mut show = example_show();
    show.patch.outputs.clear();
    // VERB sends to MAIN.
    show.apply(&[format(VERB, BusFormat::Surround51)]).unwrap();
    show.apply(&[format(MAIN, BusFormat::Surround51)]).unwrap();
    assert_eq!(
        show.apply(&[format(MAIN, BusFormat::Surround71)]),
        Err(ModelError::SendFormat {
            from: VERB,
            to: MAIN
        })
    );
    show.apply(&[format(MAIN, BusFormat::Mono)]).unwrap();
}
