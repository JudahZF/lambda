//! The client hub: how the UI, WebSocket sessions, MIDI and OSC reach the
//! engine's control thread.
//!
//! The control loop owns an [`Inbox`]. Every client holds a [`ClientHandle`]
//! made by a [`Hub`]. A handle sends [`ClientMessage`]s to the control loop
//! and receives the [`EngineMessage`]s that the loop routes to it. Dropping a
//! handle detaches the client.
//!
//! Nothing here runs on a real-time thread, so the channels may allocate.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use lambda_engine::control::{ClientId, Outgoing};
use lambda_protocol::{ClientMessage, ClientsRequest, EngineMessage, Failure, Response};
use tokio::sync::Notify;

use crate::server::PairingState;

/// The paired clients of the server that serves this hub, while it runs.
type Registry = Arc<Mutex<Weak<Mutex<PairingState>>>>;

/// The control loop is gone, so the client can no longer talk to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the engine control loop has stopped")]
pub struct Disconnected;

/// An event for the control loop.
#[derive(Debug)]
pub enum Inbound {
    /// A client sent a message.
    Message(ClientId, ClientMessage),
    /// A client detached: its handle was dropped or its backlog filled.
    Detached(ClientId),
}

/// What the inbox's channel carries: a client event, or a wake-up of the
/// control loop ([`Waker`]), which the inbox never returns.
#[derive(Debug)]
enum Envelope {
    Event(Inbound),
    Wake,
}

impl Envelope {
    fn event(self) -> Option<Inbound> {
        match self {
            Self::Event(event) => Some(event),
            Self::Wake => None,
        }
    }
}

/// Wakes the control loop from its idle wait ([`Inbox::wait`]), so work
/// that another thread finished for it goes out at once, not at the next
/// tick. A loop that has stopped ignores it.
#[derive(Clone, Debug)]
pub struct Waker(Sender<Envelope>);

impl Waker {
    /// Ends the control loop's idle wait now.
    pub fn wake(&self) {
        let _ = self.0.send(Envelope::Wake);
    }
}

#[derive(Debug)]
enum Queue {
    Unbounded(Sender<EngineMessage>),
    Bounded(SyncSender<EngineMessage>),
}

/// Wakes the client's [`ClientHandle::ready`] when it is dropped.
#[derive(Debug)]
struct WakeOnDrop(Arc<Notify>);

impl Drop for WakeOnDrop {
    fn drop(&mut self) {
        self.0.notify_one();
    }
}

#[derive(Debug)]
struct Outbox {
    queue: Queue,
    connected: Arc<AtomicBool>,
    /// Declared after `queue`: fields drop in order, so a reader that this
    /// wakes finds the queue closed.
    wake: WakeOnDrop,
}

impl Outbox {
    fn send(&self, message: EngineMessage) -> Result<(), Disconnected> {
        match &self.queue {
            Queue::Unbounded(sender) => sender.send(message).map_err(|_| Disconnected),
            Queue::Bounded(sender) => sender.try_send(message).map_err(|_| Disconnected),
        }?;
        self.wake.0.notify_one();
        Ok(())
    }
}

/// Makes client handles. Clone it freely; every clone feeds the same inbox.
#[derive(Clone, Debug)]
pub struct Hub {
    next: Arc<AtomicU64>,
    inbound: Sender<Envelope>,
    attach: Sender<(ClientId, Outbox)>,
    registry: Registry,
}

impl Hub {
    /// Lets the control loop answer requests about the paired clients of
    /// `state` ([`Inbox::clients_request`]).
    pub(crate) fn serve_clients(&self, state: &Arc<Mutex<PairingState>>) {
        if let Ok(mut registry) = self.registry.lock() {
            *registry = Arc::downgrade(state);
        }
    }

    /// A waker of the control loop that owns this hub's inbox.
    pub fn waker(&self) -> Waker {
        Waker(self.inbound.clone())
    }

    /// Attaches a new client. The control loop learns of it at its next
    /// [`Inbox::drain`], before any message from it.
    pub fn attach(&self) -> ClientHandle {
        let (sender, from_engine) = mpsc::channel();
        self.attach_queue(Queue::Unbounded(sender), from_engine)
    }

    /// Attaches a remote client with a bounded backlog. A full queue detaches
    /// the client without blocking the control thread.
    pub fn attach_bounded(&self, capacity: std::num::NonZeroUsize) -> ClientHandle {
        let (sender, from_engine) = mpsc::sync_channel(capacity.get());
        self.attach_queue(Queue::Bounded(sender), from_engine)
    }

    fn attach_queue(&self, queue: Queue, from_engine: Receiver<EngineMessage>) -> ClientHandle {
        let id = ClientId(self.next.fetch_add(1, Ordering::Relaxed));
        let connected = Arc::new(AtomicBool::new(true));
        let wake = Arc::new(Notify::new());
        let to_client = Outbox {
            queue,
            connected: Arc::clone(&connected),
            wake: WakeOnDrop(Arc::clone(&wake)),
        };
        // If the loop has stopped, the handle reports `Disconnected` on use.
        let _ = self.attach.send((id, to_client));
        ClientHandle {
            id,
            inbound: self.inbound.clone(),
            from_engine,
            connected,
            wake,
        }
    }
}

