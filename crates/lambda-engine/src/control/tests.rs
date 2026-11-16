//! Control contract regressions.

#![allow(
    clippy::float_cmp,
    reason = "Model targets and unchanged values must be exact."
)]

use std::num::NonZeroU16;

use lambda_model::{
    Channel, ChannelId, ClockSource, GroupSet, PacketTime, ParamGroup, PtpDomain, RecallScope,
    SceneId, ScopeRule, ShowId, SourceSide, StripSet,
};
use lambda_model::{Scene, ScenePointers};
use lambda_protocol::{Chunk, ProtocolVersion, SceneRequest, Transaction};

use super::*;
use crate::cost::{BudgetPercent, Op, WorkerChoice};
use crate::plan::{BlockFrames, IoChannels, ParamSlot};
use crate::runtime::{PARAM_RING, PLAN_RING, Step};
use crate::{Engine, start};
use lambda_model::{ChannelParam, SampleRate, Width};
use lambda_protocol::MeterTap;

fn empty_show() -> Show {
    Show::new(
        ShowId::generate(),
        "Test",
        SampleRate::Hz48000,
        ClockSource::Local("Test".into()),
    )
}

fn channel(name: &str) -> Channel {
    Channel::new(ChannelId::generate(), name, Width::Mono)
}

fn config(history: usize, store: Option<ShowStore>) -> EngineConfig {
    let plan = PlanConfig {
        rate: SampleRate::Hz48000,
        block: BlockFrames::new(128).unwrap(),
        io: IoChannels {
            inputs: 2,
            outputs: 2,
        },
    };
    EngineConfig {
        engine: EngineId(ShowId::generate().0),
        plan,
        fx: crate::FxKinds::default(),
        aes67: true,
        policy: Policy {
            pool: NonZeroU16::new(1).unwrap(),
            workers: WorkerChoice::Fewest,
            budget: BudgetPercent::DEFAULT,
        },
        realtime: None,
        costs: CostModel::free(plan.rate, plan.block),
        backends: vec![],
        store,
        history,
        racks: None,
    }
}

fn engine(show: Show, history: usize) -> Engine {
    start(config(history, None), show, ()).unwrap()
}

fn set(target: ParamRef, value: ParamValue) -> ParamSet {
    ParamSet {
        target,
        value,
        ramp: None,
    }
}

fn request(control: &mut EngineControl, request: Request, now: Instant) -> Response {
    control.handle(Origin::Local, request, now, &mut vec![])
}

fn fill_params(control: &mut EngineControl) {
    for _ in 0..PARAM_RING {
        control
            .link
            .send_param(ParamRecord {
                plan: control.plans.back().unwrap().id(),
                slot: ParamSlot(u32::MAX),
                value: ParamValue::Switch(false),
            })
            .unwrap();
    }
}

#[test]
fn rejection_and_invalid_sets_leave_the_show_revision_and_ramps_unchanged() {
    let mut show = empty_show();
    let ch = channel("One");
    let id = ch.id;
    let target = ParamRef::Channel(id, ChannelParam::Fader);
    show.channels.push(ch);
    let mut engine = engine(show, 8);
    let now = Instant::now();
    let ramped = ParamSet {
        target,
        value: ParamValue::Number(-20.0),
        ramp: Ramp::from_ms(1000),
    };
    assert_eq!(
        request(&mut engine.control, Request::Set(vec![ramped]), now),
        Response::Committed(Revision(1))
    );
    let before = engine.control.show().clone();
    let rejected = request(
        &mut engine.control,
        Request::Transaction(Transaction {
            base: Revision(0),
            edits: vec![Edit::PatchInput(lambda_model::InputPatch {
                channel: id,
                side: SourceSide::A,
                input: lambda_model::IoChannel(50),
            })],
        }),
        now,
    );
    assert!(
        matches!(rejected, Response::Rejected(Rejected { ref reasons, .. }) if reasons.iter().any(|reason| reason.limit == Limit::IoChannels))
    );
    assert_eq!(engine.control.show(), &before);
    assert_eq!(engine.control.revision(), Revision(1));
    let invalid = request(
        &mut engine.control,
        Request::Set(vec![
            set(target, ParamValue::Number(-10.0)),
            set(target, ParamValue::Number(11.0)),
        ]),
        now,
    );
    assert!(matches!(invalid, Response::Invalid { .. }));
    assert_eq!(engine.control.show(), &before);
    assert_eq!(engine.control.revision(), Revision(1));
    assert!(engine.control.ramps.value(&target, now).is_some());
}

/// The PC engine declares AES67 and admits an AES67 show. An engine without
/// AES67, such as the Qubit role, keeps the show, runs silence and says why.
#[test]
fn an_engine_without_aes67_says_why_an_aes67_show_does_not_run() {
    let mut show = empty_show();
    show.clock = ClockSource::Aes67 {
        domain: PtpDomain::default(),
    };
    let pc = engine(show.clone(), 8);
    assert!(pc.control.unadmitted().is_none());
    let support = pc.control.capabilities().aes67.unwrap();
    assert_eq!(support.packet_times, PacketTime::ALL);

    let config = EngineConfig {
        aes67: false,
        ..config(8, None)
    };
    let qubit = start(config, show.clone(), ()).unwrap();
    assert!(qubit.control.capabilities().aes67.is_none());
    let reason = Reason {
        limit: Limit::Aes67,
        needed: 1,
        available: 0,
        objects: vec![],
    };
    assert_eq!(qubit.control.unadmitted(), Some(&[reason][..]));
    assert_eq!(qubit.control.show(), &show);
}

/// With the AES67 clock the declared latency is one block plus the receive
/// delay D, rounded up to whole samples. A new D needs no plan, but
/// subscribers get the new capabilities.
#[test]
fn aes67_latency_includes_the_receive_delay() {
    let mut show = empty_show();
    show.clock = ClockSource::Aes67 {
        domain: PtpDomain::default(),
    };
    let mut engine = engine(show, 8);
    let now = Instant::now();
    assert_eq!(engine.control.latency(), 128 + 96, "2 ms at 48 kHz");
    let client = Origin::Client(ClientId(1));
    let subscribe = Request::Subscribe(Subscribe {
        state: StateMode::Off,
        meters: vec![],
        telemetry: false,
        midi: false,
        ..Subscribe::default()
    });
    engine.control.handle(client, subscribe, now, &mut vec![]);
    let mut out = vec![];
    let delay = lambda_model::ReceiveDelay::from_us(1_001).unwrap();
    let response = engine.control.handle(
        client,
        Request::Transaction(Transaction {
            base: Revision(0),
            edits: vec![Edit::SetReceiveDelay(delay)],
        }),
        now,
        &mut out,
    );
    assert!(matches!(
        response,
        Response::Accepted(Accepted { latency: 177, .. })
    ));
    assert!(out.iter().any(|outgoing| matches!(
        &outgoing.message,
        EngineMessage::Capabilities(capabilities) if capabilities.latency == 177
    )));
}

/// The runtime has one rate: a rate change commits without a plan, the
/// old plan keeps running, and the host gets a typed restart signal. Caps
/// still apply at the new rate.
#[test]
fn rate_change_commits_without_a_plan_and_asks_for_a_restart() {
    let mut show = empty_show();
    let ch = channel("One");
    let id = ch.id;
    show.channels.push(ch);
    let mut engine = engine(show, 8);
    let now = Instant::now();
    let plan = engine.control.plans.back().unwrap().id();
    let latency = engine.control.latency();
    assert_eq!(engine.control.restart(), None);
    let too_wide = Edit::PatchInput(lambda_model::InputPatch {
        channel: id,
        side: SourceSide::A,
        input: lambda_model::IoChannel(50),
    });
    let rejected = request(
        &mut engine.control,
        Request::Transaction(Transaction {
            base: Revision(0),
            edits: vec![Edit::SetRate(SampleRate::Hz96000), too_wide],
        }),
        now,
    );
    assert!(
        matches!(rejected, Response::Rejected(Rejected { ref reasons, .. }) if reasons.iter().all(|reason| reason.limit == Limit::IoChannels))
    );
    assert_eq!(engine.control.restart(), None);
    let accepted = request(
        &mut engine.control,
        Request::Transaction(Transaction {
            base: Revision(0),
            edits: vec![Edit::SetRate(SampleRate::Hz96000)],
        }),
        now,
    );
    assert!(matches!(
        accepted,
        Response::Accepted(Accepted {
            revision: Revision(1),
            ..
        })
    ));
    assert_eq!(engine.control.show().rate, SampleRate::Hz96000);
    assert_eq!(
        engine.control.restart(),
        Some(Restart::Rate(SampleRate::Hz96000))
    );
    assert_eq!(engine.control.plans.back().unwrap().id(), plan);
    assert_eq!(engine.control.latency(), latency);
    assert_eq!(engine.control.capabilities().rates, [SampleRate::Hz48000]);
}

#[test]
fn budget_rejections_name_added_objects_and_do_not_publish_a_plan() {
    let mut engine = engine(empty_show(), 8);
    let mut ops = HashMap::new();
    ops.insert(Op::Strip(Width::Mono), 1_000_000_000);
    engine.control.costs = CostModel::measured(
        engine.control.plan_config.rate,
        engine.control.plan_config.block,
        ops,
        vec![0],
    );
    let ch = channel("Too costly");
    let id = ch.id;
    let before = engine.control.show().clone();
    let mut out = vec![];
    let response = engine.control.handle(
        Origin::Local,
        Request::Transaction(Transaction {
            base: Revision(0),
            edits: vec![Edit::AddChannel { channel: ch, at: 0 }],
        }),
        Instant::now(),
        &mut out,
    );
    let Response::Rejected(rejected) = response else {
        panic!("expected rejection");
    };
    let budget = rejected
        .reasons
        .iter()
        .find(|reason| reason.limit == Limit::DspBudget)
        .unwrap();
    assert_eq!(budget.objects, vec![ObjectRef::Channel(id)]);
    assert_eq!(engine.control.show(), &before);
    assert_eq!(engine.control.revision(), Revision(0));
    assert_eq!(engine.control.plans.len(), 1);
    assert!(out.is_empty());

    let mut show = show_with_channel(channel("Sender"));
    let bus = lambda_model::Bus::new(
        lambda_model::BusId::generate(),
        lambda_model::BusPreset::Aux,
        Width::Mono,
        lambda_model::BusProfile::In32,
    );
    let from = StripRef::Channel(show.channels[0].id);
    let to = bus.id;
    show.buses.push(bus);
    let mut engine = super::tests::engine(show.clone(), 8);
    let mut ops = HashMap::new();
    ops.insert(Op::Source(Width::Mono), 1_000_000_000);
    engine.control.costs = CostModel::measured(
        engine.control.plan_config.rate,
        engine.control.plan_config.block,
        ops,
        vec![0],
    );
    let response = request(
        &mut engine.control,
        Request::Transaction(Transaction {
            base: Revision(0),
            edits: vec![Edit::AddSend {
                from,
                send: lambda_model::BusSend::new(to, lambda_model::Tap::PreFader),
            }],
        }),
        Instant::now(),
    );
    let Response::Rejected(rejected) = response else {
        panic!("expected AddSend budget rejection");
    };
    let budget = rejected
        .reasons
        .iter()
        .find(|reason| reason.limit == Limit::DspBudget)
        .unwrap();
    assert_eq!(budget.objects, vec![from.into(), ObjectRef::Bus(to)]);
    assert_eq!(engine.control.show(), &show);
    assert_eq!(engine.control.plans.len(), 1);
}

