//! MIDI inputs through `CoreMIDI` or ALSA. Parsing and map matching are pure.
//! Each input set has one attached engine client and follows show deltas.

pub(crate) mod client;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use lambda_model::{
    BusParam, ChannelParam, MidiAction, MidiChannel, MidiMessage, MidiPattern, ParamRef, ParamSet,
    ParamValue, Show, StripRef, U7,
};
use lambda_protocol::{Request, SceneRequest};
use midir::{MidiInput, MidiInputConnection};

use crate::clients::Hub;
use client::ControlLink;

pub use client::ControlError;

const POLL: Duration = Duration::from_millis(5);
const QUEUE_CAPACITY: usize = 1024;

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
        _ => None,
    }
}

/// Matches the first binding and makes an engine request from the current show.
/// Releases do not trigger toggles or recalls. Invalid targets return `None`.
pub fn request(show: &Show, event: MidiEvent) -> Option<Request> {
    let (pattern, data, triggered) = match event {
        MidiEvent::ControlChange {
            channel,
            controller,
            value,
        } => (
            MidiPattern {
                channel,
                message: MidiMessage::ControlChange(controller),
            },
            value,
            value.get() >= 64,
        ),
        MidiEvent::Note {
            channel,
            note,
            velocity,
        } => (
            MidiPattern {
                channel,
                message: MidiMessage::Note(note),
            },
            velocity,
            velocity.get() > 0,
        ),
        MidiEvent::ProgramChange { channel, program } => (
            MidiPattern {
                channel,
                message: MidiMessage::ProgramChange(program),
            },
            program,
            true,
        ),
    };
    let action = show
        .midi
        .0
        .iter()
        .find(|binding| binding.pattern == pattern)?
        .action;
    match action {
        MidiAction::SetParam { target, .. } => {
            let set = ParamSet {
                target,
                value: ParamValue::Number(action.scaled(data)?),
                ramp: None,
            };
            show.check_set(&set).ok()?;
            Some(Request::Set(vec![set]))
        }
        MidiAction::ToggleMute(strip) if triggered => {
            let target = match strip {
                StripRef::Channel(id) => ParamRef::Channel(id, ChannelParam::Mute),
                StripRef::Bus(id) => ParamRef::Bus(id, BusParam::Mute),
            };
            let (ParamValue::Switch(muted), _) = show.param(&target).ok()? else {
                return None;
            };
            Some(Request::Set(vec![ParamSet {
                target,
                value: ParamValue::Switch(!muted),
                ramp: None,
            }]))
        }
        MidiAction::RecallScene(scene) if triggered => {
            show.scene(scene).ok()?;
            Some(Request::Scene(SceneRequest::Recall(scene)))
        }
        MidiAction::ToggleMute(_) | MidiAction::RecallScene(_) => None,
    }
}

/// MIDI input startup or worker failure.
#[derive(Debug, thiserror::Error)]
pub enum MidiError {
    /// `CoreMIDI` or ALSA could not open an input.
    #[error("MIDI backend: {0}")]
    Backend(String),
    /// No input has the configured name.
    #[error("MIDI input not found: {0}")]
    MissingPort(String),
    /// Multiple inputs have the configured name, or it occurs twice in settings.
    #[error("MIDI input name is not unique: {0}")]
    AmbiguousPort(String),
    /// The worker could not use the engine.
    #[error(transparent)]
    Control(#[from] ControlError),
    /// The OS could not start the input thread.
    #[error("could not start MIDI worker: {0}")]
    Thread(#[source] std::io::Error),
    /// The input worker panicked.
    #[error("the MIDI worker panicked")]
    WorkerPanic,
}

/// Lists input names without connecting to a port.
///
/// # Errors
///
/// The MIDI backend or a port's name is not available.
pub fn input_ports() -> Result<Vec<String>, MidiError> {
    let input =
        MidiInput::new("Lambda inputs").map_err(|error| MidiError::Backend(error.to_string()))?;
    input
        .ports()
        .iter()
        .map(|port| {
            input
                .port_name(port)
                .map_err(|error| MidiError::Backend(error.to_string()))
        })
        .collect()
}

/// MIDI counters since this input set started.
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
}

#[derive(Default)]
struct Counters {
    received: AtomicU64,
    sent: AtomicU64,
    ignored: AtomicU64,
    dropped: AtomicU64,
    rejected: Arc<AtomicU64>,
}

/// Owns the configured input connections and one non-real-time worker.
/// Dropping it closes only its own ports and joins its worker.
pub struct MidiInputs {
    connections: Vec<MidiInputConnection<()>>,
    stop: Arc<AtomicBool>,
    counters: Arc<Counters>,
    worker: Option<JoinHandle<Result<(), MidiError>>>,
}

impl MidiInputs {
    /// Opens exact input names from host settings. An empty list opens nothing.
    /// The attached client starts with hello and subscribes to the running show.
    ///
    /// # Errors
    ///
    /// A name is missing or ambiguous, the backend fails, or the worker cannot start.
    pub fn start(names: &[String], hub: &Hub) -> Result<Self, MidiError> {
        let (send, events) = mpsc::sync_channel(QUEUE_CAPACITY);
        let counters = Arc::new(Counters::default());
        let stop = Arc::new(AtomicBool::new(false));
        let mut connections = Vec::with_capacity(names.len());
        for (index, name) in names.iter().enumerate() {
            if names[..index].contains(name) {
                return Err(MidiError::AmbiguousPort(name.clone()));
            }
            let input = MidiInput::new("Lambda input")
                .map_err(|error| MidiError::Backend(error.to_string()))?;
            let mut matched = None;
            for port in input.ports() {
                let port_name = input
                    .port_name(&port)
                    .map_err(|error| MidiError::Backend(error.to_string()))?;
                if &port_name == name {
                    if matched.is_some() {
                        return Err(MidiError::AmbiguousPort(name.clone()));
                    }
                    matched = Some(port);
                }
            }
            let port = matched.ok_or_else(|| MidiError::MissingPort(name.clone()))?;
            let send = send.clone();
            let counters = Arc::clone(&counters);
            let connection = input
                .connect(
                    &port,
                    "Lambda MIDI",
                    move |_, bytes, ()| {
                        counters.received.fetch_add(1, Ordering::Relaxed);
                        if let Some(event) = parse(bytes) {
                            if send.try_send(event).is_err() {
                                counters.dropped.fetch_add(1, Ordering::Relaxed);
                            }
                        } else {
                            counters.ignored.fetch_add(1, Ordering::Relaxed);
                        }
                    },
                    (),
                )
                .map_err(|error| MidiError::Backend(error.to_string()))?;
            connections.push(connection);
        }
        drop(send);
        let worker = if connections.is_empty() {
            None
        } else {
            let link = ControlLink::new(hub, Arc::clone(&counters.rejected))?;
            let stop = Arc::clone(&stop);
            let counters = Arc::clone(&counters);
            Some(
                thread::Builder::new()
                    .name("lambda-midi".into())
                    .spawn(move || run(link, &events, &stop, &counters))
                    .map_err(MidiError::Thread)?,
            )
        };
        Ok(Self {
            connections,
            stop,
            counters,
            worker,
        })
    }

