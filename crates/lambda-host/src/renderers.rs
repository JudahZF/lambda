//! Object positions to outside renderers (architecture section 8.5,
//! [osc.md](../../../docs/osc.md), "Object renderers").
//!
//! One worker follows the show as a hub client, as the OSC listener does.
//! For each channel that names a renderer object it sends the channel's
//! position to that renderer, on one UDP socket per renderer. The show sets
//! these destinations; nothing subscribes. The worker never runs on the
//! control thread or the audio path, and its sockets do not block.
//!
//! The format is ADM-OSC v1.0 (the living standard of 16 October 2026,
//! <https://immersive-audio-live.github.io/ADM-OSC/>): one bundle per
//! object with `/adm/obj/<n>/aed` (azimuth, elevation, distance) and, when
//! the channel name changed, `/adm/obj/<n>/name`. ADM azimuth is positive
//! to the left; Lambda's is positive to the right, so the sign changes.
//!
//! Pacing, as the OSC feedback ([`crate::osc`]): at most one bundle per
//! object each [`INTERVAL`], always the latest values, and per renderer at
//! most [`BURST`] datagrams at once, then one each [`PACE`]. A ramp (a
//! scene recall, or a set with a ramp) moves the values as the engine
//! moves the audio, linearly; its final value is always sent last.

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::num::NonZeroU16;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use lambda_model::{
    ChannelId, ChannelParam, ParamRef, ParamValue, Ramp, Renderer, RendererId, RendererProtocol,
    Show,
};
use lambda_protocol::RendererReport;
use rosc::{OscBundle, OscMessage, OscPacket, OscTime, OscType};

use crate::clients::Hub;
use crate::midi::ControlError;
use crate::midi::client::{Changes, ControlLink};
use crate::osc::{BURST, INTERVAL, PACE};

/// The renderer protocols that this host sends (capabilities key 62).
pub const PROTOCOLS: [RendererProtocol; 1] = [RendererProtocol::AdmOsc];

/// The longest object name that ADM-OSC takes, in characters.
pub const MAX_NAME_CHARS: usize = 128;

/// How long the worker waits between passes: one pace step.
const POLL: Duration = PACE;

/// How long the worker waits between passes while no channel names an
/// object.
const IDLE: Duration = INTERVAL;

/// How long a renderer whose socket did not open waits for the next try.
const RETRY: Duration = Duration::from_secs(1);

/// ADM-OSC values: azimuth in degrees, positive to the left; elevation in
/// degrees, positive up; distance, 0 to 1.
pub type Aed = [f32; 3];

/// Lambda's azimuth, elevation and distance as ADM-OSC values.
pub fn adm_aed([azimuth, elevation, distance]: [f32; 3]) -> Aed {
    // 0.0 - x, not -x: a front source is 0.0, never -0.0.
    [0.0 - azimuth, elevation, distance]
}

/// The ADM-OSC bundle of object `number`: its position, and its name if
/// `name` is given (at most [`MAX_NAME_CHARS`]).
pub fn adm_bundle(number: NonZeroU16, aed: Aed, name: Option<&str>) -> OscPacket {
    let message = |key: &str, args| {
        OscPacket::Message(OscMessage {
            addr: format!("/adm/obj/{number}/{key}"),
            args,
        })
    };
    let mut content = vec![message("aed", aed.map(OscType::Float).to_vec())];
    if let Some(name) = name {
        let name = name.chars().take(MAX_NAME_CHARS).collect();
        content.push(message("name", vec![OscType::String(name)]));
    }
    OscPacket::Bundle(OscBundle {
        // "Immediately".
        timetag: OscTime {
            seconds: 0,
            fractional: 1,
        },
        content,
    })
}

/// The index of an object value in [`Object::values`].
const fn value_index(param: ChannelParam) -> Option<usize> {
    match param {
        ChannelParam::Azimuth => Some(0),
        ChannelParam::Elevation => Some(1),
        ChannelParam::Distance => Some(2),
        _ => None,
    }
}

/// A value on its way to the show's value.
#[derive(Clone, Copy, Debug)]
struct Glide {
    from: f32,
    start: Instant,
    length: Duration,
}

