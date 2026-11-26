//! The redundancy role: two engines of one protected group of Tunnel flows,
//! one in control and one that follows it (architecture section 8.8,
//! product plan section 08).
//!
//! | State | Edits | Protected flows |
//! | --- | --- | --- |
//! | standalone | yes | not protected; nothing is withheld |
//! | in control | yes | each rendered cycle of an admitted show |
//! | following | refused | each rendered cycle, only while ready |
//!
//! The role settings are symmetric: each engine has its Tunnel side, the
//! group and the other engine's address. The engine that follows is a
//! paired remote client of the engine in control ([`follow`]). The Tunnel
//! master decides each switch (`ProtectSwitch`, [`SwitchEvents`]):
//!
//! - To the backup side: the main side gives up control at once. The
//!   backup side claims control from it, and takes it when the main side
//!   releases, or at once if the link is down, or after [`CLAIM_TIMEOUT`].
//!   Receivers never leave the backup by themselves (Tunnel AB-29), so the
//!   backup side must take control.
//! - To the main side (a return): the backup side keeps control until the
//!   main side is ready and claims it. A main side that is not ready stays
//!   out and withholds, receivers cut back to the backup (AB-27), and the
//!   engine in control keeps control.
//!
//! A claim is lossless: the engine in control releases only when the
//! claimant's status shows the current revision, and it accepts no edit
//! after it; it accepts a hand-over only on the same status. A released
//! backup still applies the changes up to the released revision that wait
//! for plug-in states, while the other engine answers; only a takeover
//! without that (the other engine is gone or too slow) loses changes, and
//! the host report counts them. Loss of the link between the two engines
//! alone changes no state. The engine records the side in control in its
//! data directory.

mod follow;
mod group;
mod limits;
#[cfg(test)]
mod tests;

use std::num::NonZeroU16;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use lambda_client::{FileStore, PairingCode, RemoteError, RemoteLink};
use lambda_engine::EngineControl;
use lambda_engine::control::{ClientId, Outgoing};
use lambda_protocol::{
    Capabilities, Failure, NotReady, PeerRequest, PeerStatus, ProtectionLimit, RedundancyReport,
    RedundancyState, Request, Response, ShowRequest,
};

pub use follow::{CLAIM_RETRY, LinkState, PeerLink, RETRY, RemotePeer, SYNC_TIMEOUT};
pub use group::{GroupError, own_endpoints, set_group};
pub use limits::protection_limits;

use crate::paths::{Paths, Settings};
use crate::tunnel::protect::{ProtectSelect, ProtectSwitch, Side, SwitchEvents};
use follow::Follower;

/// How long the backup side waits for the main side to release control
/// after a switch to the backup, while the link is open. Then it takes
/// control.
pub const CLAIM_TIMEOUT: Duration = Duration::from_secs(1);

/// The redundancy role of an engine, in the host settings.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Role {
    /// No protected flows. The default.
    #[default]
    Standalone,
    /// One of the two engines of a protected group.
    Protected {
        /// The Tunnel protected group.
        group: NonZeroU16,
        /// The side of the group that this engine's flows are.
        side: Side,
        /// The other engine's control address, `host[:port]`. `None` only
        /// for a main from settings before version 6: it cannot follow.
        peer: Option<String>,
    },
}

/// What the host runs now, for the role.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Health {
    /// An engine session runs.
    pub running: bool,
    /// Its clock runs.
    pub clock: bool,
    /// Its show is admitted.
    pub admitted: bool,
}

impl Health {
    /// The engine plays its show on its clock, so its inputs reach the
    /// same show as the other engine's.
    fn inputs_valid(self) -> bool {
        self.running && self.clock && self.admitted
    }
}

/// The role state.
enum State {
    Standalone,
    InControl,
    Following(Box<Follower>),
}

/// Makes a new link to the other engine for each follow.
pub type LinkFactory = Box<dyn FnMut() -> Box<dyn PeerLink> + Send>;