/// One client's connection to the control loop.
#[derive(Debug)]
pub struct ClientHandle {
    id: ClientId,
    inbound: Sender<Envelope>,
    from_engine: Receiver<EngineMessage>,
    connected: Arc<AtomicBool>,
    wake: Arc<Notify>,
}

impl ClientHandle {
    /// The client's ID.
    pub fn id(&self) -> ClientId {
        self.id
    }

    /// Sends a message to the engine.
    ///
    /// # Errors
    ///
    /// The control loop has stopped or the client was detached.
    pub fn send(&self, message: ClientMessage) -> Result<(), Disconnected> {
        if !self.connected.load(Ordering::Acquire) {
            return Err(Disconnected);
        }
        self.inbound
            .send(Envelope::Event(Inbound::Message(self.id, message)))
            .map_err(|_| Disconnected)
    }

    /// Takes the next message from the engine, if one is waiting.
    ///
    /// # Errors
    ///
    /// The client was detached, or the control loop stopped and no message is left.
    pub fn try_recv(&self) -> Result<Option<EngineMessage>, Disconnected> {
        if !self.connected.load(Ordering::Acquire) {
            return Err(Disconnected);
        }
        match self.from_engine.try_recv() {
            Ok(message) => Ok(Some(message)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(Disconnected),
        }
    }

    /// A future that ends when [`Self::try_recv`] may have something: the
    /// engine sent a message, or the client was detached, or the control
    /// loop stopped. A wake can find nothing new. One wake can stand for
    /// many messages, so the reader takes what is there before it waits
    /// again. The future does not borrow the handle, so a task can hold it
    /// across an `.await`.
    pub fn ready(&self) -> impl Future<Output = ()> + Send + 'static {
        let wake = Arc::clone(&self.wake);
        async move { wake.notified().await }
    }

    /// Waits up to `timeout` for the next message from the engine.
    ///
    /// # Errors
    ///
    /// The client was detached, or the control loop stopped and no message is left.
    pub fn recv_timeout(&self, timeout: Duration) -> Result<Option<EngineMessage>, Disconnected> {
        if !self.connected.load(Ordering::Acquire) {
            return Err(Disconnected);
        }
        match self.from_engine.recv_timeout(timeout) {
            Ok(message) => Ok(Some(message)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(Disconnected),
        }
    }
}

impl Drop for ClientHandle {
    fn drop(&mut self) {
        let _ = (self.inbound).send(Envelope::Event(Inbound::Detached(self.id)));
    }
}

/// The control loop's end of the hub.
#[derive(Debug)]
pub struct Inbox {
    inbound: Receiver<Envelope>,
    attach: Receiver<(ClientId, Outbox)>,
    clients: HashMap<ClientId, Outbox>,
    detached: Vec<Inbound>,
    registry: Registry,
}

impl Inbox {
    /// The answer to a request about the paired clients:
    /// `Failed(Unsupported)` while no server serves this hub. The caller
    /// checks the sender's access: the server refuses it from a client
    /// without full access.
    pub fn clients_request(&self, request: ClientsRequest) -> Response {
        let state = self.registry.lock().ok().and_then(|weak| weak.upgrade());
        state.map_or(Response::Failed(Failure::Unsupported), |state| {
            crate::server::answer_clients(&state, request)
        })
    }

    /// Makes a hub and its inbox.
    pub fn new() -> (Hub, Self) {
        let (inbound_tx, inbound) = mpsc::channel();
        let (attach_tx, attach) = mpsc::channel();
        let registry = Registry::default();
        let hub = Hub {
            next: Arc::new(AtomicU64::new(1)),
            inbound: inbound_tx,
            attach: attach_tx,
            registry: Arc::clone(&registry),
        };
        let inbox = Self {
            inbound,
            attach,
            clients: HashMap::new(),
            detached: Vec::new(),
            registry,
        };
        (hub, inbox)
    }

    /// Takes every waiting event, in order. New clients are registered
    /// first, so a reply to a client's first message can reach it.
    pub fn drain(&mut self) -> Vec<Inbound> {
        self.register();
        let mut events = std::mem::take(&mut self.detached);
        events.extend(self.inbound.try_iter().filter_map(Envelope::event));
        for event in &events {
            if let Inbound::Detached(id) = event {
                self.clients.remove(id);
            }
        }
        events
    }