/// One channel's renderer object and what it sent.
#[derive(Debug)]
struct Object {
    channel: ChannelId,
    renderer: RendererId,
    number: NonZeroU16,
    name: String,
    /// The show's azimuth, elevation and distance, in Lambda's units.
    values: [f32; 3],
    glides: [Option<Glide>; 3],
    /// The values sent last, and when. `None`: send at the next chance.
    sent: Option<(Aed, Instant)>,
    /// The name sent last.
    name_sent: Option<String>,
}

impl Object {
    /// The value at `index` at `now`, as the engine ramps it: linear, and
    /// exactly the show's value at the end.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "interpolation in f64, back to the f32 of the model"
    )]
    fn value(&self, index: usize, now: Instant) -> f32 {
        let to = self.values[index];
        match self.glides[index] {
            Some(glide) if now < glide.start + glide.length => {
                let fraction = now.saturating_duration_since(glide.start).as_secs_f64()
                    / glide.length.as_secs_f64();
                (f64::from(glide.from) * (1.0 - fraction) + f64::from(to) * fraction) as f32
            }
            _ => to,
        }
    }

    /// Sets the value at `index`, with a ramp from the present value.
    fn set(&mut self, index: usize, value: f32, ramp: Option<Ramp>, now: Instant) {
        let from = self.value(index, now);
        self.values[index] = value;
        self.glides[index] = ramp
            .filter(|_| from.to_bits() != value.to_bits())
            .map(|ramp| Glide {
                from,
                start: now,
                length: Duration::from_millis(u64::from(ramp.ms())),
            });
    }

    fn wanted(&self, now: Instant) -> Aed {
        adm_aed([0, 1, 2].map(|index| self.value(index, now)))
    }
}

/// One renderer, its socket and its counters.
#[derive(Debug)]
struct Target {
    renderer: Renderer,
    socket: Option<UdpSocket>,
    /// When to try to open the socket again.
    retry: Instant,
    /// When the renderer has had all its datagrams.
    paced: Instant,
    report: RendererReport,
}

impl Target {
    fn new(renderer: Renderer, now: Instant) -> Self {
        let report = RendererReport {
            renderer: renderer.id,
            sent: 0,
            errors: 0,
            last_error: None,
        };
        Self {
            renderer,
            socket: None,
            retry: now,
            paced: now,
            report,
        }
    }

    /// The same destination: the socket can stay.
    fn same_place(&self, renderer: &Renderer) -> bool {
        let old = &self.renderer;
        (old.address, old.port, old.protocol)
            == (renderer.address, renderer.port, renderer.protocol)
    }

    fn error(&mut self, error: &std::io::Error) {
        self.report.errors += 1;
        self.report.last_error = Some(error.to_string());
    }

    /// The socket, opened now if it is not open and a try is due. A
    /// connected UDP socket: the system reports an unreachable port on a
    /// later send.
    fn socket(&mut self, now: Instant) -> Option<&UdpSocket> {
        if self.socket.is_none() && now >= self.retry {
            let to = SocketAddr::new(self.renderer.address, self.renderer.port.get());
            let any = if to.is_ipv4() {
                SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))
            } else {
                SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0))
            };
            let opened = UdpSocket::bind(any).and_then(|socket| {
                socket.set_nonblocking(true)?;
                socket.connect(to)?;
                Ok(socket)
            });
            match opened {
                Ok(socket) => self.socket = Some(socket),
                Err(error) => {
                    self.error(&error);
                    self.retry = now + RETRY;
                }
            }
        }
        self.socket.as_ref()
    }
}

/// The renderers and objects of the show, and what goes to them.
#[derive(Debug, Default)]
struct Senders {
    targets: Vec<Target>,
    objects: Vec<Object>,
    /// The object that goes first at the next pass, so each object gets
    /// its turn when a renderer's pace holds the others.
    turn: usize,
    /// A counter changed since the last report.
    changed: bool,
}

