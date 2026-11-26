//! Captures into stored scenes (`SceneRequest::Capture`: Capture of a
//! group or a strip row, Update across scenes, Update FX in scenes) and
//! the actions of a recalled scene.
//!
//! A capture reads and writes one body per scene: across 500 full scenes
//! that took 0.5 s on the control thread. So the control thread takes what
//! the capture needs from the show (`lambda_model::Capture::new`, and the
//! bodies by reference, no copy) and hands it to the storage thread, as
//! Save does (`show_jobs`). In a later tick it takes the new heads, keeps
//! the new bodies, and commits the heads as one change. A scene whose head
//! changed meanwhile (a new body, a lock, a removal) makes the whole
//! capture stale: nothing changes, and the answer is `Stale`.
//!
//! A request with no request ID, and every request while no storage
//! thread runs, captures at once on the control thread.

use std::time::Instant;

use lambda_model::{
    Capture, Edit, ModelError, Scene, SceneData, SceneId, SceneReader, SceneSend, Show,
    body_targets,
};
use lambda_protocol::{EngineMessage, Failure, RecallFault, RequestId, Response, SceneCapture};

use super::{EngineControl, Origin, Outgoing};
use crate::store::{Job, JobResult, Ticket};

/// The most recalls whose messages wait for the host.
const MAX_WAITING_SENDS: usize = 64;

/// A scene message complete at its commit: the host sends it as it is and
/// looks nothing up in the show, so an edit after the commit cannot
/// redirect it.
#[derive(Clone, Debug, PartialEq)]
pub struct QueuedSend {
    /// The message, as the scene holds it: a MIDI message names its host
    /// output.
    pub send: SceneSend,
    /// For an OSC message, its target's address and port in `show` at the
    /// commit. `None`: the show had no target of that name.
    pub to: Option<std::net::SocketAddr>,
}

impl QueuedSend {
    /// `send` with its destination in `show`, now.
    pub fn new(send: SceneSend, show: &Show) -> Self {
        let to = match &send {
            SceneSend::Midi { .. } => None,
            SceneSend::Osc { target, .. } => (show.osc_target(target))
                .map(|found| std::net::SocketAddr::new(found.address, found.port.get())),
        };
        Self { send, to }
    }

    /// The words for `count` messages of scene `number` that did not go,
    /// and `why`: "2 messages of scene 12 were not sent: ...".
    pub fn not_sent(count: usize, number: u16, why: &str) -> String {
        let (messages, were) = if count == 1 {
            ("message", "was")
        } else {
            ("messages", "were")
        };
        format!("{count} {messages} of scene {number} {were} not sent: {why}")
    }
}

/// A capture that runs on the storage thread: who asked, and the scenes
/// as they were when it started.
#[derive(Debug)]
pub(super) struct CaptureWait {
    asker: (Origin, RequestId),
    scenes: Vec<Scene>,
    /// The show it was asked for: a capture writes no heads into another.
    instance: super::show_jobs::ShowInstance,
}

impl EngineControl {
    /// Starts the capture of a client's request on the storage thread.
    /// Returns the answer now when it fails before, or when no storage
    /// thread takes it (then the capture ran here).
    pub(super) fn start_capture(
        &mut self,
        from: Origin,
        id: RequestId,
        capture: SceneCapture,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) -> Option<Response> {
        let (capture, scenes, data) = match self.prepare_capture(capture) {
            Ok(prepared) => prepared,
            Err(response) => return Some(response),
        };
        let job = Job::Capture(Box::new((capture, scenes.clone(), data)));
        match self.autosave.as_mut().map(|autosave| autosave.queue(job)) {
            Some(Ok(ticket)) => {
                let asker = (from, id);
                let instance = self.instance;
                let wait = CaptureWait {
                    asker,
                    scenes,
                    instance,
                };
                self.captures.insert(ticket, wait);
                None
            }
            Some(Err(Job::Capture(job))) => {
                let (capture, scenes, data) = *job;
                Some(self.run_capture(&capture, &scenes, data, now, out))
            }
            _ => Some(Response::Failed(Failure::Storage)),
        }
    }

