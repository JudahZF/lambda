//! Preset requests. Their file work (a list's directory scan, a read, a
//! write, an export or an import) runs on the storage thread
//! ([`Job::Preset`]), as the show jobs do, so a large preset library or a
//! plug-in preset never stalls the control loop. The control thread keeps
//! only the work on its own state: a save takes its plug-in states from
//! the state store, a read puts them there, and an export keeps the file
//! for the client's next chunks.
//!
//! Rules:
//!
//! - Preset jobs run in order with the other storage jobs, so one client's
//!   requests are answered in the order that it sent them.
//! - A request with no request ID, and every request while no storage
//!   thread runs, runs at once on the caller's thread. With no store, the
//!   factory presets list and read with no file work.
//! - A preset request never changes the running show, so a job is bound
//!   to nothing: a load or a follow change does not stop it.

use std::collections::HashMap;
use std::time::Instant;

use lambda_model::PresetId;
use lambda_protocol::{EngineMessage, Failure, MAX_CHUNK, PresetRequest, RequestId, Response};

use super::{EngineControl, UploadKind, chunk_of};
use crate::control::{Origin, Outgoing};
use crate::store::{Job, JobResult, PresetJob, PresetResult, StoreError, Ticket};

/// The preset jobs on the storage thread, by ticket.
pub(super) type PresetJobs = HashMap<Ticket, Waiting>;

/// Who waits for a preset job's answer, and what its result does.
#[derive(Debug)]
pub(super) struct Waiting {
    from: Origin,
    id: Option<RequestId>,
    /// For an export: its scope and the offset of the chunk to answer.
    export: Option<(Option<PresetId>, u64)>,
}

impl EngineControl {
    /// Answers a preset request, now or, when `id` is set and a storage
    /// thread runs, in a later tick (`None` now). A preset file holds its
    /// plug-in states' bytes; in messages they are by reference, and the
    /// bytes are in the state store (a read puts them there, a save takes
    /// them). An export and an import move preset files, which hold the
    /// bytes.
    pub(super) fn preset_request(
        &mut self,
        from: Origin,
        id: Option<RequestId>,
        request: PresetRequest,
        now: Instant,
    ) -> Option<Response> {
        let mut waiting = Waiting {
            from,
            id,
            export: None,
        };
        let job = match request {
            PresetRequest::List { filter, offset } => PresetJob::List { filter, offset },
            PresetRequest::Get(preset) => PresetJob::Get(preset),
            PresetRequest::Save(mut preset) => {
                for state in preset.states_mut() {
                    if state.bytes().is_some() {
                        return Some(Response::Failed(Failure::Unsupported));
                    }
                    if !self.states.attach(state) {
                        return Some(Response::Failed(Failure::StateNotFound));
                    }
                }
                PresetJob::Save(preset)
            }
            PresetRequest::Rename { preset, name } => PresetJob::Rename { id: preset, name },
            PresetRequest::Delete(preset) => PresetJob::Delete(preset),
            PresetRequest::Export { preset, offset } => {
                let export = self.export_of(from);
                let kept = export.as_ref().is_some_and(|(scope, _)| *scope == preset);
                if offset != 0 && kept {
                    return Some(self.export_chunk(from, offset));
                }
                // Offset 0 builds the file again.
                *export = None;
                waiting.export = Some((preset, offset));
                PresetJob::Export(preset)
            }
            PresetRequest::Import(chunk) => {
                match self.upload(from, UploadKind::Presets, chunk, now) {
                    Ok(Some(bytes)) => PresetJob::Import(bytes),
                    Ok(None) => return Some(Response::Done),
                    Err(failure) => return Some(Response::Failed(failure)),
                }
            }
        };
        let job = match self.autosave.as_mut() {
            Some(autosave) if id.is_some() => match autosave.queue(Job::Preset(job)) {
                Ok(ticket) => {
                    self.preset_jobs.insert(ticket, waiting);
                    return None;
                }
                Err(Job::Preset(job)) => job,
                Err(_) => return Some(Response::Failed(Failure::Storage)),
            },
            _ => job,
        };
        let result = job.run(&self.presets);
        Some(self.finish_preset(&waiting, result))
    }

    /// Answers the preset job of `ticket` from its `result`.
    pub(super) fn finish_preset_job(
        &mut self,
        ticket: Ticket,
        result: JobResult,
        out: &mut Vec<Outgoing>,
    ) {
        let Some(waiting) = self.preset_jobs.remove(&ticket) else {
            return;
        };
        let answer = match result {
            JobResult::Preset(result) => self.finish_preset(&waiting, result),
            _ => Response::Failed(Failure::Storage),
        };
        if let (Origin::Client(to), Some(id)) = (waiting.from, waiting.id) {
            out.push(Outgoing {
                to,
                message: EngineMessage::Response(id, Box::new(answer)),
            });
        }
    }

    /// The answer of a preset job's result.
    fn finish_preset(&mut self, waiting: &Waiting, result: PresetResult) -> Response {
        let failed = |error: StoreError| Response::Failed(error.failure());
        match (result, waiting.export) {
            (PresetResult::List(page), _) => page.map_or_else(failed, Response::PresetList),
            (PresetResult::Get(Ok(mut preset)), _) => {
                for state in preset.states_mut() {
                    if let Some(bytes) = state.detach() {
                        self.states.put(bytes);
                    }
                }
                Response::Preset(preset)
            }
            (PresetResult::Get(Err(error)), _) => failed(error),
            (PresetResult::Done(done), _) => done.map_or_else(failed, |()| Response::Done),
            (PresetResult::Export(bytes), Some((scope, offset))) => match bytes {
                Ok(bytes) => {
                    // A client that left keeps no file.
                    let here = match waiting.from {
                        Origin::Local => true,
                        Origin::Client(client) => self.clients.contains_key(&client),
                    };
                    if here {
                        *self.export_of(waiting.from) = Some((scope, bytes));
                        self.export_chunk(waiting.from, offset)
                    } else {
                        chunk_of(&bytes, offset)
                            .map_or(Response::Failed(Failure::ChunkOrder), Response::PresetChunk)
                    }
                }
                Err(error) => failed(error),
            },
            (PresetResult::Export(_), None) => Response::Failed(Failure::Storage),
        }
    }

    /// The export that `from` keeps.
    fn export_of(&mut self, from: Origin) -> &mut super::Export {
        match from {
            Origin::Client(client) => &mut self.clients.entry(client).or_default().export,
            Origin::Local => &mut self.local_export,
        }
    }

    /// The chunk at `offset` of the export that `from` keeps. The last
    /// chunk ends the export and frees its bytes.
    fn export_chunk(&mut self, from: Origin, offset: u64) -> Response {
        let export = self.export_of(from);
        let Some((_, bytes)) = export.as_ref() else {
            return Response::Failed(Failure::Storage);
        };
        let chunk = chunk_of(bytes, offset)
            .map_or(Response::Failed(Failure::ChunkOrder), Response::PresetChunk);
        let more = usize::try_from(offset)
            .is_ok_and(|start| start.saturating_add(MAX_CHUNK) < bytes.len());
        if !more {
            *export = None;
        }
        chunk
    }
}
