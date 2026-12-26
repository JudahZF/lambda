//! Control contract regressions.

#![allow(
    clippy::float_cmp,
    reason = "Model targets and unchanged values must be exact."
)]

use std::num::NonZeroU16;

use lambda_model::{
    Channel, ChannelId, ClockSource, CueId, GroupSet, PacketTime, ParamGroup, PtpDomain,
    RecallScope, SceneId, ScopeRule, ShowId, SourceSide, StripSet,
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
    let mut scene = show
        .capture_scene(
            id,
            1,
            "Scene",
            Ramp::from_ms(1000).unwrap(),
            RecallScope::everything(),
        )
        .unwrap();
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
    let mut captured = show_with_channel(ch.clone());
    let scene = captured
        .capture_scene(
            SceneId::generate(),
            1,
            "Scene",
            Ramp::from_ms(1000).unwrap(),
            RecallScope::everything(),
        )
        .unwrap();
    let scene_id = scene.id;
    ch.mute = true;
    ch.fader_db = -20.0;
    show.channels.push(ch);
    show.scenes.push(scene);
    show.scene_data = captured.scene_data;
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
        let first = show
            .capture_scene(
                SceneId::generate(),
                1,
                "Zero",
                Ramp::from_ms(1000).unwrap(),
                RecallScope::everything(),
            )
            .unwrap();
        let first_id = first.id;
        show.channels[0].fader_db = second_target;
        let second = show
            .capture_scene(
                SceneId::generate(),
                2,
                "Second",
                Ramp::from_ms(1000).unwrap(),
                RecallScope::everything(),
            )
            .unwrap();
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
    // The generator has a slot in every plan; a cue bus only with an output.
    let level = ParamRef::Generator(lambda_model::GeneratorParam::Level);
    request(
        &mut engine.control,
        Request::Set(vec![set(level, ParamValue::Number(-30.0))]),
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
    // Another major version, and another pre-release build: a client of the
    // build before fails later at a decode.
    let other_major = ProtocolVersion {
        major: PROTOCOL_VERSION.major + 1,
        ..PROTOCOL_VERSION
    };
    let other_build = ProtocolVersion {
        build: PROTOCOL_VERSION.build - 1,
        ..PROTOCOL_VERSION
    };
    for version in [other_major, other_build] {
        let incompatible = ClientHello {
            version,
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

/// An uploaded document holds its states' bytes, or names only states that
/// the engine has; the stored file then holds the bytes. Else the upload is
/// refused and nothing is stored.
#[test]
fn an_uploaded_show_without_its_state_bytes_is_refused() {
    let test = crate::store::test_support::TestStore::new();
    let mut show = empty_show();
    plugin_on_channel(&mut show, PluginState::new(vec![3; 1000]));
    let bytes = show.states_mut().next().unwrap().detach().unwrap();
    let document = lambda_model::cbor::encode(&show);
    let mut engine = start(config(8, Some(test.store.clone())), empty_show(), ()).unwrap();
    let upload = |control: &mut EngineControl| {
        let chunk = Chunk {
            offset: 0,
            total: document.len() as u64,
            data: document.clone(),
        };
        request(
            control,
            Request::Show(ShowRequest::Upload(chunk)),
            Instant::now(),
        )
    };
    assert_eq!(
        upload(&mut engine.control),
        Response::Failed(Failure::StateNotFound)
    );
    assert!(test.store.list().unwrap().is_empty());
    engine.control.put_state(bytes.to_vec());
    assert_eq!(upload(&mut engine.control), Response::Done);
    let stored = test.store.load(show.id).unwrap();
    assert_eq!(stored.states().next().unwrap().bytes(), Some(&bytes));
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
    let stored = |control: &EngineControl| {
        let document = control.document();
        document
            .scene_content(document.scene(scene).unwrap())
            .unwrap()
    };
    assert!(
        (stored(&engine.control).values.iter())
            .any(|setting| setting.target == target && setting.value == ParamValue::Number(-8.0))
    );
    let before = stored(&engine.control);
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
        stored(&engine.control),
        before,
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
    let meters = engine.control.plans.back().unwrap().meters().read_all();
    let meters = (meters.iter().find(|m| m.strip == StripRef::Channel(id))).expect("metered");
    assert!(
        (meters.post_fader[0] + 10.0).abs() < 0.01,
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
    let scene = show
        .capture_scene(
            SceneId::generate(),
            1,
            "Zero",
            Ramp::from_ms(1000).unwrap(),
            RecallScope::everything(),
        )
        .unwrap();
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

fn direct_channel_show() -> Show {
    let mut show = show_with_channel(channel("Vocal"));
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
    show
}

/// A saved show can play while the operator reduces its load in steps.
/// Each step lowers the ceiling, even if the show is still over budget.
#[test]
fn over_budget_start_plays_and_allows_incremental_repair() {
    let mut show = direct_channel_show();
    let extras = [channel("Two"), channel("Three")];
    let [second, third] = extras.each_ref().map(|ch| ch.id);
    show.channels.extend(extras);
    let priced = || {
        let mut config = config(8, None);
        // One strip fits the 1.87 ms budget, two do not.
        let ops = HashMap::from([
            (Op::Strip(Width::Mono), 1_000_000),
            (Op::Source(Width::Mono), 0),
            (Op::IoChannel, 0),
        ]);
        config.costs = CostModel::measured(config.plan.rate, config.plan.block, ops, vec![0]);
        config
    };
    assert!(matches!(
        crate::start_strict(priced(), show.clone(), ()),
        Err(crate::StartError::Rejected(reasons)) if reasons[0].limit == Limit::DspBudget
    ));
    let mut engine = start(priced(), show, ()).unwrap();
    assert!(engine.control.unadmitted().is_none());
    let initial = engine.control.capabilities().budget.load;
    assert!(initial.used_ns > initial.budget_ns);
    let input = [0.5; 128];
    let mut left = [0.0; 128];
    for _ in 0..4 {
        engine.io.process_planar(&[&input], &mut [&mut left]);
        assert_eq!(engine.lead.step(), Step::Ran);
    }
    assert_eq!(left, input);

    let mut edit = |base, edit| {
        request(
            &mut engine.control,
            Request::Transaction(Transaction {
                base: Revision(base),
                edits: vec![edit],
            }),
            Instant::now(),
        )
    };
    let Response::Accepted(partial) = edit(0, Edit::RemoveChannel(third)) else {
        panic!("a partial reduction must fit");
    };
    assert!(partial.load.used_ns < initial.used_ns);
    assert!(partial.load.used_ns > partial.load.budget_ns);
    let add = Edit::AddChannel {
        channel: channel("Replacement"),
        at: 2,
    };
    assert!(matches!(
        edit(1, add),
        Response::Rejected(rejected) if rejected.reasons[0].limit == Limit::DspBudget
    ));
    assert!(matches!(
        edit(1, Edit::RemoveChannel(second)),
        Response::Accepted(_)
    ));
    let repaired = engine.control.capabilities().budget.load;
    assert!(repaired.used_ns <= repaired.budget_ns);
}

/// A width change that does not fit the DSP budget is refused and names
/// the strip. The show, the revision and the running plan stay, and the
/// audio goes on as before.
#[test]
fn a_width_change_over_the_budget_keeps_the_running_plan_and_the_audio() {
    let show = direct_channel_show();
    let id = show.channels[0].id;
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
        let scene = show
            .capture_scene(*id, number, "", ramp, scope.clone())
            .unwrap();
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
    ScenePointers {
        last,
        next,
        undo,
        ..ScenePointers::default()
    }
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
            Request::Scene(SceneRequest::Go(None)),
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
            Request::Scene(SceneRequest::Go(None)),
            now,
            &mut out
        ),
        Response::Failed(Failure::NothingToRecall)
    );
    assert_eq!((control.show(), control.revision()), (&before, revision));
    // A client's mirror holds the scene heads only.
    let mut show = show;
    show.scene_data = lambda_model::SceneData::default();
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
    scene(control, SceneRequest::Go(None), now);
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

/// A scene with names and membership in scope moves a strip from a DCA at
/// -10 dB to one at 0 dB, and renames it. The show has the new groups and
/// name at once; the strip's plan fader glides from -10 dB to 0 dB over
/// the ramp, with no jump. Undo puts the name and the groups back and
/// glides back.
#[test]
fn a_membership_recall_glides_and_undo_restores_names_and_groups() {
    let now = Instant::now();
    let mut show = show_with_channel(channel("Lead"));
    let channel_id = show.channels[0].id;
    let strip = StripRef::Channel(channel_id);
    let mut low = lambda_model::Dca::new(lambda_model::DcaId::generate(), "Low");
    low.fader_db = -10.0;
    let high = lambda_model::Dca::new(lambda_model::DcaId::generate(), "High");
    let (low_id, high_id) = (low.id, high.id);
    show.dcas = vec![low, high];
    show.dcas[1].members.push(strip);
    let scope = RecallScope(vec![ScopeRule {
        strips: StripSet::All,
        groups: GroupSet::EMPTY
            .with(ParamGroup::Names)
            .with(ParamGroup::Membership),
    }]);
    let id = SceneId::generate();
    let ramp = Ramp::from_ms(1_000).unwrap();
    let lead_in = show.capture_scene(id, 1, "Lead in", ramp, scope).unwrap();
    show.scenes.push(lead_in);
    show.channels[0].name = "Vox".into();
    show.dcas[1].members.clear();
    show.dcas[0].members.push(strip);
    let mut engine = engine(show, 32);
    let control = &mut engine.control;
    fill_params(control);
    let fader = ParamRef::Channel(channel_id, ChannelParam::Fader);
    let slot = control.plans.back().unwrap().param_slot(&fader).unwrap();
    let sent = |control: &EngineControl| {
        (control.waiting.iter())
            .find(|record| record.slot == slot)
            .map(|record| record.value)
    };
    let groups = |control: &EngineControl| {
        let of = control.show().member_setting(strip).unwrap();
        (control.show().channels[0].name.clone(), of.dcas)
    };

    assert!(matches!(
        scene(control, SceneRequest::Recall(id), now),
        Response::Committed(_)
    ));
    assert_eq!(groups(control), ("Lead".into(), vec![high_id]));
    assert_eq!(sent(control), Some(ParamValue::Number(-10.0)), "no jump");
    control.tick(now + Duration::from_millis(500), &mut vec![]);
    assert_eq!(sent(control), Some(ParamValue::Number(-5.0)));
    control.tick(now + Duration::from_secs(1), &mut vec![]);
    assert_eq!(sent(control), Some(ParamValue::Number(0.0)));

    let at = now + Duration::from_secs(2);
    assert!(matches!(
        scene(control, SceneRequest::Undo, at),
        Response::Committed(_)
    ));
    assert_eq!(groups(control), ("Vox".into(), vec![low_id]));
    assert_eq!(sent(control), Some(ParamValue::Number(0.0)), "no jump");
    control.tick(at + Duration::from_secs(1), &mut vec![]);
    assert_eq!(sent(control), Some(ParamValue::Number(-10.0)));
}

/// A set of a ganged fader moves the other member by the same change in
/// dB in the same commit: up to the top of the range, where the member
/// loses its offset, and to Off with the moved fader. A send level fans
/// out only into the same bus, so a mix client of that bus may make every
/// set of the fan-out. A recall does not fan out, and a suspended gang
/// moves one member alone.
#[test]
#[allow(clippy::too_many_lines, reason = "one walk through the link rules")]
fn a_ganged_set_fans_out_on_the_engine_and_a_recall_does_not() {
    let now = Instant::now();
    let mut show = empty_show();
    show.channels.extend([channel("Kick"), channel("Snare")]);
    let (kick, snare) = (show.channels[0].id, show.channels[1].id);
    let aux = lambda_model::Bus::new(
        lambda_model::BusId::generate(),
        lambda_model::BusPreset::Main,
        Width::Mono,
        lambda_model::BusProfile::In32,
    );
    let aux_id = aux.id;
    show.buses.push(aux);
    for ch in &mut show.channels {
        ch.sends.push(lambda_model::BusSend::new(
            aux_id,
            lambda_model::Tap::PostFader,
        ));
    }
    show.channels[1].fader_db = 6.0;
    let gang = lambda_model::Gang {
        id: lambda_model::GangId::generate(),
        name: "Drums".into(),
        colour: lambda_model::Colour::default(),
        members: vec![kick, snare],
        links: lambda_model::LinkSet::FADER_MUTE.with(lambda_model::Link::Sends),
        suspended: false,
    };
    show.gangs.push(gang.clone());
    let fader = |id| ParamRef::Channel(id, ChannelParam::Fader);
    let recalled = scene_of(
        &mut show,
        vec![lambda_model::Setting {
            target: fader(kick),
            value: ParamValue::Number(-20.0),
        }],
        Ramp::ZERO,
    );
    let recalled_id = recalled.id;
    show.scenes.push(recalled);
    let mut engine = engine(show, 32);
    let control = &mut engine.control;
    let mut out = vec![];
    control.handle(
        Origin::Client(ClientId(1)),
        Request::Subscribe(Subscribe {
            state: StateMode::Snapshot,
            ..Subscribe::default()
        }),
        now,
        &mut out,
    );
    let move_kick = |control: &mut EngineControl, db: f32| {
        let set = Request::Set(vec![set(fader(kick), ParamValue::Number(db))]);
        assert!(matches!(request(control, set, now), Response::Committed(_)));
        control.show().channel(snare).unwrap().fader_db
    };
    assert_eq!(move_kick(control, 2.0), 8.0, "the same change in dB");
    assert_eq!(move_kick(control, 6.0), 10.0, "stops at the top");
    assert_eq!(
        move_kick(control, 0.0),
        4.0,
        "the offset is lost at the top"
    );
    assert_eq!(move_kick(control, f32::NEG_INFINITY), f32::NEG_INFINITY);
    assert_eq!(
        move_kick(control, -10.0),
        -10.0,
        "from Off, Off takes the level"
    );

    let send = |from| ParamRef::Send {
        from: StripRef::Channel(from),
        to: aux_id,
        param: SendParam::Level,
    };
    let mut fanned = vec![];
    control.handle(
        Origin::Client(ClientId(1)),
        Request::Set(vec![set(send(kick), ParamValue::Number(-3.0))]),
        now,
        &mut fanned,
    );
    let Some(EngineMessage::Delta(Delta {
        change: Change::Sets(sets),
        ..
    })) = fanned.pop().map(|outgoing| outgoing.message)
    else {
        panic!("one delta of sets");
    };
    let targets: Vec<ParamRef> = sets.iter().map(|set| set.target).collect();
    assert_eq!(targets, [send(kick), send(snare)], "one commit");
    let mix = lambda_protocol::Access::Mix(vec![aux_id]);
    assert!(sets.iter().all(|set| mix.allows_param(&set.target)));

    scene(control, SceneRequest::Recall(recalled_id), now);
    assert_eq!(control.show().channel(kick).unwrap().fader_db, -20.0);
    assert_eq!(
        control.show().channel(snare).unwrap().fader_db,
        -10.0,
        "a recall does not fan out"
    );

    let suspend = Edit::PutGang(lambda_model::Gang {
        suspended: true,
        ..gang
    });
    let base = control.revision();
    request(
        control,
        Request::Transaction(Transaction {
            base,
            edits: vec![suspend],
        }),
        now,
    );
    assert_eq!(move_kick(control, -30.0), -10.0, "a suspended gang");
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
    control.install_show(show, None, now, &mut vec![]);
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
        source: OutputSource::Cue(CueId::A),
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
        // The listen fades in over 5 ms (240 frames) first.
        if block > 2 {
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
        (from..from + 4)
            .map(|block| run(engine, block))
            .last()
            .map(|outputs| outputs[2].iter().all(|sample| *sample == 0.0))
    };

    // A subscription without listen ends it; with it again, it plays.
    respond(&mut listening, subscribe(None));
    assert_eq!(cue_after(&mut listening, 8), Some(true));
    respond(&mut listening, subscribe(Some(fx)));
    assert_eq!(cue_after(&mut listening, 12), Some(false));
    // The client goes: the cue bus is silent again.
    listening.control.disconnect(client);
    assert_eq!(cue_after(&mut listening, 16), Some(true));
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

/// A show with five different 16 MiB states (more than the recent store
/// holds) loads, starts and is followed with every state: a state that a
/// change names is kept from the moment it enters the store, so none is
/// dropped before the show names it.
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
    assert_eq!(
        follower.control.missing_states(&snapshot, None),
        Ok(Vec::new())
    );
    let applied = follower
        .control
        .follow(snapshot, None, now, &mut Vec::new());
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

/// A reference names bytes by hash and size. An edit that names an uploaded
/// state with another size fails, so no follower is left with a reference
/// that it cannot fetch.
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

/// The guard bounds the snapshot for every later value change. Plug-in
/// values that enter at half precision and then all change to values that
/// need single precision never make the snapshot pass one message.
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

/// Save As passes the same guard as every other commit, and a show's name
/// is bounded. A name that would make the show too large for one message,
/// or that is over the text limit, changes nothing and stores nothing.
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

/// Partial uploads share one budget, and an upload that stops expires. A
/// refused or expired upload gets a clear failure, and its share goes to
/// the next upload.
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
    config.costs = CostModel::free(SampleRate::Hz96000, config.plan.block);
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

/// A Go that names the scene on its button recalls that scene or none. When
/// the next scene moved (another client, a cue, an earlier Go), it fails
/// with `NotNext` and changes nothing.
#[test]
fn go_with_a_stale_scene_recalls_nothing() {
    let now = Instant::now();
    let (show, _, [one, two, _]) = pointer_fixture(Ramp::ZERO);
    let mut engine = engine(show, 8);
    let control = &mut engine.control;
    scene(control, SceneRequest::SetNext(Some(one)), now);
    let (before, revision) = (control.show().clone(), control.revision());
    assert_eq!(
        scene(control, SceneRequest::Go(Some(two)), now),
        Response::Failed(Failure::NotNext)
    );
    assert_eq!((control.show(), control.revision()), (&before, revision));
    assert!(matches!(
        scene(control, SceneRequest::Go(Some(one)), now),
        Response::Committed(_)
    ));
    assert_eq!(fader_db(control), -10.0);
}

/// Scene 1 with `values`, every group in scope, and `ramp`, with its body
/// in the scene data of `show`.
fn scene_of(show: &mut Show, values: Vec<lambda_model::Setting>, ramp: Ramp) -> Scene {
    let content = lambda_model::SceneContent {
        values,
        ..lambda_model::SceneContent::default()
    };
    let body = content.write(&mut show.scene_data).unwrap();
    Scene::new(
        SceneId::generate(),
        1,
        "Scene",
        ramp,
        RecallScope::everything(),
        body,
    )
}

/// A ramped recall that the engine refuses changes nothing: a running ramp
/// of a value in the scene keeps running, and no switch of the scene waits
/// for the end of its ramp.
#[test]
fn a_refused_ramped_recall_keeps_running_ramps_and_schedules_nothing() {
    use lambda_model::{PluginParamId, Setting};

    let now = Instant::now();
    let mut show = empty_show();
    let fx = plugin_on_channel(&mut show, PluginState::default());
    show.channels[0].mute = true;
    let keys = show.channels[0].id;
    let fader = ParamRef::Channel(keys, ChannelParam::Fader);
    // The plug-in value is new to the show, so it needs room in the show.
    let stored = scene_of(
        &mut show,
        vec![
            Setting {
                target: ParamRef::Channel(keys, ChannelParam::Mute),
                value: ParamValue::Switch(false),
            },
            Setting {
                target: fader,
                value: ParamValue::Number(-20.0),
            },
            Setting {
                target: ParamRef::Plugin(fx, PluginParamId(7)),
                value: ParamValue::Number(0.5),
            },
        ],
        Ramp::from_ms(1000).unwrap(),
    );
    let id = stored.id;
    show.scenes.push(stored);
    let mut engine = engine(show, 8);
    let control = &mut engine.control;
    control.limits.message = control.bound + ENVELOPE_BYTES;
    let ramped = ParamSet {
        target: fader,
        value: ParamValue::Number(-10.0),
        ramp: Ramp::from_ms(1000),
    };
    assert!(matches!(
        request(control, Request::Set(vec![ramped]), now),
        Response::Committed(_)
    ));
    let before = control.show().clone();
    let response = scene(control, SceneRequest::Recall(id), now);
    assert!(matches!(response, Response::Rejected(_)), "{response:?}");
    assert_eq!(control.show(), &before);
    assert!(control.ramps.value(&fader, now).is_some(), "the ramp runs");
    assert!(control.recall_ends.is_empty(), "no switch waits");
}

/// A plug-in value that the show does not hold is not 0.0. A recall sets a
/// stored 0.0 (it is not "already current"), and a stored value jumps there
/// with no ramp from an invented start.
#[test]
fn a_recall_never_takes_an_unknown_plug_in_value_as_zero() {
    use lambda_model::{PluginParamId, Setting};

    let now = Instant::now();
    let mut show = empty_show();
    let fx = plugin_on_channel(&mut show, PluginState::default());
    let zero = ParamRef::Plugin(fx, PluginParamId(1));
    let high = ParamRef::Plugin(fx, PluginParamId(2));
    let stored = scene_of(
        &mut show,
        vec![
            Setting {
                target: zero,
                value: ParamValue::Number(0.0),
            },
            Setting {
                target: high,
                value: ParamValue::Number(0.7),
            },
        ],
        Ramp::from_ms(1000).unwrap(),
    );
    let id = stored.id;
    show.scenes.push(stored);
    let mut engine = engine(show, 8);
    let control = &mut engine.control;
    assert!(matches!(
        scene(control, SceneRequest::Recall(id), now),
        Response::Committed(_)
    ));
    assert_eq!(
        control.show().known_value(&zero),
        Some(ParamValue::Number(0.0))
    );
    assert_eq!(
        control.show().known_value(&high),
        Some(ParamValue::Number(0.7))
    );
    assert!(
        control.ramps.value(&high, now).is_none(),
        "no ramp from 0.0"
    );
}

/// Costs that no show fits: one mono strip takes a second.
fn costly(control: &mut EngineControl) {
    let mut ops = HashMap::new();
    ops.insert(Op::Strip(Width::Mono), 1_000_000_000);
    control.costs = CostModel::measured(
        control.plan_config.rate,
        control.plan_config.block,
        ops,
        vec![0],
    );
}

/// `Request::Changes` is admitted as a whole: a refused paste changes
/// nothing, its parameter sets included. An admission commits one combined
/// delta, which an engine that follows applies as one revision, so no
/// takeover shows half a paste.
#[test]
fn a_combined_change_commits_its_sets_with_its_edits_or_not_at_all() {
    let ch = channel("Kept");
    let fader = set(
        ParamRef::Channel(ch.id, ChannelParam::Fader),
        ParamValue::Number(-12.0),
    );
    let mut engine = engine(show_with_channel(ch), 8);
    let now = Instant::now();
    let change = |name| Request::Changes {
        transaction: Transaction {
            base: Revision(0),
            edits: vec![Edit::AddChannel {
                channel: channel(name),
                at: 1,
            }],
        },
        sets: vec![fader],
    };
    let control = &mut engine.control;
    costly(control);
    let before = control.show().clone();
    let response = request(control, change("Too costly"), now);
    assert!(matches!(response, Response::Rejected(_)), "{response:?}");
    assert_eq!(control.show(), &before);
    assert_eq!(control.revision(), Revision(0));
    assert!(control.waiting.is_empty(), "no set reaches the audio");

    control.costs = CostModel::free(control.plan_config.rate, control.plan_config.block);
    let response = request(control, change("Fits"), now);
    assert!(
        matches!(
            response,
            Response::Accepted(Accepted {
                revision: Revision(1),
                ..
            })
        ),
        "{response:?}"
    );
    assert_eq!(
        control.show().param(&fader.target).map(|(value, _)| value),
        Ok(ParamValue::Number(-12.0))
    );
    let deltas = control.history.since(Revision(0)).unwrap();
    let [delta] = deltas.as_slice() else {
        panic!("one delta: {deltas:?}");
    };
    assert!(matches!(delta.change, Change::Combined { .. }));

    let mut follower = self::engine(before, 8);
    let applied = (follower.control).follow(delta.change.clone(), None, now, &mut Vec::new());
    assert!(matches!(applied, Response::Accepted(_)), "{applied:?}");
    assert_eq!(follower.control.revision(), Revision(1));
    assert_eq!(follower.control.show(), engine.control.show());
}

/// A channel with a limiter (it has latency) that sends pre-fader
/// to a mono aux whose pre-fader point is before the inserts, and the
/// send's tap: a change of the tap moves the alignment, so it needs a new
/// plan.
fn limited_send() -> (Show, ParamRef) {
    let mut show = show_with_channel(channel("Limited"));
    let limiter =
        lambda_model::FxInstance::new(FxId::generate(), lambda_model::FxKind::Limiter, Width::Mono);
    show.channels[0].inserts[0] = Some(limiter.id);
    show.fx.push(limiter);
    let mut bus = lambda_model::Bus::new(
        lambda_model::BusId::generate(),
        lambda_model::BusPreset::Aux,
        Width::Mono,
        lambda_model::BusProfile::In32,
    );
    bus.pre_point = lambda_model::PreFaderPoint::BeforeInserts;
    show.channels[0].sends.push(lambda_model::BusSend::new(
        bus.id,
        lambda_model::Tap::PreFader,
    ));
    let tap = ParamRef::Send {
        from: StripRef::Channel(show.channels[0].id),
        to: bus.id,
        param: SendParam::Tap,
    };
    show.buses.push(bus);
    (show, tap)
}

/// A send tap change that moves the alignment needs a new plan. When that
/// plan does not build, the set is refused with the reasons, and nothing
/// changes.
#[test]
fn a_tap_change_whose_plan_does_not_build_is_refused() {
    let (show, target) = limited_send();
    let from = StripRef::Channel(show.channels[0].id);
    let mut engine = engine(show, 8);
    let control = &mut engine.control;
    let tap = set(target, ParamValue::Tap(lambda_model::Tap::PostFader));
    assert!(control.retaps(&tap), "the fixture moves the alignment");
    costly(control);
    let before = control.show().clone();
    let response = request(control, Request::Set(vec![tap]), Instant::now());
    let Response::Rejected(rejected) = response else {
        panic!("expected a rejection, got {response:?}");
    };
    assert!((rejected.reasons.iter()).any(
        |reason| reason.limit == Limit::DspBudget && reason.objects == [ObjectRef::from(from)]
    ));
    assert_eq!(control.show(), &before);
    assert_eq!(control.revision(), Revision(0));
    assert_eq!(control.plans.len(), 1);
}

/// Kick (input 0), Vox and Verb (input 1) into a mono main bus on output
/// 0. Verb is solo-safe and silent at its fader, so the sum shows Kick and
/// Vox.
fn sip_show() -> (Show, [ChannelId; 3]) {
    use lambda_model::{Bus, BusId, BusPreset, BusProfile, BusSend, InputPatch};
    use lambda_model::{IoChannel, OutputPatch, OutputSource, Tap};

    let mut show = empty_show();
    let main = BusId::generate();
    let bus = Bus::new(main, BusPreset::Main, Width::Mono, BusProfile::In32);
    show.buses.push(bus);
    let output = OutputPatch::new(OutputSource::Bus(main), IoChannel(0));
    show.patch.outputs.push(output);
    for (input, name) in [(0, "Kick"), (1, "Vox"), (1, "Verb")] {
        let mut ch = channel(name);
        ch.sends.push(BusSend::new(main, Tap::PostFader));
        let side = SourceSide::A;
        let input = IoChannel(input);
        show.patch.inputs.push(InputPatch {
            channel: ch.id,
            side,
            input,
        });
        show.channels.push(ch);
    }
    show.channels[2].solo_safe = true;
    show.channels[2].fader_db = f32::NEG_INFINITY;
    let ids = [0, 1, 2].map(|index| show.channels[index].id);
    (show, ids)
}

/// Runs `blocks` blocks of 0.25 on input 0 and 0.5 on input 1, and gives
/// the last sample of output 0 and the largest step between its samples.
fn run_dc(engine: &mut Engine, now: Instant, blocks: u32) -> (f32, f32) {
    let (first, second) = ([0.25_f32; 128], [0.5_f32; 128]);
    let (mut last, mut step) = (None::<f32>, 0.0_f32);
    for _ in 0..blocks {
        let (mut left, mut right) = ([0.0; 128], [0.0; 128]);
        engine
            .io
            .process_planar(&[&first, &second], &mut [&mut left, &mut right]);
        assert_eq!(engine.lead.step(), Step::Ran);
        engine.control.tick(now, &mut vec![]);
        for sample in left {
            if let Some(last) = last {
                step = step.max((sample - last).abs());
            }
            last = Some(sample);
        }
    }
    (last.unwrap_or_default(), step)
}

/// Spec ("Solo in place and input priority"): with solo in place armed, a
/// channel solo mutes the other channels that are not solo-safe through
/// their 5 ms mute ramp, and ends without a step. A recall during solo in
/// place sets the channels' own mutes, which act when it ends. The solos
/// of a client that goes while it is armed turn off at the next tick.
#[test]
fn solo_in_place_mutes_click_free_and_restores_after_a_recall_and_a_lost_client() {
    use lambda_model::{CueParam, Solo};

    let (show, [kick, vox, verb]) = sip_show();
    let scene = SceneId::generate();
    let mut engine = engine(show, 8);
    let now = Instant::now();
    let client = Origin::Client(ClientId(1));
    let mut out = Vec::new();
    let mut send = |engine: &mut Engine, from: Origin, request: Request| {
        let response = engine.control.handle(from, request, now, &mut out);
        let committed = matches!(response, Response::Committed(_) | Response::Accepted(_));
        assert!(committed, "{response:?}");
    };
    let one = |target, value| Request::Set(vec![set(target, value)]);
    let solo = |on| {
        one(
            ParamRef::Solo(StripRef::Channel(kick)),
            ParamValue::Solo(on),
        )
    };
    let vox_mute = |on| {
        one(
            ParamRef::Channel(vox, ChannelParam::Mute),
            ParamValue::Switch(on),
        )
    };
    // The mute ramp moves 0.5 over 240 frames at 48 kHz.
    let click_free = 0.5 / 240.0 + 1e-6;
    // A scene with Vox muted, for a recall during solo in place.
    send(&mut engine, Origin::Local, vox_mute(true));
    let store = SceneRequest::Store {
        id: scene,
        number: 1,
        name: "Vox off".into(),
        ramp: Ramp::ZERO,
        scope: RecallScope::everything(),
    };
    send(&mut engine, Origin::Local, Request::Scene(store));
    send(&mut engine, Origin::Local, vox_mute(false));
    run_dc(&mut engine, now, 4);
    assert_eq!(run_dc(&mut engine, now, 2).0, 0.75);
    let arm = ParamRef::Cue(CueParam::SoloInPlace);
    send(&mut engine, client, one(arm, ParamValue::Switch(true)));
    assert_eq!(
        run_dc(&mut engine, now, 2).0,
        0.75,
        "armed, no solo: nothing mutes"
    );

    send(&mut engine, client, solo(Solo::Pfl));
    let (level, step) = run_dc(&mut engine, now, 6);
    assert_eq!(level, 0.25, "Vox muted for the audience");
    assert!(step <= click_free, "{step}");
    let show = engine.control.show();
    assert!(!show.channels[1].mute, "the own mute does not change");
    assert!(show.acting_mute(StripRef::Channel(vox)) && !show.acting_mute(StripRef::Channel(verb)));

    send(
        &mut engine,
        Origin::Local,
        Request::Scene(SceneRequest::Recall(scene)),
    );
    send(&mut engine, client, solo(Solo::Off));
    let (level, step) = run_dc(&mut engine, now, 6);
    assert_eq!(level, 0.25, "the recalled mute holds after solo in place");
    assert!(step <= click_free, "{step}");

    send(&mut engine, Origin::Local, vox_mute(false));
    run_dc(&mut engine, now, 4);
    send(&mut engine, client, solo(Solo::Pfl));
    assert_eq!(run_dc(&mut engine, now, 4).0, 0.25);
    engine.control.disconnect(ClientId(1));
    let (level, step) = run_dc(&mut engine, now, 6);
    let kick_solo = engine
        .control
        .show()
        .solo(CueId::A, StripRef::Channel(kick));
    assert_eq!(
        (kick_solo, level),
        (Solo::Off, 0.75),
        "the lost client's solo ended"
    );
    assert!(step <= click_free, "{step}");
}

/// A show of `channels` mono channels with the Standard template and
/// `buses` mono auxes besides a stereo main; each channel sends to every
/// bus.
fn large_show(channels: u32, buses: u32) -> Show {
    use lambda_model::{Bus, BusPreset, BusProfile, BusSend, Tap, TemplateId};

    let mut show = empty_show();
    let template = lambda_model::standard_template(TemplateId::generate());
    let mut edits = vec![Edit::PutTemplate(template.clone())];
    let mut targets = Vec::new();
    for at in 0..=buses {
        let (preset, width) = if at == 0 {
            (BusPreset::Main, Width::Stereo)
        } else {
            (BusPreset::Aux, Width::Mono)
        };
        let bus = Bus::new(
            lambda_model::BusId::generate(),
            preset,
            width,
            BusProfile::In256,
        );
        targets.push(bus.id);
        edits.push(Edit::AddBus { bus, at });
    }
    for at in 0..channels {
        let mut channel = channel(&format!("Ch {}", at + 1));
        channel.sends = (targets.iter())
            .map(|bus| BusSend::new(*bus, Tap::PostFader))
            .collect();
        edits.extend(template.edits(channel, at, FxId::generate).unwrap());
    }
    show.apply(&edits).unwrap();
    show
}

/// Scenes by reference (architecture section 6): a show of 128 channels
/// and 48 buses holds 500 full-scope scenes, each with its own body. Every
/// store commits, the snapshot stays far below one message, and the first
/// and the last scene recall. Before, the message guard refused the
/// seventh such scene.
#[test]
fn a_large_show_holds_five_hundred_full_scenes() {
    let now = Instant::now();
    let mut engine = engine(large_show(128, 48), 8);
    let control = &mut engine.control;
    let fader = ParamRef::Channel(control.show().channels[0].id, ChannelParam::Fader);
    let level = |number: u16| -f32::from(number) / 10.0;
    let mut ids = Vec::new();
    for number in 1..=500 {
        let response = request(
            control,
            Request::Set(vec![set(fader, ParamValue::Number(level(number)))]),
            now,
        );
        assert!(matches!(response, Response::Committed(_)), "{response:?}");
        let id = SceneId::generate();
        let store = SceneRequest::Store {
            id,
            number,
            name: format!("Cue {number}"),
            ramp: Ramp::ZERO,
            scope: RecallScope::everything(),
        };
        let response = request(control, Request::Scene(store), now);
        assert!(
            matches!(response, Response::Committed(_)),
            "{number}: {response:?}"
        );
        ids.push(id);
    }
    let snapshot = lambda_model::cbor::encoded_len(control.show());
    assert!(snapshot < MAX_MESSAGE_BYTES / 2, "{snapshot} bytes");
    for (id, number) in [(ids[0], 1), (ids[499], 500)] {
        let response = request(control, Request::Scene(SceneRequest::Recall(id)), now);
        assert!(matches!(response, Response::Committed(_)), "{response:?}");
        assert_eq!(control.show().channels[0].fader_db, level(number));
    }
}

/// A format 1 document: `show` with each scene's body inline (scene keys
/// 5 and 8 to 10) and no scene data.
fn format_1_document(show: &Show) -> Vec<u8> {
    use minicbor::Encoder;

    #[derive(minicbor::Encode)]
    #[cbor(map)]
    struct Inline<'a> {
        #[n(0)]
        id: SceneId,
        #[n(1)]
        number: u16,
        #[n(2)]
        name: &'a str,
        #[n(3)]
        ramp: Ramp,
        #[n(4)]
        scope: &'a RecallScope,
        #[n(5)]
        values: &'a [lambda_model::Setting],
    }
    let heads = Show {
        scene_data: lambda_model::SceneData::default(),
        ..show.clone()
    };
    let bytes = lambda_model::cbor::encode(&heads);
    let mut d = minicbor::Decoder::new(&bytes);
    let len = d.map().unwrap().unwrap();
    let mut e = Encoder::new(Vec::new());
    e.map(len).unwrap();
    for _ in 0..len {
        let key = d.u32().unwrap();
        let start = d.position();
        d.skip().unwrap();
        e.u32(key).unwrap();
        match key {
            0 => {
                e.u16(1).unwrap();
            }
            11 => {
                e.array(show.scenes.len() as u64).unwrap();
                for scene in &show.scenes {
                    let body = show.scene_content(scene).unwrap();
                    e.encode(Inline {
                        id: scene.id,
                        number: scene.number,
                        name: &scene.name,
                        ramp: scene.ramp,
                        scope: &scene.scope,
                        values: &body.values,
                    })
                    .unwrap();
                }
            }
            _ => e
                .writer_mut()
                .extend_from_slice(&bytes[start..d.position()]),
        }
    }
    e.into_writer()
}

/// Format 1 held each scene's values inline. Such a running show loads,
/// its scene recalls, and Save writes it in the current format with its
/// body in the scene data.
#[test]
fn a_format_1_show_with_inline_scenes_loads_recalls_and_saves() {
    let test = crate::store::test_support::TestStore::new();
    let now = Instant::now();
    let mut show = show_with_channel(channel("One"));
    show.channels[0].fader_db = -12.0;
    let id = SceneId::generate();
    let scene = (show.capture_scene(id, 1, "Old", Ramp::ZERO, RecallScope::everything())).unwrap();
    show.scenes.push(scene);
    show.channels[0].fader_db = 0.0;
    test.store.write_running(&format_1_document(&show)).unwrap();

    let loaded = test.store.load_running().unwrap().unwrap();
    // A format 1 scene has no record of what it stores: its scope stands in.
    for scene in &mut show.scenes {
        scene.stored = None;
    }
    assert_eq!(loaded.scenes, show.scenes, "the same heads and body");
    let mut engine = start(config(8, Some(test.store.clone())), loaded, ()).unwrap();
    let control = &mut engine.control;
    let response = request(control, Request::Scene(SceneRequest::Recall(id)), now);
    assert!(matches!(response, Response::Committed(_)), "{response:?}");
    assert_eq!(control.show().channels[0].fader_db, -12.0);
    assert_eq!(
        request(control, Request::Show(ShowRequest::Save), now),
        Response::Done
    );
    let saved = test.store.load(show.id).unwrap();
    assert_eq!(saved.scenes, show.scenes);
    assert_eq!(
        saved.scene_content(&saved.scenes[0]),
        show.scene_content(&show.scenes[0])
    );
}

/// A recall is one commit of the values, the edits and the pointers. The
/// message guard refuses the whole recall (here its rename), and the
/// values, the pointers, the ramps, the waiting switches and the undo
/// record stay as they were.
#[test]
fn a_recall_that_is_refused_in_part_changes_nothing() {
    let now = Instant::now();
    let mut show = show_with_channel(channel(&"Long name ".repeat(100)));
    let id = show.channels[0].id;
    let fader = ParamRef::Channel(id, ChannelParam::Fader);
    show.channels[0].fader_db = -10.0;
    let scope = RecallScope(vec![ScopeRule {
        strips: StripSet::All,
        groups: GroupSet::EMPTY
            .with(ParamGroup::Names)
            .with(ParamGroup::FaderMute),
    }]);
    let long = SceneId::generate();
    let ramp = Ramp::from_ms(1_000).unwrap();
    let stored = show.capture_scene(long, 1, "Long", ramp, scope).unwrap();
    show.scenes.push(stored);
    show.channels[0].name = "One".into();
    show.channels[0].fader_db = 0.0;
    show.channels[0].mute = true;
    let mut engine = engine(show, 8);
    let control = &mut engine.control;
    control.limits.message = control.bound + ENVELOPE_BYTES + 200;
    let (before, revision) = (control.show().clone(), control.revision());
    let response = scene(control, SceneRequest::Recall(long), now);
    assert!(matches!(response, Response::Rejected(_)), "{response:?}");
    assert_eq!((control.show(), control.revision()), (&before, revision));
    assert!(control.ramps.value(&fader, now).is_none(), "no ramp");
    assert!(control.recall_ends.is_empty(), "no switch waits");
    assert!(control.undo.is_none(), "no undo record");
}

/// A ramped recall whose end changes a tap that needs a new plan is
/// admitted at the start. When that plan does not fit, the recall is
/// refused at once, not dropped at the end of the ramp.
#[test]
fn a_ramped_recall_with_a_tap_change_that_does_not_fit_is_refused_at_the_start() {
    use lambda_model::Setting;

    let now = Instant::now();
    let (mut show, tap) = limited_send();
    let fader = ParamRef::Channel(show.channels[0].id, ChannelParam::Fader);
    let values = vec![
        Setting {
            target: tap,
            value: ParamValue::Tap(lambda_model::Tap::PostFader),
        },
        Setting {
            target: fader,
            value: ParamValue::Number(-10.0),
        },
    ];
    let stored = scene_of(&mut show, values, Ramp::from_ms(1_000).unwrap());
    let id = stored.id;
    show.scenes.push(stored);
    let mut engine = engine(show, 8);
    let control = &mut engine.control;
    costly(control);
    let (before, revision) = (control.show().clone(), control.revision());
    let response = scene(control, SceneRequest::Recall(id), now);
    assert!(matches!(response, Response::Rejected(_)), "{response:?}");
    assert_eq!((control.show(), control.revision()), (&before, revision));
    assert!(control.recall_ends.is_empty());
}

/// The action drops a compensation stage at the start. The stored tap
/// restores the same cost on another bus at the end, above the new bound.
#[test]
fn over_budget_recall_checks_the_end_against_the_cheaper_start() {
    use lambda_model::{
        BusId, BusSend, FxInstance, FxKind, MidiAction, Setting, SoftKeyAction, Tap,
    };

    let (mut show, first) = limited_send();
    // Seven limiters at 48 kHz need 504 frames, just over one 10 ms stage.
    for slot in &mut show.channels[0].inserts[1..7] {
        let limiter = FxInstance::new(FxId::generate(), FxKind::Limiter, Width::Mono);
        *slot = Some(limiter.id);
        show.fx.push(limiter);
    }
    show.channels[0].sends[0].tap = Tap::PostFader;
    let mut bus = show.buses[0].clone();
    bus.id = BusId::generate();
    let second = ParamRef::Send {
        from: StripRef::Channel(show.channels[0].id),
        to: bus.id,
        param: SendParam::Tap,
    };
    show.channels[0]
        .sends
        .push(BusSend::new(bus.id, Tap::PreFader));
    show.buses.push(bus);
    let values = vec![Setting {
        target: second,
        value: ParamValue::Tap(Tap::PostFader),
    }];
    let mut stored = scene_of(&mut show, values, Ramp::from_ms(1_000).unwrap());
    stored
        .actions
        .push(SoftKeyAction::Control(MidiAction::SetTo {
            target: first,
            value: ParamValue::Tap(Tap::PreFader),
        }));
    let id = stored.id;
    show.scenes.push(stored);
    // The unknown-op price puts even the cheaper start above budget.
    let mut config = config(8, None);
    config.costs =
        CostModel::measured(config.plan.rate, config.plan.block, HashMap::new(), vec![0]);
    let mut engine = start(config, show, ()).unwrap();
    let control = &mut engine.control;
    let before = control.show().clone();
    let response = scene(control, SceneRequest::Recall(id), Instant::now());
    assert!(
        matches!(response, Response::Rejected(ref rejected) if rejected.reasons[0].limit == Limit::DspBudget),
        "{response:?}"
    );
    assert_eq!(control.show(), &before);
    assert_eq!(control.revision(), Revision(0));
    assert!(control.recall_ends.is_empty());
    assert!(control.undo.is_none());
}

/// When an end value no longer holds because the show changed during the
/// ramp (here the tap change's new plan no longer fits), the other end
/// values still apply, the pointers keep the scene and the host report
/// names the scene and the value that did not change.
#[test]
fn an_end_value_that_no_longer_fits_is_reported_and_the_others_apply() {
    use lambda_model::Setting;

    let now = Instant::now();
    let (mut show, tap) = limited_send();
    show.channels[0].mute = true;
    let mute = ParamRef::Channel(show.channels[0].id, ChannelParam::Mute);
    let post = ParamValue::Tap(lambda_model::Tap::PostFader);
    let values = vec![
        Setting {
            target: tap,
            value: post,
        },
        Setting {
            target: mute,
            value: ParamValue::Switch(false),
        },
    ];
    let stored = scene_of(&mut show, values, Ramp::from_ms(1_000).unwrap());
    let id = stored.id;
    show.scenes.push(stored);
    let mut engine = engine(show, 8);
    let control = &mut engine.control;
    let response = scene(control, SceneRequest::Recall(id), now);
    assert!(matches!(response, Response::Committed(_)), "{response:?}");
    costly(control);
    control.tick(now + Duration::from_secs(1), &mut vec![]);
    let value = |control: &EngineControl, target| control.show().param(&target).unwrap().0;
    assert_eq!(value(control, mute), ParamValue::Switch(false), "it opens");
    assert_eq!(
        value(control, tap),
        ParamValue::Tap(lambda_model::Tap::PreFader)
    );
    assert_eq!(
        control.recall_fault(),
        Some(&lambda_protocol::RecallFault {
            scene: Some(id),
            sets: vec![set(tap, post)],
            unsent: Vec::new(),
        })
    );
    assert_eq!(control.show().pointers.last, Some(id));
}

/// A ramp-end fault in the tick after a drain joins the drain's notice,
/// which the host has not published yet, and does not replace it.
#[test]
fn a_ramp_end_fault_keeps_the_unsent_messages_of_the_drain() {
    use lambda_model::Setting;

    let now = Instant::now();
    let (mut show, tap) = limited_send();
    let post = ParamValue::Tap(lambda_model::Tap::PostFader);
    let values = vec![Setting {
        target: tap,
        value: post,
    }];
    let stored = scene_of(&mut show, values, Ramp::from_ms(1_000).unwrap());
    let id = stored.id;
    show.scenes.push(stored);
    let mut engine = engine(show, 8);
    let control = &mut engine.control;
    let response = scene(control, SceneRequest::Recall(id), now);
    assert!(matches!(response, Response::Committed(_)), "{response:?}");
    // The host's drain in the same pass, before it publishes.
    let unsent = "scene 1: MIDI to Lights: no MIDI output is open".to_owned();
    control.note_unsent(id, vec![unsent.clone()]);
    costly(control);
    control.tick(now + Duration::from_secs(1), &mut vec![]);
    assert_eq!(
        control.publish_recall_fault(),
        Some(lambda_protocol::RecallFault {
            scene: Some(id),
            sets: vec![set(tap, post)],
            unsent: vec![unsent],
        })
    );
}

/// A ramped recall takes a strip out of a mute group and turns the group
/// on. The strip is open before and after, so it stays open during the
/// ramp: the glide starts from the show before the recall, and the group's
/// mute acts on the membership after it.
#[test]
fn a_strip_that_leaves_a_mute_group_that_turns_on_stays_open() {
    let now = Instant::now();
    let mut show = show_with_channel(channel("Vox"));
    let strip = StripRef::Channel(show.channels[0].id);
    let mut band = lambda_model::MuteGroup::new(lambda_model::MuteGroupId::generate(), "Band");
    band.on = true;
    show.mute_groups = vec![band];
    let scope = RecallScope(vec![ScopeRule {
        strips: StripSet::All,
        groups: GroupSet::EMPTY
            .with(ParamGroup::Groups)
            .with(ParamGroup::Membership),
    }]);
    let id = SceneId::generate();
    let ramp = Ramp::from_ms(1_000).unwrap();
    let stored = show.capture_scene(id, 1, "Band out", ramp, scope).unwrap();
    show.scenes.push(stored);
    show.mute_groups[0].on = false;
    show.mute_groups[0].members.push(strip);
    let mut engine = engine(show, 8);
    let control = &mut engine.control;
    fill_params(control);
    let mute = groups::gain_param(strip, false);
    let slot = control.plans.back().unwrap().param_slot(&mute).unwrap();
    let muted = |control: &EngineControl| {
        (control.waiting.iter())
            .any(|record| record.slot == slot && record.value == ParamValue::Switch(true))
    };
    let response = scene(control, SceneRequest::Recall(id), now);
    assert!(matches!(response, Response::Committed(_)), "{response:?}");
    assert!(!muted(control), "open at the start");
    for ms in [500, 1_000] {
        control.tick(now + Duration::from_millis(ms), &mut vec![]);
        assert!(!muted(control), "open at {ms} ms");
    }
    assert!(control.show().mute_groups[0].on);
    assert!(!control.show().acting_mute(strip));
}

/// A recall of values, a name and membership is one revision, and its Undo
/// is one revision that gives back the show as it was.
#[test]
fn a_recall_and_its_undo_are_one_revision_each() {
    let now = Instant::now();
    let mut show = show_with_channel(channel("Lead"));
    let strip = StripRef::Channel(show.channels[0].id);
    let mut dca = lambda_model::Dca::new(lambda_model::DcaId::generate(), "Band");
    dca.members.push(strip);
    show.dcas = vec![dca];
    show.channels[0].fader_db = -10.0;
    let id = SceneId::generate();
    let ramp = Ramp::from_ms(1_000).unwrap();
    let stored = (show.capture_scene(id, 1, "Lead in", ramp, RecallScope::whole())).unwrap();
    show.scenes.push(stored);
    show.channels[0].name = "Vox".into();
    show.channels[0].fader_db = 0.0;
    show.dcas[0].members.clear();
    let mut engine = engine(show, 32);
    let control = &mut engine.control;
    let (before, revision) = (control.show().clone(), control.revision());
    scene(control, SceneRequest::Recall(id), now);
    assert_eq!(control.revision(), revision.next(), "one revision");
    assert_eq!(control.show().channels[0].name, "Lead");
    assert_eq!(control.show().dcas[0].members, [strip]);
    assert_eq!(fader_db(control), -10.0);
    let response = scene(control, SceneRequest::Undo, now + Duration::from_secs(2));
    assert_eq!(response, Response::Committed(revision.next().next()));
    assert_eq!(control.show(), &before);
    let deltas = control.history.since(revision).unwrap();
    assert!(
        (deltas.iter()).all(|delta| matches!(delta.change, Change::Combined { .. })),
        "{deltas:?}"
    );
}

/// A show that installs starts with no solo holders: a client that soloed
/// in the show before and goes later does not turn off a solo that the
/// new show holds.
#[test]
fn a_new_show_forgets_the_clients_that_held_solos() {
    use lambda_model::{CueParam, Solo};

    let (show, [kick, ..]) = sip_show();
    let mut engine = engine(show.clone(), 8);
    let now = Instant::now();
    let mut out = Vec::new();
    let solo = |on| {
        Request::Set(vec![set(
            ParamRef::Solo(StripRef::Channel(kick)),
            ParamValue::Solo(on),
        )])
    };
    let arm = Request::Set(vec![set(
        ParamRef::Cue(CueParam::SoloInPlace),
        ParamValue::Switch(true),
    )]);
    let client = Origin::Client(ClientId(1));
    engine
        .control
        .handle(client, solo(Solo::Pfl), now, &mut out);
    // The new show holds Kick soloed; the host arms solo in place.
    let mut loaded = show;
    loaded.channels[0].solo = Solo::Pfl;
    engine
        .control
        .follow(Change::Show(Box::new(loaded)), None, now, &mut out);
    request(&mut engine.control, arm, now);
    engine.control.disconnect(ClientId(1));
    engine.control.tick(now, &mut out);
    let held = engine
        .control
        .show()
        .solo(CueId::A, StripRef::Channel(kick));
    assert_eq!(held, Solo::Pfl, "the host's solo stays");
}

/// The engine in control and the engine that follows count each scene body
/// and shared target table once. With two budgets, a show that the leader
/// admits puts the follower in `Diverged`. Here 20 scenes that share one 8
/// MiB table hold 8 MiB of tables, not 160 MiB.
#[test]
fn scenes_that_share_a_target_table_count_it_once_on_both_engines() {
    let mut engine = engine_without_store();
    let control = &mut engine.control;
    let table = control.put_state(vec![7; 8 * 1024 * 1024]);
    let mut show = control.show().clone();
    for number in 1..=20_u16 {
        let mut body = minicbor::Encoder::new(Vec::new());
        body.map(2).unwrap().u8(0).unwrap().encode(table).unwrap();
        body.u8(1).unwrap().u16(number).unwrap();
        let body = control.put_state(body.into_writer());
        show.scenes.push(Scene::new(
            SceneId::generate(),
            number,
            "Shared",
            Ramp::ZERO,
            RecallScope::everything(),
            (body, lambda_model::SceneCounts::default()),
        ));
    }
    assert_eq!(control.check_scene_bytes(&show), Ok(()), "the leader");
    assert_eq!(
        control.missing_states(&Change::Show(Box::new(show)), None),
        Ok(Vec::new()),
        "the follower"
    );
}

/// Starts the virtual soundcheck as the panel does: with the channels
/// that its preview switches.
fn start_soundcheck(control: &mut EngineControl, now: Instant) -> Response {
    let shown = control.show().soundcheck_preview();
    request(control, Request::Soundcheck(true, shown), now)
}

/// A show for the virtual soundcheck: Kick and Snare on A with a B patch,
/// Click on B with a B patch, Talk on A with a B patch that stays live,
/// and Host on A with no B patch.
fn soundcheck_show() -> (Show, [ChannelId; 5]) {
    let mut show = empty_show();
    let names = ["Kick", "Snare", "Click", "Talk", "Host"];
    let ids = names.map(|name| {
        let channel = channel(name);
        let id = channel.id;
        show.channels.push(channel);
        id
    });
    for &id in &ids[..4] {
        for (side, input) in [(SourceSide::A, 0), (SourceSide::B, 1)] {
            show.patch.inputs.push(lambda_model::InputPatch {
                channel: id,
                side,
                input: lambda_model::IoChannel(input),
            });
        }
    }
    show.channels[2].source = SourceSide::B;
    show.soundcheck.live.push(ids[3]);
    (show, ids)
}

fn sources(control: &EngineControl) -> Vec<SourceSide> {
    control.show().channels.iter().map(|ch| ch.source).collect()
}

/// The virtual soundcheck is a mode. Start switches the channels with a B
/// patch that do not stay live, in one change, and keeps every source from
/// before; a client that subscribes again sees the mode; Return to live
/// puts back exactly the sources from before, also over a change by hand
/// (not "all to A": Click stays on B). An engine that starts with a show in
/// the mode starts on live inputs.
#[test]
fn a_virtual_soundcheck_returns_to_the_sources_from_before() {
    use SourceSide::{A, B};
    let (show, ids) = soundcheck_show();
    let mut engine = engine(show, 8);
    let now = Instant::now();
    let control = &mut engine.control;
    let started = start_soundcheck(control, now);
    assert_eq!(started, Response::Committed(Revision(1)));
    assert_eq!(sources(control), [B, B, B, A, A], "Talk stays live");
    assert!(control.show().soundcheck.is_on());
    let subscribe = Request::Subscribe(Subscribe {
        state: StateMode::Snapshot,
        ..Subscribe::default()
    });
    let Response::Subscribed(Subscribed {
        snapshot: Some(snapshot),
        ..
    }) = control.handle(Origin::Client(ClientId(1)), subscribe, now, &mut vec![])
    else {
        panic!("expected a snapshot");
    };
    assert_eq!(snapshot.soundcheck, control.show().soundcheck);
    // A change by hand while the mode is on: Host to B.
    let host = ParamRef::Channel(ids[4], ChannelParam::Source);
    request(
        control,
        Request::Set(vec![set(host, ParamValue::Source(B))]),
        now,
    );
    assert_eq!(
        start_soundcheck(control, now),
        Response::Committed(Revision(2)),
        "a second Start changes nothing"
    );
    request(control, Request::Soundcheck(false, Vec::new()), now);
    assert_eq!(sources(control), [A, A, B, A, A]);
    assert!(!control.show().soundcheck.is_on());
    assert_eq!(control.show().soundcheck.live, [ids[3]], "the choice stays");

    start_soundcheck(control, now);
    let document = control.document();
    let restarted = super::tests::engine(document, 8);
    assert_eq!(sources(&restarted.control), [A, A, B, A, A]);
    assert!(!restarted.control.show().soundcheck.is_on());
}

/// While the mode is on, a scene recall leaves source A and B as they are,
/// so it brings no microphone back to playback or the other way; a scene
/// stored in the mode keeps the live source.
#[test]
fn a_recall_in_a_virtual_soundcheck_keeps_the_sources() {
    use SourceSide::{A, B};
    let (show, _) = soundcheck_show();
    let mut engine = engine(show, 8);
    let now = Instant::now();
    let control = &mut engine.control;
    let store = |id, number| SceneRequest::Store {
        id,
        number,
        name: "Live".into(),
        ramp: Ramp::ZERO,
        scope: RecallScope::everything(),
    };
    let live = SceneId::generate();
    assert!(matches!(
        scene(control, store(live, 1), now),
        Response::Committed(_)
    ));
    start_soundcheck(control, now);
    let during = SceneId::generate();
    assert!(matches!(
        scene(control, store(during, 2), now),
        Response::Committed(_)
    ));
    assert!(matches!(
        scene(control, SceneRequest::Recall(live), now),
        Response::Committed(_)
    ));
    assert_eq!(sources(control), [B, B, B, A, A], "the recall kept B");
    request(control, Request::Soundcheck(false, Vec::new()), now);
    request(
        control,
        Request::Set(vec![set(
            ParamRef::Channel(control.show().channels[0].id, ChannelParam::Source),
            ParamValue::Source(B),
        )]),
        now,
    );
    assert!(matches!(
        scene(control, SceneRequest::Recall(during), now),
        Response::Committed(_)
    ));
    assert_eq!(sources(control)[0], A, "the scene stored the live source");
}

/// A ramped recall from before the virtual soundcheck has a source switch
/// that waits for the ramp's end and must not fire during the mode. Start
/// drops it, the recall fault names it, and Talk (which stays live) keeps
/// its live input.
#[test]
fn a_waiting_source_switch_does_not_fire_in_a_virtual_soundcheck() {
    use SourceSide::{A, B};
    let (show, ids) = soundcheck_show();
    let mut engine = engine(show, 8);
    let now = Instant::now();
    let control = &mut engine.control;
    let talk = ParamRef::Channel(ids[3], ChannelParam::Source);
    request(
        control,
        Request::Set(vec![set(talk, ParamValue::Source(B))]),
        now,
    );
    let id = SceneId::generate();
    let store = SceneRequest::Store {
        id,
        number: 1,
        name: "Talk on B".into(),
        ramp: Ramp::from_ms(1000).unwrap(),
        scope: RecallScope::everything(),
    };
    assert!(matches!(scene(control, store, now), Response::Committed(_)));
    request(
        control,
        Request::Set(vec![set(talk, ParamValue::Source(A))]),
        now,
    );
    assert!(matches!(
        scene(control, SceneRequest::Recall(id), now),
        Response::Committed(_)
    ));
    start_soundcheck(control, now);
    control.tick(now + Duration::from_secs(2), &mut vec![]);
    assert_eq!(sources(control)[3], A, "Talk stays live");
    let fault = control.recall_fault().expect("the dropped switch is named");
    assert_eq!(
        fault.sets.iter().map(|set| set.target).collect::<Vec<_>>(),
        [talk]
    );
}

/// A show with one muted channel and scene 1: the channel open at -10 dB,
/// with a 10 s ramp. The channel's unmute waits for the end of the ramp.
fn ramp_fixture() -> (Show, SceneId, ParamRef) {
    let mut show = show_with_channel(channel("Vox"));
    let mute = ParamRef::Channel(show.channels[0].id, ChannelParam::Mute);
    show.channels[0].fader_db = -10.0;
    let id = SceneId::generate();
    let ramp = Ramp::from_ms(10_000).unwrap();
    let stored = (show.capture_scene(id, 1, "Open", ramp, RecallScope::everything())).unwrap();
    show.scenes.push(stored);
    show.channels[0].fader_db = 0.0;
    show.channels[0].mute = true;
    (show, id, mute)
}

fn switch(control: &EngineControl, target: ParamRef) -> ParamValue {
    control.show().param(&target).unwrap().0
}

/// Puts the recall state that `reference` names on `leader` into the
/// store of `follower`, as the host's follower fetches it.
fn carry(leader: &EngineControl, follower: &mut EngineControl, reference: StateRef) {
    let bytes = leader.state(&reference.hash).expect("the leader keeps it");
    assert_eq!(follower.put_state(bytes.to_vec()), reference);
}

/// Applies each delta of `leader` after `start` on `follower`, at `at`,
/// as the host's follower does; each must apply.
fn follow_deltas(
    leader: &EngineControl,
    follower: &mut EngineControl,
    start: Revision,
    at: Instant,
) {
    for delta in leader.history.since(start).unwrap() {
        if let Some(reference) = delta.recall {
            carry(leader, follower, reference);
        }
        let recall = delta.recall.map(|reference| (reference, at));
        let applied = follower.follow(delta.change, recall, at, &mut vec![]);
        let ok = matches!(applied, Response::Committed(_) | Response::Accepted(_));
        assert!(ok, "{applied:?}");
    }
}

/// The recall state travels with the recall's delta. An engine that follows
/// holds the end of the ramp and applies none of it, also when it is due.
/// One that takes over 6 s into the 10 s ramp applies the end 4 s later,
/// and Undo works there.
#[test]
fn an_engine_that_takes_over_during_a_ramp_finishes_the_recall_and_can_undo_it() {
    let now = Instant::now();
    let (show, id, mute) = ramp_fixture();
    let mut leader = engine(show.clone(), 8);
    let start = leader.control.revision();
    scene(&mut leader.control, SceneRequest::Recall(id), now);
    let deltas = leader.control.history.since(start).unwrap();
    assert!(deltas.iter().any(|delta| delta.recall.is_some()));
    let follower = || {
        let mut follower = engine(show.clone(), 8);
        follower.control.set_following(true);
        follow_deltas(&leader.control, &mut follower.control, start, now);
        follower
    };

    let mut held = follower();
    let control = &mut held.control;
    let revision = control.revision();
    control.tick(now + Duration::from_secs(10), &mut vec![]);
    assert_eq!(switch(control, mute), ParamValue::Switch(true), "held");
    assert_eq!(control.revision(), revision, "a follower commits nothing");

    let mut taken = follower();
    let control = &mut taken.control;
    control.tick(now + Duration::from_secs(6), &mut vec![]);
    control.set_following(false);
    control.tick(now + Duration::from_millis(9_900), &mut vec![]);
    assert_eq!(switch(control, mute), ParamValue::Switch(true));
    control.tick(now + Duration::from_secs(10), &mut vec![]);
    assert_eq!(switch(control, mute), ParamValue::Switch(false), "the end");
    let response = scene(control, SceneRequest::Undo, now + Duration::from_secs(11));
    assert!(matches!(response, Response::Committed(_)), "{response:?}");
    assert_eq!(switch(control, mute), ParamValue::Switch(true));
    assert_eq!(fader_db(control), 0.0, "the undo record came too");
}

/// A snapshot 6 s into a 10 s ramp carries the recall state with 4 s left,
/// so an engine that starts to follow then can finish it.
#[test]
fn a_snapshot_during_a_ramp_carries_its_end() {
    let now = Instant::now();
    let (show, id, mute) = ramp_fixture();
    let mut leader = engine(show.clone(), 8);
    scene(&mut leader.control, SceneRequest::Recall(id), now);
    let at = now + Duration::from_secs(6);
    let subscribe = Request::Subscribe(Subscribe {
        state: StateMode::Snapshot,
        ..Subscribe::default()
    });
    let Response::Subscribed(Subscribed {
        snapshot: Some(snapshot),
        recall: Some(recall),
        ..
    }) = leader
        .control
        .handle(Origin::Client(ClientId(1)), subscribe, at, &mut vec![])
    else {
        panic!("a snapshot with the recall state");
    };
    let bytes = leader.control.state(&recall.hash).unwrap();
    let state: lambda_protocol::RecallState = lambda_model::cbor::decode(bytes).unwrap();
    assert_eq!(state.ends[0].left_ms, 4_000);
    let mut follower = engine(show, 8);
    carry(&leader.control, &mut follower.control, recall);
    let control = &mut follower.control;
    control.set_following(true);
    control.follow(Change::Show(snapshot), Some((recall, at)), at, &mut vec![]);
    control.set_following(false);
    control.tick(now + Duration::from_millis(9_900), &mut vec![]);
    assert_eq!(switch(control, mute), ParamValue::Switch(true));
    control.tick(now + Duration::from_secs(10), &mut vec![]);
    assert_eq!(switch(control, mute), ParamValue::Switch(false));
}

/// Vox, a Band mute group that is on and does not hold it, and a Low DCA
/// at -10 dB that does not hold it either. Scene 1 (1 s ramp, groups and
/// membership in scope) puts Vox in Band and Low and turns Band off. Vox is
/// open before and after the recall, so the recall holds it open; its
/// acting fader glides from 0 dB to -10 dB.
fn held_fixture() -> (Show, SceneId, StripRef, lambda_model::MuteGroupId) {
    let mut show = show_with_channel(channel("Vox"));
    let strip = StripRef::Channel(show.channels[0].id);
    let band = lambda_model::MuteGroupId::generate();
    let mut group = lambda_model::MuteGroup::new(band, "Band");
    group.members.push(strip);
    show.mute_groups = vec![group];
    let mut low = lambda_model::Dca::new(lambda_model::DcaId::generate(), "Low");
    low.fader_db = -10.0;
    low.members.push(strip);
    show.dcas = vec![low];
    let scope = RecallScope(vec![ScopeRule {
        strips: StripSet::All,
        groups: GroupSet::EMPTY
            .with(ParamGroup::Groups)
            .with(ParamGroup::Membership),
    }]);
    let id = SceneId::generate();
    let ramp = Ramp::from_ms(1_000).unwrap();
    let stored = show.capture_scene(id, 1, "Band in", ramp, scope).unwrap();
    show.scenes.push(stored);
    show.mute_groups[0].on = true;
    show.mute_groups[0].members.clear();
    show.dcas[0].members.clear();
    (show, id, strip, band)
}

/// True if a hold keeps the mute of `strip` open at `now`.
fn held(control: &EngineControl, strip: StripRef, now: Instant) -> bool {
    let mute = groups::gain_param(strip, false);
    control.glides.apply(&mute, ParamValue::Switch(true), now) == ParamValue::Switch(false)
}

/// The last value that waits for the plan at the slot of `target`.
fn waiting(control: &EngineControl, target: ParamRef) -> Option<ParamValue> {
    let slot = control.plans.back()?.param_slot(&target)?;
    (control.waiting.iter().rev())
        .find(|record| record.slot == slot)
        .map(|record| record.value)
}

/// An engine in control with `show`, and one that follows it, its
/// parameter rings full so that the records wait where a test reads them.
fn pair(show: Show) -> (Engine, Engine) {
    let mut leader = engine(show.clone(), 32);
    let mut follower = engine(show, 32);
    follower.control.set_following(true);
    fill_params(&mut leader.control);
    fill_params(&mut follower.control);
    (leader, follower)
}

/// Recalls `id` on the leader of a pair at `now`, and follows.
fn recall_on(pair: &mut (Engine, Engine), id: SceneId, now: Instant) {
    let start = pair.0.control.revision();
    let response = scene(&mut pair.0.control, SceneRequest::Recall(id), now);
    assert!(matches!(response, Response::Committed(_)), "{response:?}");
    follow_deltas(&pair.0.control, &mut pair.1.control, start, now);
}

/// A strip that joins a mute group which turns off in the same ramped
/// recall is open before and after, so it stays open for the ramp (the
/// engine holds it: `Show::mute_holds`). An operator's mute of the strip
/// during the ramp still acts at once.
#[test]
fn a_strip_that_joins_a_mute_group_that_turns_off_stays_open() {
    let now = Instant::now();
    let (show, id, strip, _) = held_fixture();
    let mut engines = pair(show);
    recall_on(&mut engines, id, now);
    let mute = groups::gain_param(strip, false);
    let control = &mut engines.0.control;
    assert!(control.show().acting_mute(strip), "the show mutes it");
    assert_ne!(
        waiting(control, mute),
        Some(ParamValue::Switch(true)),
        "open"
    );
    control.tick(now + Duration::from_millis(500), &mut vec![]);
    assert_ne!(
        waiting(control, mute),
        Some(ParamValue::Switch(true)),
        "open"
    );
    let at = now + Duration::from_millis(600);
    request(
        control,
        Request::Set(vec![set(mute, ParamValue::Switch(true))]),
        at,
    );
    assert_eq!(
        waiting(control, mute),
        Some(ParamValue::Switch(true)),
        "it acts"
    );
}

/// A request that does not commit (invalid, stale or refused) ends no hold,
/// on either engine: the mute that is heard stays.
#[test]
fn a_request_that_does_not_commit_keeps_the_hold_on_both_engines() {
    let now = Instant::now();
    let (show, id, strip, band) = held_fixture();
    let mut engines = pair(show);
    recall_on(&mut engines, id, now);
    let at = now + Duration::from_millis(100);
    let mute = groups::gain_param(strip, false);
    let control = &mut engines.0.control;
    let revision = control.revision();
    let invalid = request(
        control,
        Request::Set(vec![set(mute, ParamValue::Number(1.0))]),
        at,
    );
    assert!(matches!(invalid, Response::Invalid { .. }), "{invalid:?}");
    let stale = Request::Transaction(Transaction {
        base: Revision(0),
        edits: vec![Edit::SetMember {
            group: lambda_model::GroupRef::Mute(band),
            strip,
            member: false,
        }],
    });
    assert!(matches!(request(control, stale, at), Response::Stale(_)));
    let limit = control.limits.message;
    control.limits.message = 0;
    let refused = request(
        control,
        Request::Set(vec![set(mute, ParamValue::Switch(true))]),
        at,
    );
    assert!(matches!(refused, Response::Rejected(_)), "{refused:?}");
    control.limits.message = limit;
    assert_eq!(control.revision(), revision, "nothing committed");
    for engine in [&engines.0, &engines.1] {
        assert!(held(&engine.control, strip, at));
    }
}

/// The hold rule reads the change as it commits, after gang fan-out: a
/// ganged mate's mute mutes the held strip at once, on both engines.
#[test]
fn a_ganged_mates_mute_ends_the_hold() {
    let now = Instant::now();
    let (mut show, id, strip, _) = held_fixture();
    let other = channel("Mate");
    let mate_id = other.id;
    show.channels.push(other);
    let StripRef::Channel(vox) = strip else {
        unreachable!("a channel")
    };
    show.gangs.push(lambda_model::Gang {
        id: lambda_model::GangId::generate(),
        name: "Vocals".into(),
        colour: lambda_model::Colour::default(),
        members: vec![vox, mate_id],
        links: lambda_model::LinkSet::FADER_MUTE,
        suspended: false,
    });
    let mut engines = pair(show);
    recall_on(&mut engines, id, now);
    let at = now + Duration::from_millis(100);
    let start = engines.0.control.revision();
    let mate_mute = ParamRef::Channel(mate_id, ChannelParam::Mute);
    let on = Request::Set(vec![set(mate_mute, ParamValue::Switch(true))]);
    assert!(matches!(
        request(&mut engines.0.control, on, at),
        Response::Committed(_)
    ));
    follow_deltas(&engines.0.control, &mut engines.1.control, start, at);
    let mute = groups::gain_param(strip, false);
    for engine in [&engines.0, &engines.1] {
        assert!(!held(&engine.control, strip, at));
        assert_eq!(
            waiting(&engine.control, mute),
            Some(ParamValue::Switch(true))
        );
    }
}

/// Removing the group that mutes a held strip, and taking a held strip out
/// of the solo safe set while solo in place mutes the others, change what
/// mutes it: each ends the hold on both engines.
#[test]
fn removing_its_group_or_its_solo_safe_ends_a_hold() {
    let now = Instant::now();
    let at = now + Duration::from_millis(100);
    let (mut show, id, strip, band) = held_fixture();
    let talk = channel("Talk");
    let talk_id = talk.id;
    show.channels.push(talk);
    show.channels[0].solo_safe = true;
    let StripRef::Channel(vox) = strip else {
        unreachable!("a channel")
    };
    let edits = [
        Edit::RemoveGroup(lambda_model::GroupRef::Mute(band)),
        Edit::SetSoloSafe {
            channel: vox,
            safe: false,
        },
    ];
    for edit in edits {
        let mut engines = pair(show.clone());
        let control = &mut engines.0.control;
        let sip = ParamRef::cue_param(CueId::A, lambda_model::CueParam::SoloInPlace);
        request(
            control,
            Request::Set(vec![set(sip, ParamValue::Switch(true))]),
            now,
        );
        let solo = ParamRef::solo(CueId::A, StripRef::Channel(talk_id));
        let pfl = ParamValue::Solo(lambda_model::Solo::Pfl);
        request(control, Request::Set(vec![set(solo, pfl)]), now);
        follow_deltas(&engines.0.control, &mut engines.1.control, Revision(0), now);
        recall_on(&mut engines, id, now);
        assert!(held(&engines.0.control, strip, now), "{edit:?}");
        let base = engines.0.control.revision();
        let change = Request::Transaction(Transaction {
            base,
            edits: vec![edit.clone()],
        });
        let response = request(&mut engines.0.control, change, at);
        assert!(matches!(response, Response::Accepted(_)), "{response:?}");
        follow_deltas(&engines.0.control, &mut engines.1.control, base, at);
        for engine in [&engines.0, &engines.1] {
            assert!(!held(&engine.control, strip, at), "{edit:?}");
        }
    }
}

/// A scene action that mutes a held strip acts at once, on both engines.
#[test]
fn a_scene_actions_mute_on_a_held_strip_acts_at_once() {
    let now = Instant::now();
    let (mut show, id, strip, _) = held_fixture();
    let mute = groups::gain_param(strip, false);
    show.scenes[0].actions = vec![lambda_model::SoftKeyAction::Control(
        lambda_model::MidiAction::SetTo {
            target: mute,
            value: ParamValue::Switch(true),
        },
    )];
    let mut engines = pair(show);
    recall_on(&mut engines, id, now);
    for engine in [&engines.0, &engines.1] {
        assert!(!held(&engine.control, strip, now));
        assert_eq!(
            waiting(&engine.control, mute),
            Some(ParamValue::Switch(true))
        );
    }
}

/// A structural edit during a ramped recall builds a plan that starts from
/// the acting state: the held mute and the gliding fader.
#[test]
fn a_new_plan_during_a_ramp_keeps_the_holds_and_glides() {
    let now = Instant::now();
    let (show, id, strip, _) = held_fixture();
    let mut engines = pair(show);
    recall_on(&mut engines, id, now);
    let at = now + Duration::from_millis(500);
    let control = &mut engines.0.control;
    let plans = control.plans.len();
    let add = Request::Transaction(Transaction {
        base: control.revision(),
        edits: vec![Edit::AddChannel {
            channel: channel("New"),
            at: 1,
        }],
    });
    assert!(matches!(request(control, add, at), Response::Accepted(_)));
    assert_eq!(control.plans.len(), plans + 1, "a new plan");
    let plan = control.plans.back().unwrap();
    let mute = groups::gain_param(strip, false);
    let fader = groups::gain_param(strip, true);
    assert_eq!(plan.installed_value(&mute), Some(ParamValue::Switch(false)));
    assert_eq!(plan.installed_value(&fader), Some(ParamValue::Number(-5.0)));
}

/// An engine that starts to follow halfway through a ramped recall plays
/// the held mute and the gliding fader at once.
#[test]
fn a_follower_that_subscribes_during_a_ramp_plays_the_holds_at_once() {
    let now = Instant::now();
    let (show, id, strip, _) = held_fixture();
    let (mut leader, mut follower) = pair(show);
    scene(&mut leader.control, SceneRequest::Recall(id), now);
    let at = now + Duration::from_millis(500);
    let subscribe = Request::Subscribe(Subscribe {
        state: StateMode::Snapshot,
        ..Subscribe::default()
    });
    let Response::Subscribed(Subscribed {
        snapshot: Some(snapshot),
        recall: Some(recall),
        ..
    }) = (leader.control).handle(Origin::Client(ClientId(1)), subscribe, at, &mut vec![])
    else {
        panic!("a snapshot with the recall state");
    };
    carry(&leader.control, &mut follower.control, recall);
    let control = &mut follower.control;
    control.follow(Change::Show(snapshot), Some((recall, at)), at, &mut vec![]);
    let mute = groups::gain_param(strip, false);
    let fader = groups::gain_param(strip, true);
    // The plan installs with them, from its first block.
    let plan = control.plans.back().unwrap();
    assert_eq!(plan.installed_value(&mute), Some(ParamValue::Switch(false)));
    assert_eq!(plan.installed_value(&fader), Some(ParamValue::Number(-5.0)));
}

/// A Save as during a ramped recall commits a whole show; it names the
/// recall state, so the engine that follows keeps the end.
#[test]
fn a_save_as_during_a_ramp_keeps_the_followers_recall() {
    let test = crate::store::test_support::TestStore::new();
    let now = Instant::now();
    let (show, id, mute) = ramp_fixture();
    let mut leader = start(config(8, Some(test.store.clone())), show.clone(), ()).unwrap();
    let mut follower = engine(show, 8);
    follower.control.set_following(true);
    let start = leader.control.revision();
    scene(&mut leader.control, SceneRequest::Recall(id), now);
    let at = now + Duration::from_secs(2);
    let save_as = Request::Show(ShowRequest::SaveAs {
        name: "Copy".into(),
    });
    assert!(matches!(
        request(&mut leader.control, save_as, at),
        Response::Committed(_)
    ));
    follow_deltas(&leader.control, &mut follower.control, start, at);
    let control = &mut follower.control;
    control.set_following(false);
    control.tick(now + Duration::from_secs(10), &mut vec![]);
    assert_eq!(switch(control, mute), ParamValue::Switch(false), "the end");
}

/// Two recall ends due in one tick commit one at a time, and the delta of
/// the first names the second as still to come: an engine that takes over
/// between them applies the second.
#[test]
fn two_ends_in_one_tick_each_name_what_is_still_to_come() {
    let now = Instant::now();
    let mut show = empty_show();
    show.channels.extend([channel("One"), channel("Two")]);
    let ramp = Ramp::from_ms(1_000).unwrap();
    let mut ids = Vec::new();
    for at in 0..2 {
        let strip = StripRef::Channel(show.channels[at].id);
        let scope = RecallScope(vec![ScopeRule {
            strips: StripSet::Only(vec![strip]),
            groups: GroupSet::EMPTY.with(ParamGroup::FaderMute),
        }]);
        let id = SceneId::generate();
        let number = u16::try_from(at + 1).unwrap();
        let stored = show.capture_scene(id, number, "", ramp, scope).unwrap();
        show.scenes.push(stored);
        ids.push(id);
    }
    for channel in &mut show.channels {
        channel.mute = true;
    }
    let mutes: Vec<ParamRef> = (show.channels.iter())
        .map(|channel| ParamRef::Channel(channel.id, ChannelParam::Mute))
        .collect();
    let (mut leader, mut follower) = pair(show);
    for id in ids {
        scene(&mut leader.control, SceneRequest::Recall(id), now);
    }
    let before_ends = leader.control.revision();
    follow_deltas(&leader.control, &mut follower.control, Revision(0), now);
    leader.control.tick(now + ramp_length(ramp), &mut vec![]);
    let ends = leader.control.history.since(before_ends).unwrap();
    assert_eq!(ends.len(), 2, "one delta per end");
    let first = ends[0].recall.expect("the end names the recall state");
    let bytes = leader.control.state(&first.hash).unwrap();
    let state: lambda_protocol::RecallState = lambda_model::cbor::decode(bytes).unwrap();
    assert_eq!(state.ends.len(), 1, "the second end is still to come");

    // A takeover after the first end only.
    carry(&leader.control, &mut follower.control, first);
    let change = ends[0].change.clone();
    let at = now + ramp_length(ramp);
    follower
        .control
        .follow(change, Some((first, at)), at, &mut vec![]);
    follower.control.set_following(false);
    follower.control.tick(at, &mut vec![]);
    for mute in mutes {
        assert_eq!(switch(&follower.control, mute), ParamValue::Switch(false));
    }
}

fn ramp_length(ramp: Ramp) -> Duration {
    Duration::from_millis(u64::from(ramp.ms()))
}

/// The recall state goes by reference, so the delta of a full recall of a
/// 128-channel, 48-bus show fits a message whose limit is just its own
/// size, and an engine that follows gets it all.
#[test]
fn a_full_recall_at_the_message_limit_still_syncs_a_follower() {
    let now = Instant::now();
    let mut show = large_show(128, 48);
    let scope = RecallScope::everything();
    let id = SceneId::generate();
    let ramp = Ramp::from_ms(1_000).unwrap();
    let stored = show.capture_scene(id, 1, "Full", ramp, scope).unwrap();
    show.scenes.push(stored);
    // Every fader, send level and mute differs from the scene.
    for channel in &mut show.channels {
        channel.fader_db = -20.0;
        channel.mute = true;
        for send in &mut channel.sends {
            send.level_db = -30.0;
        }
    }
    let measure = |show: &Show| {
        let mut probe = engine(show.clone(), 8);
        let start = probe.control.revision();
        scene(&mut probe.control, SceneRequest::Recall(id), now);
        let delta = probe.control.history.since(start).unwrap().remove(0);
        let reference = delta.recall.unwrap();
        (
            lambda_model::cbor::encoded_len(&delta.change),
            reference.size,
        )
    };
    let (change, state) = measure(&show);
    eprintln!("full recall: change {change} bytes, recall state {state} bytes");
    // The limit is what the recall needs, to the byte: the show after it at
    // its wide length, or its delta, with the envelope and the reference.
    let mut leader = engine(show.clone(), 8);
    leader.control.limits.message = 0;
    let Response::Rejected(rejected) = scene(&mut leader.control, SceneRequest::Recall(id), now)
    else {
        panic!("refused at no room");
    };
    let needed = usize::try_from(rejected.reasons[0].needed).unwrap();
    assert!(
        needed < change + state as usize,
        "the state is not in the message"
    );
    leader.control.limits.message = needed;
    let mut follower = engine(show, 8);
    follower.control.set_following(true);
    let start = leader.control.revision();
    let response = scene(&mut leader.control, SceneRequest::Recall(id), now);
    assert!(matches!(response, Response::Committed(_)), "{response:?}");
    for delta in leader.control.history.since(start).unwrap() {
        let message = EngineMessage::Delta(delta);
        let len = lambda_model::cbor::encoded_len(&message);
        assert!(len <= leader.control.limits.message, "{len} bytes");
    }
    follow_deltas(&leader.control, &mut follower.control, start, now);
    assert_eq!(follower.control.show(), leader.control.show());
    assert_eq!(
        follower.control.recall_state(now, false),
        leader.control.recall_state(now, false)
    );
}

/// "all channels to B" is one request that the engine decides when it
/// commits. During a virtual soundcheck it changes nothing and says why;
/// after Return to live it switches the channels with a B patch that do not
/// stay live.
#[test]
fn all_sources_is_decided_by_the_engine() {
    use SourceSide::{A, B};
    let (show, _) = soundcheck_show();
    let mut engine = engine(show, 8);
    let now = Instant::now();
    let control = &mut engine.control;
    start_soundcheck(control, now);
    let during = sources(control);
    let revision = control.revision();
    assert_eq!(
        request(control, Request::AllSources(A), now),
        Response::Failed(Failure::Soundcheck)
    );
    assert_eq!(sources(control), during);
    assert_eq!(control.revision(), revision);
    request(control, Request::Soundcheck(false, Vec::new()), now);
    request(control, Request::AllSources(B), now);
    assert_eq!(
        sources(control),
        [B, B, B, A, A],
        "Talk stays live; Host has no B"
    );
}

/// A load during a ramped recall installs the loaded show's own values,
/// also for a strip ID that both shows have: no hold or glide of the show
/// before reaches the new plan.
#[test]
fn a_load_during_a_ramp_installs_the_loaded_values() {
    let now = Instant::now();
    let (show, id, strip, _) = held_fixture();
    let mut loaded = show.clone();
    loaded.channels[0].mute = true;
    let mut engine = engine(show, 8);
    let control = &mut engine.control;
    scene(control, SceneRequest::Recall(id), now);
    let at = now + Duration::from_millis(500);
    assert!(held(control, strip, at));
    let response = control.install_show(loaded, None, at, &mut vec![]);
    assert!(matches!(response, Response::Committed(_)), "{response:?}");
    let plan = control.plans.back().unwrap();
    let mute = groups::gain_param(strip, false);
    let fader = groups::gain_param(strip, true);
    assert_eq!(plan.installed_value(&mute), Some(ParamValue::Switch(true)));
    assert_eq!(plan.installed_value(&fader), Some(ParamValue::Number(0.0)));
    assert!(!held(control, strip, at));
}

/// A followed change that the follower refuses leaves its recall state and
/// the values that wait for its plan as they were.
#[test]
fn a_refused_followed_change_keeps_the_followers_recall() {
    let now = Instant::now();
    let (show, id, strip, _) = held_fixture();
    let mut engines = pair(show);
    recall_on(&mut engines, id, now);
    let at = now + Duration::from_millis(100);
    let start = engines.0.control.revision();
    scene(&mut engines.0.control, SceneRequest::Undo, at);
    let follower = &mut engines.1.control;
    let (state, records) = (follower.recall_state(at, false), follower.waiting.clone());
    follower.limits.message = 0;
    for delta in engines.0.control.history.since(start).unwrap() {
        let reference = delta.recall.expect("an undo names the recall state");
        carry(&engines.0.control, follower, reference);
        let response = follower.follow(delta.change, Some((reference, at)), at, &mut vec![]);
        assert!(matches!(response, Response::Rejected(_)), "{response:?}");
    }
    assert_eq!(follower.recall_state(at, false), state);
    assert_eq!(follower.waiting, records);
    assert!(held(follower, strip, at));
}

/// A second recall ends the holds of the first on the leader; the follower,
/// which takes the new state, sends the strip's acting mute too, so no hold
/// stays there.
#[test]
fn a_second_recall_leaves_no_stale_hold_on_the_follower() {
    let now = Instant::now();
    let (mut show, id, strip, _) = held_fixture();
    let other = channel("Other");
    let fader = ParamRef::Channel(other.id, ChannelParam::Fader);
    show.channels.push(other);
    let second = scene_of(
        &mut show,
        vec![lambda_model::Setting {
            target: fader,
            value: ParamValue::Number(-6.0),
        }],
        Ramp::from_ms(1_000).unwrap(),
    );
    let second_id = second.id;
    show.scenes.push(Scene {
        number: 2,
        ..second
    });
    let mut engines = pair(show);
    recall_on(&mut engines, id, now);
    let at = now + Duration::from_millis(100);
    recall_on(&mut engines, second_id, at);
    let mute = groups::gain_param(strip, false);
    for engine in [&engines.0, &engines.1] {
        assert!(!held(&engine.control, strip, at));
        assert_eq!(
            waiting(&engine.control, mute),
            Some(ParamValue::Switch(true))
        );
    }
}

/// A cut scene stored with a microphone open and the action "mute it"
/// commits its action in the recall's own change: no delta ever opens the
/// microphone, also on a second recall.
#[test]
fn a_scene_action_commits_with_its_recall() {
    let now = Instant::now();
    let mut show = show_with_channel(channel("Mic"));
    let mute = ParamRef::Channel(show.channels[0].id, ChannelParam::Mute);
    let open = lambda_model::Setting {
        target: mute,
        value: ParamValue::Switch(false),
    };
    let mut stored = scene_of(&mut show, vec![open], Ramp::ZERO);
    stored.actions = vec![lambda_model::SoftKeyAction::Control(
        lambda_model::MidiAction::SetTo {
            target: mute,
            value: ParamValue::Switch(true),
        },
    )];
    let id = stored.id;
    show.scenes.push(stored);
    show.channels[0].mute = true;
    let mut engine = engine(show, 32);
    let control = &mut engine.control;
    for _ in 0..2 {
        scene(control, SceneRequest::Recall(id), now);
    }
    let opens = |sets: &[ParamSet]| {
        sets.iter()
            .any(|set| set.target == mute && set.value == open.value)
    };
    for delta in control.history.since(Revision(0)).unwrap() {
        let opened = match &delta.change {
            Change::Sets(sets) | Change::Combined { sets, .. } => opens(sets),
            Change::Edits(_) | Change::Show(_) => false,
        };
        assert!(!opened, "{delta:?}");
    }
    assert_eq!(switch(control, mute), ParamValue::Switch(true));
}

/// The operator's hand wins over a glide. A fader pulled to Off during a
/// membership glide is at Off in the plan at once, on both engines.
#[test]
fn a_fader_set_during_a_glide_ends_the_glide() {
    let now = Instant::now();
    let (show, id, strip, _) = held_fixture();
    let mut engines = pair(show);
    recall_on(&mut engines, id, now);
    let at = now + Duration::from_millis(100);
    let start = engines.0.control.revision();
    let fader = groups::gain_param(strip, true);
    let off = Request::Set(vec![set(fader, ParamValue::Number(f32::NEG_INFINITY))]);
    assert!(matches!(
        request(&mut engines.0.control, off, at),
        Response::Committed(_)
    ));
    follow_deltas(&engines.0.control, &mut engines.1.control, start, at);
    for engine in [&engines.0, &engines.1] {
        let value = waiting(&engine.control, fader);
        assert_eq!(value, Some(ParamValue::Number(f32::NEG_INFINITY)));
    }
}

/// A cut recall during a glide cuts: the strip's fader goes to its new
/// acting value at once.
#[test]
fn a_cut_recall_during_a_glide_cuts() {
    let now = Instant::now();
    let (mut show, id, strip, _) = held_fixture();
    let fader = groups::gain_param(strip, true);
    let cut = scene_of(
        &mut show,
        vec![lambda_model::Setting {
            target: fader,
            value: ParamValue::Number(-20.0),
        }],
        Ramp::ZERO,
    );
    let cut_id = cut.id;
    show.scenes.push(Scene { number: 2, ..cut });
    let mut engines = pair(show);
    recall_on(&mut engines, id, now);
    let at = now + Duration::from_millis(100);
    recall_on(&mut engines, cut_id, at);
    for engine in [&engines.0, &engines.1] {
        // -20 dB with the Low DCA at -10 dB.
        assert_eq!(
            waiting(&engine.control, fader),
            Some(ParamValue::Number(-30.0))
        );
    }
}

/// A second recall keeps a strip held open with the same mute but another
/// owner (it moves from one mute group that turns off to another). The
/// follower takes the new hold's basis from the show after that commit, so
/// it keeps the hold as the leader does.
#[test]
fn a_follower_keeps_a_hold_that_a_second_recall_owns_again() {
    use lambda_model::{MuteGroup, MuteGroupId};

    let now = Instant::now();
    let mut show = show_with_channel(channel("Vox"));
    let strip = StripRef::Channel(show.channels[0].id);
    let (band, other) = (MuteGroupId::generate(), MuteGroupId::generate());
    show.mute_groups = vec![MuteGroup::new(band, "Band"), MuteGroup::new(other, "Other")];
    let scope = RecallScope(vec![ScopeRule {
        strips: StripSet::All,
        groups: GroupSet::EMPTY
            .with(ParamGroup::Groups)
            .with(ParamGroup::Membership),
    }]);
    let ramp = Ramp::from_ms(1_000).unwrap();
    let mut ids = Vec::new();
    for (number, (member, off)) in [(band, band), (other, other)].into_iter().enumerate() {
        let mut stored = show.clone();
        for group in &mut stored.mute_groups {
            group.on = group.id != off;
            group.members = if group.id == member {
                vec![strip]
            } else {
                vec![]
            };
        }
        let id = SceneId::generate();
        let number = u16::try_from(number + 1).unwrap();
        let scene = stored
            .capture_scene(id, number, "", ramp, scope.clone())
            .unwrap();
        show.scene_data = stored.scene_data;
        show.scenes.push(scene);
        ids.push(id);
    }
    for group in &mut show.mute_groups {
        group.on = true;
    }
    let mut engines = pair(show);
    recall_on(&mut engines, ids[0], now);
    let at = now + Duration::from_millis(100);
    recall_on(&mut engines, ids[1], at);
    for engine in [&engines.0, &engines.1] {
        let groups = engine
            .control
            .show()
            .member_setting(strip)
            .unwrap()
            .mute_groups;
        assert_eq!(groups, [other]);
        assert!(held(&engine.control, strip, at));
    }
}

/// A scene's action gets what a client's set gets: its mute of a ganged
/// channel mutes the mate, and its solo in "One solo" mode clears the other
/// solo.
#[test]
fn a_scene_action_fans_out_as_a_clients_set() {
    let now = Instant::now();
    let mut show = show_with_channel(channel("Vox"));
    let mate = channel("Mate");
    let (vox, mate_id) = (show.channels[0].id, mate.id);
    show.channels.push(mate);
    show.gangs.push(lambda_model::Gang {
        id: lambda_model::GangId::generate(),
        name: "Vocals".into(),
        colour: lambda_model::Colour::default(),
        members: vec![vox, mate_id],
        links: lambda_model::LinkSet::FADER_MUTE,
        suspended: false,
    });
    show.cue.solo_mode = lambda_model::SoloMode::Exclusive;
    show.channels[1].solo = lambda_model::Solo::Pfl;
    let fader = ParamRef::Channel(vox, ChannelParam::Fader);
    let mut stored = scene_of(
        &mut show,
        vec![lambda_model::Setting {
            target: fader,
            value: ParamValue::Number(-10.0),
        }],
        Ramp::ZERO,
    );
    let solo = ParamRef::solo(CueId::A, StripRef::Channel(vox));
    stored.actions = [
        (
            ParamRef::Channel(vox, ChannelParam::Mute),
            ParamValue::Switch(true),
        ),
        (solo, ParamValue::Solo(lambda_model::Solo::Pfl)),
    ]
    .map(|(target, value)| {
        lambda_model::SoftKeyAction::Control(lambda_model::MidiAction::SetTo { target, value })
    })
    .to_vec();
    let id = stored.id;
    show.scenes.push(stored);
    let mut engine = engine(show, 8);
    let control = &mut engine.control;
    scene(control, SceneRequest::Recall(id), now);
    let mate_mute = ParamRef::Channel(mate_id, ChannelParam::Mute);
    assert_eq!(
        switch(control, mate_mute),
        ParamValue::Switch(true),
        "the mate"
    );
    let mate_solo = control.show().solo(CueId::A, StripRef::Channel(mate_id));
    assert_eq!(mate_solo, lambda_model::Solo::Off, "one solo");
}

/// An action whose value equals a value that the ramped scene changes at
/// its end applies at the start: the action takes the target.
#[test]
fn an_action_that_matches_a_delayed_scene_value_applies_at_the_start() {
    let now = Instant::now();
    let mut show = show_with_channel(channel("Vox"));
    let source = ParamRef::Channel(show.channels[0].id, ChannelParam::Source);
    let b = ParamValue::Source(SourceSide::B);
    let mut stored = scene_of(
        &mut show,
        vec![lambda_model::Setting {
            target: source,
            value: b,
        }],
        Ramp::from_ms(1_000).unwrap(),
    );
    stored.actions = vec![lambda_model::SoftKeyAction::Control(
        lambda_model::MidiAction::SetTo {
            target: source,
            value: b,
        },
    )];
    let id = stored.id;
    show.scenes.push(stored);
    let mut engine = engine(show, 8);
    let control = &mut engine.control;
    scene(control, SceneRequest::Recall(id), now);
    assert_eq!(switch(control, source), b, "at the start");
    assert!(control.recall_ends.is_empty(), "nothing waits");
}

/// Undo leaves an action's effect, also when the scene stores the action's
/// target too.
#[test]
fn undo_leaves_an_actions_effect() {
    let now = Instant::now();
    let mut show = show_with_channel(channel("Vox"));
    let mute = ParamRef::Channel(show.channels[0].id, ChannelParam::Mute);
    let fader = ParamRef::Channel(show.channels[0].id, ChannelParam::Fader);
    let on = ParamValue::Switch(true);
    let mut stored = scene_of(
        &mut show,
        vec![
            lambda_model::Setting {
                target: mute,
                value: on,
            },
            lambda_model::Setting {
                target: fader,
                value: ParamValue::Number(-10.0),
            },
        ],
        Ramp::ZERO,
    );
    stored.actions = vec![lambda_model::SoftKeyAction::Control(
        lambda_model::MidiAction::SetTo {
            target: mute,
            value: on,
        },
    )];
    let id = stored.id;
    show.scenes.push(stored);
    let mut engine = engine(show, 8);
    let control = &mut engine.control;
    scene(control, SceneRequest::Recall(id), now);
    assert_eq!(switch(control, mute), on);
    scene(control, SceneRequest::Undo, now);
    assert_eq!(fader_db(control), 0.0, "Undo takes the values back");
    assert_eq!(switch(control, mute), on, "and leaves the action");
}

/// Start names the channels that its panel showed. When another client gave
/// a channel a B patch since, the engine's list differs: Start is refused
/// and nothing changes.
#[test]
fn a_soundcheck_start_refuses_a_list_that_changed() {
    let (show, ids) = soundcheck_show();
    let mut engine = engine(show, 8);
    let now = Instant::now();
    let control = &mut engine.control;
    let shown = control.show().soundcheck_preview();
    let host_b = lambda_model::InputPatch {
        channel: ids[4],
        side: SourceSide::B,
        input: lambda_model::IoChannel(1),
    };
    let base = control.revision();
    let patched = request(
        control,
        Request::Transaction(Transaction {
            base,
            edits: vec![Edit::PatchInput(host_b)],
        }),
        now,
    );
    assert!(matches!(patched, Response::Accepted(_)), "{patched:?}");
    let before = sources(control);
    assert_eq!(
        request(control, Request::Soundcheck(true, shown), now),
        Response::Failed(Failure::PatchChanged)
    );
    assert!(!control.show().soundcheck.is_on());
    assert_eq!(sources(control), before);
    // B1: once the mode is on, a second Start with a list that a later
    // Stay live choice made old changes nothing and answers as before.
    let stale = control.show().soundcheck_preview();
    start_soundcheck(control, now);
    let base = control.revision();
    request(
        control,
        Request::Transaction(Transaction {
            base,
            edits: vec![Edit::SetStaysLive {
                channel: ids[0],
                live: true,
            }],
        }),
        now,
    );
    let revision = control.revision();
    assert_eq!(
        request(control, Request::Soundcheck(true, stale), now),
        Response::Committed(revision)
    );
}

/// Vox and Mate, ganged on fader and mute, and a scene with `values`,
/// `ramp` and the one action "Mute Vox".
fn ganged_action(values: &[(usize, ChannelParam, ParamValue)], ramp: Ramp) -> (Show, SceneId) {
    let mut show = show_with_channel(channel("Vox"));
    show.channels.push(channel("Mate"));
    let ids = [show.channels[0].id, show.channels[1].id];
    show.gangs.push(lambda_model::Gang {
        id: lambda_model::GangId::generate(),
        name: "Vocals".into(),
        colour: lambda_model::Colour::default(),
        members: ids.to_vec(),
        links: lambda_model::LinkSet::FADER_MUTE,
        suspended: false,
    });
    let values = (values.iter())
        .map(|&(at, param, value)| lambda_model::Setting {
            target: ParamRef::Channel(ids[at], param),
            value,
        })
        .collect();
    let mut stored = scene_of(&mut show, values, ramp);
    stored.actions = vec![lambda_model::SoftKeyAction::Control(
        lambda_model::MidiAction::SetTo {
            target: ParamRef::Channel(ids[0], ChannelParam::Mute),
            value: ParamValue::Switch(true),
        },
    )];
    let id = stored.id;
    show.scenes.push(stored);
    (show, id)
}

/// An action governs its gang mates too, whatever their values: (a) a
/// ramped scene that opens the muted mate at its end leaves it muted; (b)
/// with Vox muted already, the open mate mutes at the start; (c) Undo of a
/// cut leaves the action's effect on both.
#[test]
fn an_action_governs_its_gang_mates() {
    use ChannelParam::Mute;

    let now = Instant::now();
    let (on, off) = (ParamValue::Switch(true), ParamValue::Switch(false));
    let mute = |control: &EngineControl, at: usize| {
        switch(
            control,
            ParamRef::Channel(control.show().channels[at].id, Mute),
        )
    };
    let ramp = Ramp::from_ms(1_000).unwrap();
    let (mut show, id) = ganged_action(&[(1, Mute, off)], ramp);
    show.channels[1].mute = true;
    let mut a = engine(show, 8);
    scene(&mut a.control, SceneRequest::Recall(id), now);
    a.control.tick(now + Duration::from_secs(1), &mut vec![]);
    assert_eq!(mute(&a.control, 1), on, "(a) the mate stays muted");

    let fader = (0, ChannelParam::Fader, ParamValue::Number(-10.0));
    let (mut show, id) = ganged_action(&[fader], ramp);
    show.channels[0].mute = true;
    let mut b = engine(show, 8);
    scene(&mut b.control, SceneRequest::Recall(id), now);
    assert_eq!(mute(&b.control, 1), on, "(b) the mate mutes at the start");

    let (show, id) = ganged_action(&[(1, Mute, on)], Ramp::ZERO);
    let mut c = engine(show, 8);
    scene(&mut c.control, SceneRequest::Recall(id), now);
    scene(&mut c.control, SceneRequest::Undo, now);
    assert_eq!((mute(&c.control, 0), mute(&c.control, 1)), (on, on), "(c)");
}

/// An action on one channel's source governs that source only: the scene's
/// stored source of another channel still recalls.
#[test]
fn a_source_action_leaves_the_other_stored_sources() {
    let now = Instant::now();
    let mut show = show_with_channel(channel("Vox"));
    show.channels.push(channel("Keys"));
    let sources: Vec<ParamRef> = (show.channels.iter())
        .map(|channel| ParamRef::Channel(channel.id, ChannelParam::Source))
        .collect();
    let b = ParamValue::Source(SourceSide::B);
    let values = (sources.iter())
        .map(|&target| lambda_model::Setting { target, value: b })
        .collect();
    let mut stored = scene_of(&mut show, values, Ramp::ZERO);
    stored.actions = vec![lambda_model::SoftKeyAction::Control(
        lambda_model::MidiAction::SetTo {
            target: sources[0],
            value: b,
        },
    )];
    let id = stored.id;
    show.scenes.push(stored);
    let mut engine = engine(show, 8);
    scene(&mut engine.control, SceneRequest::Recall(id), now);
    for source in sources {
        assert_eq!(switch(&engine.control, source), b);
    }
}

/// A cut during a membership glide ends the glide also when the cut's
/// stored fader and membership hold already (it sets nothing): the plan's
/// fader is at the acting value at once.
#[test]
fn a_cut_that_sets_nothing_still_ends_the_glide() {
    let now = Instant::now();
    let mut show = show_with_channel(channel("Vox"));
    let strip = StripRef::Channel(show.channels[0].id);
    let mut low = lambda_model::Dca::new(lambda_model::DcaId::generate(), "Low");
    low.fader_db = -10.0;
    low.members.push(strip);
    show.dcas = vec![low];
    let scope = RecallScope(vec![ScopeRule {
        strips: StripSet::All,
        groups: GroupSet::EMPTY
            .with(ParamGroup::FaderMute)
            .with(ParamGroup::Membership),
    }]);
    let mut ids = Vec::new();
    for (number, ramp) in [(1, Ramp::from_ms(10_000).unwrap()), (2, Ramp::ZERO)] {
        let id = SceneId::generate();
        let stored = show
            .capture_scene(id, number, "", ramp, scope.clone())
            .unwrap();
        show.scenes.push(stored);
        ids.push(id);
    }
    show.dcas[0].members.clear();
    let mut engine = engine(show, 8);
    let control = &mut engine.control;
    fill_params(control);
    scene(control, SceneRequest::Recall(ids[0]), now);
    scene(
        control,
        SceneRequest::Recall(ids[1]),
        now + Duration::from_secs(1),
    );
    let fader = groups::gain_param(strip, true);
    assert_eq!(waiting(control, fader), Some(ParamValue::Number(-10.0)));
}

/// An action governs what an earlier recall left in flight for its targets:
/// a ten-second recall's pending unmute of a gang mate does not fire after
/// a scene whose action mutes the gang.
#[test]
fn an_action_ends_an_earlier_recalls_pending_end_of_a_gang_mate() {
    use ChannelParam::Mute;

    let now = Instant::now();
    let (mut show, muting) = ganged_action(&[], Ramp::ZERO);
    let mate = ParamRef::Channel(show.channels[1].id, Mute);
    show.channels[1].mute = true;
    let opening = lambda_model::Setting {
        target: mate,
        value: ParamValue::Switch(false),
    };
    let ten = scene_of(&mut show, vec![opening], Ramp::from_ms(10_000).unwrap());
    let ten_id = ten.id;
    show.scenes.push(Scene { number: 2, ..ten });
    let mut engine = engine(show, 8);
    let control = &mut engine.control;
    scene(control, SceneRequest::Recall(ten_id), now);
    scene(
        control,
        SceneRequest::Recall(muting),
        now + Duration::from_secs(1),
    );
    control.tick(now + Duration::from_secs(10), &mut vec![]);
    assert_eq!(
        switch(control, mate),
        ParamValue::Switch(true),
        "still muted"
    );
}

/// A solo action governs its own solo, and the other solos of its cue bus
/// only in "One solo" mode: not the other cue bus.
#[test]
fn a_solo_action_governs_only_its_cue_bus_in_one_solo_mode() {
    let mut show = show_with_channel(channel("Vox"));
    show.channels.push(channel("Keys"));
    let (vox, keys) = (
        StripRef::Channel(show.channels[0].id),
        StripRef::Channel(show.channels[1].id),
    );
    let mut stored = scene_of(&mut show, Vec::new(), Ramp::ZERO);
    stored.actions = vec![lambda_model::SoftKeyAction::Control(
        lambda_model::MidiAction::SetTo {
            target: ParamRef::solo(CueId::A, vox),
            value: ParamValue::Solo(lambda_model::Solo::Pfl),
        },
    )];
    let additive = engine(show.clone(), 8);
    let governed = additive.control.governed(&stored);
    assert!(governed.contains(&ParamRef::solo(CueId::A, vox)));
    assert!(
        !governed.contains(&ParamRef::solo(CueId::A, keys)),
        "additive"
    );
    show.cue.solo_mode = lambda_model::SoloMode::Exclusive;
    let exclusive = engine(show, 8);
    let governed = exclusive.control.governed(&stored);
    assert!(
        governed.contains(&ParamRef::solo(CueId::A, keys)),
        "one solo"
    );
    assert!(
        !governed.contains(&ParamRef::solo(CueId::B, keys)),
        "not Cue B"
    );
}

/// The soundcheck's drop of a waiting source switch writes the recall fault
/// by the one rule: after the host published an earlier fault, the drop
/// starts a new one, and a send failure of the same pass joins it instead
/// of replacing it.
#[test]
fn a_dropped_source_switch_and_an_unsent_message_share_one_notice() {
    use SourceSide::{A, B};
    let (show, ids) = soundcheck_show();
    let mut engine = engine(show, 8);
    let now = Instant::now();
    let control = &mut engine.control;
    let talk = ParamRef::Channel(ids[3], ChannelParam::Source);
    let side = |side| Request::Set(vec![set(talk, ParamValue::Source(side))]);
    request(control, side(B), now);
    let id = SceneId::generate();
    let store = SceneRequest::Store {
        id,
        number: 1,
        name: "Talk on B".into(),
        ramp: Ramp::from_ms(1000).unwrap(),
        scope: RecallScope::everything(),
    };
    scene(control, store, now);
    request(control, side(A), now);
    scene(control, SceneRequest::Recall(id), now);
    let _ = control.publish_recall_fault();
    start_soundcheck(control, now);
    control.note_unsent(id, vec!["MIDI to Lights".into()]);
    let fault = control.publish_recall_fault().expect("one notice");
    let targets: Vec<ParamRef> = fault.sets.iter().map(|set| set.target).collect();
    assert_eq!((targets, fault.unsent.len()), (vec![talk], 1));
}

/// A joined recall fault names the scene of its sets: the newer scene's
/// sets replace those of another scene, and the unsent words of both stay.
#[test]
fn a_joined_recall_fault_names_the_scene_of_its_sets() {
    let mut engine = engine(show_with_channel(channel("Vox")), 8);
    let control = &mut engine.control;
    let mute = ParamRef::Channel(control.show().channels[0].id, ChannelParam::Mute);
    let (a, b) = (SceneId::generate(), SceneId::generate());
    let fault = |scene, value, unsent: &str| lambda_protocol::RecallFault {
        scene: Some(scene),
        sets: vec![set(mute, ParamValue::Switch(value))],
        unsent: vec![unsent.into()],
    };
    control.record_fault(fault(a, true, "OSC to Video"));
    control.record_fault(fault(b, false, "MIDI to Lights"));
    let joined = control.publish_recall_fault().unwrap();
    assert_eq!(joined.scene, Some(b));
    assert_eq!(joined.sets, [set(mute, ParamValue::Switch(false))]);
    assert_eq!(joined.unsent.len(), 2);
}

/// Start names the B source of each channel that its panel showed. When
/// another client moves Kick's B patch to another input under the open
/// panel, the channels are the same but Start is refused.
#[test]
fn a_soundcheck_start_refuses_a_moved_b_source() {
    let (show, ids) = soundcheck_show();
    let mut engine = engine(show, 8);
    let now = Instant::now();
    let control = &mut engine.control;
    let shown = control.show().soundcheck_preview();
    let base = control.revision();
    let moved = request(
        control,
        Request::Transaction(Transaction {
            base,
            edits: vec![Edit::PatchInput(lambda_model::InputPatch {
                channel: ids[0],
                side: SourceSide::B,
                input: lambda_model::IoChannel(0),
            })],
        }),
        now,
    );
    assert!(matches!(moved, Response::Accepted(_)), "{moved:?}");
    assert_eq!(
        request(control, Request::Soundcheck(true, shown), now),
        Response::Failed(Failure::PatchChanged)
    );
    assert!(!control.show().soundcheck.is_on());
}

/// Start names how many inputs each B source takes. When another client
/// makes Kick stereo under the open panel, its first B input is the same
/// but it takes two: Start is refused.
#[test]
fn a_soundcheck_start_refuses_a_channel_made_stereo() {
    let (mut show, ids) = soundcheck_show();
    // Kick's B on the first input, so that a stereo Kick fits the device.
    for patch in &mut show.patch.inputs {
        if patch.channel == ids[0] {
            patch.input = lambda_model::IoChannel(0);
        }
    }
    let mut engine = engine(show, 8);
    let now = Instant::now();
    let control = &mut engine.control;
    let shown = control.show().soundcheck_preview();
    let base = control.revision();
    let wider = request(
        control,
        Request::Transaction(Transaction {
            base,
            edits: vec![Edit::SetWidth {
                strip: StripRef::Channel(ids[0]),
                width: Width::Stereo,
            }],
        }),
        now,
    );
    assert!(matches!(wider, Response::Accepted(_)), "{wider:?}");
    assert_eq!(
        request(control, Request::Soundcheck(true, shown), now),
        Response::Failed(Failure::PatchChanged)
    );
    assert!(!control.show().soundcheck.is_on());
}

/// No recall changes a recall-safe control, and nor does a scene action:
/// "Mute Vox" mutes Vox, but its gang fan-out leaves the mate, which is
/// safe for Fader/Mute, as it was.
#[test]
fn a_scene_action_leaves_a_recall_safe_control() {
    let now = Instant::now();
    let (mut show, id) = ganged_action(&[], Ramp::ZERO);
    let mate = StripRef::Channel(show.channels[1].id);
    show.safes = RecallScope(vec![ScopeRule {
        strips: StripSet::Only(vec![mate]),
        groups: GroupSet::EMPTY.with(ParamGroup::FaderMute),
    }]);
    let mutes = [0, 1].map(|at| ParamRef::Channel(show.channels[at].id, ChannelParam::Mute));
    let mut engine = engine(show, 8);
    let control = &mut engine.control;
    scene(control, SceneRequest::Recall(id), now);
    assert_eq!(switch(control, mutes[0]), ParamValue::Switch(true));
    assert_eq!(switch(control, mutes[1]), ParamValue::Switch(false), "safe");
}

/// A recall clears only a recall fault that the host has shown: an unsent
/// message of the scene before stays for the operator.
#[test]
fn a_recall_keeps_an_unpublished_recall_fault() {
    let now = Instant::now();
    let (show, _, [one, two, _]) = pointer_fixture(Ramp::ZERO);
    let mut engine = engine(show, 8);
    let control = &mut engine.control;
    scene(control, SceneRequest::Recall(one), now);
    control.note_unsent(one, vec!["MIDI to Lights".into()]);
    scene(control, SceneRequest::Recall(two), now);
    let fault = control.publish_recall_fault().expect("still there");
    assert_eq!(fault.unsent.len(), 1);
}

/// What a scene's action sets is the scene's. With solo in place armed, a
/// client solos Vox, then a scene's action solos Vox too: when the client
/// goes, Vox stays soloed.
#[test]
fn a_solo_that_a_scene_action_set_outlives_the_client() {
    let now = Instant::now();
    let mut show = show_with_channel(channel("Vox"));
    show.channels.push(channel("Keys"));
    let vox = StripRef::Channel(show.channels[0].id);
    let solo = ParamRef::solo(CueId::A, vox);
    let pfl = ParamValue::Solo(lambda_model::Solo::Pfl);
    let mut stored = scene_of(&mut show, Vec::new(), Ramp::ZERO);
    stored.actions = vec![lambda_model::SoftKeyAction::Control(
        lambda_model::MidiAction::SetTo {
            target: solo,
            value: pfl,
        },
    )];
    let id = stored.id;
    show.scenes.push(stored);
    let mut engine = engine(show, 8);
    let control = &mut engine.control;
    let sip = ParamRef::cue_param(CueId::A, lambda_model::CueParam::SoloInPlace);
    request(
        control,
        Request::Set(vec![set(sip, ParamValue::Switch(true))]),
        now,
    );
    let client = Origin::Client(ClientId(7));
    control.handle(client, Request::Set(vec![set(solo, pfl)]), now, &mut vec![]);
    scene(control, SceneRequest::Recall(id), now);
    control.disconnect(ClientId(7));
    control.tick(now, &mut vec![]);
    assert_eq!(control.show().solo(CueId::A, vox), lambda_model::Solo::Pfl);
}

/// An operator's DCA membership edit of a gliding strip ends its glide: the
/// fader goes to its new acting value at once.
#[test]
fn a_membership_edit_ends_a_glide() {
    let now = Instant::now();
    let (mut show, id, strip, _) = held_fixture();
    let mut down = lambda_model::Dca::new(lambda_model::DcaId::generate(), "Down");
    down.fader_db = -20.0;
    let down_id = down.id;
    show.dcas.push(down);
    let mut engines = pair(show);
    recall_on(&mut engines, id, now);
    let control = &mut engines.0.control;
    let into = Request::Transaction(Transaction {
        base: control.revision(),
        edits: vec![Edit::SetMember {
            group: lambda_model::GroupRef::Dca(down_id),
            strip,
            member: true,
        }],
    });
    let at = now + Duration::from_millis(100);
    assert!(matches!(request(control, into, at), Response::Accepted(_)));
    // 0 dB with Low at -10 dB and Down at -20 dB.
    let fader = groups::gain_param(strip, true);
    assert_eq!(waiting(control, fader), Some(ParamValue::Number(-30.0)));
}

/// A glide belongs to the recall that started it. A second, shorter ramped
/// recall that sets the gliding strip's fader starts the glide again from
/// where it is, so at the end of the second ramp the fader is at its acting
/// value, not still blending.
#[test]
fn a_later_recall_of_a_gliding_strips_level_ends_with_its_own_ramp() {
    let now = Instant::now();
    let (mut show, id, strip, _) = held_fixture();
    let fader = groups::gain_param(strip, true);
    let second = scene_of(
        &mut show,
        vec![lambda_model::Setting {
            target: fader,
            value: ParamValue::Number(-6.0),
        }],
        Ramp::from_ms(1_000).unwrap(),
    );
    let second_id = second.id;
    show.scenes.push(Scene {
        number: 2,
        ..second
    });
    show.scenes[0].ramp = Ramp::from_ms(10_000).unwrap();
    let mut engines = pair(show);
    recall_on(&mut engines, id, now);
    let at = now + Duration::from_secs(1);
    recall_on(&mut engines, second_id, at);
    let control = &mut engines.0.control;
    control.tick(at + Duration::from_secs(1), &mut vec![]);
    // -6 dB with the Low DCA at -10 dB.
    assert_eq!(waiting(control, fader), Some(ParamValue::Number(-16.0)));
}

/// Removing a DCA ends the glides of its members only: removing an empty
/// DCA leaves a running glide.
#[test]
fn removing_an_empty_dca_keeps_a_glide() {
    let now = Instant::now();
    let (mut show, id, strip, _) = held_fixture();
    let empty = lambda_model::Dca::new(lambda_model::DcaId::generate(), "Empty");
    let empty_id = empty.id;
    show.dcas.push(empty);
    let mut engine = engine(show, 8);
    let control = &mut engine.control;
    scene(control, SceneRequest::Recall(id), now);
    let remove = Request::Transaction(Transaction {
        base: control.revision(),
        edits: vec![Edit::RemoveGroup(lambda_model::GroupRef::Dca(empty_id))],
    });
    let at = now + Duration::from_millis(100);
    assert!(matches!(
        request(control, remove, at),
        Response::Accepted(_)
    ));
    assert!(control.glides.faders().any(|gliding| gliding == strip));
}

/// A later ramped recall that stores a gliding strip's fader at the value
/// it has (so it sets nothing for it) still starts the glide again over its
/// own ramp.
#[test]
fn a_later_recall_that_stores_the_same_level_restarts_the_glide() {
    let now = Instant::now();
    let (mut show, id, strip, _) = held_fixture();
    let fader = groups::gain_param(strip, true);
    let second = scene_of(
        &mut show,
        vec![lambda_model::Setting {
            target: fader,
            value: ParamValue::Number(0.0),
        }],
        Ramp::from_ms(1_000).unwrap(),
    );
    let second_id = second.id;
    show.scenes.push(Scene {
        number: 2,
        ..second
    });
    show.scenes[0].ramp = Ramp::from_ms(10_000).unwrap();
    let mut engine = engine(show, 8);
    let control = &mut engine.control;
    fill_params(control);
    scene(control, SceneRequest::Recall(id), now);
    let at = now + Duration::from_secs(1);
    scene(control, SceneRequest::Recall(second_id), at);
    control.tick(at + Duration::from_secs(1), &mut vec![]);
    // 0 dB with the Low DCA at -10 dB, at the end of the second ramp.
    assert_eq!(waiting(control, fader), Some(ParamValue::Number(-10.0)));
}

/// An action on a recall-safe control does nothing, with its gang fan-out:
/// the scene's own stored value of the mate still recalls.
#[test]
fn an_action_on_a_safe_control_leaves_its_gang_mate_to_the_scene() {
    use ChannelParam::Mute;

    let now = Instant::now();
    let (mut show, id) = ganged_action(&[(1, Mute, ParamValue::Switch(false))], Ramp::ZERO);
    show.channels[1].mute = true;
    let vox = StripRef::Channel(show.channels[0].id);
    show.safes = RecallScope(vec![ScopeRule {
        strips: StripSet::Only(vec![vox]),
        groups: GroupSet::EMPTY.with(ParamGroup::FaderMute),
    }]);
    let mutes = [0, 1].map(|at| ParamRef::Channel(show.channels[at].id, Mute));
    let mut engine = engine(show, 8);
    let control = &mut engine.control;
    scene(control, SceneRequest::Recall(id), now);
    assert_eq!(switch(control, mutes[0]), ParamValue::Switch(false), "safe");
    assert_eq!(
        switch(control, mutes[1]),
        ParamValue::Switch(false),
        "stored"
    );
}
