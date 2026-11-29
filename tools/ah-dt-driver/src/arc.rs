//! Dante ARC (UDP): the channel lists and receive subscriptions of Dante
//! devices, to learn which receiver channel carries each DT input.
//!
//! Provenance: **capture** for the layout of the header, the transmit
//! channels, their labels and an unsubscribed receive channel (Dante
//! Controller and a DT168, 29 November 2026). The two text offsets of a
//! subscribed receive channel (transmit channel, transmit device) are
//! inferred from the same record; no subscribed record was captured yet, so
//! [`routes`] accepts the two texts in either order.
//!
//! Header, both directions: `27 29`, length BE16 (whole message), transaction
//! BE16, opcode BE16, then `00 00` in a request and the result BE16 in a
//! reply (`00 01`: done). A list request has the body `00 00 00 01`, the
//! first channel BE16, and a last word. A list reply starts with two bytes
//! (all, in this reply), then fixed records whose string fields are offsets
//! from the start of the message to NUL-terminated text.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

/// The mDNS service type of a device's ARC port.
pub const SERVICE: &str = "_netaudio-arc._udp.local.";
/// Transmit channels: number and default name.
pub const TX_CHANNELS: u16 = 0x2000;
/// Transmit channel labels: the names that a user gave.
pub const TX_LABELS: u16 = 0x2010;
/// Receive channels: name and subscription.
pub const RX_CHANNELS: u16 = 0x3000;

const MAGIC: [u8; 2] = [0x27, 0x29];
const HEADER: usize = 10;
const WAIT: Duration = Duration::from_millis(500);

/// A list request for the channels from `first` (1-based).
pub fn list_request(transaction: u16, opcode: u16, first: u16) -> Vec<u8> {
    let last_word: u16 = if opcode == TX_LABELS { 0x20 } else { 0 };
    let mut out = Vec::with_capacity(16);
    out.extend(MAGIC);
    out.extend(16_u16.to_be_bytes());
    out.extend(transaction.to_be_bytes());
    out.extend(opcode.to_be_bytes());
    out.extend([0, 0, 0, 1]);
    out.extend(first.to_be_bytes());
    out.extend(last_word.to_be_bytes());
    out
}

/// The NUL-terminated text at `offset` from the start of `message`. Offset
/// 0 is no text.
fn text_at(message: &[u8], offset: u16) -> Option<String> {
    let start = usize::from(offset);
    if start == 0 {
        return None;
    }
    let rest = message.get(start..)?;
    let end = rest
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(rest.len());
    Some(String::from_utf8_lossy(&rest[..end]).into_owned())
}

fn word(message: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes([
        *message.get(at)?,
        *message.get(at + 1)?,
    ]))
}

/// The records of a list reply: `size` bytes each, after the two count
/// bytes. Gives the number of all channels and the records.
fn records(message: &[u8], size: usize) -> Option<(u16, Vec<&[u8]>)> {
    if message.get(..2)? != MAGIC {
        return None;
    }
    let all = u16::from(*message.get(HEADER)?);
    let here = usize::from(*message.get(HEADER + 1)?);
    let start = HEADER + 2;
    let list = (0..here)
        .map(|index| message.get(start + index * size..start + (index + 1) * size))
        .collect::<Option<Vec<_>>>()?;
    Some((all, list))
}

/// A receive channel and the transmit channel it is subscribed to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RxChannel {
    /// The channel number, from 1.
    pub number: u16,
    /// Its name.
    pub name: String,
    /// The two texts of its subscription: the transmit channel and the
    /// transmit device, in the inferred order.
    pub source: Option<(String, String)>,
}

/// The receive channels of a [`RX_CHANNELS`] reply, and the number of all.
/// Record, 20 bytes: number, flags, sample-rate offset, transmit channel
/// offset, transmit device offset, name offset, status.
pub fn rx_channels(message: &[u8]) -> Option<(u16, Vec<RxChannel>)> {
    let (all, list) = records(message, 20)?;
    let channels = list
        .into_iter()
        .map(|record| {
            let channel = text_at(message, word(record, 6)?);
            let device = text_at(message, word(record, 8)?);
            Some(RxChannel {
                number: word(record, 0)?,
                name: text_at(message, word(record, 10)?).unwrap_or_default(),
                source: channel.zip(device),
            })
        })
        .collect::<Option<_>>()?;
    Some((all, channels))
}

/// The transmit channels of a [`TX_CHANNELS`] reply: number and default
/// name. Record, 8 bytes: number, flags, sample-rate offset, name offset.
pub fn tx_channels(message: &[u8]) -> Option<(u16, Vec<(u16, String)>)> {
    let (all, list) = records(message, 8)?;
    let channels = list
        .into_iter()
        .map(|record| Some((word(record, 0)?, text_at(message, word(record, 6)?)?)))
        .collect::<Option<_>>()?;
    Some((all, channels))
}

