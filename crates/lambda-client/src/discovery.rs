//! DNS-SD browsing for `_lambda._tcp.local.` engines. Discovery records are
//! address hints: TLS pins and pairing make the trust.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use lambda_protocol::EngineId;
use mdns_sd::{ServiceDaemon, ServiceEvent};

use crate::wire::{self, SERVICE};

/// A discovered engine. Discovery records are hints, not trusted identities.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredEngine {
    /// Human-readable engine name.
    pub name: String,
    /// Stable engine identity announced in DNS-SD.
    pub engine_id: EngineId,
    /// Addresses on which to try TLS control.
    pub addresses: Vec<SocketAddr>,
}

/// Browses `_lambda._tcp.local.` for `timeout` and returns the engines that
/// are still announced at the end. Addresses are IPv4.
///
/// # Errors
/// The DNS-SD responder could not start or browse.
pub fn discover(timeout: Duration) -> Result<Vec<DiscoveredEngine>, mdns_sd::Error> {
    let daemon = ServiceDaemon::new()?;
    let result = (|| {
        let events = daemon.browse(SERVICE)?;
        let mut found = BTreeMap::new();
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            let Ok(event) = events.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            else {
                break;
            };
            match event {
                ServiceEvent::ServiceResolved(service) => {
                    let Some(engine_id) = service
                        .get_property_val_str("engine-id")
                        .and_then(|value| uuid::Uuid::parse_str(value).ok())
                        .map(EngineId)
                    else {
                        continue;
                    };
                    let Some(name) = service
                        .get_property_val_str("name")
                        .filter(|name| wire::valid_name(name))
                    else {
                        continue;
                    };
                    let mut addresses: Vec<_> = service
                        .get_addresses_v4()
                        .into_iter()
                        .map(|ip| SocketAddr::from((ip, service.get_port())))
                        .collect();
                    addresses.sort_unstable();
                    if !addresses.is_empty() {
                        found.insert(
                            service.get_fullname().to_owned(),
                            DiscoveredEngine {
                                name: name.to_owned(),
                                engine_id,
                                addresses,
                            },
                        );
                    }
                }
                ServiceEvent::ServiceRemoved(_, fullname) => {
                    found.remove(&fullname);
                }
                _ => {}
            }
        }
        Ok(found.into_values().collect())
    })();
    let _ = daemon.stop_browse(SERVICE);
    if let Ok(stopped) = daemon.shutdown() {
        let _ = stopped.recv_timeout(Duration::from_secs(1));
    }
    result
}

/// How long one browse runs.
const BROWSE_WINDOW: Duration = Duration::from_secs(2);
/// The pause between two browses.
const BROWSE_PAUSE: Duration = Duration::from_secs(8);

/// Browses on a background thread and keeps the last result. A UI reads
/// [`Browser::found`] without blocking. Drop stops and joins the thread.
pub struct Browser {
    found: Arc<Mutex<Vec<DiscoveredEngine>>>,
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Browser {
    /// Starts the browse thread.
    ///
    /// # Errors
    /// The thread could not start.
    pub fn start() -> std::io::Result<Self> {
        let found = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let results = Arc::clone(&found);
        let stopped = Arc::clone(&stop);
        let worker = thread::Builder::new()
            .name("lambda-discovery".into())
            .spawn(move || {
                while !stopped.load(Ordering::Acquire) {
                    if let Ok(engines) = discover(BROWSE_WINDOW)
                        && let Ok(mut found) = results.lock()
                    {
                        *found = engines;
                    }
                    let resume = Instant::now() + BROWSE_PAUSE;
                    while Instant::now() < resume {
                        if stopped.load(Ordering::Acquire) {
                            return;
                        }
                        thread::park_timeout(Duration::from_millis(100));
                    }
                }
            })?;
        Ok(Self {
            found,
            stop,
            worker: Some(worker),
        })
    }

    /// The engines of the last browse. Empty while the browse thread holds
    /// the result; this call never waits.
    pub fn found(&self) -> Vec<DiscoveredEngine> {
        self.found
            .try_lock()
            .map(|found| found.clone())
            .unwrap_or_default()
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}
