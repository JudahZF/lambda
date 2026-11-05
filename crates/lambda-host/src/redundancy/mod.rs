//! The redundancy role: a main engine and a hot-standby backup engine on
//! protected Tunnel flows (architecture section 8.8, product plan section
//! 08).
//!
//! | Role | State | Edits | Protected flows |
//! | --- | --- | --- | --- |
//! | standalone | | yes | not protected; nothing is withheld |
//! | main | main | yes | every rendered cycle of an admitted show |
//! | main | retired | refused | none, until an operator adds it again |
//! | backup | standby | refused | rendered cycles, only while ready |
//! | backup | in control | yes | every rendered cycle of an admitted show |
//!
//! A backup on standby follows its main as a paired remote client
//! ([`follow`]). The Tunnel master decides a takeover: only a
//! `ProtectSwitch` (group, backup) that the device accepted
//! ([`SwitchEvents`]) moves a backup to in control and a main to retired.
//! Loss of the link between the two engines alone changes no role.

mod follow;
#[cfg(test)]
mod tests;

use std::num::NonZeroU16;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use lambda_client::{FileStore, PairingCode, RemoteError, RemoteLink};
use lambda_engine::EngineControl;
use lambda_engine::control::Outgoing;
use lambda_protocol::{
    Capabilities, NotReady, RedundancyReport, RedundancyState, Request, ShowRequest,
};

pub use follow::{LinkState, MainLink, RETRY, RemoteMain, SYNC_TIMEOUT};

use crate::paths::{Paths, Settings};
use crate::tunnel::protect::{ProtectSwitch, Side, SwitchEvents};
use follow::Follower;

/// The redundancy role of an engine, in the host settings.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Role {
    /// No protected flows. The default.
    #[default]
    Standalone,
    /// The main engine of a protected group.
    Main {
        /// The Tunnel protected group.
        group: NonZeroU16,
    },
    /// The backup engine of a protected group.
    Backup {
        /// The Tunnel protected group.
        group: NonZeroU16,
        /// The control address of the main engine, `host[:port]`.
        main: String,
    },
}

/// What the host runs now, for the role.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Health {
    /// An engine session runs.
    pub(crate) running: bool,
    /// Its clock runs.
    pub(crate) clock: bool,
    /// Its show is admitted.
    pub(crate) admitted: bool,
}

impl Health {
    /// The engine plays its show on its clock, so the backup's inputs
    /// reach the same show as the main's.
    fn inputs_valid(self) -> bool {
        self.running && self.clock && self.admitted
    }
}

/// The role state.
enum State {
    Standalone,
    /// A main. `saved` is true once the `retired` marker is on disk.
    Main {
        retired: bool,
        saved: bool,
    },
    Standby(Box<Follower>),
    InControl,
}

/// Makes a new link to the main for each standby.
type LinkFactory = Box<dyn FnMut() -> Box<dyn MainLink> + Send>;

/// The role of a host. Control thread.
pub(crate) struct Redundancy {
    group: Option<NonZeroU16>,
    state: State,
    switches: Box<dyn SwitchEvents>,
    link: LinkFactory,
    /// Read by the Tunnel app at every cycle.
    send: Arc<AtomicBool>,
    /// The marker file of a retired main.
    retired: PathBuf,
    not_ready: Vec<NotReady>,
}

impl Redundancy {
    /// The role in `settings`. A backup links to its main through
    /// `lambda-client`, with the credentials in `paths.main_client()`.
    /// `switches` gives the `ProtectSwitch` commands that the Tunnel device
    /// accepted; the role writes `send` for the Tunnel app.
    pub(crate) fn new(
        settings: &Settings,
        paths: &Paths,
        switches: Box<dyn SwitchEvents>,
        send: Arc<AtomicBool>,
        now: Instant,
    ) -> Self {
        let link: LinkFactory = match &settings.role {
            Role::Backup { main, .. } => {
                let (main, name, store) = (
                    main.clone(),
                    settings.name.clone(),
                    paths.main_client().to_owned(),
                );
                Box::new(move || -> Box<dyn MainLink> {
                    Box::new(RemoteMain::new(main.clone(), name.clone(), store.clone()))
                })
            }
            Role::Standalone | Role::Main { .. } => {
                Box::new(|| -> Box<dyn MainLink> { Box::new(NoLink) })
            }
        };
        Self::with_link(&settings.role, paths.retired(), switches, send, link, now)
    }

    /// The role with a factory of its own for the backup's links to the
    /// main (tests use in-process links). A main is retired if the
    /// `retired` marker exists.
    pub(crate) fn with_link(
        role: &Role,
        retired: PathBuf,
        switches: Box<dyn SwitchEvents>,
        send: Arc<AtomicBool>,
        mut link: LinkFactory,
        now: Instant,
    ) -> Self {
        let (group, state) = match role {
            Role::Standalone => (None, State::Standalone),
            Role::Main { group } => {
                let marked = retired.exists();
                (
                    Some(*group),
                    State::Main {
                        retired: marked,
                        saved: marked,
                    },
                )
            }
            Role::Backup { group, .. } => (
                Some(*group),
                State::Standby(Box::new(Follower::new(link(), now))),
            ),
        };
        Self {
            group,
            state,
            switches,
            link,
            send,
            retired,
            not_ready: Vec::new(),
        }
    }

