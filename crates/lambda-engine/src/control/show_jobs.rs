//! Show requests that read or write a whole show: Save, Save as, a show or
//! autosave load, the last chunk of a show upload, and the autosave list.
//! Their file work (encode, write, read, decode, validate, hash) runs on
//! the storage thread ([`Job`]), so a large show never stalls the control
//! loop. The control thread hands the job over at the request, and in a
//! later tick takes its result, commits what it changes (Save as, a load)
//! and answers the request then ([`EngineControl::handle_request`]).
//!
//! Rules:
//!
//! - A Save that comes while a Save runs waits. When the running one ends,
//!   one more Save stores the show as it is then and answers every Save
//!   that waited: each asked to store the show as of its request, and the
//!   later show holds that.
//! - Other jobs run in order. A client that left loses only its answer: the
//!   job still ends, and a load or a Save as still commits.
//! - A job that commits acts only on the show that it was asked for: its
//!   [`ShowInstance`]. A load, a new show, a followed snapshot and a change
//!   of the follow state start a new instance. A late completion for an
//!   instance that no longer runs changes nothing and fails with
//!   `ShowChanged`. Each job kind is bound so:
//!   - Save: to its content, the show document taken at the request. It
//!     stores that show under that show's ID, whatever runs when it ends.
//!   - Saves that wait for a running Save: to their instance. The one more
//!     Save stores the show only for those whose instance still runs.
//!   - Save as: its file to its content; its commit (the new ID and name)
//!     to its instance. When that instance is gone, the copy is removed.
//!   - A show or autosave load: to its instance.
//!   - An upload: to its own bytes. It stores the client's file in the
//!     library and does not touch the running show.
//!   - The autosave list: to nothing; it changes nothing.
//!   - A scene capture (`scene_jobs`): to its instance, then to the heads
//!     of its scenes.
//! - A request with no request ID ([`EngineControl::handle`]: tests, the
//!   offline runner, the host itself) runs its job at once on the caller's
//!   thread, as does every job while no storage thread runs.

use std::collections::HashMap;
use std::time::Instant;

use lambda_model::{Change, MAX_TEXT_BYTES, ModelError, Show, ShowId};
use lambda_protocol::{
    EngineMessage, Failure, Request, RequestId, Response, SceneRequest, ShowRequest,
};

use super::{After, EngineControl, UploadKind};
use crate::control::{Origin, Outgoing};
use crate::store::{Job, JobResult, Ticket};

/// One running show, from the install that made it to the next: the show
/// that a late completion is bound to. The show ID alone is not enough: a
/// load of the same stored show again is another instance.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct ShowInstance(u64);

impl ShowInstance {
    /// The instance after this one.
    pub(super) const fn next(self) -> Self {
        Self(self.0 + 1)
    }
}

/// Who asked, and the request ID to answer. `None`: the answer goes back
/// at once, to the caller.
type Asker = (Origin, Option<RequestId>);

/// What the control thread does with a job's result.
#[derive(Debug)]
enum Kind {
    /// A Save of the running show: answer Done.
    Save,
    /// A Save as: commit the new ID and name.
    SaveAs { id: ShowId, name: String },
    /// A show or autosave load: install the show.
    Load,
    /// The last chunk of an upload: attach the states, then store it.
    Upload,
    /// The store of an uploaded show: answer Done.
    StoreUpload,
    /// The autosave list.
    Autosaves,
}

/// A job on the storage thread, who waits for its answer, and the show
/// instance that it was asked for.
#[derive(Debug)]
struct Waiting {
    askers: Vec<Asker>,
    kind: Kind,
    instance: ShowInstance,
}

/// The show jobs of the control side.
#[derive(Debug, Default)]
pub(super) struct ShowJobs {
    /// The jobs on the storage thread, by ticket.
    running: HashMap<Ticket, Waiting>,
    /// The Save of the running show that runs.
    saving: Option<Ticket>,
    /// The Saves that came while it ran, with the instance of each.
    next_save: Vec<(Asker, ShowInstance)>,
}

