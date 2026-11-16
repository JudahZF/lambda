//! The state link shared by the MIDI and OSC workers.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use lambda_model::{Change, ParamRef, Ramp, Show};
use lambda_protocol::{
    ClientHello, ClientMessage, EngineMessage, Failure, PROTOCOL_VERSION, Request, RequestId,
    Response, Revision, StateMode, Subscribe,
};

use crate::clients::{ClientHandle, Disconnected, Hub};

/// An input worker cannot use its engine connection.
#[derive(Debug, thiserror::Error)]
pub enum ControlError {
    /// The engine control loop stopped.
    #[error(transparent)]
    Disconnected(#[from] Disconnected),
    /// The engine refused the input client's hello.
    #[error("the engine refused the input client's hello")]
    Refused,
    /// The engine did not supply the requested show snapshot.
    #[error("the engine did not supply a show snapshot")]
    MissingSnapshot,
}

#[derive(Clone, Copy)]
enum Pending {
    Subscribe(RequestId),
    Request(RequestId),
    Commit(Revision),
}

/// What changed in the show mirror since the last
/// [`ControlLink::take_changes`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Changes {
    /// The targets of committed parameter sets, in order.
    pub(crate) sets: Vec<ParamRef>,
    /// The committed parameter sets with a ramp that is not zero, in
    /// order: the target and the ramp.
    pub(crate) ramps: Vec<(ParamRef, Ramp)>,
    /// A structural edit committed.
    pub(crate) edited: bool,
    /// A new show or a new snapshot: anything may differ.
    pub(crate) replaced: bool,
}

/// Keeps a show mirror and one request in flight. Waiting for the commit's
/// delta prevents two queued MIDI toggles from reading the same mute state.
pub(crate) struct ControlLink {
    client: ClientHandle,
    show: Option<Box<Show>>,
    changes: Changes,
    revision: Revision,
    next: u32,
    pending: Option<Pending>,
    rejected: Arc<AtomicU64>,
}

impl ControlLink {
    /// Attaches one input client and sends its hello.
    pub(crate) fn new(hub: &Hub, rejected: Arc<AtomicU64>) -> Result<Self, ControlError> {
        let client = hub.attach();
        client.send(ClientMessage::Hello(ClientHello {
            version: PROTOCOL_VERSION,
            token: None,
        }))?;
        Ok(Self {
            client,
            show: None,
            changes: Changes::default(),
            revision: Revision(0),
            next: 1,
            pending: None,
            rejected,
        })
    }

    /// Applies queued engine messages and updates request readiness.
    pub(crate) fn poll(&mut self) -> Result<(), ControlError> {
        // Bound work so an input worker can always stop promptly.
        for _ in 0..256 {
            let Some(message) = self.client.try_recv()? else {
                break;
            };
            match message {
                EngineMessage::Hello(_) => self.subscribe()?,
                EngineMessage::Refused(_) => return Err(ControlError::Refused),
                EngineMessage::Response(id, response) => {
                    self.response(id, *response)?;
                }
                EngineMessage::Delta(delta) => {
                    if let Some(show) = &mut self.show
                        && delta.revision > self.revision
                    {
                        if delta.revision.0 != self.revision.0.saturating_add(1)
                            || show.apply_change(&delta.change).is_err()
                        {
                            self.subscribe()?;
                        } else {
                            self.revision = delta.revision;
                            match delta.change {
                                Change::Sets(sets) => {
                                    self.changes.sets.extend(sets.iter().map(|set| set.target));
                                    self.changes.ramps.extend(sets.iter().filter_map(|set| {
                                        let ramp = set.ramp.filter(|ramp| *ramp != Ramp::ZERO)?;
                                        Some((set.target, ramp))
                                    }));
                                }
                                Change::Edits(_) => self.changes.edited = true,
                                Change::Show(_) => self.changes.replaced = true,
                            }
                        }
                    }
                }
                EngineMessage::Capabilities(_)
                | EngineMessage::Meters(_)
                | EngineMessage::Telemetry(_)
                | EngineMessage::Host(_)
                | EngineMessage::Midi(_) => {}
            }
            if let Some(Pending::Commit(revision)) = self.pending
                && self.revision >= revision
            {
                self.pending = None;
            }
        }
        Ok(())
    }

