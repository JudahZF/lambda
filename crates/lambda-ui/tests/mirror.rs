//! The state mirror against the fake engine: it stays equal to the engine's
//! show through every kind of change, resynchronises after a gap, a
//! reconnect and a restart (keeping the host report), and records
//! rejections with the objects they name.

mod support;

use lambda_model::{
    Change, ChannelParam, Edit, FxKind, InsertSlot, ObjectRef, ParamRef, ParamSet, ParamValue,
    Show, StripRef,
};
use lambda_protocol::{Delta, EngineMessage, Limit, Request, Revision};
use lambda_ui::edits::{NewChannels, add_channels, create_fx};
use lambda_ui::fake::cost;
use lambda_ui::{FakeLink, LinkState, Notice, Session};
use support::{KEYS, KICK, VOCAL, VOX, demo_show};

/// Pumps until the link is quiet: hello, subscription and the meter
/// subscription take a few round trips.
fn settle(session: &mut Session) {
    for _ in 0..4 {
        session.pump(0.0);
    }
}

fn assert_synced(session: &Session, fake: &FakeLink) {
    let mirror = session.mirror();
    assert_eq!(mirror.show(), Some(&fake.show()), "the show copies differ");
    assert_eq!(mirror.revision(), fake.revision());
    assert!(mirror.is_live());
}

fn set(target: ParamRef, value: ParamValue) -> Request {
    Request::Set(vec![ParamSet {
        target,
        value,
        ramp: None,
    }])
}

/// The mirror's show equals the engine's after this client's transactions
/// and sets, another client's changes and a show load; and it equals a
/// model that replays the same deltas from the first snapshot.
#[test]
fn mirror_equals_a_model_that_applies_the_same_deltas() {
    let initial = demo_show();
    let fake = FakeLink::new(initial.clone());
    let mut session = Session::new(Box::new(fake.clone()), None);
    settle(&mut session);
    assert_synced(&session, &fake);

    let form = NewChannels {
        count: 2,
        template: Some(VOCAL),
        ..NewChannels::default()
    };
    let edits = add_channels(&fake.show(), &form, 0).expect("the template fits");
    session.transact(edits).expect("the link is open");
    // The mirror changes only when the delta comes back.
    assert_eq!(session.mirror().show(), Some(&initial));
    settle(&mut session);
    assert_synced(&session, &fake);
    assert_eq!(fake.show().channels.len(), 5);

    let fader = ParamRef::Channel(KICK, ChannelParam::Fader);
    session
        .request(set(fader, ParamValue::Number(-6.5)))
        .expect("the link is open");
    let slot = InsertSlot {
        strip: StripRef::Channel(VOX),
        index: 3,
    };
    let edit = create_fx(&fake.show(), slot, FxKind::Eq4).expect("Vox exists");
    session.transact(vec![edit]).expect("the link is open");
    session
        .transact(vec![Edit::RemoveChannel(KEYS)])
        .expect("the link is open");
    settle(&mut session);
    assert_synced(&session, &fake);

    let mute = ParamRef::Channel(VOX, ChannelParam::Mute);
    fake.commit(Change::Sets(vec![ParamSet {
        target: mute,
        value: ParamValue::Switch(true),
        ramp: None,
    }]));
    fake.commit(Change::Edits(vec![Edit::RenameShow("Other client".into())]));
    let mut loaded = demo_show();
    loaded.name = "Loaded".into();
    fake.commit(Change::Show(Box::new(loaded)));
    settle(&mut session);
    assert_synced(&session, &fake);

    let mut model: Show = initial;
    for delta in fake.history() {
        model
            .apply_change(&delta.change)
            .expect("every delta applies");
    }
    assert_eq!(session.mirror().show(), Some(&model));
}

