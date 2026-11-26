//! Reconnect at the protocol level: clients that see only CBOR messages keep
//! an exact copy of the running show from a snapshot and deltas, and get it
//! back after a reconnect (PC engine plan, section 06).
//!
//! - `since` in the same run replays exactly the missing deltas.
//! - A gap in the bounded history, or a new run, gives a snapshot.

use std::num::NonZeroU16;
use std::time::{Duration, Instant};

use lambda_dsp::{FxKind, SampleRate, Width};
use lambda_engine::control::{ClientId, Origin, Outgoing};
use lambda_engine::cost::{BudgetPercent, CostModel, Policy, WorkerChoice};
use lambda_engine::plan::{BlockFrames, IoChannels, PlanConfig};
use lambda_engine::{Engine, EngineConfig, start};
use lambda_model::{
    Bus, BusId, BusPreset, BusProfile, BusSend, Channel, ChannelId, ChannelParam, ChannelTemplate,
    ClockSource, Edit, FxId, ParamRef, ParamSet, ParamValue, ParamValues, Ramp, RecallScope,
    SceneId, Show, ShowId, Tap, TemplateFx, TemplateId, cbor,
};
use lambda_protocol::{
    ClientHello, ClientMessage, EngineId, EngineMessage, PROTOCOL_VERSION, Request, RequestId,
    Response, Revision, RunId, SceneRequest, StateMode, Subscribe, Subscribed, Transaction,
};
use minicbor::{Decode, Encode};

/// The deltas that the engine keeps for reconnects.
const HISTORY: usize = 8;

/// The client that edits.
const DESK: usize = 0;
/// The client that disconnects and reconnects.
const TABLET: usize = 1;

/// Sends a message over the link: encodes it to CBOR and decodes it on the
/// far side.
fn wire<T: Encode<()> + for<'b> Decode<'b, ()>>(message: &T) -> T {
    cbor::decode(&cbor::encode(message)).expect("a message decodes as it was encoded")
}

/// A client that knows the show only from the messages it received.
#[derive(Default)]
struct Client {
    run: Option<RunId>,
    show: Option<Show>,
    revision: Revision,
    connected: bool,
    /// Deltas received since the last check.
    deltas: usize,
}

impl Client {
    fn receive(&mut self, message: EngineMessage) {
        match message {
            EngineMessage::Hello(hello) => self.run = Some(hello.run),
            EngineMessage::Response(_, response) => {
                if let Response::Subscribed(Subscribed {
                    revision,
                    snapshot: Some(snapshot),
                    ..
                }) = *response
                {
                    self.show = Some(*snapshot);
                    self.revision = revision;
                }
            }
            EngineMessage::Delta(delta) => {
                assert_eq!(delta.revision, self.revision.next(), "deltas come in order");
                self.show
                    .as_mut()
                    .expect("a delta comes after a snapshot")
                    .apply_change(&delta.change)
                    .expect("a delta applies to the client's copy");
                self.revision = delta.revision;
                self.deltas += 1;
            }
            _ => {}
        }
    }
}

/// An engine and its clients, joined by CBOR links. The control thread
/// clock is simulated.
struct Link {
    engine: Engine,
    clients: Vec<Client>,
    now: Instant,
    next_request: u32,
}

impl Link {
    fn new(show: Show) -> Self {
        let plan = PlanConfig {
            rate: show.rate,
            block: BlockFrames::new(128).expect("a valid block size"),
            io: IoChannels {
                inputs: 2,
                outputs: 2,
            },
        };
        let config = EngineConfig {
            engine: EngineId(show.id.0),
            plan,
            fx: lambda_engine::FxKinds::default(),
            aes67: true,
            policy: Policy {
                pool: NonZeroU16::MIN,
                workers: WorkerChoice::Fewest,
                budget: BudgetPercent::DEFAULT,
            },
            realtime: None,
            costs: CostModel::free(plan.rate, plan.block),
            backends: Vec::new(),
            store: None,
            history: HISTORY,
            racks: None,
        };
        Self {
            engine: start(config, show, ()).expect("the engine starts"),
            clients: vec![Client::default(), Client::default()],
            now: Instant::now(),
            next_request: 0,
        }
    }

    /// Connects client `who`: hello, then a subscription to show state.
    /// Returns the subscription response.
    fn connect(&mut self, who: usize, state: impl FnOnce(&Client) -> StateMode) -> Subscribed {
        let ClientMessage::Hello(hello) = wire(&ClientMessage::Hello(ClientHello {
            version: PROTOCOL_VERSION,
            token: None,
        })) else {
            unreachable!("a hello decodes as a hello");
        };
        let accepted = self
            .engine
            .control
            .accept_hello(hello, true)
            .expect("the hello is accepted");
        self.clients[who].receive(wire(&EngineMessage::Hello(accepted)));
        self.clients[who].connected = true;
        self.clients[who].deltas = 0;
        let state = state(&self.clients[who]);
        let response = self.request(
            Some(who),
            Request::Subscribe(Subscribe {
                state,
                meters: Vec::new(),
                telemetry: false,
                midi: false,
                ..Subscribe::default()
            }),
        );
        let Response::Subscribed(subscribed) = response else {
            panic!("expected a subscription, got {response:?}");
        };
        subscribed
    }

