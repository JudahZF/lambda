//! The DT driver over the simulated DT: the bodies on the wire and the
//! values that come back.

use ah_dt_driver::{Dt, DtDriver, SimDt, Transport, from_hello};
use lambda_preamp_driver::{Driver, HostHello, SettingValue, Value};

/// A simulated DT that keeps every request body it is sent.
struct Recorder {
    dt: SimDt,
    sent: Vec<Vec<u8>>,
}

impl Transport for Recorder {
    fn find(&mut self) -> Vec<Dt> {
        self.dt.find()
    }

    fn send(&mut self, name: &str, body: &[u8]) -> Result<Vec<u8>, String> {
        self.sent.push(body.to_vec());
        self.dt.send(name, body)
    }
}

fn driver() -> DtDriver<Recorder> {
    let mut driver = DtDriver::new(Recorder {
        dt: SimDt::new(),
        sent: Vec::new(),
    });
    let found = driver.devices();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].device.id, SimDt::ID);
    assert_eq!(found[0].device.inputs.len(), 16);
    driver
}

#[test]
fn a_write_is_one_whole_record_set_and_reads_back() {
    let mut driver = driver();
    let read = driver.read(SimDt::ID, 2).unwrap();
    assert_eq!((read.gain_db, read.pad, read.phantom), (28.0, false, false));

    driver
        .write(SimDt::ID, 2, Value::Phantom(true), &read)
        .unwrap();
    let read = driver.read(SimDt::ID, 2).unwrap();
    driver
        .write(SimDt::ID, 2, Value::Gain(40.4), &read)
        .unwrap();

    // DT Preamp Control's 16-byte set: channel 2, +40 dB (0xa800 LE), 48 V
    // kept from the read before (flags bit 1).
    let sets: Vec<_> = (driver.transport().sent.iter())
        .filter(|body| body[1] == 1)
        .collect();
    assert_eq!(sets.len(), 2);
    assert_eq!(
        sets[1].as_slice(),
        [1, 1, 0, 0, 2, 0x00, 0xa8, 0b10, 0, 0, 0, 0, 0, 0, 0, 0]
    );
    let read = driver.read(SimDt::ID, 2).unwrap();
    assert_eq!((read.gain_db, read.pad, read.phantom), (40.0, false, true));
    // Every read is one "get all".
    assert!((driver.transport().sent.iter()).all(|body| body[1] == 1 || body == &[1, 3, 0, 0]));
}

#[test]
fn gain_is_clamped_to_the_dt_range() {
    let mut driver = driver();
    let read = driver.read(SimDt::ID, 0).unwrap();
    driver
        .write(SimDt::ID, 0, Value::Gain(75.0), &read)
        .unwrap();
    assert!(driver.read(SimDt::ID, 0).unwrap().show(Value::Gain(60.0)));
    driver
        .write(SimDt::ID, 0, Value::Gain(f32::NAN), &read)
        .unwrap();
    assert!(driver.read(SimDt::ID, 0).unwrap().show(Value::Gain(5.0)));
}

#[test]
fn a_dt_off_the_network_does_not_answer() {
    let mut driver = driver();
    driver.transport().dt.set_present(false);
    assert!(driver.devices().is_empty());
    assert!(driver.read_all(SimDt::ID).unwrap().is_err());
    assert!(driver.read(SimDt::ID, 0).is_err());
}

/// The settings are checked before a socket opens: no test here touches the
/// network.
#[test]
fn the_settings_are_checked() {
    let hello = |pairs: &[(&str, &str)]| HostHello {
        protocols: vec![1],
        settings: (pairs.iter())
            .map(|(key, value)| SettingValue {
                key: (*key).into(),
                value: (*value).into(),
            })
            .collect(),
        state_dir: String::new(),
    };
    assert!(from_hello(&hello(&[])).is_ok());
    assert!(from_hello(&hello(&[("transport", "sim")])).is_ok());
    let no_address = from_hello(&hello(&[("transport", "conmon")]))
        .err()
        .unwrap();
    assert!(no_address.contains("not an IPv4 address"), "{no_address}");
    let bad_mac = [
        ("transport", "conmon"),
        ("address", "10.0.0.9"),
        ("local-mac", "6c:1f"),
    ];
    assert!(from_hello(&hello(&bad_mac)).err().unwrap().contains("MAC"));
    assert!(from_hello(&hello(&[("transport", "udp")])).is_err());
}