    /// The current show when no request or snapshot is pending.
    pub(crate) fn ready(&self) -> Option<&Show> {
        if self.pending.is_none() {
            self.show.as_deref()
        } else {
            None
        }
    }

    /// The show mirror, also while a request is pending.
    pub(crate) fn show(&self) -> Option<&Show> {
        self.show.as_deref()
    }

    /// Takes what changed in the mirror since the last call.
    pub(crate) fn take_changes(&mut self) -> Changes {
        std::mem::take(&mut self.changes)
    }

    /// Sends one request. The caller must first obtain a ready show.
    pub(crate) fn send(&mut self, request: Request) -> Result<(), ControlError> {
        let id = self.request_id();
        self.client.send(ClientMessage::Request(id, request))?;
        self.pending = Some(Pending::Request(id));
        Ok(())
    }

    fn subscribe(&mut self) -> Result<(), ControlError> {
        self.show = None;
        let id = self.request_id();
        self.client.send(ClientMessage::Request(
            id,
            Request::Subscribe(Subscribe {
                state: StateMode::Snapshot,
                meters: Vec::new(),
                telemetry: false,
                midi: false,
                ..Subscribe::default()
            }),
        ))?;
        self.pending = Some(Pending::Subscribe(id));
        Ok(())
    }

    fn response(&mut self, id: RequestId, response: Response) -> Result<(), ControlError> {
        match (self.pending, response) {
            (Some(Pending::Subscribe(expected)), Response::Subscribed(state)) if id == expected => {
                self.show = Some(state.snapshot.ok_or(ControlError::MissingSnapshot)?);
                self.revision = state.revision;
                self.changes = Changes {
                    replaced: true,
                    ..Changes::default()
                };
                self.pending = None;
            }
            (Some(Pending::Request(expected)), Response::Committed(revision)) if id == expected => {
                self.pending = Some(Pending::Commit(revision));
            }
            // Go with no next scene, or Undo with no recall to take back:
            // a press that does nothing, not a rejected request.
            (
                Some(Pending::Request(expected)),
                Response::Done | Response::Failed(Failure::NothingToRecall),
            ) if id == expected => {
                self.pending = None;
            }
            (Some(Pending::Request(expected)), _) if id == expected => {
                self.rejected.fetch_add(1, Ordering::Relaxed);
                self.pending = None;
            }
            _ => {}
        }
        Ok(())
    }

    fn request_id(&mut self) -> RequestId {
        let id = RequestId(self.next);
        self.next = self.next.wrapping_add(1);
        id
    }
}

#[cfg(test)]
mod tests {
    use lambda_dsp::{SampleRate, Width};
    use lambda_model::{
        Change, Channel, ChannelId, ChannelParam, ClockSource, ParamRef, ParamSet, ParamValue,
        ShowId,
    };
    use lambda_protocol::{Delta, EngineHello, EngineId, RunId, SceneRequest, Subscribed};

    use crate::clients::{Inbound, Inbox};

    use super::*;

    fn snapshot(link: &mut ControlLink, inbox: &mut Inbox, show: &Show, revision: Revision) {
        let client = link.client.id();
        inbox.send(
            client,
            EngineMessage::Hello(EngineHello {
                version: PROTOCOL_VERSION,
                engine: EngineId(uuid::Uuid::nil()),
                run: RunId::generate(),
            }),
        );
        link.poll().unwrap();
        assert!(link.ready().is_none());
        let events = inbox.drain();
        let [Inbound::Message(_, ClientMessage::Request(id, Request::Subscribe(_)))] =
            events.as_slice()
        else {
            panic!("input did not subscribe")
        };
        inbox.send(
            client,
            EngineMessage::Response(
                *id,
                Box::new(Response::Subscribed(Subscribed {
                    revision,
                    snapshot: Some(Box::new(show.clone())),
                })),
            ),
        );
        link.poll().unwrap();
    }