impl Senders {
    /// Follows the show's changes: renderers and objects after an edit or
    /// a new show, and the values of committed sets.
    fn follow(&mut self, show: &Show, changes: &Changes, now: Instant) {
        if changes.replaced {
            // A new engine or a new show: send every position again.
            self.objects.clear();
        }
        if changes.replaced || changes.edited {
            self.sync(show, now);
        }
        for target in &changes.sets {
            let ParamRef::Channel(channel, param) = *target else {
                continue;
            };
            let (Some(index), Some(object)) = (
                value_index(param),
                self.objects.iter_mut().find(|o| o.channel == channel),
            ) else {
                continue;
            };
            let Ok((ParamValue::Number(value), _)) = show.param(target) else {
                continue;
            };
            let ramp = (changes.ramps.iter().rev())
                .find(|(ramped, _)| ramped == target)
                .map(|(_, ramp)| *ramp);
            object.set(index, value, ramp, now);
        }
    }

    /// Takes the show's renderers and objects. A renderer with a new
    /// address, port or protocol gets a new socket, and its objects go
    /// again; a new object goes at once.
    fn sync(&mut self, show: &Show, now: Instant) {
        let mut old = std::mem::take(&mut self.targets);
        let mut fresh = Vec::new();
        for renderer in &show.renderers {
            let target = match old.iter().position(|t| t.renderer.id == renderer.id) {
                Some(index) if old[index].same_place(renderer) => {
                    let mut target = old.swap_remove(index);
                    target.renderer.clone_from(renderer);
                    target
                }
                _ => {
                    fresh.push(renderer.id);
                    Target::new(renderer.clone(), now)
                }
            };
            self.targets.push(target);
        }
        let mut objects = Vec::new();
        for ch in &show.channels {
            let Some(placed) = ch.object else {
                continue;
            };
            let values = [ch.position.azimuth, ch.position.elevation, placed.distance];
            let kept = (self.objects.iter())
                .position(|o| {
                    o.channel == ch.id && o.renderer == placed.renderer && o.number == placed.number
                })
                .filter(|_| !fresh.contains(&placed.renderer));
            let mut object = match kept {
                Some(index) => self.objects.swap_remove(index),
                None => Object {
                    channel: ch.id,
                    renderer: placed.renderer,
                    number: placed.number,
                    name: String::new(),
                    values,
                    glides: [None; 3],
                    sent: None,
                    name_sent: None,
                },
            };
            for (index, value) in values.into_iter().enumerate() {
                if object.values[index].to_bits() != value.to_bits() {
                    object.set(index, value, None, now);
                }
            }
            object.name.clone_from(&ch.name);
            objects.push(object);
        }
        self.objects = objects;
        self.changed = true;
    }

    /// Sends what is due at `now`.
    fn send(&mut self, now: Instant) {
        let count = self.objects.len();
        let burst = PACE * (BURST - 1);
        for step in 0..count {
            let object = &mut self.objects[(self.turn + step) % count];
            let wanted = object.wanted(now);
            let name =
                (object.name_sent.as_ref() != Some(&object.name)).then(|| object.name.clone());
            let moved = object
                .sent
                .is_none_or(|(sent, _)| sent.map(f32::to_bits) != wanted.map(f32::to_bits));
            let waits = object.sent.is_some_and(|(_, at)| now < at + INTERVAL);
            if !(moved || name.is_some()) || waits {
                continue;
            }
            let Some(target) = (self.targets.iter_mut()).find(|t| t.renderer.id == object.renderer)
            else {
                continue;
            };
            if target.paced > now + burst {
                continue;
            }
            let Some(socket) = target.socket(now) else {
                self.changed = true;
                continue;
            };
            let packet = match target.renderer.protocol {
                RendererProtocol::AdmOsc => adm_bundle(object.number, wanted, name.as_deref()),
            };
            // The encoder fails only on a value that OSC cannot hold.
            let result = rosc::encoder::encode(&packet)
                .map_err(|error| std::io::Error::other(error.to_string()))
                .and_then(|bytes| socket.send(&bytes));
            match result {
                Ok(_) => target.report.sent += 1,
                Err(error) => target.error(&error),
            }
            target.paced = target.paced.max(now) + PACE;
            object.sent = Some((wanted, now));
            if name.is_some() {
                object.name_sent = name;
            }
            self.changed = true;
        }
        self.turn = if count == 0 {
            0
        } else {
            (self.turn + 1) % count
        };
    }