/// Direct output budget failures identify the channel and leave the live plan alone.
#[test]
fn direct_output_budget_rejections_name_the_channel() {
    for tap in lambda_model::DirectTap::ALL {
        let ch = channel("Near budget");
        let id = ch.id;
        let show = show_with_channel(ch);
        let mut config = config(8, None);
        let budget_ns = u64::try_from(
            config.plan.period().as_nanos() * u128::from(config.policy.budget.get()) / 100,
        )
        .unwrap();
        config.costs = CostModel::measured(
            config.plan.rate,
            config.plan.block,
            HashMap::from([
                (Op::Strip(Width::Mono), budget_ns - 1),
                (Op::Source(Width::Mono), 2),
                (Op::IoChannel, 0),
            ]),
            vec![0],
        );
        let mut engine = start(config, show.clone(), ()).unwrap();
        let patch = lambda_model::OutputPatch {
            source: OutputSource::Direct { channel: id, tap },
            output: lambda_model::IoChannel(0),
            group: None,
        };
        let mut out = Vec::new();
        let response = engine.control.handle(
            Origin::Local,
            Request::Transaction(Transaction {
                base: Revision(0),
                edits: vec![Edit::PatchOutput(patch)],
            }),
            Instant::now(),
            &mut out,
        );
        let Response::Rejected(rejected) = response else {
            panic!("expected direct output budget rejection for {tap:?}");
        };
        assert_eq!(rejected.reasons.len(), 1);
        assert_eq!(rejected.reasons[0].limit, Limit::DspBudget);
        assert_eq!(rejected.reasons[0].objects, [ObjectRef::Channel(id)]);
        assert_eq!(engine.control.show(), &show);
        assert_eq!(engine.control.revision(), Revision(0));
        assert_eq!(engine.control.plans.len(), 1);
        assert!(out.is_empty());

        let mut patched = show;
        patched.patch.outputs.push(patch);
        assert_eq!(
            touched_objects(&[Edit::UnpatchOutput(patch.output)], &patched),
            [ObjectRef::Channel(id)]
        );
    }
}

#[test]
fn deltas_replay_exactly_and_only_structural_commits_make_transactions_stale() {
    let mut show = empty_show();
    let ch = channel("One");
    let target = ParamRef::Channel(ch.id, ChannelParam::Fader);
    show.channels.push(ch);
    let mut copy = show.clone();
    let mut engine = engine(show, 8);
    let now = Instant::now();
    let client = ClientId(1);
    let mut out = vec![];
    engine.control.handle(
        Origin::Client(client),
        Request::Subscribe(Subscribe {
            state: StateMode::Snapshot,
            meters: vec![],
            telemetry: false,
            midi: false,
            ..Subscribe::default()
        }),
        now,
        &mut out,
    );
    engine.control.handle(
        Origin::Local,
        Request::Set(vec![set(target, ParamValue::Number(-3.0))]),
        now,
        &mut out,
    );
    let response = engine.control.handle(
        Origin::Local,
        Request::Transaction(Transaction {
            base: Revision(0),
            edits: vec![Edit::RenameShow("New name".into())],
        }),
        now,
        &mut out,
    );
    assert!(matches!(
        response,
        Response::Accepted(Accepted {
            revision: Revision(2),
            ..
        })
    ));
    assert_eq!(engine.control.plans.len(), 1, "metadata must not compile");
    assert_eq!(
        request(
            &mut engine.control,
            Request::Transaction(Transaction {
                base: Revision(1),
                edits: vec![Edit::RenameShow("Stale".into())]
            }),
            now
        ),
        Response::Stale(Revision(2))
    );
    assert_eq!(
        request(
            &mut engine.control,
            Request::Transaction(Transaction {
                base: Revision(3),
                edits: vec![Edit::RenameShow("Future base".into())]
            }),
            now
        ),
        Response::Stale(Revision(2))
    );
    for outgoing in out {
        if let EngineMessage::Delta(delta) = outgoing.message {
            assert_eq!(outgoing.to, client);
            copy.apply_change(&delta.change).unwrap();
        }
    }
    assert_eq!(&copy, engine.control.show());
}

#[test]
fn reconnect_replays_only_missing_deltas_or_returns_a_snapshot() {
    let mut engine = engine(empty_show(), 2);
    let now = Instant::now();
    for number in 1..=3_i16 {
        request(
            &mut engine.control,
            Request::Set(vec![set(
                ParamRef::CueLevel,
                ParamValue::Number(-f32::from(number)),
            )]),
            now,
        );
    }
    let run = engine.control.run();
    for (state, snapshot, revisions) in [
        (
            StateMode::Since {
                run,
                revision: Revision(1),
            },
            false,
            vec![Revision(2), Revision(3)],
        ),
        (
            StateMode::Since {
                run,
                revision: Revision(3),
            },
            false,
            vec![],
        ),
        (
            StateMode::Since {
                run,
                revision: Revision(0),
            },
            true,
            vec![],
        ),
        (
            StateMode::Since {
                run,
                revision: Revision(4),
            },
            true,
            vec![],
        ),
        (
            StateMode::Since {
                run: RunId::generate(),
                revision: Revision(1),
            },
            true,
            vec![],
        ),
        (StateMode::Off, false, vec![]),
    ] {
        let mut out = vec![];
        let response = engine.control.handle(
            Origin::Client(ClientId(1)),
            Request::Subscribe(Subscribe {
                state,
                meters: vec![],
                telemetry: false,
                midi: false,
                ..Subscribe::default()
            }),
            now,
            &mut out,
        );
        let Response::Subscribed(subscribed) = response else {
            panic!("expected subscription");
        };
        assert_eq!(subscribed.revision, Revision(3));
        assert_eq!(subscribed.snapshot.is_some(), snapshot);
        assert_eq!(
            out.into_iter()
                .filter_map(|outgoing| match outgoing.message {
                    EngineMessage::Delta(delta) => Some(delta.revision),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            revisions
        );
    }
    let mut out = vec![];
    engine.control.handle(
        Origin::Local,
        Request::Set(vec![set(ParamRef::CueLevel, ParamValue::Number(-9.0))]),
        now,
        &mut out,
    );
    assert!(out.is_empty(), "state-off must not receive deltas");
}

fn recall_fixture() -> (Show, SceneId, ChannelId, ChannelId) {
    let mut show = empty_show();
    let mut first = channel("Mute on");
    let mut second = channel("Mute off");
    first.mute = true;
    first.trim_db = 6.0;
    first.pan = 30.0;
    second.source = SourceSide::B;
    let first_id = first.id;
    let second_id = second.id;
    show.channels.extend([first, second]);
    let id = SceneId::generate();
    let mut scene = Scene::capture(
        &show,
        id,
        1,
        "Scene",
        Ramp::from_ms(1000).unwrap(),
        RecallScope::everything(),
    );
    scene.scope = RecallScope(vec![ScopeRule {
        strips: StripSet::All,
        groups: GroupSet::EMPTY
            .with(ParamGroup::FaderMute)
            .with(ParamGroup::Input),
    }]);
    show.scenes.push(scene);
    show.safes = RecallScope(vec![ScopeRule {
        strips: StripSet::Only(vec![StripRef::Channel(first_id)]),
        groups: GroupSet::EMPTY.with(ParamGroup::Input),
    }]);
    show.channels[0].mute = false;
    show.channels[0].trim_db = -6.0;
    show.channels[0].pan = -30.0;
    show.channels[0].fader_db = -20.0;
    show.channels[1].mute = true;
    show.channels[1].source = SourceSide::A;
    (show, id, first_id, second_id)
}

#[test]
fn scene_ramp_emits_intermediate_targets_and_respects_mutes_switches_scope_and_safes() {
    let now = Instant::now();
    let (show, id, first_id, second_id) = recall_fixture();
    let mut engine = engine(show, 8);
    let mut copy = engine.control.show().clone();
    let mut out = vec![];
    engine.control.handle(
        Origin::Client(ClientId(1)),
        Request::Subscribe(Subscribe {
            state: StateMode::Snapshot,
            meters: vec![],
            telemetry: false,
            midi: false,
            ..Subscribe::default()
        }),
        now,
        &mut out,
    );
    fill_params(&mut engine.control);
    assert!(matches!(
        engine.control.handle(
            Origin::Local,
            Request::Scene(SceneRequest::Recall(id)),
            now,
            &mut out
        ),
        Response::Committed(_)
    ));
    assert!(engine.control.show().channels[0].mute);
    assert!(engine.control.show().channels[1].mute);
    assert_eq!(engine.control.show().channels[1].source, SourceSide::A);
    assert_eq!(
        engine.control.show().channels[0].trim_db,
        -6.0,
        "recall safe"
    );
    assert_eq!(
        engine.control.show().channels[0].pan,
        -30.0,
        "outside scene scope"
    );
    let fader = ParamRef::Channel(first_id, ChannelParam::Fader);
    let slot = engine
        .control
        .plans
        .back()
        .unwrap()
        .param_slot(&fader)
        .unwrap();
    engine
        .control
        .tick(now + Duration::from_millis(500), &mut out);
    let record = engine
        .control
        .waiting
        .iter()
        .find(|record| record.slot == slot)
        .unwrap();
    assert_eq!(record.value, ParamValue::Number(-10.0));
    assert!(engine.control.show().channels[1].mute);
    engine.control.tick(now + Duration::from_secs(1), &mut out);
    let record = engine
        .control
        .waiting
        .iter()
        .find(|record| record.slot == slot)
        .unwrap();
    assert_eq!(record.value, ParamValue::Number(0.0));
    assert!(!engine.control.show().channels[1].mute);
    assert_eq!(engine.control.show().channels[1].source, SourceSide::B);
    assert!(
        engine
            .control
            .ramps
            .value(&fader, now + Duration::from_secs(1))
            .is_none()
    );
    assert!(engine.control.recall_ends.is_empty());
    for outgoing in out {
        if let EngineMessage::Delta(delta) = outgoing.message {
            copy.apply_change(&delta.change).unwrap();
        }
    }
    assert_eq!(&copy, engine.control.show());
    assert_eq!(
        engine.control.show().channel(second_id).unwrap().source,
        SourceSide::B
    );
}

#[test]
fn later_sets_replace_waiting_values_and_cancel_deferred_recall_switches() {
    let now = Instant::now();
    let mut show = empty_show();
    let mut ch = channel("One");
    let id = ch.id;
    let scene = Scene::capture(
        &show_with_channel(ch.clone()),
        SceneId::generate(),
        1,
        "Scene",
        Ramp::from_ms(1000).unwrap(),
        RecallScope::everything(),
    );
    let scene_id = scene.id;
    ch.mute = true;
    ch.fader_db = -20.0;
    show.channels.push(ch);
    show.scenes.push(scene);
    let mut engine = engine(show, 8);
    fill_params(&mut engine.control);
    request(
        &mut engine.control,
        Request::Scene(SceneRequest::Recall(scene_id)),
        now,
    );
    let mute = ParamRef::Channel(id, ChannelParam::Mute);
    let fader = ParamRef::Channel(id, ChannelParam::Fader);
    request(
        &mut engine.control,
        Request::Set(vec![
            set(mute, ParamValue::Switch(true)),
            set(fader, ParamValue::Number(-7.0)),
        ]),
        now + Duration::from_millis(200),
    );
    request(
        &mut engine.control,
        Request::Set(vec![set(fader, ParamValue::Number(-3.0))]),
        now + Duration::from_millis(300),
    );
    let slot = engine
        .control
        .plans
        .back()
        .unwrap()
        .param_slot(&fader)
        .unwrap();
    let records: Vec<_> = engine
        .control
        .waiting
        .iter()
        .filter(|record| record.slot == slot)
        .collect();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].value, ParamValue::Number(-3.0));
    engine
        .control
        .tick(now + Duration::from_secs(2), &mut vec![]);
    assert!(
        engine.control.show().channels[0].mute,
        "later mute wins over deferred recall"
    );
    assert_eq!(engine.control.show().channels[0].fader_db, -3.0);
}

fn show_with_channel(channel: Channel) -> Show {
    let mut show = empty_show();
    show.channels.push(channel);
    show
}

