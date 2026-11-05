//! Role tests: a main and a backup engine in one process, without a clock,
//! with an in-process link and a fake source of `ProtectSwitch` commands.

use std::collections::VecDeque;
use std::num::NonZeroU16;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use lambda_engine::control::{ClientId, Origin, Outgoing};
use lambda_engine::cost::{BudgetPercent, CostModel, Policy, WorkerChoice};
use lambda_engine::plan::{BlockFrames, IoChannels, PlanConfig};
use lambda_engine::{DEFAULT_HISTORY, EngineConfig, EngineControl};
use lambda_model::{ClockSource, Edit, SampleRate, Show, ShowId};
use lambda_protocol::{
    ClientMessage, EngineId, EngineMessage, NotReady, RedundancyState, Request, Response,
    ShowRequest, StateMode, Subscribe, Transaction,
};

use super::{Health, LinkState, MainLink, Redundancy, Role};
use crate::tunnel::protect::{ProtectSwitch, Side, SwitchEvents};

const GROUP: NonZeroU16 = NonZeroU16::new(7).unwrap();

const HEALTHY: Health = Health {
    running: true,
    clock: true,
    admitted: true,
};

/// The backup's client ID at the main.
const BACKUP: ClientId = ClientId(1);

/// An operator's client at the main.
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

/// The main engine and its end of the backup's link.
struct Main {
    control: EngineControl,
    /// Messages for the backup, in order.
    queue: VecDeque<EngineMessage>,
    up: bool,
    session: u64,
    /// While true, the backup receives nothing.
    held: bool,
    /// Drops the next delta to the backup, as a lost message would.
    drop_delta: bool,
    snapshots: usize,
}

impl Main {
    fn deliver(&mut self, out: Vec<Outgoing>) {
        for outgoing in out {
            if outgoing.to != BACKUP || !self.up {
                continue;
            }
            if matches!(outgoing.message, EngineMessage::Delta(_)) && self.drop_delta {
                self.drop_delta = false;
                continue;
            }
            self.queue.push_back(outgoing.message);
        }
    }

    /// An operator edits the main's show.
    fn rename(&mut self, name: &str) {
        let mut out = Vec::new();
        let base = self.control.revision();
        let response = self.control.handle(
            Origin::Client(OPERATOR),
            Request::Transaction(Transaction {
                base,
                edits: vec![Edit::RenameShow(name.into())],
            }),
            Instant::now(),
            &mut out,
        );
        assert!(matches!(response, Response::Accepted(_)), "{response:?}");
        self.deliver(out);
    }

    /// The link drops: the main forgets the backup's session.
    fn cut(&mut self) {
        self.up = false;
        self.queue.clear();
        self.control.disconnect(BACKUP);
    }

    fn restore(&mut self) {
        self.up = true;
        self.session += 1;
    }
}

type Shared = Arc<Mutex<Main>>;

/// The backup's link: it calls the main's control side at once.
struct Pipe(Shared);

impl MainLink for Pipe {
    fn state(&mut self) -> LinkState {
        let main = self.0.lock().unwrap();
        if main.up {
            LinkState::Up {
                session: main.session,
            }
        } else {
            LinkState::Down("the link is cut".into())
        }
    }

    fn send(&mut self, message: ClientMessage) -> bool {
        let mut main = self.0.lock().unwrap();
        if !main.up {
            return false;
        }
        match message {
            ClientMessage::Hello(hello) => {
                let hello = main.control.accept_hello(hello, true).unwrap();
                let capabilities = main.control.capabilities();
                main.queue.push_back(EngineMessage::Hello(hello));
                main.queue
                    .push_back(EngineMessage::Capabilities(Box::new(capabilities)));
            }
            ClientMessage::Request(id, request) => {
                if matches!(request, Request::Subscribe(_)) {
                    main.snapshots += 1;
                }
                let mut out = Vec::new();
                let response =
                    main.control
                        .handle(Origin::Client(BACKUP), request, Instant::now(), &mut out);
                main.queue
                    .push_back(EngineMessage::Response(id, Box::new(response)));
                main.deliver(out);
            }
        }
        true
    }

    fn recv(&mut self) -> Option<EngineMessage> {
        let mut main = self.0.lock().unwrap();
        if main.held {
            return None;
        }
        main.queue.pop_front()
    }
}

/// `ProtectSwitch` commands that the test gives.
#[derive(Clone, Default)]
struct Switches(Arc<Mutex<VecDeque<ProtectSwitch>>>);

impl Switches {
    fn push(&self, group: NonZeroU16, side: Side) {
        self.0
            .lock()
            .unwrap()
            .push_back(ProtectSwitch { group, side });
    }
}

