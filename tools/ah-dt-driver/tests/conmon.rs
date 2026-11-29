//! The `ConMon` transport against a fake DT on loopback: the packets on the
//! wire, and the match of a reply to its request.

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::thread;

use ah_dt_driver::conmon::ConMon;
use ah_dt_driver::{DtDriver, SimDt, Transport};
use ah_dt_preamp::conmon::Packet;
use lambda_preamp_driver::{Driver, Value};

const OUR_MAC: [u8; 6] = [0x6c, 0x1f, 0xf7, 0x6e, 0x5c, 0xfa];
const DT_MAC: [u8; 6] = [0x00, 0x04, 0xc4, 0x17, 0xc7, 0x16];

fn loopback() -> UdpSocket {
    UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)).unwrap()
}

fn address(socket: &UdpSocket) -> SocketAddrV4 {
    match socket.local_addr().unwrap() {
        SocketAddr::V4(at) => at,
        SocketAddr::V6(_) => unreachable!("bound on IPv4 loopback"),
    }
}

/// A fake DT: it answers each request with the simulated DT's reply, sent
/// to `replies` as a DT does (not to the source port). Before the echo of
/// each set it sends the echo of another controller's set. It gives back
/// the requests it took.
fn fake_dt(
    socket: UdpSocket,
    replies: SocketAddrV4,
    count: usize,
) -> thread::JoinHandle<Vec<Packet>> {
    thread::spawn(move || {
        let mut dt = SimDt::new();
        let mut taken = Vec::new();
        let mut buffer = [0; 1500];
        let mut sequence = 0x5d_u16;
        let mut reply = |socket: &UdpSocket, body: Vec<u8>| {
            let packet = Packet {
                sequence,
                mac: DT_MAC,
                body,
            };
            sequence += 1;
            socket.send_to(&packet.encode(), replies).unwrap();
        };
        for _ in 0..count {
            let (len, _) = socket.recv_from(&mut buffer).unwrap();
            let request = Packet::decode(&buffer[..len]).unwrap();
            if request.body[1] == 1 {
                let mut other = request.body.clone();
                other[4] = 15;
                reply(&socket, dt.send(SimDt::NAME, &other).unwrap());
            }
            reply(&socket, dt.send(SimDt::NAME, &request.body).unwrap());
            taken.push(request);
        }
        taken
    })
}

#[test]
fn the_driver_reads_and_writes_a_dt_over_conmon() {
    let dt_socket = loopback();
    let replies = loopback();
    let reply_at = address(&replies);
    let dt_at = address(&dt_socket);
    // find, read (get all), write (set), read.
    let dt = fake_dt(dt_socket, reply_at, 4);
    let transport = ConMon::over(dt_at, loopback(), replies, OUR_MAC, "WB-DT168".into());
    let mut driver = DtDriver::new(transport);

    let found = driver.devices();
    assert_eq!(found.len(), 1);
    let id = found[0].device.id.clone();
    assert_eq!(
        (id.as_str(), found[0].device.name.as_str()),
        ("00:04:c4:17:c7:16", "WB-DT168")
    );
    let read = driver.read(&id, 0).unwrap();
    driver.write(&id, 0, Value::Gain(40.0), &read).unwrap();
    assert!(driver.read(&id, 0).unwrap().show(Value::Gain(40.0)));

    let taken = dt.join().unwrap();
    let sequences: Vec<u16> = taken.iter().map(|packet| packet.sequence).collect();
    assert_eq!(sequences, [0, 1, 2, 3]);
    assert!(taken.iter().all(|packet| packet.mac == OUR_MAC));
    assert_eq!(
        taken[2].body,
        [1, 1, 0, 0, 0, 0x00, 0xa8, 0, 0, 0, 0, 0, 0, 0, 0, 0]
    );
}

#[test]
fn a_dt_that_does_not_answer_is_not_found() {
    let silent = loopback();
    let dt_at = address(&silent);
    let mut transport = ConMon::over(dt_at, loopback(), loopback(), OUR_MAC, "DT".into());
    assert!(transport.find().is_empty());
    assert!(transport.send("DT", &[1, 3, 0, 0]).is_err());
}