    /// Captures at once, on this thread.
    pub(super) fn capture_now(
        &mut self,
        capture: SceneCapture,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) -> Response {
        match self.prepare_capture(capture) {
            Ok((capture, scenes, data)) => self.run_capture(&capture, &scenes, data, now, out),
            Err(response) => response,
        }
    }

    fn run_capture(
        &mut self,
        capture: &Capture,
        scenes: &[Scene],
        mut data: SceneData,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) -> Response {
        match capture.run(scenes, &mut data) {
            Ok(heads) => self.commit_capture(scenes, heads, data, now, out),
            Err(error) => self.invalid(error),
        }
    }

    /// What a capture needs: the capture from the show now, the scenes
    /// that it writes, and their bodies and tables.
    fn prepare_capture(
        &self,
        request: SceneCapture,
    ) -> Result<(Capture, Vec<Scene>, SceneData), Response> {
        let scenes = (self.show.capture_scenes(&request.scenes)).map_err(|e| self.invalid(e))?;
        let reference = match request.reference {
            Some(id) => {
                let scene = self.show.scene(id).map_err(|error| self.invalid(error))?;
                let content = SceneReader::new(&self.states).content(scene);
                Some(content.map_err(|error| self.invalid(error))?)
            }
            None => None,
        };
        let capture = Capture::new(&self.show, request.part, reference.as_ref());
        let mut data = SceneData::default();
        for scene in &scenes {
            let body = self.states.bytes(&scene.body);
            let table = body.and_then(|bytes| body_targets(bytes));
            let table = table.and_then(|table| Some((table, self.states.bytes(&table)?)));
            let (Some(body), Some((reference, table))) = (body, table) else {
                return Err(self.invalid(ModelError::SceneData(scene.id)));
            };
            data.put(scene.body, body.clone());
            data.put(reference, table.clone());
        }
        Ok((capture, scenes, data))
    }

    /// Takes the result of a capture that ended on the storage thread and
    /// answers its request. False if `ticket` is not a capture's.
    pub(super) fn finish_capture(
        &mut self,
        ticket: Ticket,
        result: JobResult,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) -> bool {
        let Some(wait) = self.captures.remove(&ticket) else {
            return false;
        };
        let answer = match result {
            _ if self.following => Response::Failed(Failure::NotInControl),
            _ if wait.instance != self.instance => Response::Failed(Failure::ShowChanged),
            JobResult::Captured(Ok(result)) => {
                let (heads, data) = *result;
                self.commit_capture(&wait.scenes, heads, data, now, out)
            }
            JobResult::Captured(Err(error)) => self.invalid(error),
            _ => Response::Failed(Failure::Storage),
        };
        if let (Origin::Client(to), id) = wait.asker {
            out.push(Outgoing {
                to,
                message: EngineMessage::Response(id, Box::new(answer)),
            });
        }
        true
    }

    /// Commits the new `heads` of a capture into `scenes` as one change,
    /// with the new bodies of `data` kept. Each head keeps what changed in
    /// its scene meanwhile but the body (a rename, notes); a scene with a
    /// new body or lock, or removed, makes it `Stale`.
    fn commit_capture(
        &mut self,
        scenes: &[Scene],
        heads: Vec<Scene>,
        mut data: SceneData,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) -> Response {
        let mut edits = Vec::with_capacity(heads.len());
        for head in heads {
            let before = scenes.iter().find(|scene| scene.id == head.id);
            let current = self.show.scene(head.id).ok();
            let (Some(before), Some(current)) = (before, current) else {
                return Response::Stale(self.revision);
            };
            if current.locked || (current.body, &current.stored) != (before.body, &before.stored) {
                return Response::Stale(self.revision);
            }
            edits.push(Edit::PutScene(Scene {
                body: head.body,
                counts: head.counts,
                stored: head.stored,
                ..current.clone()
            }));
        }
        if edits.is_empty() {
            return Response::Committed(self.revision);
        }
        for (_, bytes) in data.take() {
            self.states.keep(bytes);
        }
        self.edits(edits, now, out)
    }