    /// Waits up to `timeout` for one event or a wake-up, then takes every
    /// other waiting event. Use it as the control loop's idle wait.
    pub fn wait(&mut self, timeout: Duration) -> Vec<Inbound> {
        match self.inbound.recv_timeout(timeout).map(Envelope::event) {
            Ok(Some(first)) => {
                self.register();
                if let Inbound::Detached(id) = &first {
                    self.clients.remove(id);
                }
                let mut events = vec![first];
                events.extend(self.drain());
                events
            }
            Ok(None) | Err(_) => self.drain(),
        }
    }

    /// Sends a message to one client. A detached client is skipped.
    pub fn send(&mut self, to: ClientId, message: EngineMessage) {
        self.register();
        if let Some(client) = self.clients.get(&to)
            && client.send(message).is_err()
            && let Some(client) = self.clients.remove(&to)
        {
            client.connected.store(false, Ordering::Release);
            self.detached.push(Inbound::Detached(to));
        }
    }

    /// Sends every outgoing message to its client, in order.
    pub fn deliver(&mut self, outgoing: impl IntoIterator<Item = Outgoing>) {
        for Outgoing { to, message } in outgoing {
            self.send(to, message);
        }
    }

    /// The clients that are attached now.
    pub fn clients(&self) -> impl Iterator<Item = ClientId> + '_ {
        self.clients.keys().copied()
    }

    fn register(&mut self) {
        for (id, sender) in self.attach.try_iter() {
            self.clients.insert(id, sender);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The control loop must see a detach after the client's last message,
    /// so it can answer it and then drop the client's state.
    #[test]
    fn events_keep_order_and_detach_comes_last() {
        let (hub, mut inbox) = Inbox::new();
        let client = hub.attach();
        let id = client.id();
        drop(client);
        let events = inbox.drain();
        assert!(matches!(events.as_slice(), [Inbound::Detached(d)] if *d == id));
        assert_eq!(inbox.clients().count(), 0);
    }

    /// A message for a detached client must not stop delivery to others.
    #[test]
    fn delivery_skips_detached_clients() {
        let (hub, mut inbox) = Inbox::new();
        let gone = hub.attach();
        let stays = hub.attach();
        let gone_id = gone.id();
        drop(gone);
        inbox.drain();
        let message = EngineMessage::Hello(lambda_protocol::EngineHello {
            version: lambda_protocol::PROTOCOL_VERSION,
            engine: lambda_protocol::EngineId(uuid::Uuid::nil()),
            run: lambda_protocol::RunId(uuid::Uuid::nil()),
        });
        inbox.deliver([
            Outgoing {
                to: gone_id,
                message: message.clone(),
            },
            Outgoing {
                to: stays.id(),
                message: message.clone(),
            },
        ]);
        assert_eq!(stays.try_recv(), Ok(Some(message)));
    }

    /// A wake-up ends the idle wait at once and is no event.
    #[test]
    fn a_wake_ends_the_wait_with_no_event() {
        let (hub, mut inbox) = Inbox::new();
        hub.waker().wake();
        let start = std::time::Instant::now();
        assert!(inbox.wait(Duration::from_secs(5)).is_empty());
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn a_full_remote_queue_detaches_without_blocking_other_clients() {
        let (hub, mut inbox) = Inbox::new();
        let slow = hub.attach_bounded(std::num::NonZeroUsize::MIN);
        let fast = hub.attach();
        let message = EngineMessage::Response(
            lambda_protocol::RequestId(1),
            Box::new(lambda_protocol::Response::Done),
        );
        inbox.send(slow.id(), message.clone());
        inbox.send(slow.id(), message.clone());
        inbox.send(fast.id(), message.clone());
        assert_eq!(slow.try_recv(), Err(Disconnected));
        assert_eq!(slow.recv_timeout(Duration::ZERO), Err(Disconnected));
        assert_eq!(fast.try_recv(), Ok(Some(message)));
        assert!(matches!(inbox.drain().as_slice(), [Inbound::Detached(id)] if *id == slow.id()));
        assert_eq!(inbox.clients().collect::<Vec<_>>(), vec![fast.id()]);
    }

    /// The WebSocket bridge waits on `ready`, not on a timer, so each change
    /// that `try_recv` can see must wake it: a message, the detach of a full
    /// queue, and the end of the control loop.
    #[test]
    fn ready_wakes_on_a_message_a_detach_and_a_stop() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let woken = |client: &ClientHandle| {
            let ready = client.ready();
            runtime
                .block_on(async { tokio::time::timeout(Duration::from_secs(5), ready).await })
                .is_ok()
        };
        let (hub, mut inbox) = Inbox::new();
        let slow = hub.attach_bounded(std::num::NonZeroUsize::MIN);
        let other = hub.attach();
        let message = EngineMessage::Pong;
        inbox.send(slow.id(), message.clone());
        assert!(woken(&slow));
        // The queue stays full, so the next message detaches the client.
        inbox.send(slow.id(), message);
        assert!(woken(&slow));
        assert_eq!(slow.try_recv(), Err(Disconnected));
        drop(inbox);
        assert!(woken(&other));
        assert_eq!(other.try_recv(), Err(Disconnected));
    }
}
