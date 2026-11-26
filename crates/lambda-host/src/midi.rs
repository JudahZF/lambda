//! MIDI inputs and outputs through `CoreMIDI` or ALSA. Parsing, map
//! matching and feedback ([`feedback`]) are pure. One worker serves every
//! port: it has one attached engine client and follows show deltas. Ports
//! come and go: [`MidiPorts::reconnect`] opens named ports that appeared
//! and closes ports that are gone. A learn queue receives every supported
//! input message, for MIDI learn in the UI.
//!
//! An input and an output with the same port name are one controller: a
//! move on that input holds the feedback of that binding on that output
//! ([`feedback::HOLD`]).
//!
//! A Mackie Control surface ([`mackie`]) has a port pair for each unit,
//! apart
//! from the MIDI map ports. The same worker runs it: the input callback
//! copies each message into a fixed [`mackie::wire::Packet`], and the
//! worker turns the surface's state machine into requests and bytes.

pub(crate) mod client;
pub mod feedback;
pub mod mackie;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use lambda_model::{
    MidiAction, MidiBinding, MidiChannel, MidiMessage, MidiPattern, ParamSet, SceneStep, Show,
    StripRef, U7,
};
use lambda_protocol::{Request, SceneRequest, SurfaceSettings, SurfaceState, SurfaceUnit};
use midir::{MidiInput, MidiInputConnection, MidiInputPort, MidiOutput, MidiOutputConnection};

use crate::clients::Hub;
use client::{ControlLink, MeterLink};
use feedback::Feedback;
use mackie::Surface;
use mackie::wire::Packet;

pub use client::ControlError;

const POLL: Duration = Duration::from_millis(5);
const QUEUE_CAPACITY: usize = 1024;

/// How often the host calls [`MidiPorts::reconnect`].
pub const RECONNECT_INTERVAL: Duration = Duration::from_secs(2);

/// The capacity of a learn queue. When it is full, new messages are dropped.
pub const LEARN_CAPACITY: usize = 64;

/// One supported, complete MIDI channel message. Channels use 0 to 15.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MidiEvent {
    /// A controller number and its data value.
    ControlChange {
        /// The MIDI channel.
        channel: MidiChannel,
        /// The controller number.
        controller: U7,
        /// The controller value.
        value: U7,
    },
    /// A note. Velocity zero means release, including Note On with zero velocity.
    Note {
        /// The MIDI channel.
        channel: MidiChannel,
        /// The note number.
        note: U7,
        /// The attack velocity, or zero on release.
        velocity: U7,
    },
    /// A program number, 0 to 127, matched by the show's MIDI map.
    ProgramChange {
        /// The MIDI channel.
        channel: MidiChannel,
        /// The program number.
        program: U7,
    },
    /// A 14-bit pitch bend, 0 to 16383, as a motor fader sends it.
    PitchBend {
        /// The MIDI channel.
        channel: MidiChannel,
        /// The value.
        value: u16,
    },
}

impl MidiEvent {
    /// The MIDI map pattern that matches this message.
    pub fn pattern(self) -> MidiPattern {
        let (channel, message) = match self {
            Self::ControlChange {
                channel,
                controller,
                ..
            } => (channel, MidiMessage::ControlChange(controller)),
            Self::Note { channel, note, .. } => (channel, MidiMessage::Note(note)),
            Self::ProgramChange { channel, program } => {
                (channel, MidiMessage::ProgramChange(program))
            }
            Self::PitchBend { channel, .. } => (channel, MidiMessage::PitchBend),
        };
        MidiPattern { channel, message }
    }

    /// The data value on the scale of its message
    /// ([`MidiMessage::full_scale`]): the controller value, the velocity,
    /// the program or the pitch bend.
    pub fn value(self) -> u16 {
        match self {
            Self::ControlChange { value, .. } => value.get().into(),
            Self::Note { velocity, .. } => velocity.get().into(),
            Self::ProgramChange { program, .. } => program.get().into(),
            Self::PitchBend { value, .. } => value,
        }
    }
}

/// Parses a complete message from midir. Unsupported or malformed messages
/// return `None`. Running status must already be resolved by the MIDI backend.
pub fn parse(bytes: &[u8]) -> Option<MidiEvent> {
    let status = *bytes.first()?;
    let channel = MidiChannel::new(status & 0x0f)?;
    match (status & 0xf0, bytes) {
        (0xb0, [_, controller, value]) => Some(MidiEvent::ControlChange {
            channel,
            controller: U7::new(*controller)?,
            value: U7::new(*value)?,
        }),
        (0x80 | 0x90, [_, note, velocity]) => {
            let velocity = U7::new(*velocity)?;
            Some(MidiEvent::Note {
                channel,
                note: U7::new(*note)?,
                velocity: if status & 0xf0 == 0x80 {
                    U7::new(0)?
                } else {
                    velocity
                },
            })
        }
        (0xc0, [_, program]) => Some(MidiEvent::ProgramChange {
            channel,
            program: U7::new(*program)?,
        }),
        // Least significant 7 bits first.
        (0xe0, [_, low, high]) => Some(MidiEvent::PitchBend {
            channel,
            value: u16::from(U7::new(*low)?.get()) | u16::from(U7::new(*high)?.get()) << 7,
        }),
        _ => None,
    }
}

/// The binding that `event` matches: the first one with its pattern.
pub fn binding(show: &Show, event: MidiEvent) -> Option<(usize, &MidiBinding)> {
    let pattern = event.pattern();
    show.midi
        .0
        .iter()
        .enumerate()
        .find(|(_, binding)| binding.pattern == pattern)
}

/// Matches the first binding and makes an engine request from the current
/// show ([`action_request`]). Only a trigger
/// ([`MidiMessage::triggers`]) toggles, sets a fixed value, recalls, steps
/// through the scenes or clears the solos. Invalid targets return `None`.
pub fn request(show: &Show, event: MidiEvent) -> Option<Request> {
    let data = event.value();
    let (_, binding) = binding(show, event)?;
    let message = binding.pattern.message;
    action_request(
        show,
        &binding.action,
        message.triggers(data),
        message.position(data),
    )
}