#[test]
fn later_recalls_use_in_flight_values_and_commit_matching_intermediate_targets() {
    let now = Instant::now();
    for (second_target, halfway) in [(0.0, -5.0), (-10.0, -10.0)] {
        let mut show = show_with_channel(channel("One"));
        let target = ParamRef::Channel(show.channels[0].id, ChannelParam::Fader);
        let first = Scene::capture(
            &show,
            SceneId::generate(),
            1,
            "Zero",
            Ramp::from_ms(1000).unwrap(),
            RecallScope::everything(),
        );
        let first_id = first.id;
        show.channels[0].fader_db = second_target;
        let second = Scene::capture(
            &show,
            SceneId::generate(),
            2,
            "Second",
            Ramp::from_ms(1000).unwrap(),
            RecallScope::everything(),
        );
        let second_id = second.id;
        show.scenes.extend([first, second]);
        show.channels[0].fader_db = -20.0;
        let mut engine = engine(show, 8);
        request(
            &mut engine.control,
            Request::Scene(SceneRequest::Recall(first_id)),
            now,
        );
        request(
            &mut engine.control,
            Request::Scene(SceneRequest::Recall(second_id)),
            now + Duration::from_millis(500),
        );
        assert_eq!(
            engine.control.show().param(&target).unwrap().0,
            ParamValue::Number(second_target)
        );
        assert_eq!(
            engine
                .control
                .ramps
                .value(&target, now + Duration::from_millis(500)),
            Some(-10.0)
        );
        assert_eq!(
            engine
                .control
                .ramps
                .value(&target, now + Duration::from_secs(1)),
            Some(halfway)
        );
    }
}

#[test]
fn plan_ring_backpressure_preserves_order_and_retries_without_losing_commits() {
    let mut engine = engine(empty_show(), 64);
    let now = Instant::now();
    for index in 0..PLAN_RING + 3 {
        let revision = engine.control.revision();
        let response = request(
            &mut engine.control,
            Request::Transaction(Transaction {
                base: revision,
                edits: vec![Edit::AddChannel {
                    channel: channel("New"),
                    at: u32::try_from(index).unwrap(),
                }],
            }),
            now,
        );
        assert!(matches!(response, Response::Accepted(_)));
    }
    assert_eq!(engine.control.pending_plans.len(), 3);
    let newest = engine.control.plans.back().unwrap().id();
    request(
        &mut engine.control,
        Request::Set(vec![set(ParamRef::CueLevel, ParamValue::Number(-6.0))]),
        now,
    );
    assert_eq!(engine.control.waiting.len(), 1);
    assert_eq!(engine.control.waiting[0].plan, newest);
    for block in 0..3_u32 {
        let input = [0.0; 128];
        let mut left = [0.0; 128];
        let mut right = [0.0; 128];
        engine
            .io
            .process_planar(&[&input, &input], &mut [&mut left, &mut right]);
        assert_eq!(engine.lead.step(), Step::Ran);
        engine.control.tick(
            now + Duration::from_millis(u64::from(block) * 10),
            &mut vec![],
        );
    }
    assert!(engine.control.pending_plans.is_empty());
    assert!(engine.control.waiting.is_empty());
    assert_eq!(engine.control.link.installed(), newest);
    assert_eq!(engine.control.plans.len(), 1);
    assert_eq!(engine.control.show().channels.len(), PLAN_RING + 3);
}

#[test]
fn meters_read_the_installed_plan_once_for_all_clients_and_telemetry_has_a_cadence() {
    let mut engine = engine(show_with_channel(channel("One")), 8);
    let strip = StripRef::Channel(engine.control.show().channels[0].id);
    let now = Instant::now();
    for client in [ClientId(1), ClientId(2)] {
        engine.control.handle(
            Origin::Client(client),
            Request::Subscribe(Subscribe {
                state: StateMode::Off,
                meters: vec![strip, strip],
                telemetry: true,
                midi: false,
                ..Subscribe::default()
            }),
            now,
            &mut vec![],
        );
    }
    let meters = engine.control.plans[0].meters();
    meters.peak(
        meters.index(strip).unwrap(),
        MeterTap::Input,
        wide([0.5, 0.0]),
    );
    let revision = engine.control.revision();
    request(
        &mut engine.control,
        Request::Transaction(Transaction {
            base: revision,
            edits: vec![Edit::AddChannel {
                channel: channel("Pending"),
                at: 1,
            }],
        }),
        now,
    );
    let mut out = vec![];
    engine.control.tick(now, &mut out);
    let frames: Vec<_> = out
        .iter()
        .filter_map(|outgoing| match &outgoing.message {
            EngineMessage::Meters(frame) => Some(frame),
            _ => None,
        })
        .collect();
    assert_eq!(frames.len(), 2);
    assert_eq!(frames[0], frames[1]);
    assert_eq!(frames[0].strips.len(), 1);
    assert!((frames[0].strips[0].input[0] + 6.0206).abs() < 0.0001);
    assert_eq!(
        out.iter()
            .filter(|outgoing| matches!(outgoing.message, EngineMessage::Telemetry(_)))
            .count(),
        2
    );
    out.clear();
    engine
        .control
        .tick(now + Duration::from_millis(10), &mut out);
    assert!(out.is_empty());
    engine
        .control
        .tick(now + Duration::from_millis(33), &mut out);
    assert!(
        out.iter()
            .all(|outgoing| matches!(outgoing.message, EngineMessage::Meters(_)))
    );
}

#[test]
fn hello_checks_major_version_and_host_authorization() {
    let engine = engine(empty_show(), 0);
    let hello = ClientHello {
        version: PROTOCOL_VERSION,
        token: None,
    };
    assert_eq!(
        engine.control.accept_hello(hello, true),
        Ok(engine.control.hello())
    );
    assert_eq!(
        engine
            .control
            .accept_hello(hello, false)
            .unwrap_err()
            .reason,
        RefusalReason::Unauthorized
    );
    let incompatible = ClientHello {
        version: ProtocolVersion {
            major: PROTOCOL_VERSION.major + 1,
            minor: 0,
        },
        token: None,
    };
    assert_eq!(
        engine
            .control
            .accept_hello(incompatible, true)
            .unwrap_err()
            .reason,
        RefusalReason::UnsupportedVersion
    );
}

#[test]
fn show_library_requests_and_shutdown_autosave_use_the_store() {
    let path = std::env::temp_dir().join(format!("lambda-control-store-{}", ShowId::generate()));
    let store = ShowStore::open(&path).unwrap();
    let original = empty_show();
    let id = original.id;
    let mut engine = start(config(8, Some(store.clone())), original.clone(), ()).unwrap();
    let now = Instant::now();
    assert_eq!(
        request(&mut engine.control, Request::Show(ShowRequest::Save), now),
        Response::Done
    );
    assert!(
        matches!(request(&mut engine.control, Request::Show(ShowRequest::List), now), Response::ShowList(entries) if entries.len() == 1 && entries[0].id == id)
    );
    let document = lambda_model::cbor::encode(&original);
    let response = request(
        &mut engine.control,
        Request::Show(ShowRequest::Download {
            show: id,
            offset: 0,
        }),
        now,
    );
    assert!(matches!(response, Response::ShowChunk(chunk) if chunk.data == document));
    request(
        &mut engine.control,
        Request::Set(vec![set(ParamRef::CueLevel, ParamValue::Number(-9.0))]),
        now,
    );
    assert!(matches!(
        request(
            &mut engine.control,
            Request::Show(ShowRequest::Load(id)),
            now
        ),
        Response::Committed(_)
    ));
    assert_eq!(engine.control.show(), &original);
    let mut uploaded = empty_show();
    uploaded.name = "Uploaded".into();
    let bytes = lambda_model::cbor::encode(&uploaded);
    let chunk = Chunk {
        offset: 0,
        total: u64::try_from(bytes.len()).unwrap(),
        data: bytes,
    };
    assert_eq!(
        request(
            &mut engine.control,
            Request::Show(ShowRequest::Upload(chunk)),
            now
        ),
        Response::Done
    );
    assert_eq!(store.load(uploaded.id).unwrap(), uploaded);
    assert_eq!(
        engine.control.show(),
        &original,
        "upload does not change the running show"
    );
    engine
        .control
        .tick(now + Duration::from_secs(2), &mut vec![]);
    engine.control.shutdown();
    assert_eq!(store.load_running().unwrap(), Some(original));
    std::fs::remove_dir_all(path).unwrap();
}

/// `New`, `SaveAs`, `Delete` and `Rename`: what each changes in the
/// library and in the running show, and the delta that clients get.
#[test]
#[allow(clippy::too_many_lines, reason = "one walk through the four requests")]
fn new_save_as_delete_and_rename_keep_library_and_running_show_apart() {
    let test = crate::store::test_support::TestStore::new();
    let store = test.store.clone();
    let original = empty_show();
    let mut engine = start(config(8, Some(store.clone())), original.clone(), ()).unwrap();
    let control = &mut engine.control;
    let now = Instant::now();
    let client = ClientId(1);
    let mut out = vec![];
    control.handle(
        Origin::Client(client),
        Request::Subscribe(Subscribe {
            state: StateMode::Snapshot,
            meters: vec![],
            telemetry: false,
            midi: false,
            ..Subscribe::default()
        }),
        now,
        &mut out,
    );

    // New: a new ID, the old rate and clock, the starter sized from the
    // engine's two inputs and two outputs. It is not stored.
    let response = request(
        control,
        Request::Show(ShowRequest::New {
            name: "Front".into(),
            starter: Starter::FrontOfHouse,
        }),
        now,
    );
    assert_eq!(response, Response::Committed(control.revision()));
    let new = control.show().clone();
    assert_ne!(new.id, original.id);
    assert_eq!(new.name, "Front");
    assert_eq!((new.rate, &new.clock), (original.rate, &original.clock));
    assert_eq!(new.patch.inputs.len(), 2);
    assert!(store.list().unwrap().is_empty());

    // SaveAs: the running show gets a new ID and is stored; the earlier
    // entry stays.
    assert_eq!(
        request(control, Request::Show(ShowRequest::Save), now),
        Response::Done
    );
    let response = request(
        control,
        Request::Show(ShowRequest::SaveAs {
            name: "Front copy".into(),
        }),
        now,
    );
    assert_eq!(response, Response::Committed(control.revision()));
    let copy = control.show().clone();
    assert_ne!(copy.id, new.id);
    assert_eq!(copy.channels, new.channels);
    assert_eq!(store.load(copy.id).unwrap(), copy);
    assert_eq!(store.load(new.id).unwrap().name, "Front");

    // Rename of a stored show that is not running changes only the library.
    let revision = control.revision();
    assert_eq!(
        request(
            control,
            Request::Show(ShowRequest::Rename {
                show: new.id,
                name: "Front A".into(),
            }),
            now,
        ),
        Response::Done
    );
    assert_eq!(store.load(new.id).unwrap().name, "Front A");
    assert_eq!(control.revision(), revision);

    // Rename of the running show renames it too, as a RenameShow edit.
    out.clear();
    let response = control.handle(
        Origin::Local,
        Request::Show(ShowRequest::Rename {
            show: copy.id,
            name: "Front B".into(),
        }),
        now,
        &mut out,
    );
    assert_eq!(response, Response::Committed(control.revision()));
    assert_eq!(control.show().name, "Front B");
    assert_eq!(store.load(copy.id).unwrap().name, "Front B");
    assert!(matches!(
        &out[..],
        [Outgoing { to, message: EngineMessage::Delta(delta) }]
            if *to == client
                && delta.change == Change::Edits(vec![Edit::RenameShow("Front B".into())])
    ));

    // Delete removes the entry, not the running show. A missing ID fails.
    let running = control.show().clone();
    assert_eq!(
        request(control, Request::Show(ShowRequest::Delete(copy.id)), now),
        Response::Done
    );
    assert_eq!(control.show(), &running);
    assert!(matches!(
        store.load(copy.id),
        Err(crate::store::StoreError::NotFound(_))
    ));
    assert_eq!(
        request(control, Request::Show(ShowRequest::Delete(copy.id)), now),
        Response::Failed(Failure::ShowNotFound)
    );
    assert_eq!(
        request(
            control,
            Request::Show(ShowRequest::Rename {
                show: copy.id,
                name: "Gone".into(),
            }),
            now,
        ),
        Response::Failed(Failure::ShowNotFound)
    );
    let names: Vec<String> = store.list().unwrap().into_iter().map(|e| e.name).collect();
    assert_eq!(names, ["Front A"]);
}

