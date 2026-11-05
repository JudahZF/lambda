//! Sets the engine's protected group on the Tunnel master (Tunnel
//! ROUTE-86): `lambda-engine protect`. Neither the Tunnel CLI nor the
//! desktop Network screen sends `SetProtection` yet.

use std::net::SocketAddrV4;
use std::thread;
use std::time::{Duration, Instant};

use tunnel_device::{
    Client, ClientConfig, ClientError, ClientIdentity, Credentials, MdnsDiscovery,
};
use tunnel_host::runtime::thread::ThreadRuntime;
use tunnel_types::{EndpointId, ErrorCode, GroupId, ProtectGroup, ProtectGroups, TxnReply};

use super::Role;
use crate::paths::{Paths, Settings};
use crate::tunnel::{Endpoints, Interfaces, TunnelControl};

/// How long one answer of the master may take.
const ANSWER: Duration = Duration::from_secs(30);

/// How long `SetProtection` is sent again while the master is busy.
const BUSY: Duration = Duration::from_secs(15);

/// The protected group did not reach the master.
#[derive(Debug, thiserror::Error)]
pub enum GroupError {
    /// The settings give no protected group.
    #[error("this engine has no protected group; set --role main or backup with --group first")]
    NotProtected,
    /// Tunnel is off.
    #[error("Tunnel is off; set --tunnel-interface first")]
    NoTunnel,
    /// No Tunnel device ran with this data directory yet.
    #[error("the Tunnel device has not run here yet; serve a Tunnel show first")]
    NotStarted,
    /// The system credentials cannot be read.
    #[error(
        "cannot read the Tunnel system credentials ({0}): the device must be adopted, and this command must run as the engine's user"
    )]
    Credentials(String),
    /// The master did not answer, or refused.
    #[error("the Tunnel master: {0}")]
    Master(#[from] ClientError),
    /// The new list breaks a rule of the master.
    #[error("the protected groups would have more than 64 groups")]
    TooMany,
}

/// This engine's Tunnel endpoints. Its "Lambda outputs" is the source of
/// its protected flows; the other engine's operator gives it to
/// [`set_group`].
///
/// # Errors
///
/// No Tunnel device ran with this data directory yet.
pub fn own_endpoints(paths: &Paths) -> Result<Endpoints, GroupError> {
    let file = paths.tunnel().join("endpoints");
    if !file.exists() {
        return Err(GroupError::NotStarted);
    }
    Endpoints::load_or_create(&file).map_err(|_| GroupError::NotStarted)
}

/// Sets the protected group of the settings on the Tunnel master: this
/// engine's "Lambda outputs" on its side and `peer`, the other engine's,
/// on the other side. Keeps the other groups of the system. Waits for the
/// master's answer. Without `master`, finds the master by mDNS on the
/// path A interface.
///
/// # Errors
///
/// The settings have no group or no Tunnel interface, the device has not
/// run or is not adopted, or the master did not take the group.
pub fn set_group(
    paths: &Paths,
    settings: &Settings,
    peer: EndpointId,
    master: Option<SocketAddrV4>,
) -> Result<TxnReply, GroupError> {
    let Role::Protected { group, side, .. } = settings.role else {
        return Err(GroupError::NotProtected);
    };
    let interfaces = settings.tunnel_interfaces.ok_or(GroupError::NoTunnel)?;
    let endpoints = own_endpoints(paths)?;
    let (main, backup) = match side {
        super::Side::Main => (endpoints.outputs, peer),
        super::Side::Backup => (peer, endpoints.outputs),
    };
    let credentials = Credentials::load(paths.tunnel())
        .map_err(|error| GroupError::Credentials(error.to_string()))?;
    let mut runtime = ThreadRuntime::new(Interfaces {
        a: interfaces.a,
        b: None,
    });
    let discovery = match master {
        Some(_) => None,
        None => MdnsDiscovery::new(interfaces.a.address)
            .ok()
            .map(|discovery| Box::new(discovery) as Box<dyn tunnel_device::Discovery>),
    };
    let client = Client::start(
        &mut runtime,
        ClientConfig {
            identity: ClientIdentity::Random,
            credentials: Some(credentials),
            master,
        },
        discovery,
    )?;
    let control = TunnelControl::new(client, endpoints);
    let mut query = control.protection();
    let end = Instant::now() + ANSWER;
    let current = loop {
        if let Some(reply) = query.try_take() {
            break reply?;
        }
        if Instant::now() >= end {
            return Err(ClientError::Timeout.into());
        }
        thread::sleep(Duration::from_millis(10));
    };
    let groups = with_group(
        current.into_iter().map(|record| record.group),
        ProtectGroup {
            id: GroupId(group),
            main,
            backup,
        },
    )
    .ok_or(GroupError::TooMany)?;
    let end = Instant::now() + BUSY;
    loop {
        match control.set_protection(groups.clone()).wait(ANSWER) {
            Err(ClientError::Rejected(error))
                if error.code.effective() == ErrorCode::Busy && Instant::now() < end =>
            {
                thread::sleep(Duration::from_millis(500));
            }
            reply => return Ok(reply?),
        }
    }
}

/// `current` with `group` in place of each group that has its ID or one of
/// its endpoints, in group ID order. `None` above the master's limit.
fn with_group(
    current: impl IntoIterator<Item = ProtectGroup>,
    group: ProtectGroup,
) -> Option<ProtectGroups> {
    let ours = [group.main, group.backup];
    let mut groups: Vec<ProtectGroup> = current
        .into_iter()
        .filter(|other| {
            other.id != group.id && !ours.contains(&other.main) && !ours.contains(&other.backup)
        })
        .collect();
    groups.push(group);
    groups.sort_by_key(|group| group.id);
    ProtectGroups::new(groups).filter(ProtectGroups::within_limits)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group(id: u16, main: u8, backup: u8) -> ProtectGroup {
        ProtectGroup {
            id: GroupId::new(id).unwrap(),
            main: EndpointId([main; 16]),
            backup: EndpointId([backup; 16]),
        }
    }

    /// `SetProtection` replaces every group of the system, so the command
    /// keeps the other groups and replaces only an old form of its own:
    /// the same ID, or a group on one of its endpoints.
    #[test]
    fn the_group_replaces_only_its_own_and_keeps_the_others() {
        let current = [
            group(9, 9, 10),
            group(3, 1, 2),
            group(5, 5, 6),
            group(2, 7, 4),
        ];
        let groups = with_group(current, group(3, 4, 8)).unwrap();
        let ids: Vec<u16> = groups.iter().map(|group| group.id.get()).collect();
        assert_eq!(ids, [3, 5, 9], "group 2 used endpoint 4");
        assert_eq!(groups.get(GroupId::new(3).unwrap()), Some(&group(3, 4, 8)));
    }
}
