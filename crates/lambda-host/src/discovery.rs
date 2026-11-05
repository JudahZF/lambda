//! The DNS-SD advertisement of the server. Clients browse with
//! `lambda_client::discover`. TLS pins remain authoritative.

use std::collections::HashMap;
use std::time::Duration;

use lambda_client::wire::SERVICE;
use lambda_protocol::EngineId;
use mdns_sd::{ServiceDaemon, ServiceInfo};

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
