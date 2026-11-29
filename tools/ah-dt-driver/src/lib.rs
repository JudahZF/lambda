//! A Lambda preamp driver for Allen & Heath DT expanders (DT168, DT164-W),
//! written with `lambda-preamp-driver` over the `ah-dt-preamp` codecs.
//!
//! The driver speaks the DT's own message bodies ([`ah_dt_preamp::dt`])
//! through a [`Transport`]:
//!
//! - `transport` = `conmon`: [`conmon::ConMon`], A&H `ConMon` packets over
//!   UDP to the DT at the setting `address`, in the layout of a capture of
//!   DT Preamp Control and a DT168.
//! - `transport` = `sim` (or empty): [`SimDt`], a simulated DT that decodes
//!   the request bytes and answers with reply bytes, as the DT firmware does.
//!
//! This driver follows the mapping of `docs/preamp-drivers.md` section 9.

use std::collections::HashMap;
use std::time::Duration;

use ah_dt_preamp::dt::{self, Channel, Reply, Request};
use ah_dt_preamp::{Gain, Preamp};
pub mod arc;
pub mod conmon;

use lambda_preamp_driver::{
    Device, Driver, Found, GainSpan, HostHello, Input, Offer, Route, Value, Values,
};

/// The package name, as in `driver.json`.
pub const NAME: &str = "ah-dt";
/// The lowest and highest gain of a DT, whole dB (`Gain::MIN`, `Gain::MAX`).
pub const GAIN_DB: (i8, i8) = (5, 60);
/// A 48 V change mutes a DT input for 2 s: the longest mute.
pub const PHANTOM_MUTE: Duration = Duration::from_secs(2);
/// A pad change mutes a DT input for 100 ms.
pub const PAD_SETTLE_MS: u32 = 100;

/// A DT that a transport can reach.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dt {
    /// The device ID: from the hardware (the MAC address of Dante
    /// discovery), as a Dante device name can change.
    pub id: String,
    /// The display name, and the address that [`Transport::send`] takes.
    pub name: String,
}

/// Carries DT message bodies to a DT and back.
pub trait Transport {
    /// Every DT that the transport finds now.
    fn find(&mut self) -> Vec<Dt>;

    /// Sends one request body to the DT that [`Transport::find`] gave as
    /// `name` and gives its reply body.
    ///
    /// # Errors
    ///
    /// The DT did not answer, with the reason for the log.
    fn send(&mut self, name: &str, body: &[u8]) -> Result<Vec<u8>, String>;

    /// Where the audio of DT input `input` (0-based) enters this machine,
    /// if the transport knows.
    fn route(&self, _input: u16) -> Option<Route> {
        None
    }
}

impl Transport for Box<dyn Transport> {
    fn find(&mut self) -> Vec<Dt> {
        (**self).find()
    }

    fn send(&mut self, name: &str, body: &[u8]) -> Result<Vec<u8>, String> {
        (**self).send(name, body)
    }

    fn route(&self, input: u16) -> Option<Route> {
        (**self).route(input)
    }
}

/// The driver of the program, made from the hello's settings.
///
/// # Errors
///
/// A setting is not valid, or the `ConMon` sockets did not open.
pub fn from_hello(hello: &HostHello) -> Result<DtDriver<Box<dyn Transport>>, String> {
    let setting = |key| hello.setting(key).unwrap_or("").trim();
    let transport: Box<dyn Transport> = match setting("transport") {
        "" | "sim" => Box::new(SimDt::new()),
        "conmon" => {
            let address = setting("address");
            let dt: std::net::Ipv4Addr = (address.parse())
                .map_err(|_| format!("address {address:?} is not an IPv4 address"))?;
            let mac = match setting("local-mac") {
                "" => [0; 6],
                text => conmon::parse_mac(text)?,
            };
            let name = match setting("name") {
                "" => format!("DT at {dt}"),
                name => name.to_owned(),
            };
            Box::new(conmon::ConMon::open(dt, mac, name)?)
        }
        other => return Err(format!("transport {other:?} is not conmon or sim")),
    };
    Ok(DtDriver::new(transport))
}

/// The DT driver over a transport.
pub struct DtDriver<T> {
    transport: T,
    /// The Dante device name of each device ID, from the last find.
    names: HashMap<String, String>,
}

impl<T: Transport> DtDriver<T> {
    /// A driver over `transport`.
    pub fn new(transport: T) -> Self {
        Self {
            transport,
            names: HashMap::new(),
        }
    }

    /// The transport, for a test.
    pub const fn transport(&mut self) -> &mut T {
        &mut self.transport
    }

    fn request(&mut self, device: &str, request: Request) -> Result<Reply, String> {
        let name = self.names.get(device).ok_or("no such DT")?;
        let body = self.transport.send(name, &request.encode())?;
        Reply::decode(&body).map_err(|error| format!("the DT's reply is not valid: {error}"))
    }
}

/// The values that a read reports for a DT channel.
fn values(preamp: Preamp) -> Values {
    Values {
        gain_db: f32::from(preamp.gain.whole_db()),
        pad: preamp.pad,
        phantom: preamp.phantom,
        high_pass_hz: None,
    }
}

/// The DT channel settings nearest to `values`: the gain rounded to whole
/// dB and clamped to [`GAIN_DB`]. A gain that is not a number gives the
/// lowest.
#[expect(
    clippy::cast_possible_truncation,
    reason = "the gain is rounded and clamped to the DT's range first"
)]
fn nearest(values: &Values) -> Preamp {
    let (low, high) = GAIN_DB;
    let db = if values.gain_db.is_nan() {
        low
    } else {
        values
            .gain_db
            .round()
            .clamp(f32::from(low), f32::from(high)) as i8
    };
    Preamp {
        gain: Gain::from_db(db),
        pad: values.pad,
        phantom: values.phantom,
    }
}

