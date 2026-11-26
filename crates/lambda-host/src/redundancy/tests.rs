//! Role tests: the two engines of a protected group in one process,
//! without a clock, with in-process links, a fake Tunnel master and a test
//! clock. Each node answers the other's link as the host does.

use std::collections::VecDeque;
use std::num::NonZeroU16;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use lambda_engine::control::{ClientId, Origin, Outgoing};
use lambda_engine::cost::{BudgetPercent, CostModel, Policy, WorkerChoice};
use lambda_engine::plan::{BlockFrames, IoChannels, PlanConfig};
use lambda_engine::{DEFAULT_HISTORY, EngineConfig, EngineControl};
use lambda_model::{ClockSource, Edit, SampleRate, Show, ShowId, Starter};
use lambda_protocol::{
    ClientMessage, ClockReport, EngineId, EngineMessage, Failure, HostReport, InputReport,
    NotReady, RedundancyState, Request, Response, ShowRequest, StateMode, Subscribe, Transaction,
};

use RedundancyState::{Following, InControl};

use super::{CLAIM_RETRY, CLAIM_TIMEOUT, Health, LinkState, Master, PeerLink, Redundancy, Role};
use crate::paths::{DataDir, Paths};
use crate::tunnel::protect::{ProtectSelect, ProtectSwitch, SelectError, Side, SwitchEvents};

const GROUP: NonZeroU16 = NonZeroU16::new(7).unwrap();

const HEALTHY: Health = Health {
    running: true,
    clock: true,
    admitted: true,
};

/// The other engine's client ID at each node.
const PEER: ClientId = ClientId(1);

/// An operator's client at each node.
const OPERATOR: ClientId = ClientId(2);

fn engine(frames: u16) -> EngineControl {
    let config = PlanConfig {
        rate: SampleRate::Hz48000,
        block: BlockFrames::new(frames).unwrap(),
        io: IoChannels {
            inputs: 8,
            outputs: 8,
        },
    };
    let show = Show::new(ShowId::generate(), "Show", config.rate, ClockSource::Tunnel);
    lambda_engine::start(
        EngineConfig {
            engine: EngineId(uuid::Uuid::now_v7()),
            plan: config,
            fx: lambda_engine::FxKinds::default(),
            aes67: false,
            policy: Policy {
                pool: NonZeroU16::MIN,
                workers: WorkerChoice::All,
                budget: BudgetPercent::DEFAULT,
            },
            realtime: None,
            costs: CostModel::free(config.rate, config.block),
            backends: Vec::new(),
            store: None,
            history: DEFAULT_HISTORY,
            racks: None,
        },
        show,
        (),
    )
    .unwrap()
    .control
}

/// `ProtectSwitch` commands that the test gives.
#[derive(Clone, Default)]
struct Switches(Arc<Mutex<VecDeque<ProtectSwitch>>>);

impl SwitchEvents for Switches {
    fn next_switch(&mut self) -> Option<ProtectSwitch> {
        self.0.lock().unwrap().pop_front()
    }
}

/// The `ProtectSelect` commands that the engine sent.
#[derive(Clone, Default)]
struct Selects(Arc<Mutex<Vec<(NonZeroU16, Side)>>>);

impl ProtectSelect for Selects {
    fn select(&mut self, group: NonZeroU16, side: Side) -> Result<(), SelectError> {
        self.0.lock().unwrap().push((group, side));
        Ok(())
    }
}

/// One engine with its role, and its end of the other engine's link.
#[allow(
    clippy::struct_excessive_bools,
    reason = "each bool is one independent test switch"
)]
struct Node {
    control: EngineControl,
    role: Redundancy,
    health: Health,
    now: Instant,
    send: Arc<AtomicBool>,
    switches: Switches,
    selects: Selects,
    /// The link from the other engine to this one.
    up: bool,
    session: u64,
    /// Messages for the other engine, in order.
    queue: VecDeque<EngineMessage>,
    /// While true, the other engine receives nothing.
    held: bool,
    /// Drops the next delta to the other engine, as a lost message would.
    drop_delta: bool,
    snapshots: usize,
    /// Answers to state chunk requests that wait until the test sends
    /// them, while `hold_states` is true.
    hold_states: bool,
    held_states: VecDeque<EngineMessage>,
}

impl Node {
    fn host_report(&self) -> HostReport {
        HostReport {
            clock: ClockReport::Running,
            fault: None,
            unadmitted: Vec::new(),
            midi: InputReport::Off,
            osc: InputReport::Off,
            aes67: None,
            racks: Vec::new(),
            redundancy: self.role.report(),
            devices: None,
            vm: None,
            preamps: Vec::new(),
            compensation: None,
            renderers: Vec::new(),
            drivers: Vec::new(),
            recovery: None,
            recall: None,
            surface: Vec::new(),
            plugins: None,
        }
    }

    fn deliver(&mut self, out: Vec<Outgoing>) {
        for outgoing in out {
            if outgoing.to != PEER || !self.up {
                continue;
            }
            if matches!(outgoing.message, EngineMessage::Delta(_)) && self.drop_delta {
                self.drop_delta = false;
                continue;
            }
            self.queue.push_back(outgoing.message);
        }
    }

    /// One control pass, as the host runs it: the role, then the host
    /// report if it changed.
    fn poll(&mut self) {
        let mut out = Vec::new();
        let health = self.health;
        let control = health.running.then_some(&mut self.control);
        let changed = self.role.poll(control, health, self.now, &mut out);
        self.deliver(out);
        if changed && self.up {
            let report = self.host_report();
            self.queue.push_back(EngineMessage::Host(Box::new(report)));
        }
    }

    /// The host's answer to a request of `from`.
    fn handle(&mut self, from: ClientId, request: Request, out: &mut Vec<Outgoing>) -> Response {
        self.role
            .answer(from, &request, &self.control, self.now)
            .or_else(|| {
                self.role
                    .refuses(&request)
                    .then_some(Response::Failed(Failure::NotInControl))
            })
            .unwrap_or_else(|| {
                self.control
                    .handle(Origin::Client(from), request, self.now, out)
            })
    }

    /// A message from the other engine on its link.
    fn serve(&mut self, message: ClientMessage) {
        match message {
            ClientMessage::Hello(hello) => {
                let hello = self.control.accept_hello(hello, true).unwrap();
                let capabilities = self.control.capabilities();
                let report = self.host_report();
                self.queue.push_back(EngineMessage::Hello(hello));
                self.queue
                    .push_back(EngineMessage::Capabilities(Box::new(capabilities)));
                self.queue.push_back(EngineMessage::Host(Box::new(report)));
            }
            ClientMessage::Ping => self.queue.push_back(EngineMessage::Pong),
            ClientMessage::Request(id, request) => {
                if matches!(request, Request::Subscribe(_)) {
                    self.snapshots += 1;
                }
                let fetch = matches!(
                    request,
                    Request::Plugin(lambda_protocol::PluginRequest::GetState { .. })
                );
                let mut out = Vec::new();
                let response = self.handle(PEER, request, &mut out);
                let answer = EngineMessage::Response(id, Box::new(response));
                if fetch && self.hold_states {
                    self.held_states.push_back(answer);
                } else {
                    self.queue.push_back(answer);
                }
                self.deliver(out);
            }
        }
    }