#[test]
fn scene_store_update_scope_and_safes_commit_without_compilation() {
    let mut engine = engine(show_with_channel(channel("One")), 16);
    let now = Instant::now();
    let scene = SceneId::generate();
    let target = ParamRef::Channel(engine.control.show().channels[0].id, ChannelParam::Fader);
    let scope = RecallScope(vec![ScopeRule {
        strips: StripSet::All,
        groups: GroupSet::EMPTY.with(ParamGroup::FaderMute),
    }]);
    assert_eq!(
        request(
            &mut engine.control,
            Request::Scene(SceneRequest::Store {
                id: scene,
                number: 7,
                name: "Scene".into(),
                ramp: Ramp::ZERO,
                scope: scope.clone()
            }),
            now
        ),
        Response::Committed(Revision(1))
    );
    request(
        &mut engine.control,
        Request::Set(vec![set(target, ParamValue::Number(-8.0))]),
        now,
    );
    assert_eq!(
        request(
            &mut engine.control,
            Request::Scene(SceneRequest::Update(scene)),
            now
        ),
        Response::Committed(Revision(3))
    );
    assert!(
        engine
            .control
            .show()
            .scene(scene)
            .unwrap()
            .values
            .iter()
            .any(|setting| setting.target == target && setting.value == ParamValue::Number(-8.0))
    );
    let stored = engine.control.show().scene(scene).unwrap().values.clone();
    assert_eq!(
        request(
            &mut engine.control,
            Request::Scene(SceneRequest::Scope {
                scene,
                scope: RecallScope::default()
            }),
            now
        ),
        Response::Committed(Revision(4))
    );
    assert_eq!(
        engine.control.show().scene(scene).unwrap().values,
        stored,
        "scope edits must not recapture"
    );
    assert_eq!(
        request(
            &mut engine.control,
            Request::Scene(SceneRequest::Safes(scope.clone())),
            now
        ),
        Response::Committed(Revision(5))
    );
    assert_eq!(engine.control.show().safes, scope);
    assert_eq!(engine.control.plans.len(), 1);
}

#[test]
fn uploads_are_per_client_and_disconnect_discards_only_that_transfer() {
    let path = std::env::temp_dir().join(format!("lambda-control-uploads-{}", ShowId::generate()));
    let store = ShowStore::open(&path).unwrap();
    let show = empty_show();
    let bytes = lambda_model::cbor::encode(&show);
    let split = bytes.len() / 2;
    let first = Chunk {
        offset: 0,
        total: u64::try_from(bytes.len()).unwrap(),
        data: bytes[..split].to_vec(),
    };
    let second = Chunk {
        offset: u64::try_from(split).unwrap(),
        total: first.total,
        data: bytes[split..].to_vec(),
    };
    let mut engine = start(config(8, Some(store.clone())), empty_show(), ()).unwrap();
    let now = Instant::now();
    for client in [ClientId(1), ClientId(2)] {
        assert_eq!(
            engine.control.handle(
                Origin::Client(client),
                Request::Show(ShowRequest::Upload(first.clone())),
                now,
                &mut vec![]
            ),
            Response::Done
        );
    }
    engine.control.disconnect(ClientId(1));
    assert_eq!(
        engine.control.handle(
            Origin::Client(ClientId(1)),
            Request::Show(ShowRequest::Upload(second.clone())),
            now,
            &mut vec![]
        ),
        Response::Failed(Failure::ChunkOrder)
    );
    assert_eq!(
        engine.control.handle(
            Origin::Client(ClientId(2)),
            Request::Show(ShowRequest::Upload(second)),
            now,
            &mut vec![]
        ),
        Response::Done
    );
    assert_eq!(store.load(show.id).unwrap(), show);
    assert_eq!(engine.control.revision(), Revision(0));
    engine.control.shutdown();
    std::fs::remove_dir_all(path).unwrap();
}

#[test]
fn installing_a_graph_keeps_active_ramps_at_their_current_value() {
    let now = Instant::now();
    let mut show = show_with_channel(channel("One"));
    let id = show.channels[0].id;
    let target = ParamRef::Channel(id, ChannelParam::Fader);
    show.channels[0].fader_db = -20.0;
    show.channels[0].pan = -100.0;
    show.patch.inputs.push(lambda_model::InputPatch {
        channel: id,
        side: SourceSide::A,
        input: lambda_model::IoChannel(0),
    });
    let mut engine = engine(show, 8);
    request(
        &mut engine.control,
        Request::Set(vec![ParamSet {
            target,
            value: ParamValue::Number(0.0),
            ramp: Ramp::from_ms(1000),
        }]),
        now,
    );
    let halfway = now + Duration::from_millis(500);
    engine.control.tick(halfway, &mut vec![]);
    let revision = engine.control.revision();
    assert!(matches!(
        request(
            &mut engine.control,
            Request::Transaction(Transaction {
                base: revision,
                edits: vec![Edit::AddChannel {
                    channel: channel("New"),
                    at: 1
                }]
            }),
            halfway
        ),
        Response::Accepted(_)
    ));
    // Hold the control clock at halfway while the smoother reaches the install target.
    for _ in 0..64 {
        let input = [1.0; 128];
        let mut left = [0.0; 128];
        let mut right = [0.0; 128];
        engine
            .io
            .process_planar(&[&input, &input], &mut [&mut left, &mut right]);
        assert_eq!(engine.lead.step(), Step::Ran);
    }
    let meters = engine
        .control
        .plans
        .back()
        .unwrap()
        .meters()
        .read(&[StripRef::Channel(id)]);
    assert!(
        (meters[0].post_fader[0] + 10.0).abs() < 0.01,
        "a plan install must not apply the final 0 dB target halfway through the ramp"
    );
    assert_eq!(engine.control.show().channels[0].fader_db, 0.0);
}

/// An elapsed ramp has to send its endpoint even if another recall matches it.
#[test]
fn matching_recall_sends_the_endpoint_before_cancelling_an_elapsed_ramp() {
    let now = Instant::now();
    let mut show = show_with_channel(channel("One"));
    let target = ParamRef::Channel(show.channels[0].id, ChannelParam::Fader);
    let scene = Scene::capture(
        &show,
        SceneId::generate(),
        1,
        "Zero",
        Ramp::from_ms(1000).unwrap(),
        RecallScope::everything(),
    );
    let id = scene.id;
    show.scenes.push(scene);
    show.channels[0].fader_db = -20.0;
    let mut engine = engine(show, 8);
    fill_params(&mut engine.control);
    request(
        &mut engine.control,
        Request::Scene(SceneRequest::Recall(id)),
        now,
    );
    engine
        .control
        .tick(now + Duration::from_millis(990), &mut vec![]);
    request(
        &mut engine.control,
        Request::Scene(SceneRequest::Recall(id)),
        now + Duration::from_secs(1),
    );
    assert!(
        engine
            .control
            .ramps
            .value(&target, now + Duration::from_secs(1))
            .is_none()
    );
    let slot = engine
        .control
        .plans
        .back()
        .unwrap()
        .param_slot(&target)
        .unwrap();
    let record = engine
        .control
        .waiting
        .iter()
        .find(|record| record.slot == slot)
        .unwrap();
    assert_eq!(record.value, ParamValue::Number(0.0));
}

/// A new subscriber sees this interval, not a historical peak from before subscription.
#[test]
fn meter_intervals_drain_strips_without_subscribers() {
    let mut engine = engine(show_with_channel(channel("One")), 8);
    let strip = StripRef::Channel(engine.control.show().channels[0].id);
    let now = Instant::now();
    let meters = engine.control.plans[0].meters();
    meters.peak(
        meters.index(strip).unwrap(),
        MeterTap::Input,
        wide([1.0, 0.0]),
    );
    engine.control.tick(now, &mut vec![]);
    engine.control.handle(
        Origin::Client(ClientId(1)),
        Request::Subscribe(Subscribe {
            state: StateMode::Off,
            meters: vec![strip],
            telemetry: false,
            midi: false,
            ..Subscribe::default()
        }),
        now,
        &mut vec![],
    );
    let mut out = vec![];
    engine.control.tick(now + METER_INTERVAL, &mut out);
    let frame = out
        .iter()
        .find_map(|message| match &message.message {
            EngineMessage::Meters(frame) => Some(frame),
            _ => None,
        })
        .unwrap();
    assert_eq!(frame.strips[0].input, [f32::NEG_INFINITY]);
}

/// Device changes can leave the stored show unadmitted, without losing it or control.
#[test]
fn unadmitted_start_keeps_the_show_runs_silence_and_recovers_after_an_edit() {
    let test = crate::store::test_support::TestStore::new();
    let mut show = show_with_channel(channel("One"));
    let channel = show.channels[0].id;
    let bus = lambda_model::Bus::new(
        lambda_model::BusId::generate(),
        lambda_model::BusPreset::Main,
        Width::Mono,
        lambda_model::BusProfile::In32,
    );
    let bus_id = bus.id;
    show.channels[0].sends.push(lambda_model::BusSend::new(
        bus_id,
        lambda_model::Tap::PostFader,
    ));
    show.patch.inputs.push(lambda_model::InputPatch {
        channel,
        side: SourceSide::A,
        input: lambda_model::IoChannel(0),
    });
    for output in [0, 2] {
        show.patch.outputs.push(lambda_model::OutputPatch {
            source: OutputSource::Bus(bus_id),
            output: lambda_model::IoChannel(output),
            group: None,
        });
    }
    show.buses.push(bus);
    let disk = show.clone();
    test.store
        .write_running(&lambda_model::cbor::encode(&disk))
        .unwrap();
    show.name = "Unsaved startup state".into();
    assert!(matches!(
        crate::start_strict(config(8, None), show.clone(), ()),
        Err(crate::StartError::Rejected(_))
    ));
    let mut engine = start(config(8, Some(test.store.clone())), show.clone(), ()).unwrap();
    assert_eq!(engine.control.show(), &show);
    assert!(
        engine
            .control
            .unadmitted()
            .unwrap()
            .iter()
            .any(|reason| reason.limit == Limit::IoChannels)
    );
    let input = [0.5; 128];
    let mut left = [1.0; 128];
    let mut right = [1.0; 128];
    for _ in 0..2 {
        engine
            .io
            .process_planar(&[&input], &mut [&mut left, &mut right]);
        assert_eq!(engine.lead.step(), Step::Ran);
        assert!(
            left.iter()
                .chain(&right)
                .all(|sample| sample.to_bits() == 0.0_f32.to_bits())
        );
    }
    let now = Instant::now();
    engine
        .control
        .tick(now + Duration::from_secs(2), &mut vec![]);
    assert_eq!(test.store.load_running().unwrap(), Some(disk.clone()));
    engine.control.shutdown();
    assert_eq!(test.store.load_running().unwrap(), Some(disk));
    // A fresh fallback run accepts an unpatch against the real show, then installs it.
    let mut engine = start(config(8, Some(test.store.clone())), show, ()).unwrap();
    assert!(matches!(
        request(
            &mut engine.control,
            Request::Transaction(Transaction {
                base: Revision(0),
                edits: vec![Edit::UnpatchOutput(lambda_model::IoChannel(2))],
            }),
            now
        ),
        Response::Accepted(_)
    ));
    assert!(engine.control.unadmitted().is_none());
    for _ in 0..32 {
        engine
            .io
            .process_planar(&[&input], &mut [&mut left, &mut right]);
        assert_eq!(engine.lead.step(), Step::Ran);
    }
    assert!((left[127] - 0.5).abs() < 1e-5);
    let committed = engine.control.show().clone();
    engine.control.shutdown();
    assert_eq!(test.store.load_running().unwrap(), Some(committed));
}

/// A budget failure also starts silently and names the saved objects to repair.
#[test]
fn unadmitted_budget_start_recovers_after_removing_the_costly_strip() {
    let show = show_with_channel(channel("Too costly"));
    let channel = show.channels[0].id;
    let mut config = config(8, None);
    let ops = HashMap::from([(Op::Strip(Width::Mono), 1_000_000_000)]);
    config.costs = CostModel::measured(config.plan.rate, config.plan.block, ops, vec![0]);
    let mut engine = start(config, show, ()).unwrap();
    assert!(
        engine
            .control
            .unadmitted()
            .unwrap()
            .iter()
            .any(|reason| reason.limit == Limit::DspBudget
                && reason.objects.contains(&ObjectRef::Channel(channel)))
    );
    assert!(matches!(
        request(
            &mut engine.control,
            Request::Transaction(Transaction {
                base: Revision(0),
                edits: vec![Edit::RemoveChannel(channel)],
            }),
            Instant::now()
        ),
        Response::Accepted(_)
    ));
    assert!(engine.control.unadmitted().is_none());
}