/// A job that went to the storage thread, or its answer now.
enum Started {
    Later(Ticket),
    Now(Option<Response>),
}

impl EngineControl {
    /// Handles a request as [`Self::handle`] does, except a show request
    /// that reads or writes a whole show, a scene capture and a preset
    /// request (`preset_jobs`): its job goes to the storage thread, and
    /// this returns `None`. The answer comes later: a response
    /// to `id`, for the client of `from`, in the `out` of a
    /// [`Self::tick`].
    pub fn handle_request(
        &mut self,
        from: Origin,
        id: RequestId,
        request: Request,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) -> Option<Response> {
        match request {
            Request::Show(
                request @ (ShowRequest::Save
                | ShowRequest::SaveAs { .. }
                | ShowRequest::Load(_)
                | ShowRequest::LoadAutosave(_)
                | ShowRequest::Upload(_)
                | ShowRequest::Autosaves),
            ) if self.store.is_some() => self.show_job(from, Some(id), request, now, out),
            Request::Scene(SceneRequest::Capture(capture)) if self.autosave.is_some() => {
                self.start_capture(from, id, capture, now, out)
            }
            Request::Preset(request) if self.autosave.is_some() => {
                self.preset_request(from, Some(id), request, now)
            }
            request => Some(self.handle(from, request, now, out)),
        }
    }

    /// Starts the job of a show request that reads or writes a whole show.
    /// Returns the answer now, or `None` when it comes later.
    pub(super) fn show_job(
        &mut self,
        from: Origin,
        id: Option<RequestId>,
        request: ShowRequest,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) -> Option<Response> {
        let asker = (from, id);
        let (job, kind) = match request {
            ShowRequest::Save => {
                if id.is_some() && self.jobs.saving.is_some() {
                    self.jobs.next_save.push((asker, self.instance));
                    return None;
                }
                let Ok(document) = self.states.document(&self.show) else {
                    return Some(Response::Failed(Failure::StateNotFound));
                };
                (Job::Save(Box::new(document)), Kind::Save)
            }
            ShowRequest::SaveAs { name } => {
                // The one rule that a new name can break; the rest of the
                // show is valid already.
                if name.len() > MAX_TEXT_BYTES {
                    let bytes = u32::try_from(name.len()).unwrap_or(u32::MAX);
                    return Some(self.invalid(ModelError::TextSize(bytes)));
                }
                let mut show = self.show.clone();
                show.id = ShowId::generate();
                show.name = name;
                // Refused before it is stored: the commit must fit too.
                if let Err(response) = self.guard(&After::Structure(&show, &[], &[]), Vec::new) {
                    return Some(response);
                }
                let Ok(document) = self.states.document(&show) else {
                    return Some(Response::Failed(Failure::StateNotFound));
                };
                let kind = Kind::SaveAs {
                    id: show.id,
                    name: show.name,
                };
                (Job::Save(Box::new(document)), kind)
            }
            ShowRequest::Load(show) => (Job::Load(show), Kind::Load),
            ShowRequest::LoadAutosave(hash) => (Job::LoadAutosave(hash), Kind::Load),
            ShowRequest::Autosaves => (Job::Autosaves, Kind::Autosaves),
            ShowRequest::Upload(chunk) => match self.upload(from, UploadKind::Show, chunk, now) {
                Ok(Some(document)) => (Job::Decode(document), Kind::Upload),
                Ok(None) => return Some(Response::Done),
                Err(failure) => return Some(Response::Failed(failure)),
            },
            _ => return Some(Response::Failed(Failure::Unsupported)),
        };
        let save = matches!(kind, Kind::Save);
        let waiting = Waiting {
            askers: vec![asker],
            kind,
            instance: self.instance,
        };
        match self.start(job, waiting, now, out) {
            Started::Later(ticket) => {
                if save {
                    self.jobs.saving = Some(ticket);
                }
                None
            }
            Started::Now(answer) => answer,
        }
    }