impl SwitchEvents for Switches {
    fn next_switch(&mut self) -> Option<ProtectSwitch> {
        self.0.lock().unwrap().pop_front()
    }
}

fn temp_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("lambda-redundancy-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A main, a backup engine on standby that follows it, and the backup's
/// role.
struct Pair {
    main: Shared,
    backup: EngineControl,
    role: Redundancy,
    switches: Switches,
    send: Arc<AtomicBool>,
    dir: PathBuf,
}

impl Pair {
    fn new(main_frames: u16, backup_frames: u16) -> Self {
        let main = Arc::new(Mutex::new(Main {
            control: engine(main_frames),
            queue: VecDeque::new(),
            up: true,
            session: 1,
            held: false,
            drop_delta: false,
            snapshots: 0,
        }));
        let switches = Switches::default();
        let send = Arc::new(AtomicBool::new(false));
        let dir = temp_dir();
        let link_main = Arc::clone(&main);
        let role = Redundancy::with_link(
            &Role::Backup {
                group: GROUP,
                main: "main".into(),
            },
            dir.join("retired"),
            Box::new(switches.clone()),
            Arc::clone(&send),
            Box::new(move || -> Box<dyn MainLink> { Box::new(Pipe(Arc::clone(&link_main))) }),
            Instant::now(),
        );
        Self {
            main,
            backup: engine(backup_frames),
            role,
            switches,
            send,
            dir,
        }
    }

    fn poll(&mut self, health: Health) {
        let mut out = Vec::new();
        self.role
            .poll(Some(&mut self.backup), health, Instant::now(), &mut out);
    }

    fn main(&self) -> std::sync::MutexGuard<'_, Main> {
        self.main.lock().unwrap()
    }

    fn state(&self) -> (RedundancyState, Vec<NotReady>) {
        let report = self.role.report().unwrap();
        assert_eq!(report.group, GROUP);
        (report.state, report.not_ready)
    }

    fn sends(&self) -> bool {
        self.send.load(Ordering::Acquire)
    }

    fn synced(&self) -> bool {
        self.backup.show() == self.main().control.show()
    }
}