/// A width change that does not fit the DSP budget is refused and names
/// the strip. The show, the revision and the running plan stay, and the
/// audio goes on as before.
#[test]
fn a_width_change_over_the_budget_keeps_the_running_plan_and_the_audio() {
    let mut show = show_with_channel(channel("Grows"));
    let id = show.channels[0].id;
    show.patch.inputs.push(lambda_model::InputPatch {
        channel: id,
        side: SourceSide::A,
        input: lambda_model::IoChannel(0),
    });
    show.patch.outputs.push(lambda_model::OutputPatch {
        source: OutputSource::Direct {
            channel: id,
            tap: lambda_model::DirectTap::PostFader,
        },
        output: lambda_model::IoChannel(0),
        group: None,
    });
    let mut config = config(8, None);
    // Every op of the show is free, but a stereo strip needs more than the
    // budget of a block.
    let ops = HashMap::from([
        (Op::Strip(Width::Mono), 0),
        (Op::Strip(Width::Stereo), 1_000_000_000),
        (Op::Source(Width::Mono), 0),
        (Op::Source(Width::Stereo), 0),
        (Op::IoChannel, 0),
    ]);
    config.costs = CostModel::measured(config.plan.rate, config.plan.block, ops, vec![0]);
    let mut engine = start(config, show.clone(), ()).unwrap();
    assert_eq!(engine.control.unadmitted(), None);
    let input = [0.5; 128];
    let (mut left, mut right) = ([0.0; 128], [0.0; 128]);
    let mut play = |engine: &mut Engine| {
        for _ in 0..4 {
            engine
                .io
                .process_planar(&[&input, &input], &mut [&mut left, &mut right]);
            assert_eq!(engine.lead.step(), Step::Ran);
        }
        (left, right)
    };
    let before = play(&mut engine);
    assert_eq!(before.0, [0.5; 128], "the mono channel plays at unity");
    let running = engine.control.plans.back().unwrap().id();

    let response = request(
        &mut engine.control,
        Request::Transaction(Transaction {
            base: Revision(0),
            edits: vec![Edit::SetWidth {
                strip: StripRef::Channel(id),
                width: Width::Stereo,
            }],
        }),
        Instant::now(),
    );
    let Response::Rejected(rejected) = response else {
        panic!("expected a budget rejection, got {response:?}");
    };
    let budget = rejected
        .reasons
        .iter()
        .find(|reason| reason.limit == Limit::DspBudget)
        .unwrap();
    assert_eq!(budget.objects, vec![ObjectRef::Channel(id)]);
    assert_eq!(engine.control.show(), &show);
    assert_eq!(engine.control.revision(), Revision(0));
    assert_eq!(engine.control.plans.len(), 1);
    assert_eq!(engine.control.plans.back().unwrap().id(), running);
    assert_eq!(play(&mut engine), before, "the audio goes on as before");
}

/// Each preset request gets its answer, the running show and its revision
/// do not change, and an engine with no store still lists and reads the
/// factory presets.
#[test]
fn preset_requests_are_answered_with_and_without_a_store() {
    use lambda_model::{
        FxKind, ParamValues, Preset, PresetBody, PresetFx, PresetId, factory_presets,
    };
    use lambda_protocol::{PresetFilter, PresetRequest};

    let path = std::env::temp_dir().join(format!("lambda-control-presets-{}", ShowId::generate()));
    let store = ShowStore::open(&path).unwrap();
    let show = empty_show();
    let mut engine = start(config(8, Some(store)), show.clone(), ()).unwrap();
    let now = Instant::now();
    let ask =
        |engine: &mut Engine, preset| request(&mut engine.control, Request::Preset(preset), now);
    let mine = Preset {
        id: PresetId::generate(),
        name: "Vocal comp".into(),
        factory: false,
        body: PresetBody::Fx(PresetFx {
            kind: FxKind::Compressor,
            params: ParamValues::defaults(FxKind::Compressor),
            bypass: false,
            plugin: None,
            disabled: false,
            uncompensated: false,
        }),
    };
    let factory = factory_presets().next().unwrap();
    let list = PresetRequest::List {
        filter: PresetFilter::Kind(FxKind::Compressor),
        offset: 0,
    };
    assert_eq!(
        ask(&mut engine, PresetRequest::Save(Box::new(mine.clone()))),
        Response::Done
    );
    assert!(matches!(
        ask(&mut engine, list.clone()),
        Response::PresetList(page) if page.entries.iter().any(|entry| entry.id == mine.id)
    ));
    assert_eq!(
        ask(&mut engine, PresetRequest::Get(mine.id)),
        Response::Preset(Box::new(mine.clone()))
    );
    assert_eq!(
        ask(
            &mut engine,
            PresetRequest::Rename {
                preset: mine.id,
                name: "Lead comp".into()
            }
        ),
        Response::Done
    );
    assert_eq!(
        ask(&mut engine, PresetRequest::Delete(mine.id)),
        Response::Done
    );
    assert_eq!(
        ask(&mut engine, PresetRequest::Get(mine.id)),
        Response::Failed(Failure::PresetNotFound)
    );
    assert_eq!(
        ask(&mut engine, PresetRequest::Delete(factory.id)),
        Response::Failed(Failure::ReadOnly)
    );
    let mut nameless = mine.clone();
    nameless.name.clear();
    assert_eq!(
        ask(&mut engine, PresetRequest::Save(Box::new(nameless))),
        Response::Failed(Failure::BadDocument)
    );
    assert_eq!(engine.control.show(), &show);
    assert_eq!(engine.control.revision(), Revision(0));
    engine.control.shutdown();
    std::fs::remove_dir_all(path).unwrap();

    let mut alone = start(config(8, None), show, ()).unwrap();
    assert!(matches!(
        ask(&mut alone, list),
        Response::PresetList(page) if page.entries.iter().all(|entry| entry.factory)
            && !page.entries.is_empty()
    ));
    assert_eq!(
        ask(&mut alone, PresetRequest::Get(factory.id)),
        Response::Preset(Box::new(factory))
    );
    assert_eq!(
        ask(&mut alone, PresetRequest::Save(Box::new(mine))),
        Response::Failed(Failure::Storage)
    );
}

/// A show with one channel and scenes 1, 2 and 5 that store its fader at
/// -10, -20 and -30 dB, with `ramp`. The fader is at 0 dB.
fn pointer_fixture(ramp: Ramp) -> (Show, ParamRef, [SceneId; 3]) {
    let mut show = show_with_channel(channel("One"));
    let fader = ParamRef::Channel(show.channels[0].id, ChannelParam::Fader);
    let scope = RecallScope(vec![ScopeRule {
        strips: StripSet::All,
        groups: GroupSet::EMPTY.with(ParamGroup::FaderMute),
    }]);
    let scenes = [
        SceneId::generate(),
        SceneId::generate(),
        SceneId::generate(),
    ];
    for (id, (number, db)) in scenes.iter().zip([(1, -10.0), (2, -20.0), (5, -30.0)]) {
        show.channels[0].fader_db = db;
        let scene = Scene::capture(&show, *id, number, "", ramp, scope.clone());
        show.scenes.push(scene);
    }
    show.channels[0].fader_db = 0.0;
    (show, fader, scenes)
}

fn scene(control: &mut EngineControl, scene: SceneRequest, now: Instant) -> Response {
    request(control, Request::Scene(scene), now)
}

fn fader_db(control: &EngineControl) -> f32 {
    control.show().channels[0].fader_db
}

fn pointers(last: Option<SceneId>, next: Option<SceneId>, undo: bool) -> ScenePointers {
    ScenePointers { last, next, undo }
}

/// Go recalls the next scene and moves the pointers in number order, over
/// the gap from 2 to 5. Past the last scene there is no next scene, and Go
/// fails and changes nothing. Every client's copy, replayed from its
/// deltas, follows.
#[test]
fn go_recalls_the_next_scene_and_moves_the_pointers_for_every_client() {
    let now = Instant::now();
    let (show, _, [one, two, five]) = pointer_fixture(Ramp::ZERO);
    let mut engine = engine(show.clone(), 32);
    let mut out = vec![];
    let clients = [ClientId(1), ClientId(2)];
    for client in clients {
        engine.control.handle(
            Origin::Client(client),
            Request::Subscribe(Subscribe {
                state: StateMode::Snapshot,
                ..Subscribe::default()
            }),
            now,
            &mut out,
        );
    }
    let control = &mut engine.control;
    assert!(matches!(
        scene(control, SceneRequest::SetNext(Some(one)), now),
        Response::Committed(_)
    ));
    for (recalled, db, next) in [
        (one, -10.0, Some(two)),
        (two, -20.0, Some(five)),
        (five, -30.0, None),
    ] {
        let response = control.handle(
            Origin::Local,
            Request::Scene(SceneRequest::Go),
            now,
            &mut out,
        );
        assert_eq!(response, Response::Committed(control.revision()));
        assert_eq!(fader_db(control), db);
        assert_eq!(
            control.show().pointers,
            pointers(Some(recalled), next, true)
        );
    }
    let (before, revision) = (control.show().clone(), control.revision());
    assert_eq!(
        control.handle(
            Origin::Local,
            Request::Scene(SceneRequest::Go),
            now,
            &mut out
        ),
        Response::Failed(Failure::NothingToRecall)
    );
    assert_eq!((control.show(), control.revision()), (&before, revision));
    for client in clients {
        let mut copy = show.clone();
        for outgoing in out.iter().filter(|outgoing| outgoing.to == client) {
            if let EngineMessage::Delta(delta) = &outgoing.message {
                copy.apply_change(&delta.change).unwrap();
            }
        }
        assert_eq!(&copy, control.show(), "{client:?}");
    }
}

/// Next and Previous move only the next scene. Next goes from none to the
/// first scene and from the last to none; Previous goes from none to the
/// last scene and stays on the first. A move that changes nothing commits
/// nothing and answers `Done`.
#[test]
fn next_and_previous_move_the_next_scene_without_a_recall() {
    let now = Instant::now();
    let (show, _, [one, two, five]) = pointer_fixture(Ramp::ZERO);
    let mut engine = engine(show, 8);
    let control = &mut engine.control;
    for expected in [Some(one), Some(two), Some(five), None, Some(one)] {
        scene(control, SceneRequest::Next, now);
        assert_eq!(control.show().pointers.next, expected);
    }
    scene(control, SceneRequest::SetNext(None), now);
    for expected in [Some(five), Some(two), Some(one), Some(one)] {
        scene(control, SceneRequest::Previous, now);
        assert_eq!(control.show().pointers.next, expected);
    }
    let revision = control.revision();
    assert_eq!(scene(control, SceneRequest::Previous, now), Response::Done);
    assert_eq!(control.revision(), revision);
    assert_eq!(fader_db(control), 0.0, "no recall");
    assert_eq!(control.show().pointers.last, None);
}

/// A recall from the list sets the same pointers as Go: Go then goes on
/// after the recalled scene.
#[test]
fn a_plain_recall_sets_the_pointers() {
    let now = Instant::now();
    let (show, _, [_, two, five]) = pointer_fixture(Ramp::ZERO);
    let mut engine = engine(show, 8);
    let control = &mut engine.control;
    scene(control, SceneRequest::Recall(two), now);
    assert_eq!(
        control.show().pointers,
        pointers(Some(two), Some(five), true)
    );
    scene(control, SceneRequest::Go, now);
    assert_eq!(fader_db(control), -30.0);
}