/// The role of a host. Control thread.
///
/// The host runs it in its control loop: [`Redundancy::poll`] at each pass,
/// [`Redundancy::answer`] and [`Redundancy::refuses`] for each request,
/// [`Redundancy::check`] once a second. A simulation can run it the same
/// way in virtual time.
pub struct Redundancy {
    group: Option<NonZeroU16>,
    /// This engine's side.
    side: Side,
    /// The side of the last accepted `ProtectSwitch`.
    selected: Side,
    /// When the master selected this side while it followed.
    selected_at: Option<Instant>,
    state: State,
    switches: Box<dyn SwitchEvents>,
    select: Box<dyn ProtectSelect>,
    link: LinkFactory,
    /// Read by the Tunnel app at every cycle.
    send: Arc<AtomicBool>,
    /// The file that holds the side in control.
    record: PathBuf,
    /// The record on disk is current.
    saved: bool,
    not_ready: Vec<NotReady>,
    /// Following: the engine was ready at its last pass with the link up,
    /// so its show is that of the engine in control when the link went.
    held: bool,
    /// The last status of the engine that follows this one.
    peer: Option<(ClientId, PeerStatus)>,
    /// The report at the last poll.
    published: Option<RedundancyReport>,
    /// In control: the changes of the other engine that this engine did
    /// not apply when it took control.
    lost: u32,
    /// What this engine's audio has that the other engine cannot play
    /// ([`protection_limits`]), from the host.
    limits: Vec<ProtectionLimit>,
}

/// The role's hooks to the Tunnel master, through the device.
pub struct Master {
    /// The `ProtectSwitch` commands that the device accepted.
    pub switches: Box<dyn SwitchEvents>,
    /// Sends `ProtectSelect` to the master.
    pub select: Box<dyn ProtectSelect>,
}

impl Redundancy {
    /// The role in `settings`. An engine that follows links to the other
    /// engine through `lambda-client`, with the credentials in
    /// `paths.peer_client()`. The role writes `send` for the Tunnel app.
    pub(crate) fn new(
        settings: &Settings,
        paths: &Paths,
        master: Master,
        send: Arc<AtomicBool>,
        now: Instant,
    ) -> Self {
        let link: LinkFactory = match &settings.role {
            Role::Protected {
                peer: Some(peer), ..
            } => {
                let (peer, name, store) = (
                    peer.clone(),
                    settings.name.clone(),
                    paths.peer_client().to_owned(),
                );
                Box::new(move || -> Box<dyn PeerLink> {
                    Box::new(RemotePeer::new(peer.clone(), name.clone(), store.clone()))
                })
            }
            Role::Standalone | Role::Protected { peer: None, .. } => {
                Box::new(|| -> Box<dyn PeerLink> { Box::new(NoLink) })
            }
        };
        Self::with_link(&settings.role, paths, master, send, link, now)
    }

    /// The role with a factory of its own for the links to the other
    /// engine (tests use in-process links). The record in `paths` gives the
    /// side in control; with none, the main side is in control.
    pub fn with_link(
        role: &Role,
        paths: &Paths,
        master: Master,
        send: Arc<AtomicBool>,
        link: LinkFactory,
        now: Instant,
    ) -> Self {
        let record = paths.control_side();
        let (group, side, control, saved) = match role {
            Role::Standalone => (None, Side::Main, Side::Main, true),
            Role::Protected { group, side, .. } => {
                let (control, saved) = read_record(paths, *side);
                (Some(*group), *side, control, saved)
            }
        };
        let mut role = Self {
            group,
            side,
            selected: control,
            selected_at: None,
            state: State::Standalone,
            switches: master.switches,
            select: master.select,
            link,
            send,
            record,
            saved,
            not_ready: Vec::new(),
            held: false,
            peer: None,
            published: None,
            lost: 0,
            limits: Vec::new(),
        };
        if group.is_some() {
            role.state = if control == side {
                State::InControl
            } else {
                role.following(now)
            };
        }
        role
    }

