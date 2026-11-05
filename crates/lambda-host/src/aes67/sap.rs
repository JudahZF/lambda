//! The SAP thread: finds the streams that other hosts announce, and
//! announces the host's sent streams (RFC 2974).

use std::io;
use std::net::{Ipv4Addr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use lambda_model::StreamId;
use quanta_aes67::sap::{ANNOUNCE_INTERVAL, SAP_ADDRESS, SapKind, SapMessage, message_hash};
use quanta_aes67::sdp::StreamDescription;

use super::streams::Announced;

/// How long a read waits, so that the thread sees changes and the stop.
const WAIT: Duration = Duration::from_millis(200);

/// A session that is not announced again for this long is gone: ten
/// announce intervals (RFC 2974 section 3.1).
const TIMEOUT: Duration = Duration::from_secs(10 * ANNOUNCE_INTERVAL.as_secs());

/// The largest UDP datagram.
const DATAGRAM: usize = 65_536;

/// One announced session.
struct Entry {
    found: Announced,
    hash: u16,
    seen: Instant,
}

/// What the SAP thread and the control thread share.
#[derive(Default)]
struct Shared {
    /// The sessions of other hosts, in the order of their first
    /// announcement.
    found: Vec<Entry>,
    /// The SDP text of each sent stream that the host announces now.
    announce: Vec<(StreamId, String)>,
}

/// The control thread's end of the SAP thread. Dropping it deletes every
/// announcement and joins the thread.
pub(super) struct Sap {
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Sap {
    /// Joins the SAP group on `interface` and starts the thread.
    ///
    /// # Errors
    ///
    /// The socket did not open, or the thread did not start.
    pub(super) fn start(interface: Ipv4Addr) -> io::Result<Self> {
        let socket = super::multicast_socket(SAP_ADDRESS, interface)?;
        socket.set_nonblocking(false)?;
        socket.set_read_timeout(Some(WAIT))?;
        let shared = Arc::new(Mutex::new(Shared::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let shared = Arc::clone(&shared);
            let stop = Arc::clone(&stop);
            thread::Builder::new()
                .name("lambda-aes67-sap".into())
                .spawn(move || run(&socket, interface, &shared, &stop))?
        };
        Ok(Self {
            shared,
            stop,
            thread: Some(thread),
        })
    }

    /// The sessions that other hosts announce now.
    pub(super) fn found(&self) -> Vec<Announced> {
        lock(&self.shared)
            .found
            .iter()
            .map(|entry| entry.found.clone())
            .collect()
    }

    /// Sets the SDP text of each sent stream to announce. The thread
    /// announces a new or changed text at once, and deletes a text that
    /// is gone.
    pub(super) fn announce(&self, announce: Vec<(StreamId, String)>) {
        lock(&self.shared).announce = announce;
    }
}

impl Drop for Sap {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn lock(shared: &Mutex<Shared>) -> std::sync::MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// An announcement that the thread sent.
struct Sent {
    id: StreamId,
    sdp: String,
    next: Instant,
}

fn run(socket: &UdpSocket, interface: Ipv4Addr, shared: &Mutex<Shared>, stop: &AtomicBool) {
    let mut buffer = vec![0; DATAGRAM];
    let mut out = Vec::new();
    let mut sent: Vec<Sent> = Vec::new();
    let mut write = |kind, sdp: &str| {
        out.clear();
        SapMessage {
            kind,
            hash: message_hash(sdp),
            origin: interface,
            sdp,
        }
        .write(&mut out);
        // A lost announcement is sent again at the next interval.
        let _ = socket.send_to(&out, SAP_ADDRESS);
    };
    while !stop.load(Ordering::Acquire) {
        if let Ok(len) = socket.recv(&mut buffer)
            && let Ok(message) = SapMessage::parse(&buffer[..len])
        {
            let own = message.origin == interface
                && sent
                    .iter()
                    .any(|sent| message_hash(&sent.sdp) == message.hash);
            if !own {
                take(&mut lock(shared).found, &message);
            }
        }
        let now = Instant::now();
        let announce = {
            let mut shared = lock(shared);
            shared
                .found
                .retain(|entry| now.duration_since(entry.seen) < TIMEOUT);
            shared.announce.clone()
        };
        sent.retain(|old| {
            let current = announce
                .iter()
                .any(|(id, sdp)| *id == old.id && *sdp == old.sdp);
            if !current {
                write(SapKind::Delete, &old.sdp);
            }
            current
        });
        for (id, sdp) in announce {
            match sent.iter_mut().find(|sent| sent.id == id) {
                Some(sent) if now >= sent.next => {
                    write(SapKind::Announce, &sent.sdp);
                    sent.next = now + ANNOUNCE_INTERVAL;
                }
                Some(_) => {}
                None => {
                    write(SapKind::Announce, &sdp);
                    sent.push(Sent {
                        id,
                        sdp,
                        next: now + ANNOUNCE_INTERVAL,
                    });
                }
            }
        }
    }
    for old in &sent {
        write(SapKind::Delete, &old.sdp);
    }
}

/// Adds, replaces or removes the session of one message from another
/// host. A session is one origin and one session name: a new version
/// replaces the old.
fn take(found: &mut Vec<Entry>, message: &SapMessage<'_>) {
    let description = StreamDescription::parse(message.sdp);
    let session = match &description {
        Ok(description) => description.name.clone(),
        // The session name of a description that Lambda cannot use, so
        // that a receive of it can say why.
        Err(_) => message
            .sdp
            .lines()
            .find_map(|line| line.trim_end().strip_prefix("s="))
            .unwrap_or_default()
            .to_owned(),
    };
    match message.kind {
        SapKind::Delete => found
            .retain(|entry| !(entry.found.origin == message.origin && entry.hash == message.hash)),
        SapKind::Announce => {
            let entry = Entry {
                found: Announced {
                    origin: message.origin,
                    session,
                    description: description.map_err(|error| error.to_string()),
                },
                hash: message.hash,
                seen: Instant::now(),
            };
            match found.iter_mut().find(|old| {
                old.found.origin == entry.found.origin && old.found.session == entry.found.session
            }) {
                Some(old) => *old = entry,
                None => found.push(entry),
            }
        }
    }
}