/// Undo sets back what the recall changed, over the scene's ramp, also a
/// value that the operator changed after the recall, and puts the pointers
/// back. One level: a second Undo fails and changes nothing.
#[test]
fn undo_takes_back_the_last_recall_with_its_ramp_and_pointers() {
    let now = Instant::now();
    let (mut show, fader, [one, two, _]) = pointer_fixture(Ramp::from_ms(1_000).unwrap());
    show.channels[0].fader_db = -6.0;
    show.pointers = pointers(None, Some(two), false);
    let mut engine = engine(show, 32);
    let control = &mut engine.control;
    // Full rings keep the DSP records here, where the test reads them.
    fill_params(control);
    assert_eq!(
        scene(control, SceneRequest::Undo, now),
        Response::Failed(Failure::NothingToRecall)
    );
    scene(control, SceneRequest::Recall(one), now);
    control.tick(now + Duration::from_secs(1), &mut vec![]);
    request(
        control,
        Request::Set(vec![set(fader, ParamValue::Number(-3.0))]),
        now + Duration::from_secs(1),
    );
    let at = now + Duration::from_secs(2);
    assert!(matches!(
        scene(control, SceneRequest::Undo, at),
        Response::Committed(_)
    ));
    assert_eq!(fader_db(control), -6.0, "the show holds the target at once");
    assert_eq!(control.show().pointers, pointers(None, Some(two), false));
    let slot = control.plans.back().unwrap().param_slot(&fader).unwrap();
    control.tick(at + Duration::from_millis(500), &mut vec![]);
    let halfway = control
        .waiting
        .iter()
        .find(|record| record.slot == slot)
        .unwrap();
    assert_eq!(
        halfway.value,
        ParamValue::Number(-4.5),
        "the ramp runs from -3 dB"
    );
    control.tick(at + Duration::from_secs(1), &mut vec![]);
    let end = control
        .waiting
        .iter()
        .find(|record| record.slot == slot)
        .unwrap();
    assert_eq!(end.value, ParamValue::Number(-6.0));

    let (before, revision) = (control.show().clone(), control.revision());
    assert_eq!(
        scene(control, SceneRequest::Undo, at),
        Response::Failed(Failure::NothingToRecall)
    );
    assert_eq!((control.show(), control.revision()), (&before, revision));
}

/// A second recall replaces the record, so Undo goes back to the values
/// between the two recalls.
#[test]
fn a_new_recall_replaces_the_undo_record() {
    let now = Instant::now();
    let (show, _, [one, two, five]) = pointer_fixture(Ramp::ZERO);
    let mut engine = engine(show, 32);
    let control = &mut engine.control;
    scene(control, SceneRequest::Recall(one), now);
    scene(control, SceneRequest::Recall(five), now);
    scene(control, SceneRequest::Undo, now);
    assert_eq!(fader_db(control), -10.0);
    assert_eq!(
        control.show().pointers,
        pointers(Some(one), Some(two), false)
    );
}

/// The record goes, with the undo flag in the same commit, when an edit
/// removes an object that it names, and when a show loads. A loaded show
/// that was saved with the flag set starts without it.
#[test]
fn a_removal_or_a_show_load_drops_the_undo_record() {
    let now = Instant::now();
    let (show, _, [one, two, _]) = pointer_fixture(Ramp::ZERO);
    let channel_id = show.channels[0].id;
    let path = std::env::temp_dir().join(format!("lambda-control-undo-{}", ShowId::generate()));
    let store = ShowStore::open(&path).unwrap();
    let mut engine = start(config(32, Some(store)), show, ()).unwrap();
    let control = &mut engine.control;
    let transact = |control: &mut EngineControl, edits| {
        let base = control.revision();
        request(
            control,
            Request::Transaction(Transaction { base, edits }),
            now,
        )
    };

    // The record names the fader and scene 2, the next scene before the
    // recall. An edit that removes another object keeps it.
    scene(control, SceneRequest::SetNext(Some(two)), now);
    scene(control, SceneRequest::Recall(one), now);
    let other = channel("Other");
    let other_id = other.id;
    transact(
        control,
        vec![Edit::AddChannel {
            channel: other,
            at: 1,
        }],
    );
    transact(control, vec![Edit::RemoveChannel(other_id)]);
    assert!(control.show().pointers.undo);

    let base = control.revision();
    assert!(matches!(
        transact(control, vec![Edit::RemoveScene(two)]),
        Response::Accepted(_)
    ));
    assert!(!control.show().pointers.undo);
    assert_eq!(control.revision(), base.next(), "one commit");
    assert_eq!(
        scene(control, SceneRequest::Undo, now),
        Response::Failed(Failure::NothingToRecall)
    );

    // So does a removal of the channel whose fader the recall changed.
    let fader = ParamRef::Channel(channel_id, ChannelParam::Fader);
    request(
        control,
        Request::Set(vec![set(fader, ParamValue::Number(0.0))]),
        now,
    );
    scene(control, SceneRequest::Recall(one), now);
    assert!(control.show().pointers.undo);
    transact(control, vec![Edit::RemoveChannel(channel_id)]);
    assert!(!control.show().pointers.undo);

    // And a show load, also of a show saved with the flag set.
    let (show, _, [one, ..]) = pointer_fixture(Ramp::ZERO);
    let id = show.id;
    control.install_show(show, now, &mut vec![]);
    scene(control, SceneRequest::Recall(one), now);
    assert!(control.show().pointers.undo);
    assert_eq!(
        request(control, Request::Show(ShowRequest::Save), now),
        Response::Done
    );
    assert!(matches!(
        request(control, Request::Show(ShowRequest::Load(id)), now),
        Response::Committed(_)
    ));
    assert!(!control.show().pointers.undo);
    assert_eq!(
        scene(control, SceneRequest::Undo, now),
        Response::Failed(Failure::NothingToRecall)
    );
    std::fs::remove_dir_all(path).unwrap();
}

/// Soft keys are surface state that the engine only keeps: putting,
/// moving and removing one commits with no new plan, as a layer edit does.
#[test]
fn soft_key_edits_commit_without_a_plan() {
    use lambda_model::{MidiAction, SoftKey, SoftKeyAction, SoftKeyId};

    let mut engine = engine(show_with_channel(channel("One")), 16);
    let now = Instant::now();
    let mute = ParamRef::Channel(engine.control.show().channels[0].id, ChannelParam::Mute);
    let key = |action| SoftKey {
        id: SoftKeyId::generate(),
        label: String::new(),
        colour: None,
        action,
    };
    let (toggle, clear) = (
        key(SoftKeyAction::Control(MidiAction::Toggle(mute))),
        key(SoftKeyAction::ClearSolo),
    );
    let edits = [
        vec![
            Edit::PutSoftKey {
                key: toggle.clone(),
                at: 0,
            },
            Edit::PutSoftKey {
                key: clear.clone(),
                at: 1,
            },
        ],
        vec![Edit::MoveSoftKey {
            key: clear.id,
            to: 0,
        }],
        vec![Edit::RemoveSoftKey(toggle.id)],
    ];
    for (revision, edits) in (1..).zip(edits) {
        let transaction = Transaction {
            base: Revision(revision - 1),
            edits,
        };
        let response = request(&mut engine.control, Request::Transaction(transaction), now);
        assert!(
            matches!(&response, Response::Accepted(accepted) if accepted.revision == Revision(revision)),
            "{response:?}"
        );
    }
    assert_eq!(engine.control.show().soft_keys, [clear]);
    assert_eq!(engine.control.plans.len(), 1, "no new plan");
}

/// The compressor values of the key listen test: a key high-pass at 2 kHz.
const LISTEN_VALUES: [(u16, f32); 4] = [(1, -40.0), (2, 20.0), (8, 1.0), (9, 2_000.0)];

/// Music on input 0 with a compressor keyed from the voice on input 1, a
/// direct output of the music on output 0 and the cue bus on outputs 2 and
/// 3. Returns the show and the compressor.
fn listen_show() -> (Show, lambda_model::FxId) {
    use lambda_dsp::FxKind;
    use lambda_model::{DirectTap, FxId, FxInstance, KeySource, OutputPatch};

    let mut show = empty_show();
    let mut music = channel("music");
    let voice = channel("voice");
    let mut compressor = FxInstance::new(FxId::generate(), FxKind::Compressor, Width::Mono);
    for (id, value) in LISTEN_VALUES {
        compressor.params.0.insert(lambda_dsp::ParamId(id), value);
    }
    compressor.key = Some(KeySource {
        strip: StripRef::Channel(voice.id),
        tap: DirectTap::PreFader,
    });
    music.inserts[0] = Some(compressor.id);
    for (channel, input) in [(music.id, 0), (voice.id, 1)] {
        show.patch.inputs.push(lambda_model::InputPatch {
            channel,
            side: SourceSide::A,
            input: lambda_model::IoChannel(input),
        });
    }
    show.patch.outputs.push(OutputPatch {
        source: OutputSource::Direct {
            channel: music.id,
            tap: DirectTap::PostFader,
        },
        output: lambda_model::IoChannel(0),
        group: None,
    });
    show.patch.outputs.push(OutputPatch {
        source: OutputSource::Cue,
        output: lambda_model::IoChannel(2),
        group: None,
    });
    let fx = compressor.id;
    show.channels.extend([music, voice]);
    show.fx.push(compressor);
    show.validate().unwrap();
    (show, fx)
}

/// Key listen (architecture section 5, "Side-chain keys"): while a client
/// listens, the cue bus plays the instance's key after its key filter, on
/// both sides of a mono key; the audience output does not change; a new
/// subscription without it, or the client's disconnect, ends it.
#[test]
fn key_listen_plays_the_filtered_key_on_the_cue_bus_until_the_client_goes() {
    use lambda_dsp::{Fx, FxKind, KernelConfig};

    const FRAMES: usize = 128;
    let (show, fx) = listen_show();
    let start_engine = || {
        let mut config = config(8, None);
        config.plan.io.outputs = 4;
        start(config, show.clone(), ()).unwrap()
    };
    let mut listening = start_engine();
    let mut plain = start_engine();
    let subscribe = |listen| {
        Request::Subscribe(Subscribe {
            listen,
            ..Subscribe::default()
        })
    };
    let now = Instant::now();
    let client = ClientId(3);
    let respond = |engine: &mut Engine, request| {
        engine
            .control
            .handle(Origin::Client(client), request, now, &mut vec![])
    };
    assert!(matches!(
        respond(&mut listening, subscribe(Some(fx))),
        Response::Subscribed(_)
    ));

    // The reference kernel: the same instance on the same key.
    let kernel_config = KernelConfig::new(SampleRate::Hz48000, Width::Mono, FRAMES).unwrap();
    let mut reference = Fx::new(FxKind::Compressor, &kernel_config).unwrap();
    for (id, value) in LISTEN_VALUES {
        reference.set_param(lambda_dsp::ParamId(id), value);
    }
    reference.reset();

    let music_in = [0.1_f32; FRAMES];
    let key = |block: usize| -> Vec<f32> {
        (0..FRAMES)
            .map(|n| {
                if (block * FRAMES + n).is_multiple_of(3) {
                    0.5
                } else {
                    -0.25
                }
            })
            .collect()
    };
    let mut expected = [vec![0.0; FRAMES], vec![0.0; FRAMES]];
    let run = |engine: &mut Engine, block: usize| -> [Vec<f32>; 4] {
        let mut outputs = [[0.0_f32; FRAMES]; 4];
        let voice_in = key(block);
        let [a, b, c, d] = &mut outputs;
        engine
            .io
            .process_planar(&[&music_in, &voice_in], &mut [a, b, c, d]);
        assert_eq!(engine.lead.step(), Step::Ran);
        outputs.map(|output| output.to_vec())
    };
    for block in 0..8 {
        let heard = run(&mut listening, block);
        let audience = run(&mut plain, block);
        assert_eq!(heard[0], audience[0], "listen never changes another output");
        // The cue output plays the block before: the engine's one block.
        if block > 0 {
            for (side, expected) in heard[2..].iter().zip(&expected) {
                for (got, want) in side.iter().zip(expected) {
                    assert!((got - want).abs() < 1e-6, "{got} != {want}");
                }
            }
        }
        let mut audio = music_in;
        let voice_in = key(block);
        let [left, right] = &mut expected;
        reference.process_keyed(
            &mut [&mut audio],
            Some(&[&voice_in]),
            Some(&mut [left, right]),
        );
        right.copy_from_slice(left);
    }
    assert!(
        expected[0]
            .iter()
            .zip(key(7))
            .any(|(filtered, raw)| *filtered != raw)
    );
    let cue_after = |engine: &mut Engine, from: usize| {
        (from..from + 3)
            .map(|block| run(engine, block))
            .last()
            .map(|outputs| outputs[2].iter().all(|sample| *sample == 0.0))
    };

    // A subscription without listen ends it; with it again, it plays.
    respond(&mut listening, subscribe(None));
    assert_eq!(cue_after(&mut listening, 8), Some(true));
    respond(&mut listening, subscribe(Some(fx)));
    assert_eq!(cue_after(&mut listening, 11), Some(false));
    // The client goes: the cue bus is silent again.
    listening.control.disconnect(client);
    assert_eq!(cue_after(&mut listening, 14), Some(true));
}