/// A gap in the delta revisions, a reconnect in the same run and an engine
/// restart each end with the mirror equal to the engine again.
#[test]
fn mirror_resyncs_after_a_gap_a_reconnect_and_a_restart() {
    let fake = FakeLink::new(demo_show());
    let mut session = Session::new(Box::new(fake.clone()), None);
    settle(&mut session);

    // A delta that skips revisions: the mirror takes a new snapshot.
    let skipped = Delta {
        revision: Revision(fake.revision().0 + 5),
        change: Change::Edits(vec![Edit::RenameShow("Never committed".into())]),
        recall: None,
    };
    fake.push(EngineMessage::Delta(skipped));
    settle(&mut session);
    assert_synced(&session, &fake);

    // Changes while the link is down replay after the reconnect.
    fake.set_state(LinkState::Disconnected);
    settle(&mut session);
    assert!(!session.mirror().is_live());
    assert!(
        session.mirror().host().is_some(),
        "a dropped link keeps the host report"
    );
    let trim = ParamRef::Channel(KICK, ChannelParam::Trim);
    fake.commit(Change::Sets(vec![ParamSet {
        target: trim,
        value: ParamValue::Number(4.0),
        ramp: None,
    }]));
    fake.commit(Change::Edits(vec![Edit::RenameShow("Offline edit".into())]));
    fake.set_state(LinkState::Connected);
    settle(&mut session);
    assert_synced(&session, &fake);
    let run = session.mirror().run();

    // A restart starts a new run: revisions count again from 0, so the
    // mirror must take a snapshot, not replay.
    fake.set_state(LinkState::Disconnected);
    settle(&mut session);
    fake.restart();
    fake.commit(Change::Edits(vec![Edit::RenameShow(
        "After restart".into(),
    )]));
    fake.set_state(LinkState::Connected);
    settle(&mut session);
    assert_synced(&session, &fake);
    assert_ne!(session.mirror().run(), run);
    assert_eq!(session.mirror().revision(), Revision(1));
}

/// A transaction that does not fit is rejected: the show stays as it was,
/// and the mirror keeps the reasons with the objects they name, including
/// an FX instance that does not exist yet and the strip it was for.
#[test]
fn rejected_transaction_keeps_its_reasons() {
    let fake = FakeLink::new(demo_show());
    fake.set_budget(Some(cost(&fake.show())));
    let mut session = Session::new(Box::new(fake.clone()), None);
    settle(&mut session);
    let before = fake.show();

    let slot = InsertSlot {
        strip: StripRef::Channel(KEYS),
        index: 0,
    };
    let edit = create_fx(&before, slot, FxKind::Compressor).expect("Keys exists");
    let Edit::CreateFx { fx, .. } = &edit else {
        unreachable!("create_fx makes a CreateFx edit")
    };
    let new_fx = fx.id;
    session.transact(vec![edit]).expect("the link is open");
    settle(&mut session);

    assert_eq!(fake.show(), before);
    assert_synced(&session, &fake);
    let mirror = session.mirror();
    let Some(Notice::Rejected(rejection)) = mirror.notice() else {
        panic!("expected a rejection, got {:?}", mirror.notice());
    };
    let reasons: Vec<_> = mirror.reasons_for(ObjectRef::Fx(new_fx)).collect();
    assert_eq!(reasons.len(), 1);
    assert_eq!(reasons[0].limit, Limit::DspBudget);
    assert!(reasons[0].needed > reasons[0].available);
    assert!(rejection.strips(&before).contains(&slot.strip));
    assert!(rejection.slots(&before).contains(&(slot.strip, slot.index)));
    assert!(mirror.pending().is_empty());
}

/// An older host settings reply arriving after a newer VM request was sent
/// must not appear as the outcome of the newer request, and a failure reply
/// records `HostOutcome::Failed` for its own request ID.
#[test]
fn host_outcome_tracks_request_id_and_failures() {
    use lambda_protocol::{
        EngineMessage, Failure, HostChange, HostEffect, HostRequest, Request, RequestId, Response,
        VmRequest,
    };
    use lambda_ui::mirror::{HostOutcome, Mirror, Pending};

    let fake = FakeLink::new(demo_show());
    let mut mirror = Mirror::default();
    let id1 = RequestId(10);
    let id2 = RequestId(11);
    let req1 = Request::Host(HostRequest::Change(vec![HostChange::Name("Eng".into())]));
    let req2 = Request::Host(HostRequest::Vm(VmRequest::Restart));
    mirror.sent(id1, Pending::of(&req1));
    mirror.sent(id2, Pending::of(&req2));

    // Reply to the older settings change arrives first.
    mirror.receive(
        EngineMessage::Response(
            id1,
            Box::new(Response::HostSettings {
                settings: Box::new(fake.host_settings()),
                effects: vec![HostEffect::NextStart],
            }),
        ),
        1.0,
    );
    assert_eq!(
        mirror.host_outcome_for(id2),
        None,
        "older settings reply must not bleed into newer VM request"
    );

    // Reply to the newer VM restart fails.
    mirror.receive(
        EngineMessage::Response(id2, Box::new(Response::Failed(Failure::Unsupported))),
        2.0,
    );
    assert_eq!(
        mirror.host_outcome_for(id2),
        Some(&HostOutcome::Failed(Failure::Unsupported))
    );
}