    /// One control pass: takes the accepted `ProtectSwitch` commands, follows
    /// the main on standby (`control` is `None` while no engine runs), and
    /// sets whether the engine may send its protected flows.
    pub(crate) fn poll(
        &mut self,
        control: Option<&mut EngineControl>,
        health: Health,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) {
        while let Some(switch) = self.switches.next_switch() {
            self.switch(switch, now);
        }
        self.not_ready.clear();
        if let State::Standby(follower) = &mut self.state {
            let control = control.map(|control| {
                follower.poll(control, now, out);
                &*control
            });
            follower.not_ready(&mut self.not_ready);
            if let (Some(main), Some(control)) = (follower.main(), control) {
                if !same_inventory(main, &control.capabilities()) {
                    self.not_ready.push(NotReady::Inventory);
                }
                let backup = control.latency();
                if main.latency != backup {
                    self.not_ready.push(NotReady::Latency {
                        main: main.latency,
                        backup,
                    });
                }
            }
            if !health.inputs_valid() {
                self.not_ready.push(NotReady::Inputs);
            }
        }
        let send = match &self.state {
            State::Standalone => true,
            State::Main { retired: true, .. } => false,
            State::Main { retired: false, .. } | State::InControl => {
                health.running && health.admitted
            }
            State::Standby(_) => self.not_ready.is_empty(),
        };
        self.send.store(send, Ordering::Release);
    }

    /// Applies one `ProtectSwitch` of this engine's group.
    fn switch(&mut self, switch: ProtectSwitch, now: Instant) {
        if Some(switch.group) != self.group {
            return;
        }
        match (&mut self.state, switch.side) {
            (State::Main { retired, saved }, Side::Backup) if !*retired => {
                *retired = true;
                *saved = std::fs::write(&self.retired, []).is_ok();
            }
            (State::Standby(_), Side::Backup) => self.state = State::InControl,
            // The operator returned the receivers to the main.
            (State::InControl, Side::Main) => {
                self.state = State::Standby(Box::new(Follower::new((self.link)(), now)));
            }
            _ => {}
        }
    }

    /// Once a second: keeps a retired main's marker on disk, and adds the
    /// main again when an operator removed the marker
    /// (`lambda-engine rejoin`).
    pub(crate) fn check(&mut self) {
        if let State::Main { retired, saved } = &mut self.state {
            let marked = self.retired.exists();
            match (*retired, *saved) {
                (true, false) => *saved = std::fs::write(&self.retired, []).is_ok(),
                (true, true) if !marked => (*retired, *saved) = (false, false),
                (false, _) if marked => (*retired, *saved) = (true, true),
                _ => {}
            }
        }
    }

    /// True if `request` must get `Failure::NotInControl`: it changes the
    /// running show, and this engine is a backup on standby or a retired
    /// main.
    pub(crate) fn refuses(&self, request: &Request) -> bool {
        let in_control = !matches!(
            self.state,
            State::Standby(_) | State::Main { retired: true, .. }
        );
        !in_control
            && matches!(
                request,
                Request::Transaction(_)
                    | Request::Set(_)
                    | Request::Scene(_)
                    | Request::Show(ShowRequest::Load(_))
            )
    }

    /// The host report field. None for a standalone engine.
    pub(crate) fn report(&self) -> Option<RedundancyReport> {
        let state = match self.state {
            State::Standalone => return None,
            State::Main { retired: false, .. } => RedundancyState::Main,
            State::Main { retired: true, .. } => RedundancyState::Retired,
            State::Standby(_) => RedundancyState::Standby,
            State::InControl => RedundancyState::InControl,
        };
        Some(RedundancyReport {
            group: self.group?,
            state,
            not_ready: self.not_ready.clone(),
        })
    }
}

/// The link of an engine that has no main.
struct NoLink;

impl MainLink for NoLink {
    fn state(&mut self) -> LinkState {
        LinkState::Down("this engine is not a backup".into())
    }
    fn send(&mut self, _message: lambda_protocol::ClientMessage) -> bool {
        false
    }
    fn recv(&mut self) -> Option<lambda_protocol::EngineMessage> {
        None
    }
}

/// True if both engines run the same processing: the same FX kinds run
/// (not as placeholders). Plugin FX adds its plug-in inventory here: the
/// plug-ins, their versions and their declared latencies that each engine
/// can load. The plug-in state is in the show, which the backup follows.
fn same_inventory(main: &Capabilities, backup: &Capabilities) -> bool {
    main.fx == backup.fx
}

/// A backup did not pair with its main.
#[derive(Debug, thiserror::Error)]
pub enum PairError {
    /// The settings do not make this engine a backup.
    #[error("this engine is not a backup; set --role backup with --group and --main first")]
    NotBackup,
    /// The credential directory belongs to another user, so the engine
    /// could not read what this command saves.
    #[error("run this command as the engine's user, the owner of {0}")]
    OtherUser(PathBuf),
    /// The directory cannot be read.
    #[error("{0}: {1}")]
    Io(PathBuf, std::io::Error),
    /// Pairing failed.
    #[error("pairing with the main engine failed: {0}")]
    Remote(#[from] RemoteError),
}

/// Pairs a backup with its main once, with the code that the main's
/// operator reads (`lambda-engine pair` on the main). Saves the token and
/// the certificate pin in `paths.main_client()`; the backup's link uses
/// them from its next attempt.
///
/// # Errors
///
/// The engine is not a backup, the caller is not the owner of the
/// credential directory, or pairing failed.
pub fn pair_main(paths: &Paths, settings: &Settings, code: PairingCode) -> Result<(), PairError> {
    let Role::Backup { main, .. } = &settings.role else {
        return Err(PairError::NotBackup);
    };
    let store = paths.main_client();
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let owner = std::fs::metadata(store)
            .map_err(|error| PairError::Io(store.to_owned(), error))?
            .uid();
        if owner != rustix::process::geteuid().as_raw() {
            return Err(PairError::OtherUser(store.to_owned()));
        }
    }
    RemoteLink::connect(
        main,
        Some(code),
        settings.name.as_str(),
        &FileStore::new(store),
    )?;
    Ok(())
}