/// Talkback is held by the client whose set turned it on: when that client
/// detaches, the next tick turns it off in one commit, also seen by the
/// other clients. A detach of another client, or talkback from the host
/// (MIDI, OSC), leaves it on.
#[test]
fn talkback_ends_when_the_client_that_turned_it_on_detaches() {
    use lambda_model::TalkbackParam;

    let mut engine = engine(empty_show(), 8);
    let now = Instant::now();
    let talk = |on| {
        Request::Set(vec![set(
            ParamRef::Talkback(TalkbackParam::On),
            ParamValue::Switch(on),
        )])
    };
    let (talker, watcher) = (ClientId(1), ClientId(2));
    let mut out = Vec::new();
    let subscribe = Request::Subscribe(Subscribe {
        state: StateMode::Snapshot,
        ..Subscribe::default()
    });
    engine
        .control
        .handle(Origin::Client(watcher), subscribe, now, &mut out);
    let response = engine
        .control
        .handle(Origin::Client(talker), talk(true), now, &mut out);
    assert!(matches!(response, Response::Committed(_)));

    engine.control.disconnect(watcher);
    engine.control.tick(now, &mut out);
    assert!(engine.control.show().talkback.on, "another client went");

    let revision = engine.control.revision();
    engine.control.disconnect(talker);
    out.clear();
    engine.control.tick(now, &mut out);
    assert!(!engine.control.show().talkback.on);
    assert_eq!(engine.control.revision(), revision.next());

    request(&mut engine.control, talk(true), now);
    engine.control.disconnect(talker);
    engine.control.tick(now, &mut out);
    assert!(engine.control.show().talkback.on, "a host talkback stays");
}

/// A show load clears both on switches, as a start does: a stored show
/// never plays a tone or opens talkback when it loads.
#[test]
fn a_show_load_clears_the_generator_and_talkback() {
    let path = std::env::temp_dir().join(format!("lambda-control-signals-{}", ShowId::generate()));
    let store = ShowStore::open(&path).unwrap();
    let mut stored = empty_show();
    stored.generator.on = true;
    stored.talkback.on = true;
    let id = stored.id;
    store.save(&stored).unwrap();
    let mut engine = start(config(8, Some(store)), empty_show(), ()).unwrap();
    let now = Instant::now();
    let response = request(
        &mut engine.control,
        Request::Show(ShowRequest::Load(id)),
        now,
    );
    assert!(matches!(response, Response::Committed(_)), "{response:?}");
    assert_eq!(engine.control.show().id, id);
    assert!(!engine.control.show().generator.on);
    assert!(!engine.control.show().talkback.on);
    let _ = std::fs::remove_dir_all(path);
}

/// A disabled FX costs nothing, so a show over budget with it enabled
/// starts. Enabling it is a recompile with admission: the refusal names the
/// instance, and the show and the running plan do not change.
#[test]
fn enabling_an_fx_over_budget_is_refused_and_names_it() {
    let mut show = show_with_channel(channel("Vox"));
    let fx = lambda_model::FxInstance {
        disabled: true,
        ..lambda_model::FxInstance::new(
            lambda_model::FxId::generate(),
            lambda_dsp::FxKind::Compressor,
            Width::Mono,
        )
    };
    let id = fx.id;
    show.channels[0].inserts[0] = Some(id);
    show.fx.push(fx);
    let mut config = config(8, None);
    config.costs = CostModel::measured(
        config.plan.rate,
        config.plan.block,
        HashMap::from([(
            Op::Fx(lambda_dsp::FxKind::Compressor, Width::Mono),
            1_000_000_000,
        )]),
        vec![0],
    );
    let mut engine = start(config, show.clone(), ()).expect("a disabled FX costs nothing");
    let response = request(
        &mut engine.control,
        Request::Transaction(Transaction {
            base: Revision(0),
            edits: vec![Edit::SetFxDisabled {
                fx: id,
                disabled: false,
            }],
        }),
        Instant::now(),
    );
    let Response::Rejected(rejected) = response else {
        panic!("expected a budget rejection: {response:?}");
    };
    assert_eq!(rejected.reasons.len(), 1);
    assert_eq!(rejected.reasons[0].limit, Limit::DspBudget);
    assert_eq!(rejected.reasons[0].objects, [ObjectRef::Fx(id)]);
    assert_eq!(engine.control.show(), &show);
    assert_eq!(engine.control.plans.len(), 1, "the running plan stays");
}

/// Architecture section 6, "Plug-in states by reference": a stored show
/// with a 4 MiB plug-in state loads; the running show and a client's
/// snapshot hold the state by reference, far under one message; a fetch
/// by hash gives the bytes back; a save writes them into the show file. A
/// client edit names states by reference only.
#[test]
#[allow(clippy::too_many_lines, reason = "one walk through the state's paths")]
fn a_show_with_a_large_plugin_state_loads_and_moves_by_reference() {
    use lambda_model::{FxInstance, InsertSlot, PluginRef, PluginState};

    let test = crate::store::test_support::TestStore::new();
    let bytes: Vec<u8> = (0..4 * 1024 * 1024_u32)
        .map(|i| u8::try_from(i % 251).unwrap())
        .collect();
    let mut stored = empty_show();
    let mut strip = channel("Keys");
    let reference = PluginRef {
        class_id: "565354416D7031746F6E650000000000".into(),
        name: "Sampler".into(),
        ..PluginRef::default()
    };
    let mut fx = FxInstance::plugin(FxId::generate(), Width::Mono, reference.clone());
    fx.plugin.as_deref_mut().unwrap().state = PluginState::new(bytes.clone());
    strip.inserts[0] = Some(fx.id);
    stored.channels.push(strip);
    stored.fx.push(fx.clone());
    test.store.save(&stored).unwrap();

    let mut engine = start(config(8, Some(test.store.clone())), empty_show(), ()).unwrap();
    let control = &mut engine.control;
    let now = Instant::now();
    let load = request(control, Request::Show(ShowRequest::Load(stored.id)), now);
    assert!(matches!(load, Response::Committed(_)), "{load:?}");
    let state = &control
        .show()
        .fx(fx.id)
        .unwrap()
        .plugin
        .as_ref()
        .unwrap()
        .state;
    assert_eq!(state.bytes(), None, "the running show holds a reference");
    let named = state.reference().unwrap();
    assert_eq!(named.size, 4 * 1024 * 1024);
    // A new session starts from the document, with the bytes.
    let document = control.document();
    let attached = &document.fx(fx.id).unwrap().plugin.as_ref().unwrap().state;
    assert_eq!(attached.bytes().map(AsRef::as_ref), Some(&bytes[..]));

    let client = ClientId(1);
    let mut out = Vec::new();
    let Response::Subscribed(subscribed) = control.handle(
        Origin::Client(client),
        Request::Subscribe(Subscribe {
            state: StateMode::Snapshot,
            ..Subscribe::default()
        }),
        now,
        &mut out,
    ) else {
        panic!("a snapshot");
    };
    let snapshot = lambda_model::cbor::encode(&EngineMessage::Response(
        lambda_protocol::RequestId(1),
        Box::new(Response::Subscribed(subscribed)),
    ));
    assert!(snapshot.len() < 16 * 1024, "{} bytes", snapshot.len());

    let mut fetched = Vec::new();
    loop {
        let get = PluginRequest::GetState {
            state: named.hash,
            offset: fetched.len() as u64,
        };
        let Response::StateChunk(chunk) = request(control, Request::Plugin(get), now) else {
            panic!("a chunk");
        };
        assert!(chunk.data.len() <= MAX_CHUNK);
        fetched.extend(chunk.data);
        if fetched.len() as u64 == chunk.total {
            break;
        }
    }
    assert_eq!(fetched, bytes);

    let renamed = Request::Transaction(Transaction {
        base: control.revision(),
        edits: vec![Edit::RenameShow("Saved".into())],
    });
    assert!(matches!(
        request(control, renamed, now),
        Response::Accepted(_)
    ));
    assert_eq!(
        request(control, Request::Show(ShowRequest::Save), now),
        Response::Done
    );
    let file = test.store.load(stored.id).unwrap();
    let kept = &file.fx(fx.id).unwrap().plugin.as_ref().unwrap().state;
    assert_eq!(
        kept.bytes().map(AsRef::as_ref),
        Some(&bytes[..]),
        "the file is complete"
    );

    // One path: bytes in an edit fail; a reference the engine lacks fails;
    // a reference the engine has (a paste) works.
    let slot = InsertSlot {
        strip: StripRef::Channel(control.show().channels[0].id),
        index: 1,
    };
    let create = |state: PluginState, base| {
        let mut copy = fx.clone();
        copy.id = FxId::generate();
        copy.plugin.as_deref_mut().unwrap().state = state;
        Request::Transaction(Transaction {
            base,
            edits: vec![Edit::CreateFx { fx: copy, slot }],
        })
    };
    let base = control.revision();
    let inline = create(PluginState::new(vec![1, 2, 3]), base);
    assert_eq!(
        request(control, inline, now),
        Response::Failed(Failure::Unsupported)
    );
    let unknown = PluginState::named(lambda_model::StateRef::of(&[1, 2, 3]));
    assert_eq!(
        request(control, create(unknown, base), now),
        Response::Failed(Failure::StateNotFound)
    );
    let paste = request(control, create(PluginState::named(named), base), now);
    assert!(matches!(paste, Response::Accepted(_)), "{paste:?}");
}

/// A plug-in instance on a new mono channel of `show`, in its first insert.
fn plugin_on_channel(show: &mut Show, state: PluginState) -> FxId {
    use lambda_model::{FxInstance, PluginRef};

    let mut strip = channel("Keys");
    let mut fx = FxInstance::plugin(
        FxId::generate(),
        Width::Mono,
        PluginRef {
            class_id: "565354416D7031746F6E650000000000".into(),
            name: "Sampler".into(),
            ..PluginRef::default()
        },
    );
    fx.plugin.as_deref_mut().unwrap().state = state;
    strip.inserts[0] = Some(fx.id);
    show.channels.push(strip);
    let id = fx.id;
    show.fx.push(fx);
    id
}

/// Review finding 1: a show with five different 16 MiB states (more than
/// the recent store holds) loads, starts and is followed with every state:
/// a state that a change names is kept from the moment it enters the
/// store, so none is dropped before the show names it.
#[test]
fn every_state_of_a_large_show_stays_on_load_start_and_follow() {
    let test = crate::store::test_support::TestStore::new();
    let mut stored = empty_show();
    let mut hashes = Vec::new();
    for n in 0..5_u8 {
        let state = PluginState::new(vec![n; MAX_PLUGIN_STATE_BYTES]);
        hashes.push(state.reference().unwrap());
        plugin_on_channel(&mut stored, state);
    }
    const { assert!(5 * MAX_PLUGIN_STATE_BYTES > crate::store::RECENT_STATE_BYTES) };
    test.store.save(&stored).unwrap();

    let mut engine = start(config(8, Some(test.store.clone())), empty_show(), ()).unwrap();
    let now = Instant::now();
    let load = request(
        &mut engine.control,
        Request::Show(ShowRequest::Load(stored.id)),
        now,
    );
    assert!(matches!(load, Response::Committed(_)), "{load:?}");
    for reference in &hashes {
        assert!(engine.control.states.bytes(reference).is_some(), "loaded");
    }
    let document = engine.control.states.document(engine.control.show());
    assert!(document.is_ok(), "autosave can write the whole show");

    // A restart starts from the document.
    let restarted = start(config(8, None), document.unwrap(), ()).unwrap();
    for reference in &hashes {
        assert!(
            restarted.control.states.bytes(reference).is_some(),
            "restarted"
        );
    }

    // An engine that follows fetches the states one by one.
    let mut follower = engine_without_store();
    for n in 0..5_u8 {
        follower.control.put_state(vec![n; MAX_PLUGIN_STATE_BYTES]);
    }
    let snapshot = Change::Show(Box::new(engine.control.show().clone()));
    assert_eq!(follower.control.missing_states(&snapshot), Ok(Vec::new()));
    let applied = follower.control.follow(snapshot, now, &mut Vec::new());
    assert!(matches!(applied, Response::Committed(_)), "{applied:?}");
    for reference in &hashes {
        assert!(
            follower.control.states.bytes(reference).is_some(),
            "followed"
        );
    }
}