    /// After the commit of a recall of `scene`, whose set actions
    /// committed with it (`EngineControl::run_recall`): its sends for the
    /// host ([`EngineControl::take_scene_sends`]). Only a recall on the
    /// engine in control comes here: an Undo and a followed change do not.
    pub(super) fn run_actions(&mut self, scene: &Scene) -> Response {
        if !scene.sends.is_empty() {
            // An engine with no host (the offline runner) never takes them:
            // keep the newest few, and count what goes for the recall fault
            // (one count per scene, so this stays bounded too).
            if self.scene_sends.len() >= MAX_WAITING_SENDS {
                let (old, number, sends) = self.scene_sends.remove(0);
                // By scene and number: a renumbered scene reads with the
                // number of each recall.
                let mut counts = self.dropped_sends.iter_mut();
                match counts.find(|(id, at, _)| *id == old && *at == number) {
                    Some((.., count)) => *count += sends.len(),
                    None => self.dropped_sends.push((old, number, sends.len())),
                }
            }
            let sends = (scene.sends.iter())
                .map(|send| QueuedSend::new(send.clone(), &self.show))
                .collect();
            self.scene_sends.push((scene.id, scene.number, sends));
        }
        Response::Committed(self.revision)
    }

    /// The MIDI and OSC messages of the scenes recalled since the last
    /// call, in order, each with the scene's number at its recall, for the
    /// host to send once. Those that a full queue dropped go into the
    /// recall fault now, after every recall of the host's pass, so a later
    /// recall does not clear their words.
    pub fn take_scene_sends(&mut self) -> Vec<(SceneId, u16, Vec<QueuedSend>)> {
        for (scene, number, count) in std::mem::take(&mut self.dropped_sends) {
            let words = QueuedSend::not_sent(count, number, "too many recalls waited");
            self.note_unsent(scene, vec![words]);
        }
        std::mem::take(&mut self.scene_sends)
    }

    /// The host could not send `unsent` (each in words that name the
    /// scene) of the recall of `scene`: the recall fault names them, beside
    /// the values that did not change, until the next recall
    /// ([`EngineControl::record_fault`]).
    pub fn note_unsent(&mut self, scene: SceneId, unsent: Vec<String>) {
        self.record_fault(RecallFault {
            scene: Some(scene),
            sets: Vec::new(),
            unsent,
        });
    }

    /// The one rule of every writer of the recall fault: `fault` joins the
    /// one that is there while the host has not published it yet (one
    /// notice for what one pass did not do), and replaces one that the host
    /// published ([`EngineControl::publish_recall_fault`]). A joined fault
    /// names the scene of its sets: the new scene's when the old fault has
    /// no sets, or when both have sets of different scenes (then the new
    /// sets replace the old ones, as the newest recall's values are what
    /// the operator must see). The unsent words name their scene, so all
    /// stay.
    pub(super) fn record_fault(&mut self, fault: RecallFault) {
        match &mut self.recall_fault {
            Some(old) if !self.fault_published => {
                let other = old.sets.is_empty() || old.scene != fault.scene;
                if !fault.sets.is_empty() && other {
                    old.scene = fault.scene;
                    old.sets = fault.sets;
                } else {
                    old.sets.extend(fault.sets);
                }
                old.unsent.extend(fault.unsent);
            }
            slot => *slot = Some(fault),
        }
        self.fault_published = false;
    }