    /// Reads the input counters. The fields may cover slightly different instants.
    pub fn stats(&self) -> MidiStats {
        MidiStats {
            received: self.counters.received.load(Ordering::Relaxed),
            sent: self.counters.sent.load(Ordering::Relaxed),
            ignored: self.counters.ignored.load(Ordering::Relaxed),
            dropped: self.counters.dropped.load(Ordering::Relaxed),
            rejected: self.counters.rejected.load(Ordering::Relaxed),
        }
    }

    /// True while the worker has not exited. Empty input settings return false.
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
        self.connections.clear();
        if let Some(worker) = self.worker.take() {
            worker.join().map_err(|_| MidiError::WorkerPanic)??;
        }
        Ok(())
    }
}

impl Drop for MidiInputs {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

fn run(
    mut link: ControlLink,
    events: &Receiver<MidiEvent>,
    stop: &AtomicBool,
    counters: &Counters,
) -> Result<(), MidiError> {
    while !stop.load(Ordering::Relaxed) {
        link.poll()?;
        if let Some(show) = link.ready() {
            match events.try_recv() {
                Ok(event) => {
                    if let Some(request) = request(show, event) {
                        link.send(request)?;
                        counters.sent.fetch_add(1, Ordering::Relaxed);
                    } else {
                        counters.ignored.fetch_add(1, Ordering::Relaxed);
                    }
                    continue;
                }
                Err(TryRecvError::Disconnected) => break,
                Err(TryRecvError::Empty) => {}
            }
        }
        thread::sleep(POLL);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use lambda_dsp::{SampleRate, Width};
    use lambda_model::{
        Channel, ChannelId, ClockSource, InsertCount, MidiBinding, Ramp, RecallScope, Scene,
        SceneId, ShowId,
    };

    use super::*;

    fn show() -> Show {
        let mut show = Show::new(
            ShowId::generate(),
            "MIDI",
            SampleRate::Hz48000,
            ClockSource::Local(String::new()),
        );
        show.channels.push(Channel::new(
            ChannelId::generate(),
            "One",
            Width::Mono,
            InsertCount::Four,
        ));
        show
    }

    fn bind(show: &mut Show, bytes: &[u8], action: MidiAction) {
        let event = parse(bytes).unwrap();
        let (channel, message) = match event {
            MidiEvent::ControlChange {
                channel,
                controller,
                ..
            } => (channel, MidiMessage::ControlChange(controller)),
            MidiEvent::Note { channel, note, .. } => (channel, MidiMessage::Note(note)),
            MidiEvent::ProgramChange { channel, program } => {
                (channel, MidiMessage::ProgramChange(program))
            }
        };
        show.midi.0.push(MidiBinding {
            pattern: MidiPattern { channel, message },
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
        show.scenes.push(Scene {
            id,
            number: 17,
            name: "Cue".into(),
            ramp: Ramp::ZERO,
            scope: RecallScope::everything(),
            values: Vec::new(),
        });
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
            &[0xe0, 0, 64],
        ] {
            assert!(parse(bytes).is_none(), "accepted {bytes:?}");
        }
        assert!(
            matches!(parse(&[0x9f, 127, 0]), Some(MidiEvent::Note { velocity, .. })
            if velocity.get() == 0)
        );
    }
}