    /// Gives `job` to the storage thread when an asker waits for a later
    /// answer, else runs it here and finishes it.
    fn start(
        &mut self,
        job: Job,
        waiting: Waiting,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) -> Started {
        let Some(store) = self.store.clone() else {
            return Started::Now(Some(Response::Failed(Failure::Storage)));
        };
        let later = waiting.askers.iter().any(|(_, id)| id.is_some());
        let job = match self.autosave.as_mut() {
            Some(autosave) if later => match autosave.queue(job) {
                Ok(ticket) => {
                    self.jobs.running.insert(ticket, waiting);
                    return Started::Later(ticket);
                }
                Err(job) => job,
            },
            _ => job,
        };
        let result = job.run(&store);
        Started::Now(self.finish(waiting, result, now, out))
    }

    /// Takes the results of the jobs that ended and answers their requests.
    /// The tick calls it.
    pub(super) fn finish_show_jobs(&mut self, now: Instant, out: &mut Vec<Outgoing>) {
        let finished = self
            .autosave
            .as_ref()
            .map_or_else(Vec::new, crate::store::Autosave::finished);
        for (ticket, result) in finished {
            let Some(waiting) = self.jobs.running.remove(&ticket) else {
                if self.preset_jobs.contains_key(&ticket) {
                    self.finish_preset_job(ticket, result, out);
                } else {
                    self.finish_capture(ticket, result, now, out);
                }
                continue;
            };
            let askers = waiting.askers.clone();
            if let Some(answer) = self.finish(waiting, result, now, out) {
                answer_all(&askers, &answer, out);
            }
        }
    }

    /// What the result of a job does, and the answer to its askers. `None`
    /// when a next job answers them.
    fn finish(
        &mut self,
        waiting: Waiting,
        result: JobResult,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) -> Option<Response> {
        let failed = |error: crate::store::StoreError| Response::Failed(error.failure());
        // A commit for a show that no longer runs, or on an engine that
        // began to follow (the engine in control owns the show), changes
        // nothing; the copy of such a Save as goes again.
        if (waiting.instance != self.instance || self.following)
            && let Kind::Load | Kind::SaveAs { .. } = waiting.kind
        {
            if let (Kind::SaveAs { id, .. }, JobResult::Saved(Ok(()))) = (&waiting.kind, &result) {
                self.delete_copy(*id);
            }
            let failure = if self.following {
                Failure::NotInControl
            } else {
                Failure::ShowChanged
            };
            return Some(Response::Failed(failure));
        }
        match (waiting.kind, result) {
            (Kind::Save, JobResult::Saved(saved)) => {
                self.jobs.saving = None;
                let waited = std::mem::take(&mut self.jobs.next_save);
                if !waited.is_empty() {
                    self.save_again(&waited, now, out);
                }
                Some(saved.map_or_else(failed, |()| Response::Done))
            }
            (Kind::SaveAs { id, name }, JobResult::Saved(saved)) => Some(match saved {
                Ok(()) => self.commit_save_as(id, name, now, out),
                Err(error) => failed(error),
            }),
            (Kind::StoreUpload, JobResult::Saved(saved)) => {
                Some(saved.map_or_else(failed, |()| Response::Done))
            }
            (Kind::Load, JobResult::Read(read)) => {
                Some(self.load_stored(read.map(|show| *show), now, out))
            }
            (Kind::Upload, JobResult::Read(Ok(show))) => {
                let mut show: Show = *show;
                for state in show.states_mut() {
                    if state.reference().is_some() && !self.states.attach(state) {
                        return Some(Response::Failed(Failure::StateNotFound));
                    }
                }
                let next = Waiting {
                    askers: waiting.askers,
                    kind: Kind::StoreUpload,
                    instance: waiting.instance,
                };
                match self.start(Job::Save(Box::new(show)), next, now, out) {
                    Started::Later(_) => None,
                    Started::Now(answer) => answer,
                }
            }
            (Kind::Upload, JobResult::Read(Err(error))) => Some(failed(error)),
            (Kind::Autosaves, JobResult::Autosaves(list)) => {
                Some(list.map_or_else(failed, Response::Autosaves))
            }
            _ => Some(Response::Failed(Failure::Storage)),
        }
    }

