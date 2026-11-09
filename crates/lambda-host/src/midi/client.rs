//! The state link shared by the MIDI and OSC input workers.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use lambda_model::Show;
use lambda_protocol::{
    ClientHello, ClientMessage, EngineMessage, PROTOCOL_VERSION, Request, RequestId, Response,
    Revision, StateMode, Subscribe,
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

/// Keeps a show mirror and one request in flight. Waiting for the commit's
/// delta prevents two queued MIDI toggles from reading the same mute state.
pub(crate) struct ControlLink {
    client: ClientHandle,
    show: Option<Box<Show>>,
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
                self.pending = None;
            }
            (Some(Pending::Request(expected)), Response::Committed(revision)) if id == expected => {
                self.pending = Some(Pending::Commit(revision));
            }
            (Some(Pending::Request(expected)), Response::Done) if id == expected => {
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
        Change, Channel, ChannelId, ChannelParam, ClockSource, InsertCount, ParamRef, ParamSet,
        ParamValue, ShowId,
    };
    use lambda_protocol::{Delta, EngineHello, EngineId, RunId, Subscribed};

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
        show.channels.push(Channel::new(
            ChannelId::generate(),
            "One",
            Width::Mono,
            InsertCount::Four,
        ));
        snapshot(&mut link, &mut inbox, &show, Revision(0));
        assert!(link.ready().is_some());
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
        // A restarted run supplies fresh state and can begin again at revision zero.
        show.channels[0].fader_db = -20.0;
        snapshot(&mut link, &mut inbox, &show, Revision(0));
        assert!(!link.ready().unwrap().channels[0].mute);
        assert_eq!(link.ready().unwrap().channels[0].fader_db, -20.0);
    }
}