    fn disconnect(&mut self, who: usize) {
        self.engine.control.disconnect(id(who));
        self.clients[who].connected = false;
    }

    /// Sends a request from client `who`, or from the host itself (`None`).
    /// The response goes to the sender first, then the other messages in
    /// order, as the host sends them.
    fn request(&mut self, who: Option<usize>, request: Request) -> Response {
        self.next_request += 1;
        let ClientMessage::Request(number, request) = wire(&ClientMessage::Request(
            RequestId(self.next_request),
            request,
        )) else {
            unreachable!("a request decodes as a request");
        };
        let origin = who.map_or(Origin::Local, |who| Origin::Client(id(who)));
        let mut out = Vec::new();
        let response = self
            .engine
            .control
            .handle(origin, request, self.now, &mut out);
        if let Some(who) = who {
            let message = wire(&EngineMessage::Response(number, Box::new(response.clone())));
            self.clients[who].receive(message);
        }
        self.deliver(out);
        response
    }

    /// Sends a request that must commit.
    fn commit(&mut self, who: Option<usize>, request: Request) {
        let response = self.request(who, request);
        assert!(
            matches!(response, Response::Accepted(_) | Response::Committed(_)),
            "{response:?}"
        );
    }

    /// Stops the engine and starts a new run with its show, as the host
    /// does after a restart. The clients keep what they received; the
    /// links drop.
    fn restart(self) -> Self {
        let running = self.engine.control.show().clone();
        self.engine.control.shutdown();
        let mut link = Self::new(running);
        link.clients = self.clients;
        for client in &mut link.clients {
            client.connected = false;
        }
        link
    }

    /// Runs the control ticks of `time`, about every 10 ms.
    fn tick_for(&mut self, time: Duration) {
        let end = self.now + time;
        while self.now < end {
            self.now += Duration::from_millis(10);
            let mut out = Vec::new();
            self.engine.control.tick(self.now, &mut out);
            self.deliver(out);
        }
    }

    fn deliver(&mut self, out: Vec<Outgoing>) {
        for outgoing in out {
            let client = &mut self.clients[usize::try_from(outgoing.to.0).unwrap_or(usize::MAX)];
            assert!(client.connected, "no message goes to a disconnected client");
            client.receive(wire(&outgoing.message));
        }
    }

    /// Commits one structural change and one parameter change from the
    /// desk (client 0). Returns the commits made.
    fn commit_pair(&mut self, channel: ChannelId, step: u8) -> usize {
        let base = self.engine.control.revision();
        let response = self.request(
            Some(0),
            Request::Transaction(Transaction {
                base,
                edits: vec![Edit::RenameShow(format!("Show {step}"))],
            }),
        );
        assert!(matches!(response, Response::Accepted(_)), "{response:?}");
        let response = self.request(
            Some(0),
            Request::Set(vec![ParamSet {
                target: ParamRef::Channel(channel, ChannelParam::Fader),
                value: ParamValue::Number(-f32::from(step)),
                ramp: None,
            }]),
        );
        assert!(matches!(response, Response::Committed(_)), "{response:?}");
        2
    }

    /// Checks that client `who` has exactly the running show.
    fn assert_in_sync(&self, who: usize) {
        let client = &self.clients[who];
        assert_eq!(client.revision, self.engine.control.revision());
        assert_eq!(client.show.as_ref(), Some(self.engine.control.show()));
    }
}

fn id(who: usize) -> ClientId {
    ClientId(u64::try_from(who).unwrap_or(u64::MAX))
}

fn since(client: &Client) -> StateMode {
    StateMode::Since {
        run: client.run.expect("the client had a hello"),
        revision: client.revision,
    }
}

fn show() -> (Show, ChannelId, BusId) {
    let mut show = Show::new(
        ShowId::generate(),
        "Reconnect",
        SampleRate::Hz48000,
        ClockSource::Tunnel,
    );
    let main = Bus::new(
        BusId::generate(),
        BusPreset::Main,
        Width::Stereo,
        BusProfile::In32,
    );
    let mut channel = Channel::new(ChannelId::generate(), "Lead vocal", Width::Mono);
    channel.sends.push(BusSend::new(main.id, Tap::PostFader));
    let (channel_id, main_id) = (channel.id, main.id);
    show.channels.push(channel);
    show.buses.push(main);
    show.validate().expect("the show is valid");
    (show, channel_id, main_id)
}