/// The engine request of `action` at `position` (0 to 1) of its scale, with
/// or without a `trigger`, from the current show. A scene Go recalls
/// whichever scene is next. `None` for an invalid target, and for an
/// action that needs a trigger without one.
pub fn action_request(
    show: &Show,
    action: &MidiAction,
    trigger: bool,
    position: f32,
) -> Option<Request> {
    match *action {
        MidiAction::RecallScene(scene) => {
            show.scene(scene).ok()?;
            return trigger.then_some(Request::Scene(SceneRequest::Recall(scene)));
        }
        MidiAction::Scene(step) => {
            return trigger.then_some(Request::Scene(match step {
                SceneStep::Go => SceneRequest::Go(None),
                SceneStep::Next => SceneRequest::Next,
                SceneStep::Previous => SceneRequest::Previous,
                SceneStep::Undo => SceneRequest::Undo,
            }));
        }
        MidiAction::ClearSolo => return trigger.then_some(Request::ClearSolo),
        _ => {}
    }
    let target = action.target()?;
    let (current, spec) = show.param(&target).ok()?;
    let set = ParamSet {
        target,
        value: action.value(trigger, position, current, &spec)?,
        ramp: None,
    };
    show.check_set(&set).ok()?;
    Some(Request::Set(vec![set]))
}

/// MIDI startup or worker failure.
#[derive(Debug, thiserror::Error)]
pub enum MidiError {
    /// `CoreMIDI` or ALSA could not open a port.
    #[error("MIDI backend: {0}")]
    Backend(String),
    /// No port has the configured name.
    #[error("MIDI port not found: {0}")]
    MissingPort(String),
    /// Several ports have the configured name, or it occurs twice in settings.
    #[error("MIDI port name is not unique: {0}")]
    AmbiguousPort(String),
    /// The worker could not use the engine.
    #[error(transparent)]
    Control(#[from] ControlError),
    /// The OS could not start the MIDI thread.
    #[error("could not start MIDI worker: {0}")]
    Thread(#[source] std::io::Error),
    /// The MIDI worker panicked.
    #[error("the MIDI worker panicked")]
    WorkerPanic,
}

/// Lists input names without connecting to a port.
///
/// # Errors
///
/// The MIDI backend or a port's name is not available.
pub fn input_ports() -> Result<Vec<String>, MidiError> {
    let input = MidiInput::new("Lambda inputs").map_err(backend)?;
    input
        .ports()
        .iter()
        .map(|port| input.port_name(port).map_err(backend))
        .collect()
}

/// Lists output names without connecting to a port.
///
/// # Errors
///
/// The MIDI backend or a port's name is not available.
pub fn output_ports() -> Result<Vec<String>, MidiError> {
    let output = MidiOutput::new("Lambda outputs").map_err(backend)?;
    output
        .ports()
        .iter()
        .map(|port| output.port_name(port).map_err(backend))
        .collect()
}

/// MIDI counters since this port set started.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MidiStats {
    /// Complete messages delivered by the MIDI backend.
    pub received: u64,
    /// Engine requests sent.
    pub sent: u64,
    /// Unsupported messages, inactive triggers or unmatched bindings.
    pub ignored: u64,
    /// Events lost because the bounded queue was full or closed.
    pub dropped: u64,
    /// Requests rejected by the engine.
    pub rejected: u64,
    /// Feedback messages sent to the outputs.
    pub feedback: u64,
}

#[derive(Default)]
struct Counters {
    received: AtomicU64,
    sent: AtomicU64,
    ignored: AtomicU64,
    dropped: AtomicU64,
    rejected: Arc<AtomicU64>,
    feedback: AtomicU64,
}

/// One named input and its open port, if any.
struct Input {
    name: String,
    /// The port ID and its connection.
    open: Option<(String, MidiInputConnection<()>)>,
}

/// One named output and the ID of its open port, if any. The worker holds
/// the connection.
struct Output {
    name: String,
    open: Option<String>,
}

/// A port that opened or closed, for the worker.
enum Opened {
    /// The output of this index opened (with its connection) or closed.
    Output(usize, Option<MidiOutputConnection>),
    /// The output of this surface unit opened (with its connection) or
    /// closed.
    SurfaceOutput(usize, Option<MidiOutputConnection>),
    /// The input of this surface unit opened again.
    SurfaceInput(usize),
    /// A message of a recalled scene, once, on the output of this index.
    Send(usize, Vec<u8>),
}

/// The ports of one unit of the Mackie Control surface.
struct UnitIo {
    ports: SurfaceUnit,
    /// The input's port ID and its connection.
    input: Option<(String, MidiInputConnection<()>)>,
    /// The ID of the open output port.
    output: Option<String>,
    /// The first port that did not open at the last reconnect.
    lost: Option<String>,
    /// True while the worker sees the unit answer.
    connected: Arc<AtomicBool>,
    events: SyncSender<Packet>,
}

/// Owns the configured MIDI ports and one non-real-time worker. Dropping
/// it closes only its own ports and joins its worker.
pub struct MidiPorts {
    inputs: Vec<Input>,
    outputs: Vec<Output>,
    events: SyncSender<(usize, MidiEvent)>,
    opened: Sender<Opened>,
    learn: Option<SyncSender<MidiEvent>>,
    /// The units of the Mackie Control surface, left to right.
    surface: Vec<UnitIo>,
    stop: Arc<AtomicBool>,
    counters: Arc<Counters>,
    worker: Option<JoinHandle<Result<(), MidiError>>>,
}

impl MidiPorts {
    /// Starts the worker for the exact input and output names and the
    /// Mackie Control `surface` from the host settings. It opens no port:
    /// call [`MidiPorts::reconnect`]. No port starts nothing. The attached
    /// client starts with hello and subscribes to the running show. Each
    /// supported input message of the MIDI map also goes to `learn`, if
    /// given, without waiting; a full queue drops it.
    ///
    /// # Errors
    ///
    /// A name occurs twice in one list, or the worker cannot start.
    pub fn start(
        inputs: &[String],
        outputs: &[String],
        surface: Option<&SurfaceSettings>,
        hub: &Hub,
        learn: Option<SyncSender<MidiEvent>>,
    ) -> Result<Self, MidiError> {
        for names in [inputs, outputs] {
            for (index, name) in names.iter().enumerate() {
                if names[..index].contains(name) {
                    return Err(MidiError::AmbiguousPort(name.clone()));
                }
            }
        }
        let (send, events) = mpsc::sync_channel(QUEUE_CAPACITY);
        let (opened, open) = mpsc::channel();
        let counters = Arc::new(Counters::default());
        let stop = Arc::new(AtomicBool::new(false));
        let units = surface.map_or(&[][..], |surface| &surface.units);
        let mut senders = Vec::new();
        let mut workers = Vec::new();
        for _ in units {
            let (events, packets) = mpsc::sync_channel(QUEUE_CAPACITY);
            let connected = Arc::new(AtomicBool::new(false));
            senders.push((events, Arc::clone(&connected)));
            workers.push(UnitWorker {
                packets,
                out: None,
                connected,
            });
        }
        let worker = if inputs.is_empty() && outputs.is_empty() && surface.is_none() {
            None
        } else {
            let worker = Worker {
                link: ControlLink::new(hub, Arc::clone(&counters.rejected))?,
                events,
                open,
                pairs: inputs
                    .iter()
                    .map(|name| outputs.iter().position(|output| output == name))
                    .collect(),
                outputs: outputs
                    .iter()
                    .map(|_| (None, Feedback::default()))
                    .collect(),
                map: Vec::new(),
                want: Vec::new(),
                surface: match surface {
                    Some(settings) => Some(SurfaceWorker {
                        machine: Surface::new(settings),
                        units: workers,
                        meters: MeterLink::new(hub)?,
                    }),
                    None => None,
                },
            };
            let stop = Arc::clone(&stop);
            let counters = Arc::clone(&counters);
            Some(
                thread::Builder::new()
                    .name("lambda-midi".into())
                    .spawn(move || worker.run(&stop, &counters))
                    .map_err(MidiError::Thread)?,
            )
        };
        Ok(Self {
            inputs: inputs
                .iter()
                .map(|name| Input {
                    name: name.clone(),
                    open: None,
                })
                .collect(),
            outputs: outputs
                .iter()
                .map(|name| Output {
                    name: name.clone(),
                    open: None,
                })
                .collect(),
            events: send,
            opened,
            learn,
            surface: (units.iter().zip(senders))
                .map(|(ports, (events, connected))| UnitIo {
                    ports: ports.clone(),
                    input: None,
                    output: None,
                    lost: None,
                    connected,
                    events,
                })
                .collect(),
            stop,
            counters,
            worker,
        })
    }