impl<T: Transport> Driver for DtDriver<T> {
    fn devices(&mut self) -> Vec<Found> {
        let found = self.transport.find();
        let offer = Offer {
            gain: vec![GainSpan {
                min: f32::from(GAIN_DB.0),
                max: f32::from(GAIN_DB.1),
                step: 1.0,
            }],
            pad: true,
            phantom: true,
            high_pass: None,
            pad_settle_ms: PAD_SETTLE_MS,
        };
        (found.into_iter())
            .map(|dt| {
                self.names.insert(dt.id.clone(), dt.name.clone());
                let inputs = (0..u16::from(dt::CHANNELS))
                    .map(|number| Input {
                        number,
                        name: format!("In {}", number + 1),
                        offer: offer.clone(),
                        route: self.transport.route(number),
                    })
                    .collect();
                Found {
                    device: Device {
                        id: dt.id,
                        name: dt.name,
                        inputs,
                    },
                    longest_mute: PHANTOM_MUTE,
                }
            })
            .collect()
    }

    /// A DT read is one "get all": the app sends no "get one" (command 2).
    fn read(&mut self, device: &str, input: u16) -> Result<Values, String> {
        let all = self.read_all(device).unwrap_or_else(|| Ok(Vec::new()))?;
        (all.into_iter())
            .find_map(|(number, values)| (number == input).then_some(values))
            .ok_or_else(|| "no such input".into())
    }

    fn read_all(&mut self, device: &str) -> Option<Result<Vec<(u16, Values)>, String>> {
        Some(match self.request(device, Request::GetAll) {
            Ok(Reply::All(all)) => Ok((0..)
                .zip(all)
                .map(|(number, preamp)| (number, values(preamp)))
                .collect()),
            Ok(other) => Err(format!("the DT answered get all with {other:?}")),
            Err(why) => Err(why),
        })
    }

    /// A DT sets gain, pad and 48 V in one write, built on the read just
    /// before. Its reply is an echo of the set: a check that it arrived,
    /// not a state.
    fn write(
        &mut self,
        device: &str,
        input: u16,
        value: Value,
        read: &Values,
    ) -> Result<(), String> {
        let channel = u8::try_from(input)
            .ok()
            .and_then(|n| Channel::new(n).ok())
            .ok_or("no such input")?;
        let preamp = nearest(&read.with(value));
        match self.request(device, Request::SetMicPre(channel, preamp))? {
            Reply::MicPre(echo_channel, echo) if echo_channel == channel && echo == preamp => {
                Ok(())
            }
            other => Err(format!("the DT's echo {other:?} is not the set")),
        }
    }
}

/// A simulated DT168: 16 channels at +28 dB, pad and 48 V off, as a DT
/// with no saved state starts. It decodes request bodies and encodes reply
/// bodies from the layout in the `ah-dt-preamp` README, independently of
/// the crate's own codec. It does not simulate the mutes.
#[derive(Debug)]
pub struct SimDt {
    channels: [Preamp; dt::CHANNELS as usize],
    present: bool,
}

impl SimDt {
    /// The device ID of the simulated DT: an A&H-style MAC address.
    pub const ID: &str = "00:04:c4:00:d7:01";
    /// Its Dante device name.
    pub const NAME: &str = "DT168-Sim";

    /// A DT with every channel as the firmware's default.
    pub const fn new() -> Self {
        Self {
            channels: [Preamp::from_flags(Gain::DT_DEFAULT, 0); dt::CHANNELS as usize],
            present: true,
        }
    }

    /// One channel's settings now.
    pub fn channel(&self, channel: u8) -> Option<Preamp> {
        self.channels.get(usize::from(channel)).copied()
    }

    /// The DT goes off the network (`false`) or comes back.
    pub const fn set_present(&mut self, present: bool) {
        self.present = present;
    }
}

impl Default for SimDt {
    fn default() -> Self {
        Self::new()
    }
}

impl Transport for SimDt {
    fn find(&mut self) -> Vec<Dt> {
        if !self.present {
            return Vec::new();
        }
        vec![Dt {
            id: Self::ID.into(),
            name: Self::NAME.into(),
        }]
    }

    fn send(&mut self, name: &str, body: &[u8]) -> Result<Vec<u8>, String> {
        if !self.present || name != Self::NAME {
            return Err(format!("no Dante device {name:?} answers"));
        }
        match body {
            // Set, form 1: channel, gain LE16, flags. The DT echoes the body.
            [1, 1, 0, 0, channel, lo, hi, flags, ..] => {
                let slot = (self.channels.get_mut(usize::from(*channel)))
                    .ok_or_else(|| format!("channel {channel} is not below 16"))?;
                *slot = Preamp::from_flags(Gain(u16::from_le_bytes([*lo, *hi])), *flags);
                Ok(body.to_vec())
            }
            // Get all, form 1: 16 × (gain LE16, flags).
            [1, 3, 0, 0, ..] => {
                let mut reply = vec![1, 3, 0, 0];
                for preamp in &self.channels {
                    reply.extend(preamp.to_le_bytes());
                }
                Ok(reply)
            }
            // Version, form 0: controller firmware V1.4, board ID 0x08.
            [0, 4, 0, 0, ..] => Ok(vec![0, 4, 0, 0, 1, 4, 0x08]),
            _ => Err(format!("the DT does not answer the body {body:02x?}")),
        }
    }
}