    /// Starts the one Save that answers the Saves that `waited` while a
    /// Save ran: it stores the running show as it is now, for each whose
    /// show instance still runs. The others fail with `ShowChanged`.
    fn save_again(
        &mut self,
        waited: &[(Asker, ShowInstance)],
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) {
        let (waited, gone): (Vec<_>, Vec<_>) =
            (waited.iter()).partition(|(_, instance)| *instance == self.instance);
        let gone: Vec<Asker> = gone.into_iter().map(|(asker, _)| asker).collect();
        answer_all(&gone, &Response::Failed(Failure::ShowChanged), out);
        let waited: Vec<Asker> = waited.into_iter().map(|(asker, _)| asker).collect();
        if waited.is_empty() {
            return;
        }
        let waited = waited.as_slice();
        let Ok(document) = self.states.document(&self.show) else {
            answer_all(waited, &Response::Failed(Failure::StateNotFound), out);
            return;
        };
        let waiting = Waiting {
            askers: waited.to_vec(),
            kind: Kind::Save,
            instance: self.instance,
        };
        match self.start(Job::Save(Box::new(document)), waiting, now, out) {
            Started::Later(ticket) => self.jobs.saving = Some(ticket),
            Started::Now(answer) => {
                if let Some(answer) = answer {
                    answer_all(waited, &answer, out);
                }
            }
        }
    }

    /// Commits the new ID and name of a Save as, once the store holds the
    /// show under them. Only the ID and the name change, so the plan stays.
    fn commit_save_as(
        &mut self,
        id: ShowId,
        name: String,
        now: Instant,
        out: &mut Vec<Outgoing>,
    ) -> Response {
        let mut show = self.show.clone();
        show.id = id;
        show.name = name;
        let fits = match self.guard(&After::Structure(&show, &[], &[]), Vec::new) {
            Ok(fits) => fits,
            Err(response) => {
                // The copy that the job stored goes again.
                self.delete_copy(id);
                return response;
            }
        };
        self.show = show;
        self.commit(fits, Change::Show(Box::new(self.show.clone())), now, out);
        Response::Committed(self.revision)
    }

    /// Removes the copy that a Save as stored and that did not commit, on
    /// the storage thread. Its result has no ticket that waits: nobody
    /// reads it.
    fn delete_copy(&mut self, id: ShowId) {
        if let Some(autosave) = self.autosave.as_mut() {
            let _ = autosave.queue(Job::Delete(id));
        }
    }
}