    /// Sends `bytes` once on the output named `port` (a message of a
    /// recalled scene).
    ///
    /// # Errors
    ///
    /// Why it cannot go: the settings name no such output, or it is not
    /// open, or the worker stopped.
    pub fn send(&self, port: &str, bytes: Vec<u8>) -> Result<(), &'static str> {
        let index = (self.outputs.iter())
            .position(|output| output.name == port)
            .ok_or("the host settings name no such MIDI output")?;
        if self.outputs[index].open.is_none() {
            return Err("the port is not open");
        }
        (self.opened.send(Opened::Send(index, bytes))).map_err(|_| "the MIDI worker stopped")
    }

    /// Opens each named port that has exactly one match and is not open on
    /// that port yet, and closes each port that is gone or not unique. Call
    /// it about every [`RECONNECT_INTERVAL`]. Gives the result of the
    /// inputs, then of the outputs.
    ///
    /// # Errors
    ///
    /// Each result: the backend failed, or a port is missing, not unique or
    /// did not open. The error names the first such port; the others still
    /// open.
    pub fn reconnect(&mut self) -> (Result<(), MidiError>, Result<(), MidiError>) {
        self.reconnect_surface();
        (self.reconnect_inputs(), self.reconnect_outputs())
    }

    /// True if the settings name ports of the MIDI map.
    pub fn maps(&self) -> bool {
        !self.inputs.is_empty() || !self.outputs.is_empty()
    }

    /// The state of each unit of the Mackie Control surface, left to right;
    /// empty without one.
    pub fn surface(&self) -> Vec<SurfaceState> {
        (self.surface.iter())
            .map(|unit| match &unit.lost {
                Some(port) => SurfaceState::PortLost(port.clone()),
                None if unit.connected.load(Ordering::Relaxed) => SurfaceState::Connected,
                None => SurfaceState::NoAnswer,
            })
            .collect()
    }

    /// Opens the surface ports that appeared and closes the ones that went,
    /// as [`MidiPorts::reconnect`] does for the map ports.
    fn reconnect_surface(&mut self) {
        for (index, surface) in self.surface.iter_mut().enumerate() {
            Self::reconnect_unit(index, surface, &self.opened, &self.counters);
        }
    }

    /// Reconnects the ports of surface unit `index`.
    fn reconnect_unit(
        index: usize,
        surface: &mut UnitIo,
        opened: &Sender<Opened>,
        counters: &Arc<Counters>,
    ) {
        let mut lost = None;
        let input = MidiInput::new("Lambda inputs")
            .map_err(backend)
            .and_then(|listing| {
                let ports = listing.ports();
                let names = ports
                    .iter()
                    .map(|port| listing.port_name(port).map_err(backend))
                    .collect::<Result<Vec<_>, _>>()?;
                let port = unique(&ports, &names, &surface.ports.input)?;
                let id = port.id();
                if surface.input.as_ref().is_some_and(|(open, _)| *open == id) {
                    return Ok(());
                }
                surface.input = None;
                let connection = connect_surface(port, &surface.events, counters)?;
                surface.input = Some((id, connection));
                let _ = opened.send(Opened::SurfaceInput(index));
                Ok(())
            });
        if input.is_err() {
            surface.input = None;
            lost = Some(surface.ports.input.clone());
        }
        let output = MidiOutput::new("Lambda outputs")
            .map_err(backend)
            .and_then(|listing| {
                let ports = listing.ports();
                let names = ports
                    .iter()
                    .map(|port| listing.port_name(port).map_err(backend))
                    .collect::<Result<Vec<_>, _>>()?;
                let port = unique(&ports, &names, &surface.ports.output)?;
                let id = port.id();
                if surface.output.as_ref() == Some(&id) {
                    return Ok(None);
                }
                let connection = MidiOutput::new("Lambda surface")
                    .map_err(backend)?
                    .connect(port, "Lambda Mackie Control")
                    .map_err(backend)?;
                Ok(Some((id, connection)))
            });
        match output {
            Ok(None) => {}
            Ok(Some((id, connection))) => {
                surface.output = Some(id);
                let _ = opened.send(Opened::SurfaceOutput(index, Some(connection)));
            }
            Err(_) => {
                if surface.output.take().is_some() {
                    let _ = opened.send(Opened::SurfaceOutput(index, None));
                }
                lost.get_or_insert_with(|| surface.ports.output.clone());
            }
        }
        surface.lost = lost;
    }