    /// One control pass: takes the accepted `ProtectSwitch` commands,
    /// follows the engine in control (`control` is `None` while no engine
    /// runs), claims or takes control when the master selected this
    /// engine, and sets whether the engine may send its protected flows.
    /// True if the report changed.
    pub fn poll(
        &mut self,
        control: Option<&mut EngineControl>,
        health: Health,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) -> bool {
        self.take_switches(now);
        self.not_ready.clear();
        let mut take = None;
        let mut control = control;
        if let State::Following(follower) = &mut self.state {
            let control = control.as_deref_mut().map(|control| {
                follower.poll(control, now, out);
                &*control
            });
            follower.not_ready(&mut self.not_ready);
            // A plan with a strip fade installs some milliseconds after
            // its commit: until then the audio side runs the show before
            // the last change, so the engine does not count as ready.
            if let Some(control) = control
                && control.installed_revision() != control.revision()
                && !self.not_ready.contains(&NotReady::Syncing)
            {
                self.not_ready.push(NotReady::Syncing);
            }
            // The capabilities of the other engine are those of its last
            // link. While the link is down they can be stale (it may be
            // dead), so they are compared only on an open link.
            if let (Some(leader), Some(control), true) =
                (follower.leader(), control, follower.link_up())
            {
                // The same FX kinds must run (not as placeholders), and each
                // plug-in of the show must load here as there.
                let capabilities = control.capabilities();
                if leader.fx != capabilities.fx {
                    self.not_ready.push(NotReady::Inventory);
                }
                for reason in follower.plugin_reasons() {
                    if !self.not_ready.contains(reason) {
                        self.not_ready.push(reason.clone());
                    }
                }
                let own = control.latency();
                if leader.latency != own {
                    self.not_ready.push(NotReady::Latency {
                        control: leader.latency,
                        own,
                    });
                } else if let Some(reason) = group_latency_difference(leader, &capabilities) {
                    self.not_ready.push(reason);
                }
            }
            if !health.inputs_valid() {
                self.not_ready.push(NotReady::Inputs);
            }
            follower.report(PeerStatus {
                synced: follower.synced(),
                not_ready: self.not_ready.clone(),
            });
            if follower.released().is_some() {
                // A released follower first applies the changes up to the
                // released revision that wait for states, while the other
                // engine answers; the backup side takes control in any
                // case (AB-29).
                if follower.settled(now) || !follower.link_up() {
                    take = Some(follower.lost());
                }
            } else if let Some(selected_at) = self.selected_at {
                let timeout = now.saturating_duration_since(selected_at) >= CLAIM_TIMEOUT;
                if self.side == Side::Backup && (!follower.link_up() || timeout) {
                    take = Some(follower.lost());
                } else if self.side == Side::Backup || self.not_ready.is_empty() {
                    follower.claim(now);
                }
            }
        }
        if let Some(lost) = take {
            self.enter(State::InControl);
            self.lost = lost;
            self.not_ready.clear();
        }
        // Before the engine's next tick: a follower changes no show of its
        // own. A claim that `answer` released took effect before this pass.
        if let Some(control) = control {
            control.set_following(!self.in_control());
        }
        let renders = health.running && health.admitted;
        let send = match &self.state {
            State::Standalone => true,
            State::InControl => renders,
            // Receivers never leave the backup by themselves (AB-29), so a
            // withheld cycle there is silence. Once the master selected the
            // backup side, it sends each rendered cycle while it waits for
            // control: the main side stops being in control at the switch,
            // so the backup is not synced until it takes control.
            State::Following(_) if self.side == Side::Backup && self.selected == Side::Backup => {
                renders
            }
            // A ready follower that loses its link keeps the show of the
            // last link, and the engine in control may be dead. It sends on:
            // receivers that are disarmed (a cycle change) or that missed
            // the main's last slots can only cut to a backup that sends.
            State::Following(_) => {
                if self.not_ready.is_empty() {
                    self.held = true;
                } else if !self
                    .not_ready
                    .iter()
                    .all(|reason| matches!(reason, NotReady::Link(_)))
                {
                    self.held = false;
                }
                self.not_ready.is_empty() || (self.held && renders)
            }
        };
        self.send.store(send, Ordering::Release);
        let report = self.report();
        let changed = report != self.published;
        self.published = report;
        changed
    }

    fn take_switches(&mut self, now: Instant) {
        while let Some(switch) = self.switches.next_switch() {
            self.switch(switch, now);
        }
    }

    /// Applies one `ProtectSwitch` of this engine's group.
    fn switch(&mut self, switch: ProtectSwitch, now: Instant) {
        if Some(switch.group) != self.group {
            return;
        }
        self.selected = switch.side;
        match self.state {
            State::Following(_) if switch.side == self.side => {
                self.selected_at.get_or_insert(now);
            }
            State::Following(_) => self.selected_at = None,
            // The receivers stay on the backup: the main side gives up
            // control at once and answers the backup side's claim.
            State::InControl if switch.side != self.side && self.side == Side::Main => {
                let following = self.following(now);
                self.enter(following);
            }
            // A return to the main side waits for its claim.
            State::InControl | State::Standalone => {}
        }
    }

    /// A new follow state, with a new link to the other engine.
    fn following(&mut self, now: Instant) -> State {
        State::Following(Box::new(Follower::new((self.link)(), now)))
    }

    /// Moves to `state` and records the side in control.
    fn enter(&mut self, state: State) {
        let control = match state {
            State::Following(_) => self.side.other(),
            State::InControl | State::Standalone => self.side,
        };
        self.state = state;
        self.selected_at = None;
        self.held = false;
        self.peer = None;
        self.lost = 0;
        self.saved = write_record(&self.record, control);
    }

    /// Once a second: lets the switch source ask the master (a repair of a
    /// missed switch), and writes the record again if the last write
    /// failed.
    pub fn check(&mut self) {
        self.switches.check();
        if !self.saved {
            let control = match self.state {
                State::Following(_) => self.side.other(),
                State::InControl | State::Standalone => self.side,
            };
            self.saved = write_record(&self.record, control);
        }
    }