    /// The recall fault for the host report; from now a new fault
    /// replaces it.
    pub fn publish_recall_fault(&mut self) -> Option<RecallFault> {
        self.fault_published = true;
        self.recall_fault.clone()
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU16;
    use std::time::{Duration, Instant};

    use lambda_model::{
        Channel, ChannelId, ChannelParam, CueList, CueListId, GroupSet, ListCue, ListCueId,
        MidiAction, ParamGroup, ParamRef, ParamSet, ParamValue, Ramp, RecallScope, SceneId,
        SceneSet, ScopeRule, Show, ShowId, SoftKeyAction, StripRef, StripSet, Width,
    };
    use lambda_protocol::{
        EngineId, EngineMessage, Request, RequestId, Response, SceneCapture, SceneRequest,
    };

    use crate::control::{ClientId, Origin, Outgoing};
    use crate::cost::{BudgetPercent, CostModel, Policy, WorkerChoice};
    use crate::plan::{BlockFrames, IoChannels, PlanConfig};
    use crate::store::test_support::{TestStore, show};
    use crate::{Engine, EngineConfig, start};

    /// The client that asks.
    const DESK: ClientId = ClientId(1);

    /// The fader of the first channel.
    fn fader(show: &Show) -> ParamRef {
        ParamRef::Channel(show.channels[0].id, ChannelParam::Fader)
    }

    /// A show of 8 channels and `count` scenes 1, 2, ... that store the
    /// faders and mutes, the first channel's fader at -1, -2, ... dB.
    fn scenes_show(count: u16) -> Show {
        let mut show = show("Scenes");
        for index in 0..8 {
            let id = ChannelId::generate();
            (show.channels).push(Channel::new(id, format!("Ch {index}"), Width::Mono));
        }
        let scope = RecallScope(vec![ScopeRule {
            strips: StripSet::All,
            groups: GroupSet::EMPTY.with(ParamGroup::FaderMute),
        }]);
        for number in 1..=count {
            show.channels[0].fader_db = -f32::from(number);
            let id = SceneId::generate();
            let name = format!("Scene {number}");
            let scene = (show.capture_scene(id, number, name, Ramp::ZERO, scope.clone())).unwrap();
            show.scenes.push(scene);
        }
        show.channels[0].fader_db = 0.0;
        show
    }

    /// An engine with `show`, on `store` when given.
    fn engine(show: Show, store: Option<&TestStore>) -> Engine {
        let plan = PlanConfig {
            rate: lambda_model::SampleRate::Hz48000,
            block: BlockFrames::new(128).unwrap(),
            io: IoChannels {
                inputs: 2,
                outputs: 2,
            },
        };
        let config = EngineConfig {
            engine: EngineId(ShowId::generate().0),
            plan,
            fx: crate::FxKinds::default(),
            aes67: false,
            policy: Policy {
                pool: NonZeroU16::MIN,
                workers: WorkerChoice::Fewest,
                budget: BudgetPercent::DEFAULT,
            },
            realtime: None,
            costs: CostModel::free(plan.rate, plan.block),
            backends: vec![],
            store: store.map(|test| test.store.clone()),
            history: 8,
            racks: None,
        };
        start(config, show, ()).unwrap()
    }

    fn scene(engine: &mut Engine, request: SceneRequest) -> Response {
        let request = Request::Scene(request);
        (engine.control).handle(Origin::Local, request, Instant::now(), &mut Vec::new())
    }

    /// Finding B2: with a cue list active, Go follows its cues (a scene
    /// in it twice is recalled twice, in list order), Next moves along it,
    /// and past its last cue there is no next; with no active list, Go
    /// follows scene numbers again, from the last recalled scene.
    #[test]
    fn go_follows_the_active_cue_list_and_falls_back_to_numbers() {
        let mut show = scenes_show(4);
        let [one, two, three, four] = [0, 1, 2, 3].map(|at| show.scenes[at].id);
        let list = CueListId::generate();
        let cues: Vec<ListCue> = [three, one, three]
            .into_iter()
            .map(|scene| ListCue {
                id: ListCueId::generate(),
                scene,
                number: String::new(),
                name: String::new(),
            })
            .collect();
        let ids: Vec<ListCueId> = cues.iter().map(|cue| cue.id).collect();
        show.cue_lists.push(CueList {
            id: list,
            name: "Act 1".into(),
            cues,
        });
        let mut engine = engine(show, None);
        let committed = |response| assert!(matches!(response, Response::Committed(_)));
        committed(scene(&mut engine, SceneRequest::ActivateList(Some(list))));
        let pointers = || engine.control.show().pointers;
        assert_eq!(
            (pointers().next, pointers().cue),
            (Some(three), Some(ids[0]))
        );
        let mut gone = Vec::new();
        for _ in 0..3 {
            committed(scene(&mut engine, SceneRequest::Go(None)));
            gone.push(engine.control.show().pointers.last_cue);
        }
        assert_eq!(gone, ids.iter().copied().map(Some).collect::<Vec<_>>());
        let show = engine.control.show();
        assert_eq!(
            (show.pointers.last, show.pointers.next),
            (Some(three), None)
        );
        let value = show.param(&fader(show)).unwrap().0;
        assert_eq!(value, ParamValue::Number(-3.0));

        // A recall of a scene that the list does not hold keeps the next
        // cue; Next then moves along the list from the top.
        committed(scene(&mut engine, SceneRequest::Next));
        assert_eq!(engine.control.show().pointers.cue, Some(ids[0]));
        committed(scene(&mut engine, SceneRequest::Recall(two)));
        let pointers = engine.control.show().pointers;
        assert_eq!(
            (pointers.last, pointers.cue, pointers.last_cue),
            (Some(two), Some(ids[0]), None)
        );

        committed(scene(&mut engine, SceneRequest::ActivateList(None)));
        let pointers = engine.control.show().pointers;
        assert_eq!((pointers.list, pointers.next), (None, Some(three)));
        committed(scene(&mut engine, SceneRequest::Go(None)));
        assert_eq!(engine.control.show().pointers.next, Some(four));
    }

    /// Finding B2: a scene's action runs once, in the recall's change;
    /// Undo takes back the recall's values but neither runs the action
    /// again nor takes it back.
    #[test]
    fn an_action_fires_once_on_recall_and_not_on_undo() {
        let mut show = scenes_show(1);
        let mute = ParamRef::Channel(show.channels[1].id, ChannelParam::Mute);
        let on = MidiAction::SetTo {
            target: mute,
            value: ParamValue::Switch(true),
        };
        show.scenes[0].actions = vec![SoftKeyAction::Control(on)];
        let id = show.scenes[0].id;
        let mut engine = engine(show, None);
        let revision = engine.control.revision();
        assert!(matches!(
            scene(&mut engine, SceneRequest::Recall(id)),
            Response::Committed(_)
        ));
        let show = engine.control.show();
        assert_eq!(show.param(&mute).unwrap().0, ParamValue::Switch(true));
        assert_eq!(
            show.param(&fader(show)).unwrap().0,
            ParamValue::Number(-1.0)
        );
        assert_eq!(
            engine.control.revision().0,
            revision.0 + 1,
            "the recall with its action, as one change"
        );

        assert!(matches!(
            scene(&mut engine, SceneRequest::Undo),
            Response::Committed(_)
        ));
        let show = engine.control.show();
        assert_eq!(show.param(&fader(show)).unwrap().0, ParamValue::Number(0.0));
        assert_eq!(
            show.param(&mute).unwrap().0,
            ParamValue::Switch(true),
            "the action stays"
        );
        // Finding R4: a second recall sets the same state again.
        scene(&mut engine, SceneRequest::Recall(id));
        let show = engine.control.show();
        assert_eq!(show.param(&mute).unwrap().0, ParamValue::Switch(true));
    }

    /// Finding R6: with a list that holds a scene twice, a Go that names
    /// the first of its cues fails once another surface moved on to the
    /// second; a Go that names the scene fails while a list is active; a
    /// Go that names the next cue, and a Go with no guard, recall.
    #[test]
    fn a_stale_go_for_a_scene_that_a_list_holds_twice_recalls_nothing() {
        let mut show = scenes_show(2);
        let [one, two] = [0, 1].map(|at| show.scenes[at].id);
        let list = CueListId::generate();
        let cues: Vec<ListCue> = [one, two, one]
            .into_iter()
            .map(|scene| ListCue {
                id: ListCueId::generate(),
                scene,
                number: String::new(),
                name: String::new(),
            })
            .collect();
        let ids: Vec<ListCueId> = cues.iter().map(|cue| cue.id).collect();
        show.cue_lists.push(CueList {
            id: list,
            name: "Act 1".into(),
            cues,
        });
        let mut engine = engine(show, None);
        scene(&mut engine, SceneRequest::ActivateList(Some(list)));
        let first = SceneRequest::GoCue {
            list,
            cue: ids[0],
            scene: one,
        };
        scene(&mut engine, SceneRequest::SetNextCue(ids[2]));
        let revision = engine.control.revision();
        let stale = scene(&mut engine, first.clone());
        assert_eq!(stale, Response::Failed(lambda_protocol::Failure::NotNext));
        let by_scene = scene(&mut engine, SceneRequest::Go(Some(one)));
        assert_eq!(
            by_scene,
            Response::Failed(lambda_protocol::Failure::NotNext)
        );
        assert_eq!(engine.control.revision(), revision, "nothing changed");
        let go = lambda_protocol::guarded_go(engine.control.show()).unwrap();
        assert_eq!(
            go,
            SceneRequest::GoCue {
                list,
                cue: ids[2],
                scene: one,
            }
        );
        assert!(matches!(scene(&mut engine, go), Response::Committed(_)));
        assert_eq!(engine.control.show().pointers.last_cue, Some(ids[2]));
        scene(&mut engine, SceneRequest::SetNextCue(ids[0]));
        assert!(matches!(
            scene(&mut engine, SceneRequest::Go(None)),
            Response::Committed(_)
        ));
        assert_eq!(engine.control.show().pointers.cue, Some(ids[1]));
    }

    /// Finding S2: a guarded Go names the cue's scene too. When the cue
    /// now names another scene (a list edit after the operator saw it), the
    /// Go that the operator saw is refused; the Go that names the new scene
    /// recalls it.
    #[test]
    fn a_retargeted_cue_refuses_a_stale_go() {
        let mut show = scenes_show(2);
        let [one, two] = [0, 1].map(|at| show.scenes[at].id);
        let list = CueListId::generate();
        let cue = ListCue {
            id: ListCueId::generate(),
            scene: one,
            number: String::new(),
            name: String::new(),
        };
        show.cue_lists.push(CueList {
            id: list,
            name: "Act 1".into(),
            cues: vec![cue.clone()],
        });
        let mut engine = engine(show, None);
        scene(&mut engine, SceneRequest::ActivateList(Some(list)));
        let seen = lambda_protocol::guarded_go(engine.control.show()).unwrap();
        let retargeted = CueList {
            id: list,
            name: "Act 1".into(),
            cues: vec![ListCue { scene: two, ..cue }],
        };
        let edit = lambda_model::Edit::PutCueList(retargeted);
        let request = Request::Transaction(lambda_protocol::Transaction {
            base: engine.control.revision(),
            edits: vec![edit],
        });
        (engine.control).handle(Origin::Local, request, Instant::now(), &mut Vec::new());
        assert_eq!(engine.control.show().pointers.next, Some(two));
        let stale = scene(&mut engine, seen);
        assert_eq!(stale, Response::Failed(lambda_protocol::Failure::NotNext));
        let go = lambda_protocol::guarded_go(engine.control.show()).unwrap();
        assert!(matches!(scene(&mut engine, go), Response::Committed(_)));
        assert_eq!(engine.control.show().pointers.last, Some(two));
    }

    /// Finding S3: a scene's MIDI and OSC messages go to the host once,
    /// after its recall, and not after an Undo or on an engine that follows.
    /// Review finding X1: an OSC message carries its target's address from
    /// the commit, so an edit of the target before the host sends it does
    /// not redirect it.
    #[test]
    fn scene_sends_go_once_on_recall_and_not_on_undo_or_a_follower() {
        use lambda_model::{MidiChannel, MidiSend, OscTarget, SceneSend, U7};
        let mut show = scenes_show(1);
        show.osc_targets.push(OscTarget {
            name: "Video".into(),
            address: std::net::IpAddr::from([127, 0, 0, 1]),
            port: NonZeroU16::new(9001).unwrap(),
        });
        let sends = vec![
            SceneSend::Midi {
                port: "Lights".into(),
                channel: MidiChannel::new(0).unwrap(),
                message: MidiSend::ProgramChange(U7::new(12).unwrap()),
            },
            SceneSend::Osc {
                target: "Video".into(),
                address: "/cue/12/go".into(),
                args: Vec::new(),
            },
        ];
        show.scenes[0].sends.clone_from(&sends);
        let id = show.scenes[0].id;
        let follower_show = show.clone();
        let mut engine = engine(show, None);
        scene(&mut engine, SceneRequest::Recall(id));
        let mut moved = engine.control.show().osc_targets.clone();
        moved[0].port = NonZeroU16::new(9002).unwrap();
        let edit = Request::Transaction(lambda_protocol::Transaction {
            base: engine.control.revision(),
            edits: vec![lambda_model::Edit::SetOscTargets(moved)],
        });
        let edited = (engine.control).handle(Origin::Local, edit, Instant::now(), &mut Vec::new());
        assert!(matches!(edited, Response::Accepted(_)), "{edited:?}");
        let video = std::net::SocketAddr::from(([127, 0, 0, 1], 9001));
        let queued = vec![
            super::QueuedSend {
                send: sends[0].clone(),
                to: None,
            },
            super::QueuedSend {
                send: sends[1].clone(),
                to: Some(video),
            },
        ];
        assert_eq!(engine.control.take_scene_sends(), [(id, 1, queued)]);
        assert_eq!(engine.control.take_scene_sends(), [], "once");
        scene(&mut engine, SceneRequest::Undo);
        assert_eq!(engine.control.take_scene_sends(), [], "not on Undo");

        let mut follower = self::engine(follower_show, None);
        let pointers = engine.control.show().pointers;
        let change = lambda_model::Change::Edits(vec![lambda_model::Edit::SetScenePointers(
            lambda_model::ScenePointers {
                last: Some(id),
                ..pointers
            },
        )]);
        follower
            .control
            .follow(change, None, Instant::now(), &mut Vec::new());
        assert_eq!(follower.control.take_scene_sends(), [], "not on a follower");
    }

    /// Finding B2: an update of 300 scenes runs on the storage thread. The
    /// request has no answer at once; a later tick commits every new head
    /// in one revision and answers. Each scene keeps every other value.
    #[test]
    fn an_update_across_scenes_runs_on_the_storage_thread() {
        let test = TestStore::new();
        let mut engine = engine(scenes_show(300), Some(&test));
        let mute = ParamRef::Channel(engine.control.show().channels[0].id, ChannelParam::Mute);
        let before = engine.control.show().clone();
        let set = |target, value| ParamSet {
            target,
            value,
            ramp: None,
        };
        let now = Instant::now();
        let request = Request::Set(vec![
            set(fader(&before), ParamValue::Number(-6.0)),
            set(mute, ParamValue::Switch(true)),
        ]);
        (engine.control).handle(Origin::Local, request, now, &mut Vec::new());
        let revision = engine.control.revision();
        let part = RecallScope(vec![ScopeRule {
            strips: StripSet::Only(vec![StripRef::Channel(before.channels[0].id)]),
            groups: GroupSet::EMPTY.with(ParamGroup::FaderMute),
        }]);
        let capture = SceneCapture {
            part,
            scenes: SceneSet::Numbers {
                first: 1,
                last: 300,
            },
            reference: None,
        };
        let request = Request::Scene(SceneRequest::Capture(capture));
        let (from, id) = (Origin::Client(DESK), RequestId(7));
        let asked = (engine.control).handle_request(from, id, request, now, &mut Vec::new());
        assert_eq!(asked, None, "the answer comes later");
        let deadline = Instant::now() + Duration::from_secs(30);
        let answer = loop {
            assert!(Instant::now() < deadline, "no answer came");
            let mut out: Vec<Outgoing> = Vec::new();
            engine.control.tick(Instant::now(), &mut out);
            let answer = out.into_iter().find_map(|outgoing| match outgoing.message {
                EngineMessage::Response(RequestId(7), response) => Some(*response),
                _ => None,
            });
            if let Some(answer) = answer {
                break answer;
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        assert_eq!(answer, Response::Committed(revision.next()), "one revision");
        let after = engine.control.show();
        let mut reader = lambda_model::SceneReader::new(&engine.control.states);
        for (old, new) in before.scenes.iter().zip(&after.scenes) {
            let (old, new) = (reader.content(old).unwrap(), reader.content(new).unwrap());
            for (old, new) in old.values.iter().zip(&new.values) {
                let value = match new.target {
                    target if target == fader(after) => ParamValue::Number(-6.0),
                    target if target == mute => ParamValue::Switch(true),
                    _ => old.value,
                };
                assert_eq!((new.target, new.value), (old.target, value));
            }
        }
    }
}