    /// The other engine's session ends.
    fn close(&mut self) {
        self.queue.clear();
        self.session += 1;
        self.control.disconnect(PEER);
        self.role.detached(PEER);
    }

    /// An operator renames the show here.
    fn rename(&mut self, name: &str) -> Response {
        self.commit(vec![Edit::RenameShow(name.into())])
    }

    /// An operator commits `edits` here.
    fn commit(&mut self, edits: Vec<Edit>) -> Response {
        let mut out = Vec::new();
        let base = self.control.revision();
        let response = self.handle(
            OPERATOR,
            Request::Transaction(Transaction { base, edits }),
            &mut out,
        );
        self.deliver(out);
        response
    }

    fn hand_over(&mut self) -> Response {
        self.handle(OPERATOR, Request::HandOver, &mut Vec::new())
    }

    fn state(&self) -> RedundancyState {
        let report = self.role.report().unwrap();
        assert_eq!(report.group, GROUP);
        report.state
    }

    fn not_ready(&self) -> Vec<NotReady> {
        self.role.report().unwrap().not_ready
    }

    fn sends(&self) -> bool {
        self.send.load(Ordering::Acquire)
    }

    fn name(&self) -> String {
        self.control.show().name.clone()
    }
}

type Shared = Arc<Mutex<Node>>;

/// A link to the node in the slot. It calls that node's host side at
/// once. The slot fills after both nodes exist.
struct Pipe(Arc<OnceLock<Shared>>);

impl Pipe {
    fn node(&self) -> Option<MutexGuard<'_, Node>> {
        self.0.get().map(|node| node.lock().unwrap())
    }
}

impl PeerLink for Pipe {
    fn state(&mut self) -> LinkState {
        match self.node() {
            Some(node) if node.up => LinkState::Up {
                session: node.session,
            },
            _ => LinkState::Down("the link is cut".into()),
        }
    }

    fn send(&mut self, message: ClientMessage) -> bool {
        match self.node() {
            Some(mut node) if node.up => {
                node.serve(message);
                true
            }
            _ => false,
        }
    }

    fn recv(&mut self) -> Option<EngineMessage> {
        let mut node = self.node()?;
        if node.held {
            return None;
        }
        node.queue.pop_front()
    }
}

impl Drop for Pipe {
    fn drop(&mut self) {
        if let Some(mut node) = self.node() {
            node.close();
        }
    }
}

fn temp_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("lambda-redundancy-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A role of `side` with its data directory at `dir` and a link to the
/// node in `peer`.
fn node(side: Side, frames: u16, dir: &std::path::Path, peer: &Arc<OnceLock<Shared>>) -> Node {
    let paths = Paths::open(&DataDir::At(dir.to_owned())).unwrap();
    let (switches, selects) = (Switches::default(), Selects::default());
    let send = Arc::new(AtomicBool::new(false));
    let now = Instant::now();
    let peer = Arc::clone(peer);
    let role = Redundancy::with_link(
        &Role::Protected {
            group: GROUP,
            side,
            peer: Some("peer".into()),
        },
        &paths,
        Master {
            switches: Box::new(switches.clone()),
            select: Box::new(selects.clone()),
        },
        Arc::clone(&send),
        Box::new(move || -> Box<dyn PeerLink> { Box::new(Pipe(Arc::clone(&peer))) }),
        now,
    );
    Node {
        control: engine(frames),
        role,
        health: HEALTHY,
        now,
        send,
        switches,
        selects,
        up: true,
        session: 1,
        queue: VecDeque::new(),
        held: false,
        drop_delta: false,
        snapshots: 0,
        hold_states: false,
        held_states: VecDeque::new(),
    }
}

/// The two engines of the group. The main side starts in control.
struct Pair {
    main: Shared,
    backup: Shared,
    dirs: [PathBuf; 2],
}

impl Pair {
    fn new(main_frames: u16, backup_frames: u16) -> Self {
        Self::with_dirs([temp_dir(), temp_dir()], main_frames, backup_frames)
    }

    /// Engines on the data directories `dirs`: a restart of both.
    fn with_dirs(dirs: [PathBuf; 2], main_frames: u16, backup_frames: u16) -> Self {
        let (to_main, to_backup) = (Arc::new(OnceLock::new()), Arc::new(OnceLock::new()));
        let main = Arc::new(Mutex::new(node(
            Side::Main,
            main_frames,
            &dirs[0],
            &to_backup,
        )));
        let backup = Arc::new(Mutex::new(node(
            Side::Backup,
            backup_frames,
            &dirs[1],
            &to_main,
        )));
        assert!(to_main.set(Arc::clone(&main)).is_ok());
        assert!(to_backup.set(Arc::clone(&backup)).is_ok());
        Self { main, backup, dirs }
    }

    fn main(&self) -> MutexGuard<'_, Node> {
        self.main.lock().unwrap()
    }

    fn backup(&self) -> MutexGuard<'_, Node> {
        self.backup.lock().unwrap()
    }

    /// One control pass of each engine.
    fn poll(&self) {
        self.main().poll();
        self.backup().poll();
    }

    /// Enough passes for every message to arrive.
    fn settle(&self) {
        for _ in 0..4 {
            self.poll();
        }
    }

    fn tick(&self, duration: Duration) {
        self.main().now += duration;
        self.backup().now += duration;
    }

    /// The master switches the group: both engines accept the command.
    fn switch(&self, side: Side) {
        for node in [&self.main, &self.backup] {
            let node = node.lock().unwrap();
            node.switches
                .0
                .lock()
                .unwrap()
                .push_back(ProtectSwitch { group: GROUP, side });
        }
    }

    fn states(&self) -> (RedundancyState, RedundancyState) {
        (self.main().state(), self.backup().state())
    }

    fn synced(&self) -> bool {
        self.main().control.show() == self.backup().control.show()
    }
}

