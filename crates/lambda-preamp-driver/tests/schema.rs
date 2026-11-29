//! The driver messages round-trip and match `spec/preamp-driver.cddl`; the
//! framing keeps its limits; the manifest is read and checked.

use lambda_preamp_driver::{
    Device, DriverHello, DriverMessage, Error, GainSpan, HighPass, HostHello, HostMessage, Input,
    InputState, MAX_MESSAGE_BYTES, Manifest, ManifestError, Message, Offer, Platform, Route, Set,
    SettingValue, State, Value, Values, read_frame, read_message, write_frame, write_message,
};
use minicbor::Encoder;

const SCHEMA: &str = include_str!("../../../spec/preamp-driver.cddl");

fn assert_matches(rule: &str, bytes: &[u8], what: &str) {
    let schema = format!("root = {rule}\n{SCHEMA}");
    if let Err(error) = cddl::validate_cbor_from_slice(&schema, bytes, None) {
        panic!("{what} does not match `{rule}` of spec/preamp-driver.cddl: {error}");
    }
}

fn dt_offer() -> Offer {
    Offer {
        gain: vec![GainSpan {
            min: 5.0,
            max: 60.0,
            step: 1.0,
        }],
        pad: true,
        phantom: true,
        high_pass: None,
        pad_settle_ms: 100,
    }
}

fn host_messages() -> Vec<HostMessage> {
    let set = |value| {
        HostMessage::Set(Set {
            device: "DT168-0012".into(),
            input: 3,
            value,
            seq: Some(12),
        })
    };
    vec![
        HostMessage::Hello(HostHello {
            protocols: vec![1],
            settings: vec![SettingValue {
                key: "interface".into(),
                value: "eth1".into(),
            }],
            state_dir: "/var/lib/lambda/preamp-drivers/ah-dt.state".into(),
        }),
        HostMessage::InControl(true),
        HostMessage::InControl(false),
        set(Value::Gain(42.0)),
        set(Value::Pad(false)),
        set(Value::Phantom(true)),
        set(Value::HighPass(Some(80.0))),
        set(Value::HighPass(None)),
        HostMessage::Set(Set {
            device: "DT168-0012".into(),
            input: 3,
            value: Value::Gain(10.0),
            seq: None,
        }),
    ]
}

fn driver_messages() -> Vec<DriverMessage> {
    let values = Values {
        gain_db: 42.0,
        pad: false,
        phantom: true,
        high_pass_hz: None,
    };
    vec![
        DriverMessage::Hello(DriverHello {
            protocol: 1,
            name: "ah-dt".into(),
            version: "0.1.0".into(),
        }),
        DriverMessage::Device(Device {
            id: "DT168-0012".into(),
            name: "Stage left".into(),
            inputs: vec![
                Input {
                    number: 0,
                    name: "In 1".into(),
                    offer: dt_offer(),
                    route: Some(Route {
                        device: "AUDINATE-DVS-UID".into(),
                        channel: 0,
                    }),
                },
                Input {
                    number: 1,
                    name: "In 2".into(),
                    offer: Offer {
                        gain: vec![
                            GainSpan {
                                min: 0.0,
                                max: 0.0,
                                step: 0.0,
                            },
                            GainSpan {
                                min: 10.0,
                                max: 60.0,
                                step: 0.5,
                            },
                        ],
                        pad: false,
                        phantom: true,
                        high_pass: Some(HighPass {
                            min_hz: 20.0,
                            max_hz: 400.0,
                        }),
                        pad_settle_ms: 0,
                    },
                    route: None,
                },
            ],
        }),
        DriverMessage::State(State {
            device: Some("DT168-0012".into()),
            inputs: vec![
                InputState {
                    input: 0,
                    values: Some(values),
                    done: Some(12),
                },
                InputState {
                    input: 1,
                    values: Some(Values {
                        high_pass_hz: Some(120.0),
                        ..values
                    }),
                    done: Some(0),
                },
                InputState {
                    input: 2,
                    values: None,
                    done: None,
                },
            ],
            boot: Some(7),
        }),
        DriverMessage::State(State {
            device: Some("DT168-0012".into()),
            inputs: vec![InputState {
                input: 0,
                values: Some(values),
                done: Some(3),
            }],
            boot: None,
        }),
        DriverMessage::State(State::EMPTY),
    ]
}