/// Sends `answer` to each asker that waits for a later answer.
fn answer_all(askers: &[Asker], answer: &Response, out: &mut Vec<Outgoing>) {
    for (from, id) in askers {
        if let (Origin::Client(to), Some(id)) = (from, id) {
            out.push(Outgoing {
                to: *to,
                message: EngineMessage::Response(*id, Box::new(answer.clone())),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU16;
    use std::time::Duration;

    use lambda_model::{Channel, ChannelId, Ramp, RecallScope, SceneId, ShowId, Width};
    use lambda_protocol::{EngineId, Request, RequestId, Response, ShowRequest};

    use crate::control::{ClientId, Origin, Outgoing};
    use crate::cost::{BudgetPercent, CostModel, Policy, WorkerChoice};
    use crate::plan::{BlockFrames, IoChannels, PlanConfig};
    use crate::store::test_support::{TestStore, show};
    use crate::{Engine, EngineConfig, start};

    /// The client that asks.
    const DESK: ClientId = ClientId(1);

    /// A show with 32 channels and 500 scenes, its bodies in its own scene
    /// data, as a show from a store comes.
    fn large_show() -> lambda_model::Show {
        let mut show = show("Large");
        for index in 0..32 {
            (show.channels).push(Channel::new(
                ChannelId::generate(),
                format!("Ch {index}"),
                Width::Mono,
            ));
        }
        for number in 1..=500_u16 {
            show.channels[0].fader_db = -f32::from(number) / 10.0;
            let scene = show
                .capture_scene(
                    SceneId::generate(),
                    number,
                    format!("Scene {number}"),
                    Ramp::ZERO,
                    RecallScope::everything(),
                )
                .unwrap();
            show.scenes.push(scene);
        }
        show
    }

    /// An engine on `test`'s store, whose library writes wait `delay`.
    fn engine(test: &TestStore, show: lambda_model::Show, delay: Duration) -> Engine {
        let mut store = test.store.clone();
        store.slow = Some(delay);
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
            store: Some(store),
            history: 8,
            racks: None,
        };
        start(config, show, ()).unwrap()
    }

    /// The answers to `DESK` in `out`, by request ID.
    fn answers(out: &[Outgoing]) -> Vec<(RequestId, Response)> {
        (out.iter())
            .filter_map(|outgoing| match &outgoing.message {
                lambda_protocol::EngineMessage::Response(id, response) if outgoing.to == DESK => {
                    Some((*id, (**response).clone()))
                }
                _ => None,
            })
            .collect()
    }

    /// Ticks until `count` answers came, and returns them with the longest
    /// tick.
    fn tick_until(engine: &mut Engine, count: usize) -> (Vec<(RequestId, Response)>, Duration) {
        let (mut found, mut longest) = (Vec::new(), Duration::ZERO);
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while found.len() < count {
            assert!(std::time::Instant::now() < deadline, "no answer came");
            let mut out = Vec::new();
            let start = std::time::Instant::now();
            engine.control.tick(start, &mut out);
            longest = longest.max(start.elapsed());
            found.extend(answers(&out));
            std::thread::sleep(Duration::from_millis(1));
        }
        (found, longest)
    }

    /// Review finding D4: Save encoded and wrote a large show on the
    /// control thread, 11 to 72 ms, so faders and MIDI hitched. Now the
    /// request and every tick while a 500-scene show saves to a slow disk
    /// take less than 5 ms, and the answer comes in a tick.
    #[test]
    fn a_save_of_a_large_show_does_not_stall_the_control_loop() {
        let test = TestStore::new();
        let show = large_show();
        let id = show.id;
        let mut engine = engine(&test, show, Duration::from_millis(300));
        // Three saves; the best one counts, so a test machine that is busy
        // with other tests cannot fail it. A stall on the disk would take
        // the 300 ms of every save.
        let mut best = Duration::MAX;
        for request in 1..=3 {
            let started = std::time::Instant::now();
            let asked = engine.control.handle_request(
                Origin::Client(DESK),
                RequestId(request),
                Request::Show(ShowRequest::Save),
                started,
                &mut Vec::new(),
            );
            let request_time = started.elapsed();
            assert_eq!(asked, None, "the answer comes later");
            let (answers, longest) = tick_until(&mut engine, 1);
            assert_eq!(answers, [(RequestId(request), Response::Done)]);
            assert!(started.elapsed() >= Duration::from_millis(300));
            best = best.min(request_time.max(longest));
        }
        assert!(
            best < Duration::from_millis(5),
            "a control step took {best:?}"
        );
        assert_eq!(test.store.load(id).unwrap().scenes.len(), 500);
    }

    /// Review finding: a preset list read and decoded every preset file on
    /// the control thread. Now preset requests with a request ID run on
    /// the storage thread and answer in a later tick, in the order sent:
    /// a list sees the save before it, and an export comes whole.
    #[test]
    fn preset_requests_answer_from_the_storage_thread_in_order() {
        use lambda_model::{FxKind, ParamValues, Preset, PresetBody, PresetFx, PresetId};
        use lambda_protocol::{PresetFilter, PresetRequest};

        let test = TestStore::new();
        let mut engine = engine(&test, show("Show"), Duration::ZERO);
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
        let requests = [
            PresetRequest::Save(Box::new(mine.clone())),
            PresetRequest::List {
                filter: PresetFilter::Strip,
                offset: 0,
            },
            PresetRequest::List {
                filter: PresetFilter::Kind(FxKind::Compressor),
                offset: 0,
            },
            PresetRequest::Get(mine.id),
            PresetRequest::Export {
                preset: Some(mine.id),
                offset: 0,
            },
        ];
        let now = std::time::Instant::now();
        for (number, request) in (1..).zip(requests) {
            let asked = engine.control.handle_request(
                Origin::Client(DESK),
                RequestId(number),
                Request::Preset(request),
                now,
                &mut Vec::new(),
            );
            assert_eq!(asked, None, "the answer comes later");
        }
        let (answers, _) = tick_until(&mut engine, 5);
        let numbers: Vec<u32> = answers.iter().map(|(id, _)| id.0).collect();
        assert_eq!(numbers, [1, 2, 3, 4, 5]);
        assert_eq!(answers[0].1, Response::Done);
        assert!(matches!(&answers[1].1, Response::PresetList(page) if page.total == 0));
        assert!(matches!(
            &answers[2].1,
            Response::PresetList(page) if page.entries.iter().any(|entry| entry.id == mine.id)
        ));
        assert_eq!(answers[3].1, Response::Preset(Box::new(mine.clone())));
        let Response::PresetChunk(chunk) = &answers[4].1 else {
            panic!("no export: {:?}", answers[4].1);
        };
        assert_eq!(chunk.total, chunk.data.len() as u64);
        assert_eq!(lambda_model::PresetFile::load(&chunk.data).unwrap(), [mine]);
    }

    /// Review finding D4: Saves that come while one runs wait, and one more
    /// Save stores the show as it is when the first ends and answers each.
    #[test]
    fn saves_that_come_while_one_runs_share_the_next_save() {
        let test = TestStore::new();
        let show = show("Before");
        let id = show.id;
        let mut engine = engine(&test, show, Duration::from_millis(100));
        let now = std::time::Instant::now();
        let save = |engine: &mut Engine, number| {
            let request = Request::Show(ShowRequest::Save);
            let (from, id) = (Origin::Client(DESK), RequestId(number));
            (engine.control).handle_request(from, id, request, now, &mut Vec::new())
        };
        assert_eq!(save(&mut engine, 1), None);
        let rename = Request::Transaction(lambda_protocol::Transaction {
            base: engine.control.revision(),
            edits: vec![lambda_model::Edit::RenameShow("After".into())],
        });
        engine
            .control
            .handle(Origin::Local, rename, now, &mut Vec::new());
        assert_eq!(save(&mut engine, 2), None);
        assert_eq!(save(&mut engine, 3), None);
        let (mut answers, _) = tick_until(&mut engine, 3);
        answers.sort_by_key(|(id, _)| id.0);
        let done = |id| (RequestId(id), Response::Done);
        assert_eq!(answers, [done(1), done(2), done(3)]);
        assert_eq!(test.store.load(id).unwrap().name, "After");
    }

    /// Review finding R9: a Save as and a waiting Save that a show load
    /// overtook acted on the loaded show: the Save as renamed it. Now each
    /// commits only on the show instance that it was asked for; else it
    /// fails with `ShowChanged`, and the copy of the Save as goes again.
    /// A Save stores the show that it took at its request.
    #[test]
    fn jobs_for_a_show_that_a_load_replaced_change_nothing() {
        let test = TestStore::new();
        let (first, stored) = (show("First"), show("Second"));
        test.store.save(&stored).unwrap();
        let mut engine = engine(&test, first.clone(), Duration::from_millis(50));
        let now = std::time::Instant::now();
        let mut ask = |number, request| {
            let (from, id) = (Origin::Client(DESK), RequestId(number));
            let request = Request::Show(request);
            (engine.control).handle_request(from, id, request, now, &mut Vec::new())
        };
        assert_eq!(ask(1, ShowRequest::Load(stored.id)), None);
        assert_eq!(ask(2, ShowRequest::Save), None);
        assert_eq!(ask(3, ShowRequest::Save), None);
        let save_as = ShowRequest::SaveAs {
            name: "Copy".into(),
        };
        assert_eq!(ask(4, save_as), None);
        let (mut answers, _) = tick_until(&mut engine, 4);
        answers.sort_by_key(|(id, _)| id.0);
        let changed = Response::Failed(lambda_protocol::Failure::ShowChanged);
        assert!(matches!(answers[0].1, Response::Committed(_)));
        assert_eq!(
            answers[1..],
            [
                (RequestId(2), Response::Done),
                (RequestId(3), changed.clone()),
                (RequestId(4), changed),
            ]
        );
        assert_eq!(engine.control.show().name, "Second");
        assert_eq!(test.store.load(first.id).unwrap().name, "First");
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while test
            .store
            .list()
            .unwrap()
            .iter()
            .any(|entry| entry.name == "Copy")
        {
            assert!(std::time::Instant::now() < deadline, "the copy stays");
            engine
                .control
                .tick(std::time::Instant::now(), &mut Vec::new());
        }
    }

    /// Review finding H8: a Save as that ended after the engine began to
    /// follow answered `NotInControl` before it removed the copy that it
    /// stored, so a stray library entry stayed. The copy goes, as for a
    /// stale Save as.
    #[test]
    fn a_save_as_that_ends_on_a_follower_removes_its_copy() {
        let test = TestStore::new();
        let mut engine = engine(&test, show("Running"), Duration::from_millis(50));
        let now = std::time::Instant::now();
        let save_as = Request::Show(ShowRequest::SaveAs {
            name: "Copy".into(),
        });
        let (from, id) = (Origin::Client(DESK), RequestId(1));
        let asked = (engine.control).handle_request(from, id, save_as, now, &mut Vec::new());
        assert_eq!(asked, None);
        engine.control.set_following(true);
        let (answers, _) = tick_until(&mut engine, 1);
        let refused = Response::Failed(lambda_protocol::Failure::NotInControl);
        assert_eq!(answers, [(RequestId(1), refused)]);
        let copy = |test: &TestStore| {
            (test.store.list().unwrap().iter()).any(|entry| entry.name == "Copy")
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while copy(&test) {
            assert!(std::time::Instant::now() < deadline, "the copy stays");
            engine
                .control
                .tick(std::time::Instant::now(), &mut Vec::new());
        }
    }

    /// Finding E5: a Save as whose commit the message guard refuses (the
    /// show grew while the copy was written) removes the copy it stored.
    #[test]
    fn a_save_as_that_the_guard_refuses_removes_its_copy() {
        let test = TestStore::new();
        let mut engine = engine(&test, show("First"), Duration::from_millis(50));
        let now = std::time::Instant::now();
        let save_as = Request::Show(ShowRequest::SaveAs {
            name: "Copy".into(),
        });
        let (from, id) = (Origin::Client(DESK), RequestId(1));
        let asked = (engine.control).handle_request(from, id, save_as, now, &mut Vec::new());
        assert_eq!(asked, None, "the job runs");
        engine.control.limits.message = 0;
        let (answers, _) = tick_until(&mut engine, 1);
        assert!(matches!(answers[0].1, Response::Rejected(_)), "{answers:?}");
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let copy = |test: &TestStore| {
            (test.store.list().unwrap().iter()).any(|entry| entry.name == "Copy")
        };
        while copy(&test) {
            assert!(std::time::Instant::now() < deadline, "the copy stays");
            (engine.control).tick(std::time::Instant::now(), &mut Vec::new());
        }
    }
}