    #[test]
    #[allow(
        clippy::float_cmp,
        reason = "the snapshot copies control values without arithmetic"
    )]
    fn waits_for_commit_delta_and_resubscribes_after_restart() {
        let (hub, mut inbox) = Inbox::new();
        let mut link = ControlLink::new(&hub, Arc::new(AtomicU64::new(0))).unwrap();
        inbox.drain(); // Consume the initial hello.
        let mut show = Show::new(
            ShowId::generate(),
            "Input",
            SampleRate::Hz48000,
            ClockSource::Local(String::new()),
        );
        show.channels
            .push(Channel::new(ChannelId::generate(), "One", Width::Mono));
        snapshot(&mut link, &mut inbox, &show, Revision(0));
        assert!(link.ready().is_some());
        assert!(
            link.take_changes().replaced,
            "the first snapshot is a new show"
        );
        let set = ParamSet {
            target: ParamRef::Channel(show.channels[0].id, ChannelParam::Mute),
            value: ParamValue::Switch(true),
            ramp: None,
        };
        link.send(Request::Set(vec![set])).unwrap();
        let events = inbox.drain();
        let [Inbound::Message(client, ClientMessage::Request(id, _))] = events.as_slice() else {
            panic!("missing parameter request")
        };
        inbox.send(
            *client,
            EngineMessage::Response(*id, Box::new(Response::Committed(Revision(1)))),
        );
        link.poll().unwrap();
        assert!(
            link.ready().is_none(),
            "a response is not yet a mirrored commit"
        );
        inbox.send(
            *client,
            EngineMessage::Delta(Delta {
                revision: Revision(1),
                change: Change::Sets(vec![set]),
            }),
        );
        link.poll().unwrap();
        assert!(link.ready().unwrap().channels[0].mute);
        // Feedback comes from these: the targets of the delta's sets.
        assert_eq!(
            link.take_changes(),
            Changes {
                sets: vec![set.target],
                ..Changes::default()
            }
        );
        assert_eq!(link.take_changes(), Changes::default());
        // A restarted run supplies fresh state and can begin again at revision zero.
        show.channels[0].fader_db = -20.0;
        snapshot(&mut link, &mut inbox, &show, Revision(0));
        assert!(
            link.take_changes().replaced,
            "a new snapshot replaces the show"
        );
        assert!(!link.ready().unwrap().channels[0].mute);
        assert_eq!(link.ready().unwrap().channels[0].fader_db, -20.0);
    }

    /// Go with no next scene and Undo with nothing to take back do
    /// nothing: the link is ready again and counts no rejection. Another
    /// failure is a rejection.
    #[test]
    fn nothing_to_recall_is_not_a_rejection() {
        let (hub, mut inbox) = Inbox::new();
        let rejected = Arc::new(AtomicU64::new(0));
        let mut link = ControlLink::new(&hub, Arc::clone(&rejected)).unwrap();
        inbox.drain();
        let show = Show::new(
            ShowId::generate(),
            "Scenes",
            SampleRate::Hz48000,
            ClockSource::Local(String::new()),
        );
        snapshot(&mut link, &mut inbox, &show, Revision(0));
        for (failure, count) in [(Failure::NothingToRecall, 0), (Failure::NotInControl, 1)] {
            link.send(Request::Scene(SceneRequest::Go)).unwrap();
            let events = inbox.drain();
            let [Inbound::Message(client, ClientMessage::Request(id, _))] = events.as_slice()
            else {
                panic!("missing scene request")
            };
            inbox.send(
                *client,
                EngineMessage::Response(*id, Box::new(Response::Failed(failure))),
            );
            link.poll().unwrap();
            assert!(link.ready().is_some(), "{failure:?} ends the request");
            assert_eq!(rejected.load(Ordering::Relaxed), count, "{failure:?}");
        }
    }
}