fn engine_without_store() -> Engine {
    engine(empty_show(), 8)
}

/// Review finding 3: a reference names bytes by hash and size. An edit
/// that names an uploaded state with another size fails, so no follower
/// is left with a reference that it cannot fetch.
#[test]
fn a_reference_with_the_wrong_size_is_refused() {
    use lambda_model::{FxInstance, InsertSlot, PluginRef, StateRef};

    let mut show = empty_show();
    show.channels.push(channel("Keys"));
    let strip = StripRef::Channel(show.channels[0].id);
    let mut engine = engine(show, 8);
    let now = Instant::now();
    let bytes = vec![4; 4096];
    let put = Request::Plugin(PluginRequest::PutState(Chunk {
        offset: 0,
        total: bytes.len() as u64,
        data: bytes,
    }));
    let Response::PluginState(uploaded) = request(&mut engine.control, put, now) else {
        panic!("the reference");
    };
    let reference = uploaded.reference().unwrap();
    let create = |state: StateRef| {
        let mut fx = FxInstance::plugin(
            FxId::generate(),
            Width::Mono,
            PluginRef {
                class_id: "565354416D7031746F6E650000000000".into(),
                name: "Sampler".into(),
                ..PluginRef::default()
            },
        );
        fx.plugin.as_deref_mut().unwrap().state = PluginState::named(state);
        Request::Transaction(Transaction {
            base: Revision(0),
            edits: vec![Edit::CreateFx {
                fx,
                slot: InsertSlot { strip, index: 0 },
            }],
        })
    };
    let wrong = StateRef {
        size: 1,
        ..reference
    };
    assert_eq!(
        request(&mut engine.control, create(wrong), now),
        Response::Failed(Failure::StateNotFound)
    );
    assert!(matches!(
        request(&mut engine.control, create(reference), now),
        Response::Accepted(_)
    ));
}

/// Review finding 4: the guard bounds the snapshot for every later value
/// change. Plug-in values that enter at half precision and then all change
/// to values that need single precision never make the snapshot pass one
/// message.
#[test]
fn widening_every_value_never_makes_the_show_unsendable() {
    use lambda_model::PluginParamId;

    let mut show = empty_show();
    let fx = plugin_on_channel(&mut show, PluginState::default());
    let mut engine = engine(show, 8);
    let control = &mut engine.control;
    control.limits.message = lambda_model::cbor::wide_len(control.show()) + 2000;
    let now = Instant::now();
    let target = |n: u32| ParamRef::Plugin(fx, PluginParamId(100_000 + n));
    let mut added = 0;
    loop {
        let response = request(
            control,
            Request::Set(vec![set(target(added), ParamValue::Number(0.5))]),
            now,
        );
        match response {
            Response::Committed(_) => added += 1,
            Response::Rejected(rejected) => {
                assert_eq!(rejected.reasons[0].limit, Limit::Message);
                assert_eq!(rejected.reasons[0].objects, [ObjectRef::Fx(fx)]);
                break;
            }
            other => panic!("{other:?}"),
        }
    }
    assert!(added > 50, "{added} values");
    for n in 0..added {
        let widen = set(target(n), ParamValue::Number(0.1));
        assert!(matches!(
            request(control, Request::Set(vec![widen]), now),
            Response::Committed(_)
        ));
    }
    let snapshot = lambda_model::cbor::encoded_len(control.show()) + ENVELOPE_BYTES;
    assert!(
        snapshot <= control.limits.message,
        "{snapshot} > {}",
        control.limits.message
    );
}

/// Review finding 5: Save As passes the same guard as every other commit,
/// and a show's name is bounded. A name that would make the show too
/// large for one message, or that is over the text limit, changes nothing
/// and stores nothing.
#[test]
fn save_as_passes_the_message_guard_and_the_text_limit() {
    let test = crate::store::test_support::TestStore::new();
    let mut engine = start(config(8, Some(test.store.clone())), empty_show(), ()).unwrap();
    let control = &mut engine.control;
    let now = Instant::now();
    let before = control.show().clone();
    let save_as = |name: String| Request::Show(ShowRequest::SaveAs { name });
    let long = request(
        control,
        save_as("n".repeat(lambda_model::MAX_TEXT_BYTES + 1)),
        now,
    );
    assert!(
        matches!(
            long,
            Response::Invalid {
                error: ModelError::TextSize(_),
                ..
            }
        ),
        "{long:?}"
    );
    control.limits.message = lambda_model::cbor::wide_len(control.show()) + 1000;
    let large = request(control, save_as("n".repeat(2000)), now);
    assert!(
        matches!(&large, Response::Rejected(rejected) if rejected.reasons[0].limit == Limit::Message),
        "{large:?}"
    );
    assert_eq!(control.show(), &before);
    assert_eq!(control.revision(), Revision(0));
    assert!(test.store.list().unwrap().is_empty(), "nothing stored");
    assert!(matches!(
        request(control, save_as("Short".into()), now),
        Response::Committed(_)
    ));
}

/// Review finding 9: partial uploads share one budget, and an upload that
/// stops expires. A refused or expired upload gets a clear failure, and
/// its share goes to the next upload.
#[test]
fn partial_uploads_share_one_budget_and_expire() {
    let mut engine = engine_without_store();
    let control = &mut engine.control;
    control.limits.uploads = 1000;
    let now = Instant::now();
    let put = |control: &mut EngineControl, client: u64, offset: u64, now: Instant| {
        control.handle(
            Origin::Client(ClientId(client)),
            Request::Plugin(PluginRequest::PutState(Chunk {
                offset,
                total: 600,
                data: vec![1; 100],
            })),
            now,
            &mut Vec::new(),
        )
    };
    assert_eq!(put(control, 1, 0, now), Response::Done);
    assert_eq!(
        put(control, 2, 0, now),
        Response::Failed(Failure::UploadBusy)
    );
    control.tick(now + UPLOAD_EXPIRY, &mut Vec::new());
    assert_eq!(
        put(control, 1, 100, now + UPLOAD_EXPIRY),
        Response::Failed(Failure::UploadExpired)
    );
    assert_eq!(put(control, 2, 0, now + UPLOAD_EXPIRY), Response::Done);
}

/// Architecture 8.10: a client's phantom power edit is a transaction of
/// its own, so the host can tell it from every other change of the show.
/// With another edit it is refused and changes nothing; alone it commits.
#[test]
fn a_phantom_edit_with_other_edits_is_refused() {
    let mut engine = start(config(8, None), empty_show(), ()).unwrap();
    let control = &mut engine.control;
    let now = Instant::now();
    let id = lambda_model::PreampId::generate();
    let added = request(
        control,
        Request::Transaction(Transaction {
            base: Revision(0),
            edits: vec![Edit::AddPreamp(lambda_model::Preamp {
                id,
                target: lambda_model::PreampTarget::Local {
                    device: "stage".into(),
                    input: 0,
                },
                values: lambda_model::PreampValues::default(),
                link: Vec::new(),
            })],
        }),
        now,
    );
    let done =
        |response: &Response| matches!(response, Response::Committed(_) | Response::Accepted(_));
    assert!(done(&added), "{added:?}");
    let set = |value| Edit::SetPreamp { preamp: id, value };
    let phantom = set(lambda_model::PreampValue::Phantom(true));
    let both = Request::Transaction(Transaction {
        base: control.revision(),
        edits: vec![set(lambda_model::PreampValue::Gain(20.0)), phantom.clone()],
    });
    let before = control.show().clone();
    assert!(
        matches!(
            request(control, both, now),
            Response::Invalid {
                error: ModelError::PhantomNotAlone(refused),
                ..
            } if refused == id
        ),
        "a phantom edit with a gain edit is refused"
    );
    assert_eq!(control.show(), &before);
    let alone = Request::Transaction(Transaction {
        base: control.revision(),
        edits: vec![phantom],
    });
    assert!(done(&request(control, alone, now)));
    assert!(control.show().preamp(id).unwrap().values.phantom);
}

/// Edits of the metered taps and their marks make no plan (architecture
/// section 5.2): the plan ID stays, the new tap is metered from a request
/// to the running plan, and a show that is not admitted still takes them
/// (before, they compiled a plan and the show could refuse them).
#[test]
fn loudness_edits_make_no_plan() {
    let mut show = show_with_channel(channel("One"));
    let id = show.channels[0].id;
    show.patch.inputs.push(lambda_model::InputPatch {
        channel: id,
        side: SourceSide::A,
        input: lambda_model::IoChannel(0),
    });
    let mut engine = engine(show, 16);
    let now = Instant::now();
    let tap = lambda_model::LoudnessTap {
        strip: lambda_model::StripRef::Channel(id),
        tap: MeterTap::Input,
    };
    let marks = lambda_model::LoudnessMarks {
        target_lufs: Some(-23.0),
        true_peak_db: Some(-1.0),
    };
    let plan = engine.control.plans.back().unwrap().id();
    let next = engine.control.next_plan;
    for edit in [
        Edit::SetLoudnessTap { tap, on: true },
        Edit::SetLoudnessMarks(marks),
    ] {
        let base = engine.control.revision;
        let response = request(
            &mut engine.control,
            Request::Transaction(Transaction {
                base,
                edits: vec![edit],
            }),
            now,
        );
        assert!(matches!(response, Response::Accepted(_)), "{response:?}");
    }
    assert_eq!(engine.control.next_plan, next);
    assert_eq!(engine.control.plans.back().unwrap().id(), plan);
    assert!(engine.control.pending_plans.is_empty());
    let input = [0.5; 128];
    let (mut left, mut right) = ([0.0; 128], [0.0; 128]);
    for block in 0..8_u64 {
        engine
            .io
            .process_planar(&[&input, &input], &mut [&mut left, &mut right]);
        assert_eq!(engine.lead.step(), Step::Ran);
        engine
            .control
            .tick(now + Duration::from_millis(block), &mut vec![]);
    }
    let meter = engine.control.metered.meters(&[tap]).remove(0);
    assert!(meter.true_peak_max[0] > -7.0, "{meter:?}");

    // A show that is not admitted takes the edits too, and stays so.
    let costly = show_with_channel(channel("Too costly"));
    let mut config = config(8, None);
    let ops = HashMap::from([(Op::Strip(Width::Mono), 1_000_000_000)]);
    config.costs = CostModel::measured(config.plan.rate, config.plan.block, ops, vec![0]);
    let mut engine = start(config, costly, ()).unwrap();
    assert!(engine.control.unadmitted().is_some());
    let base = engine.control.revision;
    let response = request(
        &mut engine.control,
        Request::Transaction(Transaction {
            base,
            edits: vec![Edit::SetLoudnessMarks(marks)],
        }),
        now,
    );
    assert!(matches!(response, Response::Accepted(_)), "{response:?}");
    assert!(engine.control.unadmitted().is_some());
}

/// Two peaks in the meter's channel order, padded with zeros.
fn wide(peaks: [f32; 2]) -> [f32; lambda_dsp::MAX_BUS_CHANNELS] {
    let mut out = [0.0; lambda_dsp::MAX_BUS_CHANNELS];
    out[..2].copy_from_slice(&peaks);
    out
}