    fn reconnect_inputs(&mut self) -> Result<(), MidiError> {
        if self.inputs.is_empty() {
            return Ok(());
        }
        let listing = MidiInput::new("Lambda inputs").map_err(backend)?;
        let ports = listing.ports();
        let names = ports
            .iter()
            .map(|port| listing.port_name(port).map_err(backend))
            .collect::<Result<Vec<_>, _>>()?;
        let mut first_error = None;
        for (index, input) in self.inputs.iter_mut().enumerate() {
            let port = match unique(&ports, &names, &input.name) {
                Ok(port) => port,
                Err(error) => {
                    input.open = None;
                    first_error.get_or_insert(error);
                    continue;
                }
            };
            let id = port.id();
            if input.open.as_ref().is_some_and(|(open, _)| *open == id) {
                continue;
            }
            // A port with a new ID is a new device: the old connection is dead.
            input.open = None;
            match connect(
                port,
                index,
                &self.events,
                self.learn.as_ref(),
                &self.counters,
            ) {
                Ok(connection) => input.open = Some((id, connection)),
                Err(error) => {
                    first_error.get_or_insert(error);
                }
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    fn reconnect_outputs(&mut self) -> Result<(), MidiError> {
        if self.outputs.is_empty() {
            return Ok(());
        }
        let listing = MidiOutput::new("Lambda outputs").map_err(backend)?;
        let ports = listing.ports();
        let names = ports
            .iter()
            .map(|port| listing.port_name(port).map_err(backend))
            .collect::<Result<Vec<_>, _>>()?;
        let mut first_error = None;
        for (index, output) in self.outputs.iter_mut().enumerate() {
            let opened = unique(&ports, &names, &output.name).and_then(|port| {
                let id = port.id();
                if output.open.as_ref() == Some(&id) {
                    return Ok(None);
                }
                let connection = MidiOutput::new("Lambda output")
                    .map_err(backend)?
                    .connect(port, "Lambda MIDI")
                    .map_err(backend)?;
                Ok(Some((id, connection)))
            });
            match opened {
                Ok(None) => {}
                Ok(Some((id, connection))) => {
                    output.open = Some(id);
                    // The worker is gone only while it stops.
                    let _ = self.opened.send(Opened::Output(index, Some(connection)));
                }
                Err(error) => {
                    if output.open.take().is_some() {
                        let _ = self.opened.send(Opened::Output(index, None));
                    }
                    first_error.get_or_insert(error);
                }
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    /// Reads the counters. The fields may cover slightly different instants.
    pub fn stats(&self) -> MidiStats {
        MidiStats {
            received: self.counters.received.load(Ordering::Relaxed),
            sent: self.counters.sent.load(Ordering::Relaxed),
            ignored: self.counters.ignored.load(Ordering::Relaxed),
            dropped: self.counters.dropped.load(Ordering::Relaxed),
            rejected: self.counters.rejected.load(Ordering::Relaxed),
            feedback: self.counters.feedback.load(Ordering::Relaxed),
        }
    }

    /// True while the worker has not exited. Empty settings return false.
    pub fn is_running(&self) -> bool {
        self.worker
            .as_ref()
            .is_some_and(|worker| !worker.is_finished())
    }

    /// Closes the ports and waits for the worker. Pending MIDI events are discarded.
    ///
    /// # Errors
    ///
    /// The worker lost its engine connection or panicked.
    pub fn stop(mut self) -> Result<(), MidiError> {
        self.finish()
    }

    fn finish(&mut self) -> Result<(), MidiError> {
        self.stop.store(true, Ordering::Relaxed);
        self.inputs.clear();
        self.surface.clear();
        if let Some(worker) = self.worker.take() {
            worker.join().map_err(|_| MidiError::WorkerPanic)??;
        }
        Ok(())
    }
}

impl Drop for MidiPorts {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

fn backend(error: impl std::fmt::Display) -> MidiError {
    MidiError::Backend(error.to_string())
}

/// The one port of `ports` (with `names`) that has the name `name`.
fn unique<'a, P>(ports: &'a [P], names: &[String], name: &str) -> Result<&'a P, MidiError> {
    let mut matches = ports.iter().zip(names).filter(|(_, other)| *other == name);
    match (matches.next(), matches.next()) {
        (Some((port, _)), None) => Ok(port),
        (Some(_), Some(_)) => Err(MidiError::AmbiguousPort(name.to_owned())),
        (None, _) => Err(MidiError::MissingPort(name.to_owned())),
    }
}

/// Opens `port`, the input `index`. Its callback counts each message and
/// queues it for the worker and the learn queue, without waiting.
fn connect(
    port: &MidiInputPort,
    index: usize,
    events: &SyncSender<(usize, MidiEvent)>,
    learn: Option<&SyncSender<MidiEvent>>,
    counters: &Arc<Counters>,
) -> Result<MidiInputConnection<()>, MidiError> {
    let input = MidiInput::new("Lambda input").map_err(backend)?;
    let events = events.clone();
    let learn = learn.cloned();
    let counters = Arc::clone(counters);
    input
        .connect(
            port,
            "Lambda MIDI",
            move |_, bytes, ()| {
                counters.received.fetch_add(1, Ordering::Relaxed);
                let Some(event) = parse(bytes) else {
                    counters.ignored.fetch_add(1, Ordering::Relaxed);
                    return;
                };
                if let Some(learn) = &learn {
                    // Learn is best effort: nobody may be reading.
                    let _ = learn.try_send(event);
                }
                if events.try_send((index, event)).is_err() {
                    counters.dropped.fetch_add(1, Ordering::Relaxed);
                }
            },
            (),
        )
        .map_err(backend)
}

/// Opens the surface input `port`. Its callback counts each message and
/// copies it for the worker, without waiting or allocating; a full queue or
/// a message longer than [`mackie::wire::PACKET`] is dropped.
fn connect_surface(
    port: &MidiInputPort,
    events: &SyncSender<Packet>,
    counters: &Arc<Counters>,
) -> Result<MidiInputConnection<()>, MidiError> {
    let input = MidiInput::new("Lambda surface").map_err(backend)?;
    let events = events.clone();
    let counters = Arc::clone(counters);
    input
        .connect(
            port,
            "Lambda Mackie Control",
            move |_, bytes, ()| {
                counters.received.fetch_add(1, Ordering::Relaxed);
                let sent = Packet::new(bytes).is_some_and(|packet| events.try_send(packet).is_ok());
                if !sent {
                    counters.dropped.fetch_add(1, Ordering::Relaxed);
                }
            },
            (),
        )
        .map_err(backend)
}

/// The worker's side of the Mackie Control surface.
struct SurfaceWorker {
    machine: Surface,
    /// The units, left to right.
    units: Vec<UnitWorker>,
    /// The meters of the strips on the surface.
    meters: MeterLink,
}

/// The worker's side of one surface unit.
struct UnitWorker {
    /// The messages from the unit.
    packets: Receiver<Packet>,
    /// The output connection, while open.
    out: Option<MidiOutputConnection>,
    /// Written for [`MidiPorts::surface`].
    connected: Arc<AtomicBool>,
}

impl SurfaceWorker {
    /// Takes the surface's messages and meters, and sends what it should
    /// show.
    fn run(
        &mut self,
        now: Instant,
        show: Option<&Show>,
        counters: &Counters,
    ) -> Result<(), MidiError> {
        for (index, unit) in self.units.iter().enumerate() {
            for packet in unit.packets.try_iter() {
                self.machine.input(index, now, show, packet.bytes());
            }
        }
        if let Some(frame) = self.meters.poll()? {
            self.machine.meters(&frame);
        }
        let output = self.machine.output(now, show);
        for (index, (unit, messages)) in self.units.iter_mut().zip(output).enumerate() {
            if let Some(out) = &mut unit.out {
                for message in messages {
                    // A failed send is a port that went: reconnect opens it
                    // again.
                    if out.send(&message).is_ok() {
                        counters.feedback.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
            let connected = unit.out.is_some() && self.machine.connected(index, now);
            unit.connected.store(connected, Ordering::Relaxed);
        }
        let strips: Vec<StripRef> = self.machine.metered().collect();
        self.meters.watch(&strips)?;
        Ok(())
    }
}

/// The MIDI worker's state.
struct Worker {
    link: ControlLink,
    /// Input messages, with the index of their input.
    events: Receiver<(usize, MidiEvent)>,
    /// Outputs that opened or closed.
    open: Receiver<Opened>,
    /// The output of each input's controller: the output with its name.
    pairs: Vec<Option<usize>>,
    /// Each output's connection, while open, and its feedback state.
    outputs: Vec<(Option<MidiOutputConnection>, Feedback)>,
    /// The MIDI map that `want` is for.
    map: Vec<MidiBinding>,
    /// What each binding shows ([`feedback::shown`]).
    want: Vec<Option<u16>>,
    /// The Mackie Control surface, if the settings name one.
    surface: Option<SurfaceWorker>,
}

impl Worker {
    fn run(mut self, stop: &AtomicBool, counters: &Counters) -> Result<(), MidiError> {
        while !stop.load(Ordering::Relaxed) {
            self.link.poll()?;
            let now = Instant::now();
            self.feedback(now, counters);
            if let Some(surface) = &mut self.surface {
                surface.run(now, self.link.show(), counters)?;
            }
            if let Some(show) = self.link.ready() {
                match self.events.try_recv() {
                    Ok((input, event)) => {
                        let moved =
                            binding(show, event).map(|(index, binding)| (index, binding.action));
                        if let Some(request) = request(show, event) {
                            self.link.send(request)?;
                            counters.sent.fetch_add(1, Ordering::Relaxed);
                            if let (Some((index, action)), Some(Some(output))) =
                                (moved, self.pairs.get(input))
                                && let Some((_, feedback)) = self.outputs.get_mut(*output)
                            {
                                feedback.moved(index, &action, event.value(), now);
                            }
                        } else {
                            counters.ignored.fetch_add(1, Ordering::Relaxed);
                        }
                        continue;
                    }
                    Err(TryRecvError::Disconnected) => break,
                    Err(TryRecvError::Empty) => {}
                }
                if let Some(request) =
                    (self.surface.as_mut()).and_then(|surface| surface.machine.request(show))
                {
                    self.link.send(request)?;
                    counters.sent.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
            }
            thread::sleep(POLL);
        }
        Ok(())
    }

    /// Takes outputs that opened or closed and the show's changes, and
    /// sends the feedback that is due.
    fn feedback(&mut self, now: Instant, counters: &Counters) {
        for opened in self.open.try_iter() {
            match opened {
                Opened::Send(index, bytes) => {
                    if let Some((Some(output), _)) = self.outputs.get_mut(index) {
                        let _ = output.send(&bytes);
                    }
                }
                Opened::Output(index, connection) => {
                    if let Some((open, feedback)) = self.outputs.get_mut(index) {
                        *open = connection;
                        feedback.reset();
                    }
                }
                Opened::SurfaceOutput(index, connection) => {
                    if let Some(surface) = &mut self.surface
                        && let Some(unit) = surface.units.get_mut(index)
                    {
                        unit.out = connection;
                        surface.machine.reset(index);
                    }
                }
                Opened::SurfaceInput(index) => {
                    if let Some(surface) = &mut self.surface {
                        surface.machine.reset(index);
                    }
                }
            }
        }
        let changes = self.link.take_changes();
        let Some(show) = self.link.show().filter(|_| !self.outputs.is_empty()) else {
            return;
        };
        if changes.replaced || changes.edited || !changes.sets.is_empty() {
            // A new show or a new map: every binding goes again.
            if changes.replaced || show.midi.0 != self.map {
                self.map.clone_from(&show.midi.0);
                for (_, feedback) in &mut self.outputs {
                    feedback.reset();
                }
            }
            self.want = feedback::shown(show);
        }
        for (open, feedback) in &mut self.outputs {
            let Some(connection) = open else { continue };
            for message in feedback.due(now, &show.midi.0, &self.want) {
                // A failed send is a port that went: reconnect opens it again.
                if connection.send(&message).is_ok() {
                    counters.feedback.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use lambda_dsp::{FxKind, ParamKind, SampleRate, Width};
    use lambda_model::{
        Bus, BusId, BusParam, BusPreset, BusProfile, BusSend, Channel, ChannelId, ChannelParam,
        ClockSource, CueParam, Dca, DcaId, FxId, FxInstance, MuteGroup, MuteGroupId, ParamRef,
        ParamValue, Ramp, RecallScope, Scene, SceneId, SendParam, ShowId, Solo, SourceSide,
        StripRef, Tap,
    };

    use super::*;

    fn show() -> Show {
        let mut show = Show::new(
            ShowId::generate(),
            "MIDI",
            SampleRate::Hz48000,
            ClockSource::Local(String::new()),
        );
        show.channels
            .push(Channel::new(ChannelId::generate(), "One", Width::Mono));
        let bus = Bus::new(
            BusId::generate(),
            BusPreset::Aux,
            Width::Stereo,
            BusProfile::In32,
        );
        show.channels[0]
            .sends
            .push(BusSend::new(bus.id, Tap::PostFader));
        show.buses.push(bus);
        let fx = FxInstance::new(FxId::generate(), FxKind::Reverb, Width::Mono);
        show.channels[0].inserts[0] = Some(fx.id);
        show.fx.push(fx);
        show
    }

    /// The value that the first binding sets for `bytes`, applied to `show`.
    fn press(show: &mut Show, bytes: &[u8]) -> Option<ParamValue> {
        let Some(Request::Set(sets)) = request(show, parse(bytes).unwrap()) else {
            return None;
        };
        show.apply_sets(&sets).unwrap();
        Some(sets[0].value)
    }

    fn bind(show: &mut Show, bytes: &[u8], action: MidiAction) {
        show.midi.0.push(MidiBinding {
            pattern: parse(bytes).unwrap().pattern(),
            action,
        });
    }

    #[test]
    fn cc_scaling_and_first_binding_win() {
        let mut show = show();
        let target = ParamRef::Channel(show.channels[0].id, ChannelParam::Fader);
        bind(
            &mut show,
            &[0xb2, 7, 0],
            MidiAction::SetParam {
                target,
                min: -60.0,
                max: 10.0,
            },
        );
        bind(
            &mut show,
            &[0xb2, 7, 0],
            MidiAction::SetParam {
                target,
                min: -20.0,
                max: 0.0,
            },
        );
        for (data, expected) in [(0, -60.0), (127, 10.0), (64, -60.0 + 70.0 * 64.0 / 127.0)] {
            let Some(Request::Set(sets)) = request(&show, parse(&[0xb2, 7, data]).unwrap()) else {
                panic!("CC did not produce a set");
            };
            assert_eq!(sets[0].target, target);
            assert_eq!(sets[0].value, ParamValue::Number(expected));
        }
        assert!(request(&show, parse(&[0xb1, 7, 64]).unwrap()).is_none());
        show.midi.0[0].action = MidiAction::SetParam {
            target,
            min: 10.0,
            max: -60.0,
        };
        let Some(Request::Set(sets)) = request(&show, parse(&[0xb2, 7, 127]).unwrap()) else {
            panic!("reversed CC range did not produce a set");
        };
        assert_eq!(sets[0].value, ParamValue::Number(-60.0));
    }

    /// A motor fader on pitch bend sets the level with 14 bits, and its
    /// feedback is the same 14-bit message.
    #[test]
    fn pitch_bend_sets_a_fader_with_14_bits_and_shows_it() {
        let mut show = show();
        let target = ParamRef::Channel(show.channels[0].id, ChannelParam::Fader);
        bind(
            &mut show,
            &[0xe3, 0, 0],
            MidiAction::SetParam {
                target,
                min: -80.0,
                max: 10.0,
            },
        );
        show.validate().unwrap();
        // 0x2000 is the centre: 8192 / 16383 of the range.
        let Some(Request::Set(sets)) = request(&show, parse(&[0xe3, 0x00, 0x40]).unwrap()) else {
            panic!("pitch bend did not produce a set");
        };
        assert_eq!(
            sets[0].value,
            ParamValue::Number(-80.0 + 90.0 * 8192.0 / 16383.0)
        );
        show.apply_sets(&sets).unwrap();
        assert_eq!(feedback::shown(&show), vec![Some(0x2000)]);
        assert_eq!(
            feedback::message(show.midi.0[0].pattern, 0x2000),
            Some([0xe3, 0x00, 0x40])
        );
        // Another channel does not match.
        assert!(request(&show, parse(&[0xe4, 0, 0x40]).unwrap()).is_none());
    }

    #[test]
    fn note_and_cc_toggles_obey_trigger_rules() {
        let mut show = show();
        let strip = StripRef::Channel(show.channels[0].id);
        bind(&mut show, &[0x90, 60, 100], MidiAction::ToggleMute(strip));
        bind(&mut show, &[0xb0, 8, 64], MidiAction::ToggleMute(strip));
        for bytes in [[0x90, 60, 100], [0xb0, 8, 64]] {
            let Some(Request::Set(sets)) = request(&show, parse(&bytes).unwrap()) else {
                panic!("trigger did not toggle mute");
            };
            assert_eq!(sets[0].value, ParamValue::Switch(true));
        }
        for bytes in [[0x80, 60, 100], [0x90, 60, 0], [0xb0, 8, 63]] {
            assert!(request(&show, parse(&bytes).unwrap()).is_none());
        }
        show.channels[0].mute = true;
        let Some(Request::Set(sets)) = request(&show, parse(&[0x90, 60, 1]).unwrap()) else {
            panic!("note did not unmute");
        };
        assert_eq!(sets[0].value, ParamValue::Switch(false));
    }

    #[test]
    fn program_change_recalls_the_bound_scene() {
        let mut show = show();
        let id = SceneId::generate();
        show.scenes.push(Scene::new(
            id,
            17,
            "Cue",
            Ramp::ZERO,
            RecallScope::everything(),
            Default::default(),
        ));
        bind(&mut show, &[0xc3, 16], MidiAction::RecallScene(id));
        assert_eq!(
            request(&show, parse(&[0xc3, 16]).unwrap()),
            Some(Request::Scene(SceneRequest::Recall(id)))
        );
        assert!(request(&show, parse(&[0xc3, 17]).unwrap()).is_none());
        show.scenes.clear();
        assert!(request(&show, parse(&[0xc3, 16]).unwrap()).is_none());
    }

    #[test]
    fn malformed_and_unsupported_messages_are_ignored() {
        for bytes in [
            &[][..],
            &[0x90, 60],
            &[0xb0, 128, 0],
            &[0xb0, 7, 255],
            &[0xc0, 128],
            &[0xc0, 1, 2],
            &[7, 1, 2],
            &[0xf8],
            &[0xe0, 0],
            &[0xe0, 0, 128],
        ] {
            assert!(parse(bytes).is_none(), "accepted {bytes:?}");
        }
        assert!(
            matches!(parse(&[0x9f, 127, 0]), Some(MidiEvent::Note { velocity, .. })
            if velocity.get() == 0)
        );
    }

    #[test]
    fn toggles_flip_bypass_and_send_on_and_fixed_values_set_source_and_solo() {
        let mut show = show();
        let channel = show.channels[0].id;
        let send_on = ParamRef::Send {
            from: StripRef::Channel(channel),
            to: show.buses[0].id,
            param: SendParam::On,
        };
        let bypass = ParamRef::FxBypass(show.fx[0].id);
        bind(&mut show, &[0xb0, 20, 0], MidiAction::Toggle(bypass));
        bind(&mut show, &[0x90, 36, 1], MidiAction::Toggle(send_on));
        bind(
            &mut show,
            &[0x90, 37, 1],
            MidiAction::SetTo {
                target: ParamRef::Channel(channel, ChannelParam::Source),
                value: ParamValue::Source(SourceSide::B),
            },
        );
        bind(
            &mut show,
            &[0xb0, 21, 0],
            MidiAction::SetTo {
                target: ParamRef::Solo(StripRef::Channel(channel)),
                value: ParamValue::Solo(Solo::Pfl),
            },
        );
        show.validate().unwrap();
        assert_eq!(
            press(&mut show, &[0xb0, 20, 127]),
            Some(ParamValue::Switch(true))
        );
        assert!(show.fx[0].bypass);
        assert_eq!(
            press(&mut show, &[0xb0, 20, 63]),
            None,
            "below 64 is a release"
        );
        assert_eq!(
            press(&mut show, &[0xb0, 20, 64]),
            Some(ParamValue::Switch(false))
        );
        assert_eq!(
            press(&mut show, &[0x90, 36, 90]),
            Some(ParamValue::Switch(false))
        );
        assert!(!show.channels[0].sends[0].on);
        assert_eq!(press(&mut show, &[0x90, 36, 0]), None);
        assert_eq!(
            press(&mut show, &[0x90, 36, 90]),
            Some(ParamValue::Switch(true))
        );
        // A fixed value stays fixed: each press sets it again.
        for _ in 0..2 {
            assert_eq!(
                press(&mut show, &[0x90, 37, 100]),
                Some(ParamValue::Source(SourceSide::B))
            );
            assert_eq!(
                press(&mut show, &[0xb0, 21, 127]),
                Some(ParamValue::Solo(Solo::Pfl))
            );
        }
        assert_eq!(show.channels[0].source, SourceSide::B);
        assert_eq!(show.channels[0].solo, Solo::Pfl);
        assert_eq!(
            press(&mut show, &[0x80, 37, 100]),
            None,
            "note off is a release"
        );
    }

    /// A foot switch or a pad steps through the scenes: each press sends
    /// its step, a release sends nothing.
    #[test]
    fn scene_steps_send_their_request_on_a_trigger_only() {
        let mut show = show();
        for (note, step) in (40..).zip(SceneStep::ALL) {
            bind(&mut show, &[0x90, note, 1], MidiAction::Scene(step));
        }
        bind(&mut show, &[0xb0, 64, 0], MidiAction::Scene(SceneStep::Go));
        show.validate().unwrap();
        let steps = [
            SceneRequest::Go(None),
            SceneRequest::Next,
            SceneRequest::Previous,
            SceneRequest::Undo,
        ];
        for (note, step) in (40..).zip(steps) {
            assert_eq!(
                request(&show, parse(&[0x90, note, 100]).unwrap()),
                Some(Request::Scene(step))
            );
            for release in [[0x90, note, 0], [0x80, note, 100]] {
                assert_eq!(request(&show, parse(&release).unwrap()), None);
            }
        }
        // A sustain pedal on CC 64: down at 127, up at 0.
        assert_eq!(
            request(&show, parse(&[0xb0, 64, 127]).unwrap()),
            Some(Request::Scene(SceneRequest::Go(None)))
        );
        assert_eq!(request(&show, parse(&[0xb0, 64, 0]).unwrap()), None);
        // A scene step shows nothing on a controller.
        assert_eq!(feedback::shown(&show), vec![None; 5]);
    }

    /// A step binding over the six stereo modes sends each mode once, in
    /// order, never a value between; the feedback of each mode is data
    /// that sets that mode again.
    #[test]
    fn set_param_on_a_stereo_mode_steps_through_each_mode() {
        let mut show = show();
        let keys = ChannelId::generate();
        show.channels
            .push(Channel::new(keys, "Keys", Width::Stereo));
        let target = ParamRef::Channel(keys, ChannelParam::StereoMode);
        bind(
            &mut show,
            &[0xb0, 30, 0],
            MidiAction::SetParam {
                target,
                min: 0.0,
                max: 5.0,
            },
        );
        show.validate().unwrap();
        let mut seen = Vec::new();
        for data in 0..=127 {
            let Some(Request::Set(sets)) = request(&show, parse(&[0xb0, 30, data]).unwrap()) else {
                panic!("data {data} sent nothing");
            };
            show.check_set(&sets[0]).unwrap();
            if seen.last() != Some(&sets[0].value) {
                seen.push(sets[0].value);
            }
        }
        let modes: Vec<_> = (0..=5_u8)
            .map(|n| ParamValue::Number(f32::from(n)))
            .collect();
        assert_eq!(seen, modes);
        for mode in modes {
            show.apply_sets(&[ParamSet {
                target,
                value: mode,
                ramp: None,
            }])
            .unwrap();
            let data = feedback::shown(&show)[0].and_then(|data| u8::try_from(data).ok());
            assert_eq!(press(&mut show, &[0xb0, 30, data.unwrap()]), Some(mode));
        }
    }

    /// Toggle works on each switch of a stereo bus, and its feedback shows
    /// the new state.
    #[test]
    fn toggles_flip_bus_polarity_and_follow_pan() {
        let mut show = show();
        let bus = show.buses[0].id;
        let switches = [
            BusParam::InvertLeft,
            BusParam::InvertRight,
            BusParam::FollowPan,
        ];
        for (note, param) in (50..).zip(switches) {
            bind(
                &mut show,
                &[0x90, note, 1],
                MidiAction::Toggle(ParamRef::Bus(bus, param)),
            );
        }
        show.validate().unwrap();
        for (index, note) in (50..53).enumerate() {
            let before = show
                .param(&show.midi.0[index].action.target().unwrap())
                .unwrap()
                .0;
            let ParamValue::Switch(on) = before else {
                panic!("not a switch")
            };
            let shown = |on: bool| Some(if on { 127 } else { 0 });
            assert_eq!(feedback::shown(&show)[index], shown(on));
            assert_eq!(
                press(&mut show, &[0x90, note, 100]),
                Some(ParamValue::Switch(!on))
            );
            assert_eq!(feedback::shown(&show)[index], shown(!on));
        }
        assert!(show.buses[0].invert[0] && show.buses[0].invert[1]);
    }

    /// A motor fader drives a DCA and follows it; a button toggles a DCA
    /// mute, a mute group, cue dim and cue mono, and its lamp shows the
    /// new state.
    #[test]
    fn groups_and_the_cue_monitor_bind_with_feedback() {
        let mut show = show();
        let dca = DcaId::generate();
        let group = MuteGroupId::generate();
        show.dcas.push(Dca::new(dca, "Drums"));
        show.mute_groups.push(MuteGroup::new(group, "Band"));
        bind(
            &mut show,
            &[0xb0, 1, 0],
            MidiAction::SetParam {
                target: ParamRef::DcaFader(dca),
                min: -80.0,
                max: 10.0,
            },
        );
        let switches = [
            ParamRef::DcaMute(dca),
            ParamRef::MuteGroup(group),
            ParamRef::Cue(CueParam::Dim),
            ParamRef::Cue(CueParam::Mono),
        ];
        for (note, target) in (60..).zip(switches) {
            bind(&mut show, &[0x90, note, 1], MidiAction::Toggle(target));
        }
        show.validate().unwrap();
        assert_eq!(
            press(&mut show, &[0xb0, 1, 127]),
            Some(ParamValue::Number(10.0))
        );
        assert_eq!(feedback::shown(&show)[0], Some(127));
        // A change from elsewhere moves the motor fader.
        show.dcas[0].fader_db = -80.0;
        assert_eq!(feedback::shown(&show)[0], Some(0));
        for (index, note) in (1..).zip(60..64) {
            assert_eq!(feedback::shown(&show)[index], Some(0));
            assert_eq!(
                press(&mut show, &[0x90, note, 100]),
                Some(ParamValue::Switch(true))
            );
            assert_eq!(feedback::shown(&show)[index], Some(127));
            assert_eq!(press(&mut show, &[0x80, note, 0]), None);
        }
        assert!(show.dcas[0].mute && show.mute_groups[0].on);
        assert!(show.cue.dim && show.cue.mono);
    }

    /// A button clears every solo on its press, not on its release, and
    /// shows nothing.
    #[test]
    fn clear_solo_sends_its_request_on_a_trigger_only() {
        let mut show = show();
        bind(&mut show, &[0x90, 70, 1], MidiAction::ClearSolo);
        bind(&mut show, &[0xb0, 70, 0], MidiAction::ClearSolo);
        show.validate().unwrap();
        for press in [[0x90, 70, 1], [0xb0, 70, 64]] {
            assert_eq!(
                request(&show, parse(&press).unwrap()),
                Some(Request::ClearSolo)
            );
        }
        for release in [[0x90, 70, 0], [0x80, 70, 100], [0xb0, 70, 63]] {
            assert_eq!(request(&show, parse(&release).unwrap()), None);
        }
        assert_eq!(feedback::shown(&show), vec![None; 2]);
    }

    #[test]
    fn set_param_on_an_fx_choice_sends_only_valid_choices() {
        let mut show = show();
        let fx = show.fx[0].id;
        let desc = *show.fx[0]
            .kind
            .params()
            .iter()
            .find(|desc| matches!(desc.kind, ParamKind::Choice(_)))
            .unwrap();
        let target = ParamRef::Fx(fx, desc.id);
        bind(
            &mut show,
            &[0xb0, 22, 0],
            MidiAction::SetParam {
                target,
                min: desc.min,
                max: desc.max,
            },
        );
        show.validate().unwrap();
        let mut seen = Vec::new();
        for data in 0..=127 {
            let Some(Request::Set(sets)) = request(&show, parse(&[0xb0, 22, data]).unwrap()) else {
                panic!("data {data} sent nothing");
            };
            show.check_set(&sets[0]).unwrap();
            if seen.last() != Some(&sets[0].value) {
                seen.push(sets[0].value);
            }
        }
        let choices: Vec<_> = (0..=u8::MAX)
            .map(f32::from)
            .take_while(|n| *n <= desc.max)
            .map(ParamValue::Number)
            .collect();
        assert_eq!(seen, choices, "every choice, in order");
    }
}