    fn reports(&self) -> Vec<RendererReport> {
        self.targets.iter().map(|t| t.report.clone()).collect()
    }
}

/// The object sender could not start or stopped.
#[derive(Debug, thiserror::Error)]
pub enum RendererError {
    /// The worker thread did not start.
    #[error("object sender: {0}")]
    Io(#[from] std::io::Error),
    /// The worker could not use the engine.
    #[error(transparent)]
    Control(#[from] ControlError),
    /// The worker panicked.
    #[error("the object sender panicked")]
    WorkerPanic,
}

/// Owns the object sender's worker. Drop stops and joins it.
pub struct Renderers {
    stop: Arc<AtomicBool>,
    reports: Arc<Mutex<Vec<RendererReport>>>,
    worker: Option<JoinHandle<Result<(), RendererError>>>,
}

impl Renderers {
    /// Attaches a hub client and starts the worker. It sends nothing until
    /// the show names a renderer and a channel names one of its objects.
    ///
    /// # Errors
    ///
    /// The engine connection or the thread cannot start.
    pub fn start(hub: &Hub) -> Result<Self, RendererError> {
        // The worker sends no request, so nothing is rejected.
        let link = ControlLink::new(hub, Arc::new(AtomicU64::new(0)))?;
        let stop = Arc::new(AtomicBool::new(false));
        let reports = Arc::new(Mutex::new(Vec::new()));
        let worker = {
            let stop = Arc::clone(&stop);
            let reports = Arc::clone(&reports);
            thread::Builder::new()
                .name("lambda-objects".into())
                .spawn(move || run(link, &stop, &reports))?
        };
        Ok(Self {
            stop,
            reports,
            worker: Some(worker),
        })
    }

    /// What was sent to each renderer of the show, in show order.
    pub fn report(&self) -> Vec<RendererReport> {
        self.reports
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// True while the worker has not exited.
    pub fn is_running(&self) -> bool {
        self.worker
            .as_ref()
            .is_some_and(|worker| !worker.is_finished())
    }

    /// Stops the worker and waits for it.
    ///
    /// # Errors
    ///
    /// The worker lost the engine, or it panicked.
    pub fn stop(mut self) -> Result<(), RendererError> {
        self.finish()
    }

    fn finish(&mut self) -> Result<(), RendererError> {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            worker.join().map_err(|_| RendererError::WorkerPanic)??;
        }
        Ok(())
    }
}

impl Drop for Renderers {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

fn run(
    mut link: ControlLink,
    stop: &AtomicBool,
    reports: &Mutex<Vec<RendererReport>>,
) -> Result<(), RendererError> {
    let mut senders = Senders::default();
    while !stop.load(Ordering::Relaxed) {
        link.poll()?;
        let changes = link.take_changes();
        let now = Instant::now();
        if let Some(show) = link.show() {
            senders.follow(show, &changes, now);
        }
        senders.send(now);
        if std::mem::take(&mut senders.changed) {
            *reports.lock().unwrap_or_else(PoisonError::into_inner) = senders.reports();
        }
        thread::sleep(if senders.objects.is_empty() {
            IDLE
        } else {
            POLL
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lambda's azimuth is positive to the right, ADM's to the left; front
    /// stays 0 (not -0), and the other values pass unchanged.
    #[test]
    #[allow(clippy::float_cmp, reason = "a sign change is exact")]
    fn the_azimuth_changes_sign() {
        assert_eq!(adm_aed([30.0, 10.0, 0.5]), [-30.0, 10.0, 0.5]);
        assert_eq!(adm_aed([-110.0, 0.0, 1.0]), [110.0, 0.0, 1.0]);
        assert_eq!(adm_aed([0.0, 0.0, 1.0])[0].to_bits(), 0.0_f32.to_bits());
    }
}