/// The labels of a [`TX_LABELS`] reply: channel number and label. Record,
/// 6 bytes: index, channel number, label offset.
pub fn tx_labels(message: &[u8]) -> Option<Vec<(u16, String)>> {
    let (_, list) = records(message, 6)?;
    list.into_iter()
        .map(|record| Some((word(record, 2)?, text_at(message, word(record, 4)?)?)))
        .collect()
}

/// A Dante device found by mDNS: its name and ARC address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    /// The Dante device name.
    pub name: String,
    /// Its ARC address.
    pub arc: SocketAddr,
}

/// The Dante devices that answer an mDNS browse within `wait`.
///
/// # Errors
///
/// mDNS did not start.
pub fn discover(wait: Duration) -> Result<Vec<Device>, String> {
    let mdns = mdns_sd::ServiceDaemon::new().map_err(|error| format!("mDNS: {error}"))?;
    let events = mdns
        .browse(SERVICE)
        .map_err(|error| format!("mDNS: {error}"))?;
    let deadline = Instant::now() + wait;
    let mut found: HashMap<String, Device> = HashMap::new();
    while let Ok(event) = events.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        let mdns_sd::ServiceEvent::ServiceResolved(service) = event else {
            continue;
        };
        let name = (service.fullname.strip_suffix(&format!(".{SERVICE}")))
            .unwrap_or(&service.fullname)
            .to_owned();
        let address = (service.addresses.iter())
            .map(mdns_sd::ScopedIp::to_ip_addr)
            .find(IpAddr::is_ipv4);
        if let Some(ip) = address {
            let arc = SocketAddr::new(ip, service.port);
            found.insert(name.clone(), Device { name, arc });
        }
    }
    let _ = mdns.shutdown();
    let mut devices: Vec<Device> = found.into_values().collect();
    devices.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(devices)
}

/// An ARC client: one request at a time, matched by transaction.
pub struct Client {
    socket: UdpSocket,
    transaction: u16,
}

impl Client {
    /// A client on a free UDP port.
    ///
    /// # Errors
    ///
    /// The socket did not open.
    pub fn open() -> Result<Self, String> {
        let socket = UdpSocket::bind("0.0.0.0:0").map_err(|error| error.to_string())?;
        Ok(Self {
            socket,
            transaction: 0x100,
        })
    }

    /// Sends one list request and gives the reply.
    ///
    /// # Errors
    ///
    /// No reply within 500 ms.
    pub fn ask(&mut self, to: SocketAddr, opcode: u16, first: u16) -> Result<Vec<u8>, String> {
        self.transaction = self.transaction.wrapping_add(1);
        let request = list_request(self.transaction, opcode, first);
        (self.socket.send_to(&request, to)).map_err(|error| format!("ARC to {to}: {error}"))?;
        let deadline = Instant::now() + WAIT;
        let mut buffer = vec![0; 2048];
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(format!("{to} did not answer ARC {opcode:#06x}"));
            }
            let _ = self.socket.set_read_timeout(Some(left));
            let Ok((len, from)) = self.socket.recv_from(&mut buffer) else {
                continue;
            };
            let reply = &buffer[..len];
            if from == to && word(reply, 4) == Some(self.transaction) {
                return Ok(reply.to_vec());
            }
        }
    }

    /// Every receive channel of the device at `to`, page by page.
    ///
    /// # Errors
    ///
    /// A page did not come, or did not decode.
    pub fn rx_channels(&mut self, to: SocketAddr) -> Result<Vec<RxChannel>, String> {
        let mut channels = Vec::new();
        loop {
            let first = u16::try_from(channels.len() + 1).unwrap_or(u16::MAX);
            let reply = self.ask(to, RX_CHANNELS, first)?;
            let (all, page) = rx_channels(&reply).ok_or("an RX page did not decode")?;
            let empty = page.is_empty();
            channels.extend(page);
            if empty || channels.len() >= usize::from(all) {
                return Ok(channels);
            }
        }
    }

    /// The names of the transmit channels of the device at `to`, each to its
    /// number: default names and labels.
    ///
    /// # Errors
    ///
    /// A reply did not come, or did not decode.
    pub fn tx_names(&mut self, to: SocketAddr) -> Result<HashMap<String, u16>, String> {
        let mut names = HashMap::new();
        let mut seen = 0;
        loop {
            let first = u16::try_from(seen + 1).unwrap_or(u16::MAX);
            let reply = self.ask(to, TX_CHANNELS, first)?;
            let (all, page) = tx_channels(&reply).ok_or("a TX page did not decode")?;
            seen += page.len();
            let empty = page.is_empty();
            names.extend(page.into_iter().map(|(number, name)| (name, number)));
            if empty || seen >= usize::from(all) {
                break;
            }
        }
        let reply = self.ask(to, TX_LABELS, 1)?;
        let labels = tx_labels(&reply).ok_or("the TX labels did not decode")?;
        names.extend(labels.into_iter().map(|(number, label)| (label, number)));
        Ok(names)
    }
}

