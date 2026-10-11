//! DNS-SD advertisements and address hints. TLS pins remain authoritative.

use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use lambda_protocol::EngineId;
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};

use crate::remote::DiscoveredEngine;

const SERVICE: &str = "_lambda._tcp.local.";

pub(crate) struct Advertisement {
    daemon: ServiceDaemon,
    fullname: String,
}

impl Advertisement {
    pub(crate) fn start(name: &str, id: EngineId, port: u16) -> Result<Self, mdns_sd::Error> {
        let daemon = ServiceDaemon::new()?;
        let result = (|| {
            let properties = HashMap::from([
                ("engine-id".to_owned(), id.0.to_string()),
                ("name".to_owned(), name.to_owned()),
            ]);
            let info = ServiceInfo::new(
                SERVICE,
                &id.0.to_string(),
                &format!("lambda-{}.local.", id.0),
                "",
                port,
                properties,
            )?
            .enable_addr_auto();
            let fullname = info.get_fullname().to_owned();
            daemon.register(info)?;
            Ok(fullname)
        })();
        match result {
            Ok(fullname) => Ok(Self { daemon, fullname }),
            Err(error) => {
                let _ = daemon.shutdown();
                Err(error)
            }
        }
    }
}

impl Drop for Advertisement {
    fn drop(&mut self) {
        if let Ok(withdrawn) = self.daemon.unregister(&self.fullname) {
            let _ = withdrawn.recv_timeout(Duration::from_secs(1));
        }
        if let Ok(stopped) = self.daemon.shutdown() {
            let _ = stopped.recv_timeout(Duration::from_secs(1));
        }
    }
}

pub(crate) fn discover(timeout: Duration) -> Result<Vec<DiscoveredEngine>, mdns_sd::Error> {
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
                        .filter(|name| crate::server::wire::valid_name(name))
                    else {
                        continue;
                    };
                    let mut addresses: Vec<_> = service
                        .get_addresses_v4()
                        .into_iter()
                        .map(|ip| std::net::SocketAddr::from((ip, service.get_port())))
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
