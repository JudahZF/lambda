//! The transport to a real DT: A&H `ConMon` packets over UDP
//! ([`ah_dt_preamp::conmon`]), as DT Preamp Control sends them.
//!
//! A request goes from port 8700 (or any free port, if another program
//! holds 8700) to the DT's port 8700. The DT sends the reply to port 8702 of
//! this machine and to the group 224.0.0.231:8702. The reply socket shares
//! port 8702 (Dante Virtual Soundcard or Dante Controller can hold it) and
//! joins the group, so the multicast copy arrives when another program takes
//! the unicast one.

use std::io::ErrorKind;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::time::{Duration, Instant};

use ah_dt_preamp::conmon::{Packet, REPLY_GROUP, REPLY_PORT, REQUEST_PORT};
use ah_dt_preamp::dt::Request;
use socket2::{Domain, Protocol, Socket, Type};

use crate::{Dt, Transport};

/// How long a request waits for its reply. A DT answered within 7 ms in the
/// capture.
pub const REPLY_WAIT: Duration = Duration::from_millis(300);

/// The `ConMon` transport to one DT.
pub struct ConMon {
    dt: SocketAddrV4,
    send: UdpSocket,
    replies: UdpSocket,
    mac: [u8; 6],
    sequence: u16,
    name: String,
    routes: crate::arc::Routes,
}

/// A UDP socket on `at` that shares its port with other programs.
fn shared(at: SocketAddrV4) -> std::io::Result<Socket> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_reuse_address(true)?;
    socket.set_reuse_port(true)?;
    socket.bind(&SocketAddr::V4(at).into())?;
    Ok(socket)
}

impl ConMon {
    /// Opens the transport to the DT at `dt` (port 8700): replies on port
    /// 8702 of every interface and the reply group, joined on the interface
    /// that reaches the DT. `mac` goes in the header of each request.
    ///
    /// # Errors
    ///
    /// A socket did not open, with the reason.
    pub fn open(dt: Ipv4Addr, mac: [u8; 6], name: String) -> Result<Self, String> {
        let local = local_ip(dt).map_err(|error| format!("no route to {dt}: {error}"))?;
        let replies = shared(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, REPLY_PORT))
            .map_err(|error| format!("the reply port {REPLY_PORT} did not open: {error}"))?;
        replies
            .join_multicast_v4(&REPLY_GROUP, &local)
            .map_err(|error| format!("the reply group did not join on {local}: {error}"))?;
        let send = shared(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, REQUEST_PORT))
            .or_else(|_| shared(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)))
            .map_err(|error| format!("the request socket did not open: {error}"))?;
        let mut transport = Self::over(
            SocketAddrV4::new(dt, REQUEST_PORT),
            send.into(),
            replies.into(),
            mac,
            name,
        );
        transport.routes = crate::arc::watch(dt, local);
        Ok(transport)
    }

    /// The transport over sockets that are open: for a test on loopback.
    pub fn over(
        dt: SocketAddrV4,
        send: UdpSocket,
        replies: UdpSocket,
        mac: [u8; 6],
        name: String,
    ) -> Self {
        Self {
            dt,
            send,
            replies,
            mac,
            sequence: 0,
            name,
            routes: crate::arc::Routes::default(),
        }
    }

    /// Drops the replies that arrived before this request: copies of
    /// earlier replies, and the replies to another controller.
    fn drain(&self) {
        let mut buffer = [0; 1500];
        if self.replies.set_nonblocking(true).is_ok() {
            while self.replies.recv_from(&mut buffer).is_ok() {}
        }
        let _ = self.replies.set_nonblocking(false);
    }

    /// Sends `body` and waits for the DT's reply to it: a body with the same
    /// command, and for a set the same body (the echo). Gives the DT's MAC
    /// address and the reply body.
    fn exchange(&mut self, body: &[u8]) -> Result<([u8; 6], Vec<u8>), String> {
        self.drain();
        let packet = Packet {
            sequence: self.sequence,
            mac: self.mac,
            body: body.to_vec(),
        };
        self.sequence = self.sequence.wrapping_add(1);
        (self.send.send_to(&packet.encode(), self.dt))
            .map_err(|error| format!("the request to {} did not go: {error}", self.dt))?;
        let deadline = Instant::now() + REPLY_WAIT;
        let mut buffer = [0; 1500];
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(format!("the DT at {} did not answer", self.dt.ip()));
            }
            let _ = self.replies.set_read_timeout(Some(left));
            let (len, from) = match self.replies.recv_from(&mut buffer) {
                Ok(got) => got,
                Err(error)
                    if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
                {
                    continue;
                }
                Err(error) => return Err(format!("the reply port failed: {error}")),
            };
            if from.ip() != *self.dt.ip() {
                continue;
            }
            let Ok(reply) = Packet::decode(&buffer[..len]) else {
                continue;
            };
            let is_set = body.get(1) == Some(&1);
            let answers = if is_set {
                reply.body == body
            } else {
                reply.body.get(1) == body.get(1)
            };
            if answers {
                return Ok((reply.mac, reply.body));
            }
        }
    }
}

/// The address of this machine on the interface that reaches `dt`.
fn local_ip(dt: Ipv4Addr) -> std::io::Result<Ipv4Addr> {
    let probe = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0))?;
    probe.connect(SocketAddrV4::new(dt, REQUEST_PORT))?;
    match probe.local_addr()? {
        SocketAddr::V4(local) => Ok(*local.ip()),
        SocketAddr::V6(_) => Err(ErrorKind::AddrNotAvailable.into()),
    }
}

/// A MAC address as `00:04:c4:17:c7:16`: the ID of a DT.
pub fn mac_text(mac: [u8; 6]) -> String {
    (mac.map(|byte| format!("{byte:02x}"))).join(":")
}

/// Parses `00:04:c4:17:c7:16` (or with `-`).
///
/// # Errors
///
/// The text is not six hex bytes.
pub fn parse_mac(text: &str) -> Result<[u8; 6], String> {
    let bytes: Vec<u8> = text
        .split([':', '-'])
        .map(|part| u8::from_str_radix(part, 16))
        .collect::<Result<_, _>>()
        .map_err(|_| format!("{text:?} is not a MAC address"))?;
    bytes
        .try_into()
        .map_err(|_| format!("{text:?} is not a MAC address"))
}

impl Transport for ConMon {
    /// The DT is found while it answers a version request.
    fn find(&mut self) -> Vec<Dt> {
        match self.exchange(&Request::GetVersion.encode()) {
            Ok((mac, _)) => vec![Dt {
                id: mac_text(mac),
                name: self.name.clone(),
            }],
            Err(_) => Vec::new(),
        }
    }

    fn send(&mut self, _name: &str, body: &[u8]) -> Result<Vec<u8>, String> {
        self.exchange(body).map(|(_, reply)| reply)
    }

    fn route(&self, input: u16) -> Option<lambda_preamp_driver::Route> {
        let routes = self
            .routes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        routes.get(&input).cloned()
    }
}