    /// The answer to a request that the role handles: `HandOver` from an
    /// operator, or a request of the other engine. `None` for any other
    /// request.
    pub fn answer(
        &mut self,
        from: ClientId,
        request: &Request,
        control: &EngineControl,
        now: Instant,
    ) -> Option<Response> {
        let peer_request = match request {
            Request::HandOver => None,
            Request::Peer(request) => Some(request),
            _ => return None,
        };
        let Some(group) = self.group else {
            return Some(Response::Failed(Failure::NotProtected));
        };
        // A claim may come before this engine read the same switch.
        self.take_switches(now);
        let in_control = matches!(self.state, State::InControl);
        let response = match peer_request {
            Some(PeerRequest::Status(status)) => {
                self.peer = in_control.then(|| (from, status.clone()));
                Response::Done
            }
            Some(PeerRequest::Claim) if self.selected == self.side => {
                Response::Failed(Failure::NotSwitched)
            }
            Some(PeerRequest::Claim) if !in_control => Response::Released(control.revision()),
            Some(PeerRequest::Claim) => {
                if let Some(reasons) = self.peer_not_ready(Some(from), control) {
                    Response::PeerNotReady(reasons)
                } else {
                    let following = self.following(now);
                    self.enter(following);
                    Response::Released(control.revision())
                }
            }
            None if !in_control => Response::Failed(Failure::NotInControl),
            None => match self.peer_not_ready(None, control) {
                Some(reasons) => Response::PeerNotReady(reasons),
                None => match self.select.select(group, self.side.other()) {
                    Ok(()) => Response::Done,
                    Err(_) => Response::Failed(Failure::NoMaster),
                },
            },
        };
        Some(response)
    }

    /// Why the engine that follows is not ready to take control, from its
    /// last status: `None` if it is ready. Its show must be at the current
    /// revision with every state that it names, so no edit is lost: a
    /// status from before the last commit is not enough, for a claim from
    /// `claimant` and for a hand-over (`None`).
    fn peer_not_ready(
        &self,
        claimant: Option<ClientId>,
        control: &EngineControl,
    ) -> Option<Vec<NotReady>> {
        let Some((id, status)) = &self.peer else {
            return Some(Vec::new());
        };
        if claimant.is_some_and(|claimant| claimant != *id) {
            return Some(Vec::new());
        }
        if !status.not_ready.is_empty() {
            return Some(status.not_ready.clone());
        }
        let synced = status
            .synced
            .is_some_and(|(run, revision)| run == control.run() && revision == control.revision());
        (!synced).then(|| vec![NotReady::Syncing])
    }

    /// The follow state, for a test.
    #[cfg(test)]
    fn follower(&mut self) -> Option<&mut Follower> {
        match &mut self.state {
            State::Following(follower) => Some(follower),
            State::InControl | State::Standalone => None,
        }
    }

    /// A client left. Its status goes.
    pub fn detached(&mut self, id: ClientId) {
        if self.peer.as_ref().is_some_and(|(peer, _)| *peer == id) {
            self.peer = None;
        }
    }

    /// True if `request` must get `Failure::NotInControl`: it changes or
    /// can change the running show, and this engine follows. A rename
    /// counts, as it renames the running show when that has the ID.
    pub fn refuses(&self, request: &Request) -> bool {
        matches!(self.state, State::Following(_))
            && matches!(
                request,
                Request::Transaction(_)
                    | Request::Changes { .. }
                    | Request::Soundcheck(..)
                    | Request::AllSources(_)
                    | Request::Set(_)
                    | Request::ClearSolo
                    | Request::Scene(_)
                    | Request::Show(
                        ShowRequest::Load(_)
                            | ShowRequest::LoadAutosave(_)
                            | ShowRequest::New { .. }
                            | ShowRequest::SaveAs { .. }
                            | ShowRequest::Rename { .. }
                    )
            )
    }

    /// True unless this engine follows the engine in control: a
    /// standalone engine is always in control.
    pub const fn in_control(&self) -> bool {
        !matches!(self.state, State::Following(_))
    }

    /// Sets what this engine's audio has that the other engine cannot
    /// play; the host calls it at each pass. The report carries it while
    /// this engine is in control, and the next poll publishes a change.
    pub fn set_limits(&mut self, limits: Vec<ProtectionLimit>) {
        self.limits = limits;
    }