/// Every message of both directions decodes to itself and matches its rule
/// of the schema.
#[test]
fn every_message_round_trips_and_matches_the_schema() {
    for message in host_messages() {
        let bytes = message.encode();
        assert_eq!(HostMessage::decode(&bytes).unwrap(), Some(message.clone()));
        assert_matches("host-message", &bytes, &format!("{message:?}"));
    }
    for message in driver_messages() {
        let bytes = message.encode();
        assert_eq!(
            DriverMessage::decode(&bytes).unwrap(),
            Some(message.clone())
        );
        assert_matches("driver-message", &bytes, &format!("{message:?}"));
    }
}

/// The empty state is exactly `{0: 5, 1: {1: []}}`: no device, an empty
/// input list, no boot number.
#[test]
fn the_empty_state_has_no_device_and_no_input() {
    assert_eq!(
        DriverMessage::State(State::EMPTY).encode(),
        [0xa2, 0x00, 0x05, 0x01, 0xa1, 0x01, 0x80]
    );
}

/// An addition does not break a reader: an unknown kind decodes as `None`,
/// and unknown keys in the envelope and in a body are skipped. Both match
/// the schema, which allows them.
#[test]
fn unknown_kinds_and_keys_are_ignored() {
    let mut e = Encoder::new(Vec::new());
    e.map(2).unwrap().u32(0).unwrap().u32(40).unwrap();
    e.u32(1).unwrap().map(0).unwrap();
    let unknown = e.into_writer();
    assert!(HostMessage::decode(&unknown).unwrap().is_none());
    assert!(DriverMessage::decode(&unknown).unwrap().is_none());

    // An InControl with a key 9 in the envelope and a key 3 in the body.
    let mut e = Encoder::new(Vec::new());
    e.map(3).unwrap().u32(0).unwrap().u32(1).unwrap();
    e.u32(1).unwrap().map(2).unwrap();
    e.u32(0).unwrap().bool(true).unwrap();
    e.u32(3).unwrap().str("later").unwrap();
    e.u32(9).unwrap().array(0).unwrap();
    let extended = e.into_writer();
    assert_eq!(
        HostMessage::decode(&extended).unwrap(),
        Some(HostMessage::InControl(true))
    );
    assert_matches("host-message", &extended, "an extended InControl");
}

/// Bytes that are not one CBOR map are `NotCbor`; a known kind whose body
/// does not match is `Invalid`, and the framing holds.
#[test]
fn bytes_that_are_not_a_message_are_refused() {
    for bytes in [&[0xff][..], &[0x80], &[0xa0], &[0xa1, 0x00, 0x01, 0x00]] {
        assert!(
            matches!(HostMessage::decode(bytes), Err(Error::NotCbor)),
            "{bytes:x?}"
        );
    }
    let mut e = Encoder::new(Vec::new());
    e.map(2).unwrap().u32(0).unwrap().u32(2).unwrap();
    e.u32(1).unwrap().map(0).unwrap();
    assert!(matches!(
        HostMessage::decode(&e.into_writer()),
        Err(Error::Invalid(_))
    ));
}

/// A message of 64 KiB passes; one byte more is refused on write (nothing
/// is written) and on read (from its length alone). A closed input is
/// `End`, at a boundary and inside a message.
#[test]
fn the_framing_keeps_its_limit_and_reports_the_end() {
    let mut pipe = Vec::new();
    let largest = vec![0; MAX_MESSAGE_BYTES];
    write_frame(&mut pipe, &largest).unwrap();
    assert!(matches!(
        write_frame(&mut pipe, &vec![0; MAX_MESSAGE_BYTES + 1]),
        Err(Error::TooLong(65_537))
    ));
    write_message(&mut pipe, &HostMessage::InControl(true)).unwrap();
    let mut reader = pipe.as_slice();
    assert_eq!(read_frame(&mut reader).unwrap(), largest);
    assert_eq!(
        read_message::<HostMessage>(&mut reader).unwrap(),
        Some(HostMessage::InControl(true))
    );
    assert!(matches!(read_frame(&mut reader), Err(Error::End)));

    let too_long = 65_537_u32.to_be_bytes();
    assert!(matches!(
        read_frame(&mut too_long.as_slice()),
        Err(Error::TooLong(65_537))
    ));
    let cut = [0, 0, 0, 9, 0xa0];
    assert!(matches!(read_frame(&mut cut.as_slice()), Err(Error::End)));
}