/// Review finding E5: a client and an engine of different pre-release
/// builds failed later with a decode error. An engine hello of another
/// build (from an engine before the check, which accepts the client) stops
/// the client at once, and the Connect screen says why in words.
#[test]
fn an_engine_of_another_build_is_a_version_failure() {
    use lambda_protocol::{EngineHello, EngineId, PROTOCOL_VERSION, ProtocolVersion, RunId};
    use lambda_ui::ConnectError;

    let fake = FakeLink::new(demo_show());
    let mut session = Session::new(Box::new(fake.clone()), None);
    settle(&mut session);
    fake.push(EngineMessage::Hello(EngineHello {
        version: ProtocolVersion {
            build: 0,
            ..PROTOCOL_VERSION
        },
        engine: EngineId(uuid::Uuid::nil()),
        run: RunId::generate(),
    }));
    settle(&mut session);
    assert!(!session.mirror().is_live());
    assert_eq!(session.link_failure(), Some(ConnectError::Version));
    assert_eq!(
        ConnectError::Version.text(),
        "This client and the engine are different versions. Update both to the same version."
    );
}

/// "Send now" on an engine that follows fails as not in control: the
/// notice says so in words and where to send from.
#[test]
fn send_now_on_a_follower_says_to_send_from_the_engine_in_control() {
    use lambda_protocol::{
        EngineHello, EngineId, Failure, HostRequest, PROTOCOL_VERSION, RequestId, Response, RunId,
    };
    use lambda_ui::Pending;
    let mut mirror = lambda_ui::Mirror::default();
    let hello = EngineHello {
        version: PROTOCOL_VERSION,
        engine: EngineId(uuid::Uuid::from_u128(9)),
        run: RunId::generate(),
    };
    mirror.receive(EngineMessage::Hello(hello), 0.0);
    let send = lambda_model::SceneSend::Osc {
        target: "Lights".into(),
        address: "/go".into(),
        args: Vec::new(),
    };
    mirror.sent(RequestId(1), Pending::Host(HostRequest::SendNow(send)));
    mirror.receive(
        EngineMessage::Response(
            RequestId(1),
            Box::new(Response::Failed(Failure::NotInControl)),
        ),
        0.0,
    );
    let Some(Notice::Note { line, .. }) = mirror.notice() else {
        panic!("a note: {:?}", mirror.notice());
    };
    assert_eq!(
        line,
        "This engine is not in control. Send from the engine in control."
    );
}

/// A link that the connection opened again between two pumps, so the
/// session never saw it closed: the session says hello on the new link.
#[test]
fn a_reopened_link_gets_a_new_hello() {
    use std::cell::Cell;
    use std::rc::Rc;

    use lambda_protocol::ClientMessage;
    use lambda_ui::{EngineLink, LinkClosed};

    /// The fake engine, with a count of opens and of hellos.
    struct Reopening {
        fake: FakeLink,
        opens: Rc<Cell<u32>>,
        hellos: Rc<Cell<u32>>,
    }
    impl EngineLink for Reopening {
        fn send(&mut self, message: ClientMessage) -> Result<(), LinkClosed> {
            if matches!(message, ClientMessage::Hello(_)) {
                self.hellos.set(self.hellos.get() + 1);
            }
            self.fake.send(message)
        }
        fn poll(&mut self) -> Option<EngineMessage> {
            self.fake.poll()
        }
        fn state(&self) -> LinkState {
            self.fake.state()
        }
        fn opens(&self) -> u32 {
            self.opens.get()
        }
    }
    let (opens, hellos) = (Rc::new(Cell::new(1)), Rc::new(Cell::new(0)));
    let link = Reopening {
        fake: FakeLink::new(demo_show()),
        opens: Rc::clone(&opens),
        hellos: Rc::clone(&hellos),
    };
    let mut session = Session::new(Box::new(link), None);
    settle(&mut session);
    assert_eq!(hellos.get(), 1);
    opens.set(2);
    settle(&mut session);
    assert_eq!(hellos.get(), 2, "a hello on the new link");
}