/// The desk's session while both clients listen: a template channel, a
/// ramped set, a scene store, host sets, and a ramped recall whose last
/// switch commits in a tick.
fn desk_session(link: &mut Link, vocal: ChannelId, main: BusId) {
    let template = ChannelTemplate {
        id: TemplateId::generate(),
        name: "Drums".into(),
        inserts: [FxKind::Gate, FxKind::Compressor]
            .into_iter()
            .map(|kind| {
                Some(TemplateFx {
                    kind,
                    params: ParamValues::defaults(kind),
                    bypass: false,
                    disabled: false,
                    uncompensated: false,
                })
            })
            .collect(),
    };
    let mut kick = Channel::new(ChannelId::generate(), "Kick", Width::Mono);
    kick.sends.push(BusSend::new(main, Tap::PostFader));
    let mut edits = vec![Edit::PutTemplate(template.clone())];
    edits.extend(
        template
            .edits(kick, 1, FxId::generate)
            .expect("the template fits"),
    );
    link.commit(
        Some(DESK),
        Request::Transaction(Transaction {
            base: Revision(0),
            edits,
        }),
    );
    let fader = ParamRef::Channel(vocal, ChannelParam::Fader);
    link.commit(
        Some(DESK),
        Request::Set(vec![ParamSet {
            target: fader,
            value: ParamValue::Number(-10.0),
            ramp: Ramp::from_ms(200),
        }]),
    );
    let scene = SceneId::generate();
    link.commit(
        Some(DESK),
        Request::Scene(SceneRequest::Store {
            id: scene,
            number: 1,
            name: "Verse".into(),
            ramp: Ramp::from_ms(300).expect("a valid ramp"),
            scope: RecallScope::everything(),
        }),
    );
    // The fader goes above the scene's level, so the recall is no fade-in
    // and its mute-off waits for the end of the ramp.
    link.commit(
        None,
        Request::Set(vec![
            ParamSet {
                target: fader,
                value: ParamValue::Number(-5.0),
                ramp: None,
            },
            ParamSet {
                target: ParamRef::Channel(vocal, ChannelParam::Mute),
                value: ParamValue::Switch(true),
                ramp: None,
            },
        ]),
    );
    link.commit(Some(DESK), Request::Scene(SceneRequest::Recall(scene)));
    // The recall's mute-off commits at the end of its ramp, in a tick.
    let before = link.engine.control.revision();
    link.tick_for(Duration::from_millis(400));
    assert!(
        link.engine.control.revision() > before,
        "the recall end commits"
    );
}

#[test]
fn clients_rebuild_the_show_from_snapshot_deltas_and_since_revision() {
    let (show, vocal, main) = show();
    let mut link = Link::new(show);

    // Both clients start from a snapshot and follow the deltas.
    for who in [DESK, TABLET] {
        let subscribed = link.connect(who, |_| StateMode::Snapshot);
        assert!(subscribed.snapshot.is_some());
        link.assert_in_sync(who);
    }
    desk_session(&mut link, vocal, main);
    link.commit(
        Some(TABLET),
        Request::Set(vec![ParamSet {
            target: ParamRef::Channel(vocal, ChannelParam::Fader),
            value: ParamValue::Number(-7.0),
            ramp: None,
        }]),
    );
    for who in [DESK, TABLET] {
        link.assert_in_sync(who);
    }

    // A short absence: `since` replays exactly the missing deltas.
    link.disconnect(TABLET);
    let missed = link.commit_pair(vocal, 1) + link.commit_pair(vocal, 2);
    let subscribed = link.connect(TABLET, since);
    assert_eq!(subscribed.snapshot, None, "the history covers the gap");
    assert_eq!(subscribed.revision, link.engine.control.revision());
    assert_eq!(link.clients[TABLET].deltas, missed);
    link.assert_in_sync(TABLET);

    // A long absence: the history no longer reaches back, so a snapshot.
    link.disconnect(TABLET);
    for step in 3..9 {
        link.commit_pair(vocal, step);
    }
    let subscribed = link.connect(TABLET, since);
    assert!(subscribed.snapshot.is_some(), "a gap gives a snapshot");
    assert_eq!(link.clients[TABLET].deltas, 0);
    link.assert_in_sync(TABLET);
    link.assert_in_sync(DESK);

    // An engine restart is a new run: `since` gives a snapshot.
    let old_run = link.engine.control.run();
    let mut link = link.restart();
    assert_ne!(link.engine.control.run(), old_run);
    let subscribed = link.connect(TABLET, since);
    assert_eq!(link.clients[TABLET].run, Some(link.engine.control.run()));
    assert!(subscribed.snapshot.is_some(), "a new run gives a snapshot");
    link.assert_in_sync(TABLET);
}