const EXAMPLE_MANIFEST: &str = r#"{
  "name": "ah-dt",
  "title": "Allen & Heath DT",
  "version": "0.1.0",
  "protocol": 1,
  "platform": "linux-x86_64",
  "run": "bin/ah-dt-driver",
  "settings": [{ "key": "interface", "title": "Dante interface" }],
  "homepage": "an unknown key is ignored"
}"#;

/// The manifest of plan section 03 reads, and matches the schema.
#[test]
fn the_plan_manifest_reads_and_matches_the_schema() {
    let manifest = Manifest::parse(EXAMPLE_MANIFEST).unwrap();
    assert_eq!(manifest.name, "ah-dt");
    assert_eq!(manifest.platform, Platform::LinuxX86_64);
    assert_eq!(manifest.platform.as_str(), "linux-x86_64");
    assert_eq!(manifest.settings[0].key, "interface");
    let schema = format!("root = manifest\n{SCHEMA}");
    cddl::validate_json_from_str(&schema, EXAMPLE_MANIFEST, None).unwrap();
}

/// Each check of the manifest refuses what it must: the name, the
/// platform, a run path that leaves the package, and the settings.
#[test]
fn a_bad_manifest_is_refused_with_its_fault() {
    let with = |key: &str, value: &str| {
        let mut json: serde_json::Value = serde_json::from_str(EXAMPLE_MANIFEST).unwrap();
        json[key] = serde_json::from_str(value).unwrap();
        Manifest::parse(&json.to_string())
    };
    for name in [
        r#""""#,
        r#""AH-DT""#,
        r#""ah_dt""#,
        &format!("\"{}\"", "a".repeat(33)),
    ] {
        assert_eq!(with("name", name), Err(ManifestError::Name), "{name}");
    }
    assert!(with("name", &format!("\"{}\"", "a".repeat(32))).is_ok());
    assert!(matches!(
        with("platform", r#""windows-x86_64""#),
        Err(ManifestError::Json(_))
    ));
    for run in [
        r#""""#,
        r#""/bin/sh""#,
        r#""../other/bin""#,
        r#""bin/../../x""#,
    ] {
        assert_eq!(with("run", run), Err(ManifestError::Run), "{run}");
    }
    assert_eq!(
        with(
            "settings",
            r#"[{"key": "a", "title": "A"}, {"key": "a", "title": "B"}]"#
        ),
        Err(ManifestError::Settings)
    );
    assert_eq!(with("title", r#""""#), Err(ManifestError::Text("title")));
}

/// The schema's `* extra` does not make it accept anything: a set without
/// its value and a state of a box with no input do not match.
#[test]
fn the_schema_refuses_a_missing_key() {
    let mut e = Encoder::new(Vec::new());
    e.map(2).unwrap().u32(0).unwrap().u32(2).unwrap();
    e.u32(1).unwrap().map(2).unwrap();
    e.u32(0).unwrap().str("DT168-0012").unwrap();
    e.u32(1).unwrap().u32(3).unwrap();
    let schema = format!("root = host-message\n{SCHEMA}");
    assert!(cddl::validate_cbor_from_slice(&schema, &e.into_writer(), None).is_err());

    let boxed_empty = DriverMessage::State(State {
        device: Some("DT168-0012".into()),
        inputs: vec![],
        boot: None,
    });
    let schema = format!("root = driver-message\n{SCHEMA}");
    assert!(cddl::validate_cbor_from_slice(&schema, &boxed_empty.encode(), None).is_err());
}