impl Drop for Pair {
    fn drop(&mut self) {
        for dir in &self.dirs {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

fn edit() -> Request {
    Request::Transaction(Transaction {
        base: lambda_protocol::Revision(0),
        edits: vec![Edit::RenameShow("Edit".into())],
    })
}

/// Plan section 08, "Ready means": a full snapshot plus contiguous deltas,
/// the same inventory and latency, and valid inputs. Only then does the
/// follower send its protected flows. Edits on the engine in control reach
/// the follower's own engine.
#[test]
fn a_follower_follows_and_sends_only_while_ready() {
    let pair = Pair::new(12, 12);
    pair.main().up = false;
    pair.settle();
    assert_eq!(pair.states(), (InControl, Following));
    assert_eq!(
        pair.backup().not_ready(),
        vec![NotReady::Link("the link is cut".into())]
    );
    assert!(!pair.backup().sends());
    assert!(pair.main().sends());

    pair.main().up = true;
    pair.main().held = true;
    assert!(matches!(
        pair.main().rename("Before the snapshot"),
        Response::Accepted(_)
    ));
    pair.settle();
    assert_eq!(pair.backup().not_ready(), vec![NotReady::Syncing]);
    assert!(!pair.backup().sends());

    pair.main().held = false;
    pair.settle();
    assert_eq!(pair.backup().not_ready(), Vec::new());
    assert!(pair.backup().sends());
    assert_eq!(pair.backup().name(), "Before the snapshot");
    assert_eq!(
        pair.main().role.report().unwrap().peer,
        Some(Vec::new()),
        "the engine in control sees that its follower is ready"
    );

    pair.main().rename("After the snapshot");
    pair.settle();
    assert!(pair.synced());
    assert_eq!(
        pair.main().snapshots,
        1,
        "contiguous deltas need no snapshot"
    );
    assert!(pair.backup().sends());

    // The follower's own clock and show are part of ready.
    pair.backup().health.clock = false;
    pair.settle();
    assert_eq!(pair.backup().not_ready(), vec![NotReady::Inputs]);
    assert!(!pair.backup().sends());
    assert_eq!(
        pair.main().role.report().unwrap().peer,
        Some(vec![NotReady::Inputs])
    );
}

/// A follower whose declared latency differs is not ready: a receiver's
/// cut would move the audio in time.
#[test]
fn a_follower_with_another_latency_is_not_ready() {
    let pair = Pair::new(12, 24);
    pair.settle();
    assert!(pair.synced());
    let control = pair.main().control.latency();
    let own = pair.backup().control.latency();
    assert_eq!(
        pair.backup().not_ready(),
        vec![NotReady::Latency { control, own }]
    );
    assert!(!pair.backup().sends());
}

/// A follower whose declared latency is the same but one of whose output
/// alignment groups plays at another latency is not ready: a receiver's
/// cut would move that group's audio in time. A fixed latency of 3 ms holds
/// both engines' declared latency at 144 frames; the default group plays
/// at one block, 12 or 24 frames.
#[test]
fn a_follower_with_another_group_latency_is_not_ready() {
    let pair = Pair::new(12, 24);
    pair.settle();
    let group = lambda_model::AlignmentGroup {
        id: lambda_model::AlignmentGroupId::generate(),
        name: "House".into(),
        fixed_us: Some(3_000),
    };
    let response = pair.main().commit(vec![Edit::AddAlignmentGroup(group)]);
    assert!(matches!(response, Response::Accepted(_)), "{response:?}");
    pair.settle();
    assert!(pair.synced());
    assert_eq!(pair.main().control.latency(), 144);
    assert_eq!(pair.backup().control.latency(), 144);
    assert_eq!(
        pair.backup().not_ready(),
        vec![NotReady::GroupLatency {
            group: None,
            control: 12,
            own: 24,
        }]
    );
    assert!(!pair.backup().sends());
}

/// An engine that sends no group table (an engine from before alignment
/// groups) plays every output at its declared latency. With the same
/// declared latency the two engines agree; the missing table is not a
/// latency of 0.
#[test]
fn an_engine_without_a_group_table_counts_its_declared_latency() {
    let pair = Pair::new(24, 24);
    pair.settle();
    let own = pair.backup().control.capabilities();
    assert!(!own.groups.is_empty(), "this engine reports its groups");
    let mut old = own.clone();
    old.groups.clear();
    assert_eq!(super::group_latency_difference(&old, &own), None);
    assert_eq!(super::group_latency_difference(&own, &old), None);
    old.latency += 1;
    assert_eq!(
        super::group_latency_difference(&old, &own),
        Some(NotReady::GroupLatency {
            group: None,
            control: own.latency + 1,
            own: own.latency,
        })
    );
}

/// A gap in the deltas and a new link each take a new snapshot, so the
/// follower never applies a delta to the wrong show.
#[test]
fn a_gap_or_a_reconnect_takes_a_new_snapshot() {
    let pair = Pair::new(12, 12);
    pair.settle();
    assert_eq!(pair.main().snapshots, 1);

    pair.main().drop_delta = true;
    pair.main().rename("Lost");
    pair.settle();
    assert_eq!(pair.backup().name(), "Show", "a lost delta is not seen");
    pair.main().rename("After the gap");
    pair.settle();
    assert_eq!(
        pair.main().snapshots,
        2,
        "the revision jump asks for a snapshot"
    );
    assert!(pair.synced());

    {
        let mut main = pair.main();
        main.up = false;
        main.close();
    }
    pair.settle();
    assert!(
        pair.backup().sends(),
        "a ready follower keeps the show of the last link: the main may be dead"
    );
    pair.backup().health.clock = false;
    pair.poll();
    assert!(!pair.backup().sends(), "any other reason withholds");
    pair.backup().health.clock = true;
    pair.poll();
    assert!(!pair.backup().sends(), "until it is ready on a link again");
    pair.main().rename("While cut");
    pair.main().up = true;
    pair.settle();
    assert_eq!(pair.main().snapshots, 3, "a new link asks for a snapshot");
    assert!(pair.synced());
    assert!(pair.backup().sends());
}

/// Plan P5, a kill of the main during a cycle change: the backup's own
/// session restarts with the new cycle while the link is down. The dead
/// main's capabilities are stale, so the backup sends on; on an open link
/// the latencies must match again.
#[test]
fn a_follower_without_a_link_ignores_the_stale_latency() {
    let pair = Pair::new(12, 12);
    pair.settle();
    {
        let mut main = pair.main();
        main.up = false;
        main.close();
    }
    pair.settle();
    pair.backup().control = engine(24);
    pair.settle();
    assert_eq!(
        pair.backup().not_ready(),
        vec![NotReady::Link("the link is cut".into())]
    );
    assert!(pair.backup().sends());
    pair.main().up = true;
    pair.settle();
    assert!(matches!(
        pair.backup().not_ready()[..],
        [NotReady::Latency { .. }]
    ));
    assert!(!pair.backup().sends());
}

/// Preset requests do not change the running show, so the engine that
/// follows answers them: it is not refused, and a list gets its page.
#[test]
fn a_follower_answers_preset_requests() {
    use lambda_model::{PresetId, factory_presets};
    use lambda_protocol::{PresetFilter, PresetRequest};

    let pair = Pair::new(12, 12);
    pair.settle();
    let mut backup = pair.backup();
    assert_eq!(backup.state(), Following);
    let mut mine = factory_presets().next().unwrap();
    mine.id = PresetId::generate();
    mine.factory = false;
    let list = PresetRequest::List {
        filter: PresetFilter::All,
        offset: 0,
    };
    for request in [
        list.clone(),
        PresetRequest::Get(mine.id),
        PresetRequest::Save(Box::new(mine.clone())),
        PresetRequest::Rename {
            preset: mine.id,
            name: "Mine".into(),
        },
        PresetRequest::Delete(mine.id),
    ] {
        assert!(!backup.role.refuses(&Request::Preset(request)));
    }
    let answer = backup.handle(OPERATOR, Request::Preset(list), &mut Vec::new());
    assert!(matches!(answer, Response::PresetList(page) if page.total > 0));
}

/// Plan section 08, "Edits": the backup accepts edits only after the
/// master switches the group to it. Loss of the link alone is not a
/// takeover, and a switch of another group does nothing. With no link,
/// the backup side takes control at once: receivers stay on it.
#[test]
fn edits_wait_for_the_switch_and_link_loss_is_not_one() {
    let pair = Pair::new(12, 12);
    pair.settle();
    let subscribe = Request::Subscribe(Subscribe {
        state: StateMode::Snapshot,
        meters: Vec::new(),
        telemetry: false,
        midi: false,
        ..Subscribe::default()
    });
    {
        let backup = pair.backup();
        assert!(backup.role.refuses(&edit()));
        assert!(backup.role.refuses(&Request::ClearSolo), "it changes solos");
        let id = ShowId::generate();
        for changes in [
            ShowRequest::Load(id),
            ShowRequest::New {
                name: "New".into(),
                starter: Starter::Empty,
            },
            ShowRequest::SaveAs { name: "As".into() },
            ShowRequest::Rename {
                show: id,
                name: "Renamed".into(),
            },
        ] {
            assert!(backup.role.refuses(&Request::Show(changes)));
        }
        assert!(!backup.role.refuses(&subscribe), "clients can still watch");
        for library in [
            ShowRequest::List,
            ShowRequest::Save,
            ShowRequest::Delete(id),
        ] {
            assert!(!backup.role.refuses(&Request::Show(library)));
        }
    }

    // The main dies: the link goes down, and nothing else happens.
    pair.main().up = false;
    pair.main().health.running = false;
    for _ in 0..3 {
        pair.backup().poll();
    }
    assert_eq!(pair.backup().state(), Following);
    assert!(pair.backup().role.refuses(&edit()));

    pair.backup()
        .switches
        .0
        .lock()
        .unwrap()
        .push_back(ProtectSwitch {
            group: NonZeroU16::new(8).unwrap(),
            side: Side::Backup,
        });
    pair.backup().poll();
    assert_eq!(pair.backup().state(), Following, "another group");

    pair.backup()
        .switches
        .0
        .lock()
        .unwrap()
        .push_back(ProtectSwitch {
            group: GROUP,
            side: Side::Backup,
        });
    pair.backup().poll();
    assert_eq!(pair.backup().state(), InControl);
    assert!(!pair.backup().role.refuses(&edit()));
    assert!(
        pair.backup().sends(),
        "in control, it sends while it renders"
    );
}

/// Decision of 5 November 2026: after a takeover the old main follows the
/// engine in control with no operator command. It takes the takeover's
/// last edit, accepts no edit, and sends only while it is ready.
#[test]
fn the_old_main_follows_after_a_takeover_with_no_command() {
    let pair = Pair::new(12, 12);
    pair.settle();
    pair.main().rename("Before the fault");
    pair.settle();

    // The main's DSP halts: it withholds, receivers cut, and the master
    // switches the group. The process lives and gets the command.
    pair.main().health.running = false;
    pair.switch(Side::Backup);
    pair.settle();
    assert_eq!(pair.states(), (Following, InControl));
    assert_eq!(pair.backup().name(), "Before the fault");
    assert!(!pair.main().sends());
    assert_eq!(
        pair.main().rename("On the old main"),
        Response::Failed(Failure::NotInControl)
    );
    assert_eq!(
        pair.main().hand_over(),
        Response::Failed(Failure::NotInControl)
    );

    pair.main().health.running = true;
    assert!(matches!(
        pair.backup().rename("After the takeover"),
        Response::Accepted(_)
    ));
    pair.settle();
    assert_eq!(pair.main().name(), "After the takeover");
    assert_eq!(pair.main().not_ready(), Vec::new());
    assert!(pair.main().sends(), "the old main protects the backup now");

    // A restart keeps the roles: each engine recorded the side in control.
    let dirs = pair.dirs.clone();
    std::mem::forget(pair);
    let pair = Pair::with_dirs(dirs, 12, 12);
    pair.settle();
    assert_eq!(pair.states(), (Following, InControl));
}

/// Plan P5, 0 missing samples: receivers play the backup from the switch,
/// so the backup sends at every pass until it takes control. The main side
/// stops being in control at the switch, so the backup is not synced for
/// a pass; a withhold then was silence at every receiver.
#[test]
fn a_selected_backup_sends_while_it_takes_control() {
    let pair = Pair::new(12, 12);
    pair.settle();
    assert!(pair.backup().sends());
    pair.main().health.running = false;
    pair.switch(Side::Backup);
    for _ in 0..4 {
        pair.poll();
        assert!(pair.backup().sends());
    }
    assert_eq!(pair.states(), (Following, InControl));
}

/// Decision of 5 November 2026: a return to the main side loses no edit.
/// The operator's hand-over is refused while the other engine is not
/// ready, and the engine in control asks the master only once it is.
#[test]
fn a_hand_over_waits_until_the_other_engine_is_ready() {
    let pair = Pair::new(12, 12);
    pair.settle();
    pair.switch(Side::Backup);
    pair.settle();
    assert_eq!(pair.states(), (Following, InControl));

    pair.main().health.clock = false;
    pair.settle();
    assert_eq!(
        pair.backup().hand_over(),
        Response::PeerNotReady(vec![NotReady::Inputs])
    );
    {
        let mut main = pair.main();
        main.health.clock = true;
        main.up = false;
        main.close();
    }
    pair.backup().up = false;
    pair.backup().close();
    pair.settle();
    assert_eq!(
        pair.backup().hand_over(),
        Response::PeerNotReady(Vec::new()),
        "no status: the main does not follow"
    );
    assert!(pair.backup().selects.0.lock().unwrap().is_empty());

    pair.main().up = true;
    pair.backup().up = true;
    pair.backup().rename("Before the return");
    pair.settle();
    assert_eq!(pair.backup().hand_over(), Response::Done);
    assert_eq!(
        *pair.backup().selects.0.lock().unwrap(),
        vec![(GROUP, Side::Main)]
    );

    // The master answers with the switch to the main.
    pair.switch(Side::Main);
    pair.settle();
    assert_eq!(pair.states(), (InControl, Following));
    assert_eq!(pair.main().name(), "Before the return");
    assert!(pair.synced());
    assert!(pair.backup().sends(), "the backup protects the main again");
}

/// Decision of 5 November 2026: a switch to the main side while the main
/// is not ready (a master command from elsewhere) leaves edits with the
/// engine in control. A main that misses an edit claims in vain until it
/// has it. A main that is not ready stays out and withholds, so receivers
/// cut back by themselves (Tunnel AB-27).
#[test]
fn an_early_return_leaves_edits_with_the_engine_in_control() {
    let pair = Pair::new(12, 12);
    pair.settle();
    pair.switch(Side::Backup);
    pair.settle();
    assert_eq!(pair.states(), (Following, InControl));

    // The main has not received the last edit when the master switches.
    pair.backup().held = true;
    pair.backup().rename("First");
    pair.switch(Side::Main);
    pair.settle();
    assert_eq!(pair.states(), (Following, InControl));
    assert!(matches!(
        pair.backup().rename("Second"),
        Response::Accepted(_)
    ));
    pair.backup().held = false;
    pair.tick(CLAIM_RETRY);
    pair.settle();
    assert_eq!(pair.states(), (InControl, Following));
    assert_eq!(pair.main().name(), "Second");

    // Now a main that is not ready: its inputs fail.
    pair.switch(Side::Backup);
    pair.settle();
    assert_eq!(pair.states(), (Following, InControl));
    pair.main().health.clock = false;
    pair.settle();
    pair.switch(Side::Main);
    for _ in 0..3 {
        pair.tick(CLAIM_TIMEOUT);
        pair.settle();
    }
    assert_eq!(pair.states(), (Following, InControl));
    assert!(
        !pair.main().sends(),
        "the main withholds, so receivers cut back"
    );
    assert!(matches!(
        pair.backup().rename("Still on the backup"),
        Response::Accepted(_)
    ));

    // The receivers cut back and the master follows them. A main that is
    // ready again protects the backup and does not claim.
    pair.switch(Side::Backup);
    pair.settle();
    pair.main().health.clock = true;
    pair.tick(CLAIM_RETRY);
    pair.settle();
    assert_eq!(pair.states(), (Following, InControl));
    assert_eq!(pair.main().name(), "Still on the backup");
    assert!(pair.main().sends());
}

/// Decision of 5 November 2026: control goes back and forth with the same
/// rules each time, and no edit is lost, also an edit that has not yet
/// reached the other engine when the switch comes.
#[test]
fn control_goes_back_and_forth_with_no_lost_edit() {
    let pair = Pair::new(12, 12);
    pair.settle();
    let nodes = [&pair.main, &pair.backup];
    let mut in_control = 0;
    for round in 0..4 {
        let (from, to) = (nodes[in_control], nodes[1 - in_control]);
        let name = format!("Edit {round}");
        assert!(matches!(
            from.lock().unwrap().rename(&name),
            Response::Accepted(_)
        ));
        pair.settle();
        assert_eq!(from.lock().unwrap().hand_over(), Response::Done);
        let (_, side) = from.lock().unwrap().selects.0.lock().unwrap()[round / 2];
        // The last edit is still on its way when the master switches.
        let late = format!("Late edit {round}");
        from.lock().unwrap().held = true;
        assert!(matches!(
            from.lock().unwrap().rename(&late),
            Response::Accepted(_)
        ));
        pair.switch(side);
        pair.settle();
        assert_ne!(
            to.lock().unwrap().state(),
            InControl,
            "the last edit is missing"
        );
        from.lock().unwrap().held = false;
        pair.tick(CLAIM_RETRY);
        pair.settle();
        pair.tick(CLAIM_RETRY);
        pair.settle();
        assert_eq!(to.lock().unwrap().state(), InControl);
        assert_eq!(from.lock().unwrap().state(), Following);
        assert_eq!(to.lock().unwrap().name(), late);
        assert!(pair.synced());
        in_control = 1 - in_control;
    }
}

/// Architecture section 8.8, "Ready" 1: the follower is ready only when it
/// has every plug-in state that the show names, by hash. A new 4 MiB state
/// on the engine in control reaches the follower in chunks before the
/// follower counts the edit that names it, so a hand-over waits for it,
/// and after the takeover the new engine in control has the state.
#[test]
fn a_large_plugin_state_reaches_the_follower_before_it_is_ready() {
    use lambda_model::{FxId, FxInstance, InsertSlot, PluginRef, StripRef, Width};
    use lambda_protocol::{Chunk, MAX_CHUNK, PluginRequest};

    let pair = Pair::new(12, 12);
    pair.settle();
    let operator = |node: &mut Node, request: Request| {
        let mut out = Vec::new();
        let response = node.handle(OPERATOR, request, &mut out);
        node.deliver(out);
        response
    };
    let new = Request::Show(ShowRequest::New {
        name: "Front".into(),
        starter: Starter::FrontOfHouse,
    });
    assert!(matches!(
        operator(&mut pair.main(), new),
        Response::Committed(_)
    ));
    pair.settle();
    assert!(pair.synced());

    // The operator's client sends the state up, then names it.
    let bytes: Vec<u8> = (0..4 * 1024 * 1024_u32)
        .map(|i| u8::try_from(i % 241).unwrap())
        .collect();
    let mut state = None;
    for (n, data) in bytes.chunks(MAX_CHUNK).enumerate() {
        let chunk = Chunk {
            offset: (n * MAX_CHUNK) as u64,
            total: bytes.len() as u64,
            data: data.to_vec(),
        };
        let put = Request::Plugin(PluginRequest::PutState(chunk));
        if let Response::PluginState(named) = operator(&mut pair.main(), put) {
            state = Some(named);
        }
    }
    let state = state.expect("the reference after the last chunk");
    let mut fx = FxInstance::plugin(
        FxId::generate(),
        Width::Mono,
        PluginRef {
            class_id: "565354416D7031746F6E650000000000".into(),
            name: "Sampler".into(),
            ..PluginRef::default()
        },
    );
    fx.plugin.as_deref_mut().unwrap().state = state.clone();
    let strip = StripRef::Channel(pair.main().control.show().channels[0].id);
    let base = pair.main().control.revision();
    let create = Request::Transaction(Transaction {
        base,
        edits: vec![Edit::CreateFx {
            fx: fx.clone(),
            slot: InsertSlot { strip, index: 7 },
        }],
    });
    pair.main().hold_states = true;
    assert!(matches!(
        operator(&mut pair.main(), create),
        Response::Accepted(_)
    ));

    pair.settle();
    assert_eq!(pair.backup().not_ready(), vec![NotReady::States(1)]);
    assert!(
        matches!(pair.main().hand_over(), Response::PeerNotReady(reasons)
            if reasons == [NotReady::States(1)]),
        "the follower does not count the edit yet"
    );
    let hash = state.reference().unwrap().hash;
    {
        let mut main = pair.main();
        main.hold_states = false;
        let held = std::mem::take(&mut main.held_states);
        main.queue.extend(held);
    }
    pair.settle();
    assert_eq!(pair.backup().not_ready(), Vec::new());
    assert!(pair.synced());
    assert_eq!(pair.backup().control.state(&hash), Some(&bytes[..]));

    assert_eq!(pair.main().hand_over(), Response::Done);
    pair.switch(Side::Backup);
    pair.settle();
    pair.tick(CLAIM_RETRY);
    pair.settle();
    assert_eq!(pair.states(), (Following, InControl));
    let backup = pair.backup();
    let kept = &backup
        .control
        .show()
        .fx(fx.id)
        .unwrap()
        .plugin
        .as_ref()
        .unwrap()
        .state;
    assert_eq!(kept, &state);
    assert_eq!(
        backup.control.state(&hash),
        Some(&bytes[..]),
        "no state lost"
    );
}

/// An operator's request at `node`, with its deltas sent on.
fn operator(node: &mut Node, request: Request) -> Response {
    let mut out = Vec::new();
    let response = node.handle(OPERATOR, request, &mut out);
    node.deliver(out);
    response
}

/// A new show on the main with a channel, followed by the backup.
fn pair_with_a_channel() -> Pair {
    let pair = Pair::new(12, 12);
    pair.settle();
    let new = Request::Show(ShowRequest::New {
        name: "Front".into(),
        starter: Starter::FrontOfHouse,
    });
    assert!(matches!(
        operator(&mut pair.main(), new),
        Response::Committed(_)
    ));
    pair.settle();
    assert!(pair.synced());
    pair
}

/// Uploads `bytes` as a plug-in state at `node` and makes the edit that
/// puts a plug-in with it on the first channel, at insert `index`.
fn plugin_edit(node: &mut Node, bytes: &[u8], index: u8) -> Request {
    use lambda_model::{FxId, FxInstance, InsertSlot, PluginRef, StripRef, Width};
    use lambda_protocol::{Chunk, MAX_CHUNK, PluginRequest};

    let mut state = None;
    for (n, data) in bytes.chunks(MAX_CHUNK).enumerate() {
        let chunk = Chunk {
            offset: (n * MAX_CHUNK) as u64,
            total: bytes.len() as u64,
            data: data.to_vec(),
        };
        if let Response::PluginState(named) =
            operator(node, Request::Plugin(PluginRequest::PutState(chunk)))
        {
            state = Some(named);
        }
    }
    let mut fx = FxInstance::plugin(
        FxId::generate(),
        Width::Mono,
        PluginRef {
            class_id: "565354416D7031746F6E650000000000".into(),
            name: "Sampler".into(),
            ..PluginRef::default()
        },
    );
    fx.plugin.as_deref_mut().unwrap().state = state.expect("the reference");
    Request::Transaction(Transaction {
        base: node.control.revision(),
        edits: vec![Edit::CreateFx {
            fx,
            slot: InsertSlot {
                strip: StripRef::Channel(node.control.show().channels[0].id),
                index,
            },
        }],
    })
}

/// Sends the state chunks that `node` held.
fn release_states(node: &mut Node) {
    node.hold_states = false;
    let held = std::mem::take(&mut node.held_states);
    node.queue.extend(held);
}

/// Architecture section 8.8, "Ready" 1, for scenes: a delta and a snapshot
/// hold scene heads only. The follower fetches each body, then the target
/// table that the body names, and is not ready until it holds both; then
/// it recalls the scene from its own store.
#[test]
fn a_follower_is_ready_only_with_every_scene_body() {
    use lambda_model::{Ramp, RecallScope, SceneId};
    use lambda_protocol::SceneRequest;

    let pair = pair_with_a_channel();
    pair.main().hold_states = true;
    let id = SceneId::generate();
    let store = Request::Scene(SceneRequest::Store {
        id,
        number: 1,
        name: "Walk in".into(),
        ramp: Ramp::ZERO,
        scope: RecallScope::everything(),
    });
    assert!(matches!(
        operator(&mut pair.main(), store),
        Response::Committed(_)
    ));
    pair.settle();
    assert_eq!(
        pair.backup().not_ready(),
        vec![NotReady::States(1)],
        "the body"
    );
    release_states(&mut pair.main());
    pair.main().hold_states = true;
    pair.settle();
    assert_eq!(
        pair.backup().not_ready(),
        vec![NotReady::States(1)],
        "the table"
    );
    release_states(&mut pair.main());
    pair.settle();
    assert_eq!(pair.backup().not_ready(), Vec::new());
    assert!(pair.synced());
    let document = pair.backup().control.document();
    assert_eq!(
        document.scene_content(document.scene(id).unwrap()),
        pair.main()
            .control
            .document()
            .scene_content(document.scene(id).unwrap())
    );
}

/// Review finding 2, the engine in control: a hand-over needs the other
/// engine's status at the current revision. A status from before the last
/// commit is stale, so the hand-over is refused until the follower has
/// the new edit and its states.
#[test]
fn a_hand_over_waits_for_a_status_of_the_current_revision() {
    let pair = pair_with_a_channel();
    let edit = plugin_edit(&mut pair.main(), &[5; 1000], 7);
    assert!(matches!(
        operator(&mut pair.main(), edit),
        Response::Accepted(_)
    ));
    assert_eq!(
        pair.main().hand_over(),
        Response::PeerNotReady(vec![NotReady::Syncing]),
        "the backup's last status is from the revision before"
    );
    pair.settle();
    assert_eq!(pair.main().hand_over(), Response::Done);
}

/// Review finding 2, the engine that takes control: after a hand-over, an
/// edit that the old main committed before the switch and whose state is
/// still on its way is applied before the backup takes control, as long as
/// the old main answers.
#[test]
fn a_released_backup_applies_the_changes_that_wait_before_it_takes_control() {
    let pair = pair_with_a_channel();
    assert_eq!(pair.main().hand_over(), Response::Done);
    let edit = plugin_edit(&mut pair.main(), &vec![6; 300_000], 7);
    pair.main().hold_states = true;
    assert!(matches!(
        operator(&mut pair.main(), edit),
        Response::Accepted(_)
    ));
    pair.switch(Side::Backup);
    pair.settle();
    pair.tick(CLAIM_RETRY);
    pair.settle();
    assert_eq!(
        pair.states(),
        (Following, Following),
        "released, but the edit waits for its state"
    );
    assert!(pair.backup().sends(), "the selected backup sends meanwhile");
    release_states(&mut pair.main());
    pair.settle();
    pair.settle();
    assert_eq!(pair.backup().state(), InControl);
    assert_eq!(pair.backup().role.report().unwrap().lost, None);
    assert_eq!(
        pair.backup().control.show().fx.len(),
        pair.main().control.show().fx.len()
    );
    let fx = pair.main().control.show().fx.clone();
    assert_eq!(pair.backup().control.show().fx, fx, "no edit lost");
}

/// Review finding 2: when the old main is gone (not a hand-over that it
/// answers), the backup takes control with what it has, and its host
/// report says how many changes it lost.
#[test]
fn a_backup_that_takes_control_without_the_main_reports_the_lost_changes() {
    let pair = pair_with_a_channel();
    let edit = plugin_edit(&mut pair.main(), &vec![7; 300_000], 7);
    pair.main().hold_states = true;
    assert!(matches!(
        operator(&mut pair.main(), edit),
        Response::Accepted(_)
    ));
    pair.settle();
    assert_eq!(pair.backup().not_ready(), vec![NotReady::States(1)]);
    {
        let mut main = pair.main();
        main.up = false;
        main.close();
    }
    pair.switch(Side::Backup);
    pair.settle();
    assert_eq!(pair.backup().state(), InControl);
    assert_eq!(pair.backup().role.report().unwrap().lost, Some(1));
}

/// Review finding 7: the changes that wait for a state have a bound and a
/// deadline. Past either, the follower drops them, says why it is not
/// ready, and takes a new snapshot that brings it back.
#[test]
fn changes_that_wait_for_a_state_have_a_bound_and_a_deadline() {
    let pair = pair_with_a_channel();
    let diverged = |pair: &Pair| {
        pair.backup()
            .not_ready()
            .iter()
            .any(|reason| matches!(reason, NotReady::Diverged(_)))
    };

    // The deadline: no chunk for SYNC_TIMEOUT.
    let edit = plugin_edit(&mut pair.main(), &[8; 1000], 7);
    pair.main().hold_states = true;
    assert!(matches!(
        operator(&mut pair.main(), edit),
        Response::Accepted(_)
    ));
    pair.settle();
    assert_eq!(pair.backup().not_ready(), vec![NotReady::States(1)]);
    pair.tick(super::SYNC_TIMEOUT);
    pair.settle();
    assert!(diverged(&pair), "{:?}", pair.backup().not_ready());
    pair.main().held_states.clear();
    pair.main().hold_states = false;
    pair.tick(super::RETRY);
    pair.settle();
    assert!(pair.synced(), "a new snapshot brings it back");

    // The bound: later changes pile up behind a state that does not come.
    pair.backup()
        .role
        .follower()
        .unwrap()
        .set_pending_limit(1024);
    let edit = plugin_edit(&mut pair.main(), &[9; 1000], 6);
    pair.main().hold_states = true;
    assert!(matches!(
        operator(&mut pair.main(), edit),
        Response::Accepted(_)
    ));
    for n in 0..200 {
        assert!(matches!(
            pair.main().rename(&format!("Rename {n}")),
            Response::Accepted(_)
        ));
    }
    pair.settle();
    assert!(diverged(&pair), "{:?}", pair.backup().not_ready());
    // The snapshot itself is larger than this small bound.
    pair.backup()
        .role
        .follower()
        .unwrap()
        .set_pending_limit(super::follow::PENDING_BYTES);
    release_states(&mut pair.main());
    pair.tick(super::RETRY);
    pair.settle();
    pair.settle();
    assert!(pair.synced(), "a new snapshot brings it back");
}

/// Review findings: readiness compared only the FX kinds, so a backup
/// without a plug-in of the show, with another version of it, or with it in
/// quarantine was ready. Then it saw only a rack in fallback (one that
/// starts or recovers also passes dry audio), it was not ready for ever for
/// a placeholder that neither engine has, and ready with a plug-in that
/// only it has. Each case of the rule, by name; a plug-in in no insert
/// does not count; until the other engine's catalogue came, the follower
/// is not synced.
#[test]
fn a_plugin_that_does_not_play_the_same_way_is_named() {
    use lambda_dsp::Width;
    use lambda_model::{Channel, ChannelId, FxId, FxInstance, PluginRef};
    use lambda_protocol::{RackFault, RackReport, RackState, RuntimeKind};

    let plugin = |class: &str, name: &str, version: &str| PluginRef {
        class_id: class.into(),
        name: name.into(),
        version: version.into(),
        ..PluginRef::default()
    };
    let [verb, comp, eq, gate, delay, ghost, only, spare] = [
        ("A1", "Verb"),
        ("B2", "Comp"),
        ("C3", "Eq"),
        ("D4", "Gate"),
        ("E5", "Delay"),
        ("F6", "Ghost"),
        ("G7", "Only"),
        ("H8", "Spare"),
    ]
    .map(|(class, name)| plugin(class, name, "1.0"));
    let mut show = Show::new(
        ShowId::generate(),
        "Show",
        SampleRate::Hz48000,
        ClockSource::Tunnel,
    );
    let mut channel = Channel::new(ChannelId::generate(), "Vox", Width::Mono);
    for reference in [&verb, &comp, &eq, &gate, &delay, &ghost, &only, &spare] {
        let id = FxId::generate();
        show.fx
            .push(FxInstance::plugin(id, Width::Mono, reference.clone()));
        // Spare is in no insert.
        if reference != &spare {
            let slot = channel.inserts.iter().position(Option::is_none).unwrap();
            channel.inserts[slot] = Some(id);
        }
    }
    show.channels.push(channel);
    let fx = |index: usize| show.fx[index].id;
    let rack = |fx: FxId, state: RackState| RackReport {
        fx: vec![fx],
        state,
        misses: 0,
        faults: 0,
        fallbacks: 0,
        replacements: 0,
        latency: 0,
        runtime: RuntimeKind::Linux,
        time: None,
        unmeasured: Vec::new(),
        window_ns: 0,
        costs: Vec::new(),
        need_ns: 0,
    };
    // Neither engine has Ghost; only the leader has Verb and Spare; only
    // this engine has Only; Comp differs; Eq is quarantined here, Gate
    // starts here, Delay runs.
    let leader = [
        verb,
        comp.clone(),
        eq.clone(),
        gate.clone(),
        delay.clone(),
        spare,
    ];
    let own = [plugin("B2", "Comp", "1.1"), eq, gate, delay, only];
    let racks = [
        rack(fx(1), RackState::Running),
        rack(fx(2), RackState::Fallback(RackFault::Worker)),
        rack(fx(3), RackState::Starting),
        rack(fx(4), RackState::Running),
        rack(fx(6), RackState::Running),
    ];
    assert_eq!(
        super::follow::plugin_reasons(&show, &own, Some(&leader), &racks),
        [
            NotReady::PluginMissing("Verb".into()),
            NotReady::PluginVersion {
                name: "Comp".into(),
                control: "1.0".into(),
                own: "1.1".into()
            },
            NotReady::PluginFallback("Eq".into()),
            NotReady::PluginFallback("Gate".into()),
            NotReady::PluginOnlyHere("Only".into()),
        ]
    );
    assert_eq!(
        super::follow::plugin_reasons(&show, &own, None, &[]),
        [NotReady::Syncing]
    );
}

/// Finding R2: the backup takes over 6 s into a 10 s ramp of a recall on
/// the main. The recall's delta brought the end of the ramp, so the backup
/// opens the channel when the ramp ends, 4 s later, as the main would have.
#[test]
fn a_backup_that_takes_over_during_a_ramp_finishes_the_recall() {
    use lambda_model::{ChannelParam, ParamRef, ParamSet, ParamValue, Ramp, RecallScope, SceneId};
    use lambda_protocol::SceneRequest;

    let pair = pair_with_a_channel();
    let channel = pair.main().control.show().channels[0].id;
    let mute = ParamRef::Channel(channel, ChannelParam::Mute);
    let set = |on| {
        Request::Set(vec![ParamSet {
            target: mute,
            value: ParamValue::Switch(on),
            ramp: None,
        }])
    };
    let id = SceneId::generate();
    let store = SceneRequest::Store {
        id,
        number: 1,
        name: "Open".into(),
        ramp: Ramp::from_ms(10_000).unwrap(),
        scope: RecallScope::everything(),
    };
    for request in [
        set(false),
        Request::Scene(store),
        set(true),
        Request::Scene(SceneRequest::Recall(id)),
    ] {
        let response = operator(&mut pair.main(), request);
        assert!(matches!(response, Response::Committed(_)), "{response:?}");
    }
    pair.settle();
    assert!(pair.synced());

    pair.tick(Duration::from_secs(6));
    pair.main().health.running = false;
    pair.switch(Side::Backup);
    pair.settle();
    assert_eq!(pair.states(), (Following, InControl));
    let tick = |after| {
        pair.tick(after);
        let mut backup = pair.backup();
        let now = backup.now;
        backup.control.tick(now, &mut Vec::new());
        backup.control.show().param(&mute).unwrap().0
    };
    assert_eq!(tick(Duration::from_millis(3_900)), ParamValue::Switch(true));
    assert_eq!(tick(Duration::from_millis(100)), ParamValue::Switch(false));
}

/// Review finding H5: talkback and solo in place solos that a remote
/// client of the main held stayed on after a takeover: the backup replays
/// the switches, but only the main knew the holder and released it when
/// the client went. The promoted engine releases them at its next tick.
#[test]
fn a_takeover_releases_what_a_client_of_the_old_main_held() {
    use lambda_model::TalkbackParam;
    use lambda_model::{CueId, CueParam, ParamRef, ParamSet, ParamValue, Solo, StripRef};

    let pair = pair_with_a_channel();
    let strip = StripRef::Channel(pair.main().control.show().channels[0].id);
    let set = |target, value| ParamSet {
        target,
        value,
        ramp: None,
    };
    let held = Request::Set(vec![
        set(
            ParamRef::Talkback(TalkbackParam::On),
            ParamValue::Switch(true),
        ),
        set(
            ParamRef::cue_param(CueId::A, CueParam::SoloInPlace),
            ParamValue::Switch(true),
        ),
        set(ParamRef::solo(CueId::A, strip), ParamValue::Solo(Solo::Pfl)),
    ]);
    assert!(matches!(
        operator(&mut pair.main(), held),
        Response::Committed(_)
    ));
    pair.settle();
    assert!(pair.backup().control.show().talkback.on);

    pair.main().health.running = false;
    pair.switch(Side::Backup);
    pair.settle();
    assert_eq!(pair.states(), (Following, InControl));
    {
        let mut backup = pair.backup();
        let (now, mut out) = (backup.now, Vec::new());
        backup.control.tick(now, &mut out);
        backup.deliver(out);
    }
    // The old main runs again and follows the backup.
    pair.main().health.running = true;
    pair.settle();
    for node in [pair.backup(), pair.main()] {
        let show = node.control.show();
        assert!(!show.talkback.on, "talkback is off");
        assert_eq!(show.solo(CueId::A, strip), Solo::Off);
        assert!(show.cue_bus(CueId::A).solo_in_place, "still armed");
    }
}

/// Review finding H7: a Play track that feeds the show is not protected:
/// the follower does not play the leader's player. The engine in control
/// names it in its redundancy report while its player holds a file, the
/// follower repeats it, and it clears when the player is empty. Review
/// finding X2: only what plays now counts, so the source B (soundcheck)
/// patch of a channel on source A keeps a normal show quiet, and a
/// recorder track is "Rec N".
#[test]
fn playback_that_the_pair_cannot_protect_is_named_while_it_holds() {
    use lambda_model::{IoChannel, OutputPatch, OutputSource, SourceSide, VIRTUAL_BASE};
    use lambda_protocol::{Player, ProtectionLimit, RecorderState};

    let pair = pair_with_a_channel();
    let mut show = pair.main().control.show().clone();
    "Walk-in".clone_into(&mut show.channels[0].name);
    let channel = show.channels[0].id;
    show.channels[0].source = SourceSide::A;
    show.patch.inputs.retain(|patch| patch.channel != channel);
    show.patch.inputs.push(lambda_model::InputPatch {
        channel,
        side: lambda_model::SourceSide::A,
        input: IoChannel(VIRTUAL_BASE),
    });
    let width = lambda_model::channel_count(show.channels[0].width);
    let mut recorder = RecorderState {
        player: Some(Player {
            file: "walk-in.wav".into(),
            tracks: 2,
            frames: 48_000,
            position: 0,
            playing: true,
            looping: false,
            underruns: 0,
            levels: Vec::new(),
        }),
        ..RecorderState::default()
    };
    let limits = |pair: &Pair| {
        let backup = pair.backup().role.report().unwrap().limits;
        assert_eq!(pair.main().role.report().unwrap().limits, backup);
        backup
    };

    let playing = super::protection_limits(&show, Some(&recorder));
    pair.main().role.set_limits(playing);
    pair.settle();
    assert_eq!(
        limits(&pair),
        [ProtectionLimit::Playback {
            first: 1,
            last: width,
            feeds: "Walk-in".into(),
            others: 0,
        }]
    );
    let mut quiet = show.clone();
    if let Some(patch) = quiet.patch.inputs.last_mut() {
        patch.side = SourceSide::B;
    }
    assert_eq!(super::protection_limits(&quiet, Some(&recorder)), []);
    quiet.channels[0].source = SourceSide::B;
    assert_eq!(
        super::protection_limits(&quiet, Some(&recorder)).len(),
        1,
        "on source B (virtual soundcheck) it plays"
    );
    quiet.channels[0].source = SourceSide::A;
    quiet.patch.outputs.push(OutputPatch {
        source: OutputSource::Tie(IoChannel(VIRTUAL_BASE + 2)),
        output: IoChannel(VIRTUAL_BASE),
        group: None,
    });
    assert_eq!(
        super::protection_limits(&quiet, Some(&recorder)),
        [ProtectionLimit::Playback {
            first: 3,
            last: 3,
            feeds: "the tie line to Rec 1".into(),
            others: 0,
        }]
    );
    recorder.player = None;
    pair.main()
        .role
        .set_limits(super::protection_limits(&show, Some(&recorder)));
    pair.settle();
    assert_eq!(limits(&pair), []);
}