/// One route: a DT input that a receiver channel carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Route {
    /// The DT transmit channel (its input), from 1.
    pub input: u16,
    /// The receiving device.
    pub receiver: String,
    /// Its receive channel, from 1.
    pub channel: u16,
}

/// The routes from the device `dt` (its Dante name and transmit names) to
/// the receive channels of `receivers`. A subscription matches if one of
/// its texts is `dt` and the other a transmit name of `dt`, in either
/// order.
pub fn routes<'a, S: std::hash::BuildHasher>(
    dt: &str,
    tx_names: &HashMap<String, u16, S>,
    receivers: impl IntoIterator<Item = (&'a str, &'a [RxChannel])>,
) -> Vec<Route> {
    let mut routes = Vec::new();
    for (receiver, channels) in receivers {
        for channel in channels {
            let Some((first, second)) = &channel.source else {
                continue;
            };
            let tx_channel = if second == dt {
                first
            } else if first == dt {
                second
            } else {
                continue;
            };
            if let Some(&input) = tx_names.get(tx_channel) {
                routes.push(Route {
                    input,
                    receiver: receiver.to_owned(),
                    channel: channel.number,
                });
            }
        }
    }
    routes
}

/// The Core Audio device of Dante Virtual Soundcard: its receive channels
/// are that device's input channels. None where DVS has no such device.
pub const DVS_DEVICE: Option<&str> = if cfg!(target_os = "macos") {
    Some("AUDINATE-DVS-UID")
} else {
    None
};

/// How often the routing is read again.
pub const WATCH_EVERY: Duration = Duration::from_secs(10);

/// The routes of each DT input (0-based) to this machine, as last read.
pub type Routes = Arc<Mutex<HashMap<u16, lambda_preamp_driver::Route>>>;

/// Reads, every [`WATCH_EVERY`] in a thread, which receive channels of this
/// machine's Dante device (the one at `local`) carry the inputs of the DT
/// at `dt`. Empty, with no thread, where [`DVS_DEVICE`] is None. A read
/// that fails keeps the routes of the last good one.
pub fn watch(dt: Ipv4Addr, local: Ipv4Addr) -> Routes {
    let routes = Routes::default();
    let Some(device) = DVS_DEVICE else {
        return routes;
    };
    let shared = Arc::clone(&routes);
    let spawned = thread::Builder::new()
        .name("dante-routes".into())
        .spawn(move || {
            loop {
                match read_routes(dt, local) {
                    Ok(found) => {
                        let found = (found.into_iter())
                            .map(|route| {
                                let channel = lambda_preamp_driver::Route {
                                    device: device.to_owned(),
                                    channel: route.channel.saturating_sub(1),
                                };
                                (route.input.saturating_sub(1), channel)
                            })
                            .collect();
                        *shared.lock().unwrap_or_else(PoisonError::into_inner) = found;
                    }
                    Err(why) => eprintln!("ah-dt: the Dante routing was not read: {why}"),
                }
                thread::sleep(WATCH_EVERY);
            }
        });
    if let Err(error) = spawned {
        eprintln!("ah-dt: the Dante routing thread did not start: {error}");
    }
    routes
}

/// One read of the routes from the DT at `dt` to the Dante device at
/// `local`.
fn read_routes(dt: Ipv4Addr, local: Ipv4Addr) -> Result<Vec<Route>, String> {
    let devices = discover(Duration::from_secs(3))?;
    let at = |ip: Ipv4Addr| {
        devices
            .iter()
            .find(|device| device.arc.ip() == IpAddr::V4(ip))
    };
    let dt_device = at(dt).ok_or_else(|| format!("no Dante device at {dt}"))?;
    let receiver = at(local).ok_or_else(|| format!("no Dante device on this machine ({local})"))?;
    let mut client = Client::open()?;
    let names = client.tx_names(dt_device.arc)?;
    let channels = client.rx_channels(receiver.arc)?;
    Ok(routes(
        &dt_device.name,
        &names,
        [(receiver.name.as_str(), channels.as_slice())],
    ))
}