impl Drop for Pair {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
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
/// backup send its protected flows. Edits on the main reach the backup's
/// own engine.
#[test]
fn a_backup_follows_the_main_and_sends_only_while_ready() {
    let mut pair = Pair::new(12, 12);
    pair.main().cut();
    pair.poll(HEALTHY);
    assert_eq!(
        pair.state(),
        (
            RedundancyState::Standby,
            vec![NotReady::Link("the link is cut".into())]
        )
    );
    assert!(!pair.sends());

    pair.main().restore();
    pair.main().held = true;
    pair.main().rename("Before the snapshot");
    pair.poll(HEALTHY);
    assert_eq!(pair.state().1, vec![NotReady::Syncing]);
    assert!(!pair.sends());

    pair.main().held = false;
    pair.poll(HEALTHY);
    assert_eq!(pair.state().1, Vec::new());
    assert!(pair.sends());
    assert!(pair.synced());
    assert_eq!(pair.backup.show().name, "Before the snapshot");

    pair.main().rename("After the snapshot");
    pair.poll(HEALTHY);
    assert!(pair.synced());
    assert_eq!(
        pair.main().snapshots,
        1,
        "contiguous deltas need no snapshot"
    );
    assert!(pair.sends());

    // The backup's own clock and show are part of ready.
    let no_clock = Health {
        clock: false,
        ..HEALTHY
    };
    pair.poll(no_clock);
    assert_eq!(pair.state().1, vec![NotReady::Inputs]);
    assert!(!pair.sends());
}

/// A backup whose declared latency differs from the main's is not ready:
/// a receiver's cut would move the audio in time.
#[test]
fn a_backup_with_another_latency_is_not_ready() {
    let mut pair = Pair::new(12, 24);
    pair.poll(HEALTHY);
    assert!(pair.synced());
    let main = pair.main().control.latency();
    let backup = pair.backup.latency();
    assert_eq!(pair.state().1, vec![NotReady::Latency { main, backup }]);
    assert!(!pair.sends());
}

/// A gap in the deltas and a new link each take a new snapshot, so the
/// backup never applies a delta to the wrong show.
#[test]
fn a_gap_or_a_reconnect_takes_a_new_snapshot() {
    let mut pair = Pair::new(12, 12);
    pair.poll(HEALTHY);
    assert_eq!(pair.main().snapshots, 1);

    pair.main().drop_delta = true;
    pair.main().rename("Lost");
    pair.poll(HEALTHY);
    assert_eq!(pair.backup.show().name, "Show", "a lost delta is not seen");
    pair.main().rename("After the gap");
    pair.poll(HEALTHY);
    assert_eq!(
        pair.main().snapshots,
        2,
        "the revision jump asks for a snapshot"
    );
    assert!(pair.synced());
    assert!(pair.sends());

    pair.main().cut();
    pair.poll(HEALTHY);
    assert!(!pair.sends());
    pair.main().rename("While cut");
    pair.main().restore();
    pair.poll(HEALTHY);
    assert_eq!(pair.main().snapshots, 3, "a new link asks for a snapshot");
    assert!(pair.synced());
    assert!(pair.sends());
}

/// Plan section 08, "Edits": a backup accepts edits only after the master
/// confirms the takeover. Loss of the link to the main alone is not a
/// takeover. An operator's return to the main puts it on standby again.
#[test]
fn edits_wait_for_the_takeover_and_link_loss_is_not_one() {
    let mut pair = Pair::new(12, 12);
    pair.poll(HEALTHY);
    let subscribe = Request::Subscribe(Subscribe {
        state: StateMode::Snapshot,
        meters: Vec::new(),
        telemetry: false,
        midi: false,
    });
    assert!(pair.role.refuses(&edit()));
    assert!(
        pair.role
            .refuses(&Request::Show(ShowRequest::Load(ShowId::generate())))
    );
    assert!(!pair.role.refuses(&subscribe), "clients can still watch");
    assert!(!pair.role.refuses(&Request::Show(ShowRequest::List)));

    // The main dies: the link goes down, and nothing else happens.
    pair.main().cut();
    for _ in 0..3 {
        pair.poll(HEALTHY);
    }
    assert_eq!(pair.state().0, RedundancyState::Standby);
    assert!(pair.role.refuses(&edit()));

    pair.switches
        .push(NonZeroU16::new(8).unwrap(), Side::Backup);
    pair.poll(HEALTHY);
    assert_eq!(pair.state().0, RedundancyState::Standby, "another group");

    pair.switches.push(GROUP, Side::Backup);
    pair.poll(HEALTHY);
    assert_eq!(pair.state(), (RedundancyState::InControl, Vec::new()));
    assert!(!pair.role.refuses(&edit()));
    assert!(pair.sends(), "in control, it sends while it renders");

    pair.main().restore();
    pair.switches.push(GROUP, Side::Main);
    pair.poll(HEALTHY);
    assert_eq!(pair.state().0, RedundancyState::Standby);
    assert!(pair.role.refuses(&edit()));
    assert!(pair.synced(), "back on standby, it follows the main again");
}

/// Plan section 08: after a takeover the old main sends no protected flow
/// and accepts no edit until an operator adds it again, also after its own
/// restart. A return of the receivers to the main does not add it.
#[test]
fn a_retired_main_stays_out_until_an_operator_adds_it() {
    let dir = temp_dir();
    let marker = dir.join("retired");
    let switches = Switches::default();
    let send = Arc::new(AtomicBool::new(false));
    let main = |switches: &Switches| {
        Redundancy::with_link(
            &Role::Main { group: GROUP },
            marker.clone(),
            Box::new(switches.clone()),
            Arc::clone(&send),
            Box::new(|| unreachable!("a main has no main")),
            Instant::now(),
        )
    };
    let mut control = engine(12);
    let mut poll = |role: &mut Redundancy, health| {
        role.poll(Some(&mut control), health, Instant::now(), &mut Vec::new());
    };
    let mut role = main(&switches);
    poll(&mut role, HEALTHY);
    assert_eq!(role.report().unwrap().state, RedundancyState::Main);
    assert!(send.load(Ordering::Acquire));
    assert!(!role.refuses(&edit()));
    let unadmitted = Health {
        admitted: false,
        ..HEALTHY
    };
    poll(&mut role, unadmitted);
    assert!(!send.load(Ordering::Acquire), "a show that is not admitted");

    switches.push(GROUP, Side::Backup);
    poll(&mut role, HEALTHY);
    assert_eq!(role.report().unwrap().state, RedundancyState::Retired);
    assert!(!send.load(Ordering::Acquire));
    assert!(role.refuses(&edit()));

    // A restart keeps it out.
    let mut role = main(&switches);
    poll(&mut role, HEALTHY);
    assert_eq!(role.report().unwrap().state, RedundancyState::Retired);
    switches.push(GROUP, Side::Main);
    poll(&mut role, HEALTHY);
    role.check();
    assert_eq!(role.report().unwrap().state, RedundancyState::Retired);
    assert!(!send.load(Ordering::Acquire));

    // `lambda-engine rejoin` removes the marker.
    std::fs::remove_file(&marker).unwrap();
    role.check();
    poll(&mut role, HEALTHY);
    assert_eq!(role.report().unwrap().state, RedundancyState::Main);
    assert!(send.load(Ordering::Acquire));
    std::fs::remove_dir_all(dir).unwrap();
}