    /// The host report field. None for a standalone engine. An engine that
    /// follows repeats the limits of the engine in control.
    pub fn report(&self) -> Option<RedundancyReport> {
        let (state, peer, limits) = match &self.state {
            State::Standalone => return None,
            State::InControl => (
                RedundancyState::InControl,
                self.peer
                    .as_ref()
                    .map(|(_, status)| status.not_ready.clone()),
                self.limits.clone(),
            ),
            State::Following(follower) => (
                RedundancyState::Following,
                None,
                follower.leader_limits().to_vec(),
            ),
        };
        Some(RedundancyReport {
            group: self.group?,
            state,
            not_ready: self.not_ready.clone(),
            side: self.side,
            peer,
            lost: (self.lost > 0).then_some(self.lost),
            limits,
        })
    }
}

/// The side in control from the record in `paths`, and whether the record
/// on disk is current. A `retired` marker of a main from before version 6
/// means the backup side; the record replaces it.
fn read_record(paths: &Paths, side: Side) -> (Side, bool) {
    let legacy = paths.root().join("retired");
    match std::fs::read(paths.control_side()) {
        Ok(text) if text == b"backup\n" => (Side::Backup, true),
        Err(_) if side == Side::Main && legacy.exists() => {
            let saved = write_record(&paths.control_side(), Side::Backup);
            if saved {
                let _ = std::fs::remove_file(legacy);
            }
            (Side::Backup, saved)
        }
        _ => (Side::Main, true),
    }
}

/// Writes the side in control. True if it is on disk.
fn write_record(path: &std::path::Path, control: Side) -> bool {
    let text: &[u8] = match control {
        Side::Main => b"main\n",
        Side::Backup => b"backup\n",
    };
    crate::paths::write_atomic(path, text).is_ok()
}

/// The link of an engine that has no peer address.
struct NoLink;

impl PeerLink for NoLink {
    fn state(&mut self) -> LinkState {
        LinkState::Down("no address of the other engine; give lambda-engine serve --peer".into())
    }
    fn send(&mut self, _message: lambda_protocol::ClientMessage) -> bool {
        false
    }
    fn recv(&mut self) -> Option<lambda_protocol::EngineMessage> {
        None
    }
}

/// The first output alignment group whose latency differs between the
/// engine in control and this one, in the leader's order, then this
/// engine's: every group must play at the same latency, or a receiver's
/// cut moves that group's audio in time. A group that one engine does not
/// have counts 0 there. An engine that sends no group table has no groups:
/// every output plays at its declared latency, so each group counts that.
fn group_latency_difference(leader: &Capabilities, own: &Capabilities) -> Option<NotReady> {
    let latency = |engine: &Capabilities, group| {
        if engine.groups.is_empty() {
            return engine.latency;
        }
        (engine.groups.iter())
            .find(|entry| entry.group == group)
            .map_or(0, |entry| entry.latency)
    };
    (leader.groups.iter().chain(&own.groups))
        .map(|entry| entry.group)
        .map(|group| NotReady::GroupLatency {
            group,
            control: latency(leader, group),
            own: latency(own, group),
        })
        .find(|reason| matches!(reason, NotReady::GroupLatency { control, own, .. } if control != own))
}

/// An engine did not pair with the other engine of its group.
#[derive(Debug, thiserror::Error)]
pub enum PairError {
    /// The settings give no other engine.
    #[error(
        "this engine has no other engine; set --role main or backup with --group and --peer first"
    )]
    NoPeer,
    /// The credential directory belongs to another user, so the engine
    /// could not read what this command saves.
    #[error("run this command as the engine's user, the owner of {0}")]
    OtherUser(PathBuf),
    /// The directory cannot be read.
    #[error("{0}: {1}")]
    Io(PathBuf, std::io::Error),
    /// Pairing failed.
    #[error("pairing with the other engine failed: {0}")]
    Remote(#[from] RemoteError),
}

/// Pairs this engine with the other engine of its group once, with the
/// code that the other engine's operator reads (`lambda-engine pair` on
/// it). Saves the token and the certificate pin in `paths.peer_client()`;
/// the link uses them from its next attempt. Pair each engine with the
/// other, so either one can follow.
///
/// # Errors
///
/// The settings give no other engine, the caller is not the owner of the
/// credential directory, or pairing failed.
pub fn pair_peer(paths: &Paths, settings: &Settings, code: PairingCode) -> Result<(), PairError> {
    let Role::Protected {
        peer: Some(peer), ..
    } = &settings.role
    else {
        return Err(PairError::NoPeer);
    };
    let store = paths.peer_client();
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
        peer,
        Some(code),
        settings.name.as_str(),
        &FileStore::new(store),
    )?;
    Ok(())
}
