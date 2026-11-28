//! A Mackie Control (MCU) surface: a main unit (8 motor faders and a master
//! fader, the transport, the assign and view buttons, the displays) and up
//! to [`lambda_protocol::MAX_EXTENDERS`] extenders (Mackie Control XT: 8
//! strips each, no master section), left or right of it, each on its own
//! port pair. Pure: the caller gives the bytes from each unit, the show and
//! the time, and takes the requests for the engine and the bytes for each
//! unit. HUI is not supported.
//!
//! - **Bank.** The surface has its own place in the show: a layer and the
//!   column of it on the leftmost strip. One bank runs across the units,
//!   left to right. Each surface and each UI pages on its own. The layers
//!   are the show's layers at the show's layer size; a show without layers
//!   has three: the channels, the buses that are not main buses, and the
//!   groups (when it has any). Bank left and right move 8 columns, Channel
//!   left and right one, never past the last full bank of all the strips.
//!   The view buttons (the eight from MIDI Tracks to User) pick layers A to
//!   H, and cursor up and down step through every layer. The two-digit
//!   display shows the layer letter. The master fader is the first main
//!   bus. Only the main unit has these buttons.
//! - **Strips.** The top LCD row shows the name. The bottom row shows the
//!   V-Pot's value, the fader level while the fader is touched or moves or
//!   Flip is on, and with Name/Value on the V-Pot's parameter. Mute
//!   switches the strip's own mute; its lamp blinks while a group or solo
//!   in place mutes the strip and its own mute is off. Solo switches PFL on
//!   Cue A, the cue bus of MIDI and surfaces. Rec does nothing by default
//!   ([`RecButton::Off`]); with [`RecButton::Source`] it switches a channel
//!   that has a source B patch between source A and B, its lamp lit on B.
//!   Select picks the strip as the mix of Send and Flip, again to clear it.
//!   A DCA column has its fader and mute, a mute group column its switch on
//!   Mute. Rude Solo is lit while a strip is soloed on Cue A, and blinks
//!   while solo in place acts on it.
//! - **V-Pots.** Pan by default; Track sets them to trim and Send to the
//!   level of each strip's send to the selected mix. A push centres the pan,
//!   sets the trim to 0 dB, or switches the send. A preamp gain is not on
//!   the V-Pots: its steps and its owner live in the host report.
//! - **Flip** puts the sends of the selected mix on the faders, as the UI's
//!   mix mode: with a bus selected, each strip's send to it; with a channel
//!   selected, its send to each bus column. A column without that send
//!   reads `no snd` and its fader stays at the bottom.
//! - **Motor faders** follow every level change from any source, at most
//!   once per [`INTERVAL`]. A fader that the hand touches gets nothing;
//!   after the release, or [`HOLD`] after the last move of a surface without
//!   touch, it gets the engine's level only if that differs from where the
//!   hand left it. So a value from the surface never comes back as a move.
//! - **Scenes.** Rewind and Fast forward move the next scene, Play is Go for
//!   the next scene that the timecode display shows (its number), and Undo
//!   takes back the last recall; Play and Undo are lit when they can act. A
//!   second Play while a Go waits does nothing, and a Go that the engine
//!   answers `NotNext` (the next scene moved) does nothing.
//! - **Soft keys.** F1 to F8 press the show's soft keys 1 to 8, with Shift
//!   9 to 16, and are lit while their switch is on. A Mix key selects its
//!   strip and turns Flip on; a Spill key, a Lock key and a group mix do
//!   nothing here. A Tap tempo key times its presses on the host clock and
//!   puts every Delay of the show on the tempo.
//! - **Meters.** The post-fader peak of each strip, as channel pressure.
//! - **Link.** The host sends the device query (to a Mackie Control and a
//!   Logic Control unit, or the XT forms for an extender) every [`PING`]
//!   and answers a Logic Control unit's challenge. A unit is connected while
//!   it answers within [`SILENCE`], or, if it never answered (some units do
//!   not), once it sent anything. When it answers after a silence (power
//!   on), and when its port opens again, the host sends it everything again.

pub mod wire;

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use lambda_model::{
    BusId, BusParam, BusPreset, ChannelId, ChannelParam, CueId, LayerItem, MidiAction, ParamRef,
    ParamSet, ParamValue, SceneStep, SendParam, Show, SoftKeyAction, Solo, SourceSide, Strip,
    StripRef, TapEstimator, ValueSpec, fader_db, fader_position,
};
use lambda_protocol::{MeterFrame, RecButton, Request, SceneRequest, SurfaceSettings};

use wire::{Input, Lamp, ROW, note, ring_mode};

/// The channel strips of one unit.
pub const STRIPS: usize = 8;
/// The index of the master fader.
const MASTER: usize = STRIPS;
/// How often the host sends the device query.
pub const PING: Duration = Duration::from_secs(2);
/// How long a unit that answered may be silent before it shows as not
/// answering.
pub const SILENCE: Duration = Duration::from_secs(6);
/// How long a fader move holds the feedback of that fader.
pub const HOLD: Duration = super::feedback::HOLD;
/// The shortest time between two moves of one motor fader.
pub const INTERVAL: Duration = super::feedback::INTERVAL;
/// The shortest time between two writes of one LCD row.
const LCD_INTERVAL: Duration = Duration::from_millis(50);
/// The shortest time between two levels of one meter. The surface lets a
/// meter fall by itself.
const METER_INTERVAL: Duration = Duration::from_millis(100);
/// The most actions that wait for the engine. A full queue drops new ones.
const ACTIONS: usize = 64;
/// The characters of one strip on the LCD; a space follows each.
const CELL: usize = ROW / STRIPS - 1;
/// The lowest peak, in dBFS, of each meter level from 1 to 12 (0 dBFS). A
/// host chooses its own scale; this one is finer near the top.
const METER_DB: [f32; 12] = [
    -60.0, -50.0, -40.0, -30.0, -20.0, -14.0, -10.0, -8.0, -6.0, -4.0, -2.0, 0.0,
];
/// One V-Pot step: the pan, the trim in dB, and a send level as fader travel.
const PAN_STEP: f32 = 2.0;
const TRIM_STEP: f32 = 0.5;
const SEND_STEP: f32 = 0.01;
/// The lamps of the notes of one unit, by note.
const LAMPS: usize = note::LAST as usize + 1;

/// What the V-Pots set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PotMode {
    /// The pan or balance.
    #[default]
    Pan,
    /// The trim.
    Trim,
    /// The send to the selected mix.
    Send,
}

/// The surface's own state: its bank and its modes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct View {
    /// The layer, by index.
    layer: usize,
    /// The column of the layer on the leftmost strip.
    offset: usize,
    pot: PotMode,
    /// The selected strip: the mix of Send and Flip.
    mix: Option<StripRef>,
    /// True while the faders set the sends to `mix`.
    flip: bool,
    /// True while the bottom row names the V-Pot parameter.
    names: bool,
    /// True while Shift is down.
    shift: bool,
}

/// What a fader or a V-Pot of a column sets.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Level {
    /// This number.
    Param(ParamRef),
    /// A send that does not exist.
    NoSend,
    /// Nothing.
    None,
}

/// What one column of the surface does.
struct Column {
    item: Option<LayerItem>,
    name: String,
    fader: Level,
    pot: Level,
    mute: Option<ParamRef>,
    /// The strip, for Solo, Select and the meter.
    strip: Option<StripRef>,
    /// The channel whose source Rec switches, if Rec acts here.
    rec: Option<ChannelId>,
}

/// One motor fader as far as the host knows it.
#[derive(Clone, Copy, Debug, Default)]
struct Fader {
    /// The position that the fader shows.
    shown: Option<u16>,
    /// When the host last moved it.
    sent: Option<Instant>,
    /// True while the hand touches it.
    touched: bool,
    /// The end of the hold after a move, and where the hand left it.
    hold: Option<(Instant, u16)>,
}

/// What a unit shows, as far as the host knows. `None`: not known, sent at
/// the next output.
#[derive(Clone, Debug)]
struct Shown {
    /// The 8 faders, then the master (main unit only).
    faders: [Fader; STRIPS + 1],
    lamps: [Option<Lamp>; LAMPS],
    rings: [Option<u8>; STRIPS],
    rows: [Option<[u8; ROW]>; 2],
    rows_sent: [Option<Instant>; 2],
    /// The timecode digits from the right, then the two-digit display
    /// from the right (main unit only).
    digits: [Option<u8>; 12],
    /// The meter level that waits, and when the last one went.
    meters: [(Option<u8>, Option<Instant>); STRIPS],
}

impl Default for Shown {
    fn default() -> Self {
        Self {
            faders: [Fader::default(); STRIPS + 1],
            lamps: [None; LAMPS],
            rings: [None; STRIPS],
            rows: [None; 2],
            rows_sent: [None; 2],
            digits: [None; 12],
            meters: [(None, None); STRIPS],
        }
    }
}

/// The handshake and keep-alive of one unit.
#[derive(Clone, Copy, Debug, Default)]
struct Link {
    /// The device ID of the unit's last answer.
    device: Option<u8>,
    /// When the unit last answered the device query.
    answered: Option<Instant>,
    /// True once the unit sent anything since the port opened.
    heard: bool,
    /// When the host last sent the device query.
    queried: Option<Instant>,
}

impl Link {
    fn connected(&self, now: Instant) -> bool {
        match self.answered {
            Some(answered) => now < answered + SILENCE,
            None => self.heard,
        }
    }
}

/// One hardware unit: the main unit or an extender.
#[derive(Clone, Debug)]
struct Unit {
    extender: bool,
    link: Link,
    shown: Shown,
    /// Replies to the unit that wait for the next output.
    replies: Vec<Vec<u8>>,
}

/// A press or a move that waits for the engine. Each becomes a request
/// from the show as it is when the link is ready, so two presses of Mute
/// do not read the same state.
#[derive(Clone, Debug, PartialEq)]
enum Action {
    /// A fader level, dB. A newer level of the same target replaces it.
    Set(ParamRef, f32),
    /// V-Pot steps. Newer steps of the same target add to them.
    Nudge(ParamRef, i32),
    /// A V-Pot push: the pan to the centre, the trim to 0 dB.
    Centre(ParamRef),
    /// A switch, flipped.
    Toggle(ParamRef),
    /// PFL on Cue A, or the solo off.
    Solo(StripRef),
    /// The other source.
    Source(ChannelId),
    /// A scene request.
    Scene(SceneRequest),
    /// The soft key at this index of the show's keys.
    Key(usize),
    /// A press of a Tap tempo key, at this time.
    Tap(Instant),
}

/// A Mackie Control surface: its units, left to right, and one bank.
#[derive(Clone, Debug)]
pub struct Surface {
    view: View,
    rec: RecButton,
    units: Vec<Unit>,
    actions: VecDeque<Action>,
    /// The strip of each column at the last output, for the meters.
    metered: Vec<Option<StripRef>>,
    /// The taps of the Tap tempo keys, in seconds from the first tap.
    tap: (Option<Instant>, TapEstimator),
}

impl Surface {
    /// A surface of the units of `settings`, which the host checked (one
    /// main unit).
    pub fn new(settings: &SurfaceSettings) -> Self {
        Self {
            view: View::default(),
            rec: settings.rec,
            units: (settings.units.iter())
                .map(|unit| Unit {
                    extender: unit.extender,
                    link: Link::default(),
                    shown: Shown::default(),
                    replies: Vec::new(),
                })
                .collect(),
            actions: VecDeque::new(),
            metered: Vec::new(),
            tap: (None, TapEstimator::default()),
        }
    }

    /// Forgets `unit` and what it shows, for a port that opened: the next
    /// output queries it and sends everything. The bank and modes stay.
    pub fn reset(&mut self, unit: usize) {
        if let Some(unit) = self.units.get_mut(unit) {
            (unit.link, unit.shown) = (Link::default(), Shown::default());
            unit.replies.clear();
            if !unit.extender {
                self.view.shift = false;
            }
        }
    }

    /// True while `unit` answers ([`SILENCE`]), or, for a unit that never
    /// answered the device query, once it sent anything.
    pub fn connected(&self, unit: usize, now: Instant) -> bool {
        self.units
            .get(unit)
            .is_some_and(|unit| unit.link.connected(now))
    }

    /// The strips on the columns, for the meter subscription.
    pub fn metered(&self) -> impl Iterator<Item = StripRef> + '_ {
        self.metered.iter().flatten().copied()
    }

    /// Takes one message from `unit` at `now`. Without a show only the
    /// handshake counts.
    pub fn input(&mut self, unit: usize, now: Instant, show: Option<&Show>, bytes: &[u8]) {
        let Some(input) = wire::parse(bytes) else {
            return;
        };
        let Some(state) = self.units.get_mut(unit) else {
            return;
        };
        state.link.heard = true;
        match input {
            Input::Query {
                device,
                serial,
                challenge,
            } => {
                if !state.link.connected(now) || state.link.answered.is_none() {
                    // Power on, or back after a silence: it shows nothing.
                    state.shown = Shown::default();
                }
                if wire::logic(device) {
                    (state.replies).push(wire::connection_reply(device, serial, challenge));
                }
                state.link.device = Some(device);
                state.link.answered = Some(now);
            }
            Input::Answer => state.link.answered = Some(now),
            input => {
                if let Some(show) = show {
                    self.control(unit, now, show, input);
                }
            }
        }
    }

    /// A button, a fader or a V-Pot of `unit`.
    fn control(&mut self, unit: usize, now: Instant, show: &Show, input: Input) {
        let columns = self.columns(show);
        let first = unit * STRIPS;
        let main = !self.units[unit].extender;
        match input {
            Input::Fader { fader, value } => {
                let index = usize::from(fader);
                let level = match index {
                    MASTER if main => master(show),
                    MASTER => return,
                    _ => columns[first + index].fader,
                };
                if let Some(slot) = self.units[unit].shown.faders.get_mut(index) {
                    slot.hold = Some((now + HOLD, value));
                }
                if let Level::Param(target) = level {
                    let position = lambda_model::MidiMessage::PitchBend.position(value);
                    self.push(Action::Set(target, fader_db(position)));
                }
            }
            Input::Vpot { vpot, steps } => {
                let column = columns.get(first + usize::from(vpot));
                if let Some(Level::Param(target)) = column.map(|column| column.pot) {
                    self.push(Action::Nudge(target, i32::from(steps)));
                }
            }
            Input::Button { note, down } => {
                let strips = &columns[first..first + STRIPS];
                self.button(unit, now, show, strips, note, down);
            }
            Input::Query { .. } | Input::Answer => {}
        }
    }

    /// A button of `unit` went down or up; `strips` are its columns.
    fn button(
        &mut self,
        unit: usize,
        now: Instant,
        show: &Show,
        strips: &[Column],
        pressed: u8,
        down: bool,
    ) {
        let main = !self.units[unit].extender;
        let touches = if main { STRIPS + 1 } else { STRIPS };
        if let Some(fader) = (pressed.checked_sub(note::TOUCH)).map(usize::from)
            && fader < touches
        {
            let slot = &mut self.units[unit].shown.faders[fader];
            slot.touched = down;
            if let (false, Some((_, hand))) = (down, slot.hold) {
                // A release holds as a move does: the engine may not have
                // the last level yet.
                slot.hold = Some((now + HOLD, hand));
            }
            return;
        }
        if main && pressed == note::SHIFT {
            self.view.shift = down;
        }
        if down && let Some(action) = self.press(main, now, show, strips, pressed) {
            self.push(action);
        }
    }

    /// A button press at `now` on a unit with `strips`: changes the view,
    /// or gives the action for the engine. Only the `main` unit has the
    /// buttons outside the strips.
    fn press(
        &mut self,
        main: bool,
        now: Instant,
        show: &Show,
        strips: &[Column],
        pressed: u8,
    ) -> Option<Action> {
        let row = |first: u8| {
            (first..first + 8)
                .contains(&pressed)
                .then(|| usize::from(pressed - first))
        };
        let view = &mut self.view;
        if let Some(index) = row(note::REC) {
            return strips[index].rec.map(Action::Source);
        }
        if let Some(index) = row(note::SOLO) {
            return strips[index].strip.map(Action::Solo);
        }
        if let Some(index) = row(note::MUTE) {
            return strips[index].mute.map(Action::Toggle);
        }
        if let Some(index) = row(note::SELECT) {
            if let Some(strip) = strips[index].strip {
                view.mix = (view.mix != Some(strip)).then_some(strip);
                view.flip &= view.mix.is_some();
            }
            return None;
        }
        if let Some(index) = row(note::VPOT) {
            return match strips[index].pot {
                Level::Param(ParamRef::Send {
                    from,
                    to,
                    param: SendParam::Level,
                }) => Some(Action::Toggle(ParamRef::Send {
                    from,
                    to,
                    param: SendParam::On,
                })),
                Level::Param(target) => Some(Action::Centre(target)),
                Level::NoSend | Level::None => None,
            };
        }
        if !main {
            return None;
        }
        if let Some(index) = row(note::F1) {
            let index = index + if view.shift { STRIPS } else { 0 };
            return match show.soft_keys.get(index)?.action {
                SoftKeyAction::Mix(item) => {
                    if let Some(strip) = item.strip() {
                        let on = view.flip && view.mix == Some(strip);
                        view.mix = (!on).then_some(strip);
                        view.flip = !on;
                    }
                    None
                }
                SoftKeyAction::Spill(_) | SoftKeyAction::Lock => None,
                SoftKeyAction::TapTempo => Some(Action::Tap(now)),
                _ => Some(Action::Key(index)),
            };
        }
        if let Some(layer) = row(note::VIEW) {
            if layer < layer_count(show) {
                (view.layer, view.offset) = (layer, 0);
            }
            return None;
        }
        match pressed {
            note::TRACK => view.pot = PotMode::Trim,
            note::SEND => view.pot = PotMode::Send,
            note::PAN => view.pot = PotMode::Pan,
            note::BANK_LEFT => view.offset = view.offset.saturating_sub(STRIPS),
            note::BANK_RIGHT => view.offset += STRIPS,
            note::CHANNEL_LEFT => view.offset = view.offset.saturating_sub(1),
            note::CHANNEL_RIGHT => view.offset += 1,
            note::FLIP => view.flip = !view.flip && view.mix.is_some(),
            note::NAME_VALUE => view.names = !view.names,
            note::UP => (view.layer, view.offset) = (view.layer.saturating_sub(1), 0),
            note::DOWN => {
                let last = layer_count(show).saturating_sub(1);
                (view.layer, view.offset) = ((view.layer + 1).min(last), 0);
            }
            note::REWIND => return Some(Action::Scene(SceneRequest::Previous)),
            note::FORWARD => return Some(Action::Scene(SceneRequest::Next)),
            // Go for the scene (or the cue) that the display shows.
            note::PLAY => return lambda_protocol::guarded_go(show).map(Action::Scene),
            note::UNDO => return Some(Action::Scene(SceneRequest::Undo)),
            _ => {}
        }
        None
    }

    /// Queues `action`: a level replaces a waiting level of its target, V-Pot
    /// steps add to waiting steps, and a Go while a Go waits does nothing. A
    /// full queue drops it.
    fn push(&mut self, action: Action) {
        for waiting in &mut self.actions {
            match (waiting, &action) {
                (Action::Set(target, level), Action::Set(new, value)) if target == new => {
                    *level = *value;
                    return;
                }
                (Action::Nudge(target, steps), Action::Nudge(new, more)) if target == new => {
                    *steps += more;
                    return;
                }
                (
                    Action::Scene(SceneRequest::Go(_) | SceneRequest::GoCue { .. }),
                    Action::Scene(SceneRequest::Go(_) | SceneRequest::GoCue { .. }),
                ) => return,
                _ => {}
            }
        }
        if self.actions.len() < ACTIONS {
            self.actions.push_back(action);
        }
    }

    /// The next request for the engine, from the show as it is now. Every
    /// waiting fader level and V-Pot step goes in one request.
    pub fn request(&mut self, show: &Show) -> Option<Request> {
        while let Some(action) = self.actions.pop_front() {
            if let Some(request) = self.action_request(show, action) {
                return Some(request);
            }
        }
        None
    }

    fn action_request(&mut self, show: &Show, action: Action) -> Option<Request> {
        let set = |target: ParamRef, value: ParamValue| {
            let set = ParamSet {
                target,
                value,
                ramp: None,
            };
            show.check_set(&set).ok().map(|()| set)
        };
        let current = |target: ParamRef| show.param(&target).ok();
        match action {
            Action::Set(..) | Action::Nudge(..) => {
                let mut sets: Vec<ParamSet> = level(show, &action).into_iter().collect();
                self.actions.retain(|waiting| match waiting {
                    Action::Set(..) | Action::Nudge(..) => {
                        sets.extend(level(show, waiting));
                        false
                    }
                    _ => true,
                });
                (!sets.is_empty()).then_some(Request::Set(sets))
            }
            Action::Centre(target) => {
                Some(Request::Set(vec![set(target, ParamValue::Number(0.0))?]))
            }
            Action::Toggle(target) => match current(target)?.0 {
                ParamValue::Switch(on) => {
                    Some(Request::Set(vec![set(target, ParamValue::Switch(!on))?]))
                }
                _ => None,
            },
            Action::Solo(strip) => {
                let next = match show.solo(CueId::A, strip) {
                    Solo::Off => Solo::Pfl,
                    _ => Solo::Off,
                };
                let target = ParamRef::solo(CueId::A, strip);
                Some(Request::Set(vec![set(target, ParamValue::Solo(next))?]))
            }
            Action::Source(channel) => {
                let target = ParamRef::Channel(channel, ChannelParam::Source);
                let next = match current(target)?.0 {
                    ParamValue::Source(SourceSide::A) => SourceSide::B,
                    _ => SourceSide::A,
                };
                Some(Request::Set(vec![set(target, ParamValue::Source(next))?]))
            }
            Action::Scene(request) => Some(Request::Scene(request)),
            Action::Key(index) => key_request(show, show.soft_keys.get(index)?.action),
            Action::Tap(at) => {
                let (origin, estimator) = &mut self.tap;
                let since = at.saturating_duration_since(*origin.get_or_insert(at));
                let sets = show.tempo_sets(estimator.tap(since.as_secs_f64())?);
                (!sets.is_empty()).then_some(Request::Set(sets))
            }
        }
    }

    /// Takes the meters of a frame: the post-fader peak of each column's
    /// strip. They go at the next output.
    pub fn meters(&mut self, frame: &MeterFrame) {
        for (unit, strips) in self.units.iter_mut().zip(self.metered.chunks(STRIPS)) {
            for (strip, (waiting, _)) in strips.iter().zip(&mut unit.shown.meters) {
                let Some(strip) = strip else { continue };
                if let Some(meters) = frame.strips.iter().find(|meters| meters.strip == *strip) {
                    let peak =
                        (meters.post_fader.iter().copied()).fold(f32::NEG_INFINITY, f32::max);
                    let level = METER_DB.iter().filter(|db| peak >= **db).count();
                    *waiting = u8::try_from(level).ok();
                }
            }
        }
    }

    /// The messages for each unit at `now`, in unit order: the device query
    /// when it is due, replies, and what differs from what the unit shows.
    /// Without a show only the link.
    pub fn output(&mut self, now: Instant, show: Option<&Show>) -> Vec<Vec<Vec<u8>>> {
        let columns = show.map(|show| self.columns(show));
        if let Some(columns) = &columns {
            self.metered = columns.iter().map(|column| column.strip).collect();
        }
        let view = self.view;
        let rec = self.rec;
        self.units
            .iter_mut()
            .enumerate()
            .map(|(index, unit)| {
                let strips = columns
                    .as_deref()
                    .map(|columns| &columns[index * STRIPS..(index + 1) * STRIPS]);
                unit.output(now, show.zip(strips), view, rec)
            })
            .collect()
    }

    /// What the columns of the bank do, across every unit. The view's layer
    /// and bank are clamped to the show, and a selected strip that is gone
    /// is cleared.
    fn columns(&mut self, show: &Show) -> Vec<Column> {
        if self.view.mix.is_some_and(|mix| show.strip(mix).is_err()) {
            (self.view.mix, self.view.flip) = (None, false);
        }
        let count = layer_count(show);
        self.view.layer = self.view.layer.min(count.saturating_sub(1));
        let items = layer(show, self.view.layer);
        let width = self.units.len() * STRIPS;
        self.view.offset = first_column(self.view.offset, items.len(), width);
        let view = self.view;
        (0..width)
            .map(|index| {
                let item = items.get(view.offset + index).copied().flatten();
                column(show, &view, self.rec, item)
            })
            .collect()
    }
}

impl Unit {
    /// The messages for this unit: the link, then (with the show and the
    /// unit's columns) what differs from what it shows.
    fn output(
        &mut self,
        now: Instant,
        show: Option<(&Show, &[Column])>,
        view: View,
        rec: RecButton,
    ) -> Vec<Vec<u8>> {
        let mut out = std::mem::take(&mut self.replies);
        if (self.link.queried).is_none_or(|queried| now >= queried + PING) {
            self.link.queried = Some(now);
            let devices = match (self.link.device, self.extender) {
                (Some(device), _) => vec![device],
                (None, false) => vec![wire::MCU, wire::LOGIC_CONTROL],
                (None, true) => vec![wire::MCU_XT, wire::LOGIC_CONTROL_XT],
            };
            out.extend(devices.into_iter().map(wire::device_query));
        }
        let Some((show, strips)) = show else {
            return out;
        };
        let device = (self.link.device).unwrap_or(if self.extender {
            wire::MCU_XT
        } else {
            wire::MCU
        });
        self.faders(now, show, strips, &mut out);
        let lamps = lamps(!self.extender, show, strips, view, rec);
        for (pressed, (shown, want)) in (0..).zip(self.shown.lamps.iter_mut().zip(lamps)) {
            if let Some(want) = want
                && *shown != Some(want)
            {
                *shown = Some(want);
                out.push(wire::lamp(pressed, want).to_vec());
            }
        }
        for (vpot, (shown, column)) in (0..).zip(self.shown.rings.iter_mut().zip(strips)) {
            let want = ring(show, column.pot);
            if *shown != Some(want) {
                *shown = Some(want);
                out.push(wire::ring(vpot, want).to_vec());
            }
        }
        let rows = [
            lcd_row(strips.iter().map(|column| column.name.clone())),
            self.bottom_row(now, show, strips, view),
        ];
        let sent = self.shown.rows.iter_mut().zip(&mut self.shown.rows_sent);
        for (row, ((shown, sent), want)) in (0..).zip(sent.zip(rows)) {
            if *shown != Some(want) && sent.is_none_or(|sent| now >= sent + LCD_INTERVAL) {
                (*shown, *sent) = (Some(want), Some(now));
                out.push(wire::lcd(device, row, &want));
            }
        }
        if !self.extender {
            let digits = digits(show, view.layer);
            for (index, (shown, want)) in (0..).zip(self.shown.digits.iter_mut().zip(digits)) {
                if *shown != Some(want) {
                    *shown = Some(want);
                    out.push(wire::digit(index, want).to_vec());
                }
            }
        }
        for (strip, (waiting, sent)) in (0..).zip(&mut self.shown.meters) {
            if let Some(level) = *waiting
                && sent.is_none_or(|sent| now >= sent + METER_INTERVAL)
            {
                (*waiting, *sent) = (None, Some(now));
                out.push(wire::meter(strip, level).to_vec());
            }
        }
        out
    }

    /// Moves each motor fader that is free and shows another level than the
    /// engine's. Only the main unit has the master.
    fn faders(&mut self, now: Instant, show: &Show, strips: &[Column], out: &mut Vec<Vec<u8>>) {
        let master = (!self.extender).then(|| master(show));
        let levels = strips.iter().map(|column| column.fader).chain(master);
        for (index, (slot, level)) in (0..).zip(self.shown.faders.iter_mut().zip(levels)) {
            if slot.touched {
                continue;
            }
            if let Some((until, hand)) = slot.hold {
                if now < until {
                    continue;
                }
                slot.hold = None;
                slot.shown = Some(hand);
            }
            let want = fader_data(show, level);
            if slot.shown == Some(want) || slot.sent.is_some_and(|sent| now < sent + INTERVAL) {
                continue;
            }
            (slot.shown, slot.sent) = (Some(want), Some(now));
            out.push(wire::fader(index, want).to_vec());
        }
    }

    /// The bottom LCD row: the V-Pot value, the fader level while the fader
    /// moves or Flip is on, or with Name/Value the V-Pot parameter.
    fn bottom_row(&self, now: Instant, show: &Show, strips: &[Column], view: View) -> [u8; ROW] {
        lcd_row(
            strips
                .iter()
                .zip(&self.shown.faders)
                .map(|(column, fader)| {
                    if column.item.is_none() {
                        return String::new();
                    }
                    let moving = fader.touched || fader.hold.is_some_and(|(until, _)| now < until);
                    if (moving || view.flip) && column.fader != Level::None {
                        return level_text(show, column.fader);
                    }
                    if view.names {
                        return match (view.pot, column.pot) {
                            (_, Level::None) => String::new(),
                            (PotMode::Pan, _) => "Pan".to_owned(),
                            (PotMode::Trim, _) => "Trim".to_owned(),
                            (PotMode::Send, _) => {
                                format!(">{}", view.mix.map_or("", |mix| strip_name(show, mix)))
                            }
                        };
                    }
                    match (view.pot, column.pot) {
                        (PotMode::Send, Level::None)
                            if view.mix.is_none() && column.strip.is_some() =>
                        {
                            "no mix".to_owned()
                        }
                        (_, level) => level_text(show, level),
                    }
                }),
        )
    }
}

/// The lamps of a unit with `strips`, by note; `None` for a note without a
/// lamp. Only the `main` unit has the lamps outside the strips.
fn lamps(
    main: bool,
    show: &Show,
    strips: &[Column],
    view: View,
    rec: RecButton,
) -> [Option<Lamp>; LAMPS] {
    let value = |target: Option<ParamRef>| {
        target
            .and_then(|target| show.param(&target).ok())
            .map(|(value, _)| value)
    };
    let soloed = show
        .strips()
        .any(|strip| show.solo(CueId::A, strip.strip_ref()) != Solo::Off);
    std::array::from_fn(|index| {
        let pressed = u8::try_from(index).ok()?;
        let column = |first: u8| {
            (first..first + 8)
                .contains(&pressed)
                .then(|| &strips[usize::from(pressed - first)])
        };
        if let Some(column) = column(note::REC) {
            let on = rec == RecButton::Source
                && value(
                    column
                        .rec
                        .map(|id| ParamRef::Channel(id, ChannelParam::Source)),
                ) == Some(ParamValue::Source(SourceSide::B));
            return Some(Lamp::from(on));
        }
        if let Some(column) = column(note::SOLO) {
            let solo = column.strip.map(|strip| show.solo(CueId::A, strip));
            return Some(Lamp::from(solo.is_some_and(|solo| solo != Solo::Off)));
        }
        if let Some(column) = column(note::MUTE) {
            let own = value(column.mute) == Some(ParamValue::Switch(true));
            let held = column.strip.is_some_and(|strip| show.acting_mute(strip));
            return Some(match (own, held) {
                (true, _) => Lamp::On,
                (false, true) => Lamp::Blink,
                (false, false) => Lamp::Off,
            });
        }
        if let Some(column) = column(note::SELECT) {
            return Some(Lamp::from(
                column.strip.is_some() && column.strip == view.mix,
            ));
        }
        if !main
            || (note::VPOT..note::TRACK).contains(&pressed)
            || (note::TOUCH..note::TOUCH + 9).contains(&pressed)
        {
            return None;
        }
        Some(Lamp::from(if (note::F1..note::F1 + 8).contains(&pressed) {
            let index = usize::from(pressed - note::F1) + if view.shift { STRIPS } else { 0 };
            show.soft_keys
                .get(index)
                .is_some_and(|key| match key.action {
                    SoftKeyAction::Control(action) => value(action.target())
                        .and_then(|value| action.data(value))
                        .is_some_and(|at| at >= 1.0),
                    SoftKeyAction::Mix(item) => {
                        view.flip && item.strip().is_some() && view.mix == item.strip()
                    }
                    _ => false,
                })
        } else if (note::VIEW..note::VIEW + 8).contains(&pressed) {
            usize::from(pressed - note::VIEW) == view.layer
        } else {
            match pressed {
                note::TRACK => view.pot == PotMode::Trim,
                note::SEND => view.pot == PotMode::Send,
                note::PAN => view.pot == PotMode::Pan,
                note::FLIP => view.flip,
                note::NAME_VALUE => view.names,
                note::PLAY => show.pointers.next.is_some(),
                note::UNDO => show.pointers.undo,
                note::RUDE_SOLO if show.solo_in_place(CueId::A) => return Some(Lamp::Blink),
                note::RUDE_SOLO => soloed,
                _ => false,
            }
        }))
    })
}

/// The first column on the leftmost strip: `offset`, at most the last full
/// bank of a layer of `len` columns on units of `width` strips in all.
fn first_column(offset: usize, len: usize, width: usize) -> usize {
    offset.min(len.saturating_sub(width))
}

/// The number of layers that the surface steps through.
fn layer_count(show: &Show) -> usize {
    if show.layers.layers.is_empty() {
        if show.dcas.is_empty() && show.mute_groups.is_empty() {
            2
        } else {
            3
        }
    } else {
        show.layers.layers.len()
    }
}

/// The columns of layer `index`: of the show's layer, as many as the
/// layer size; else the channels, the buses that are not main buses, or
/// the DCAs and the mute groups.
fn layer(show: &Show, index: usize) -> Vec<Option<LayerItem>> {
    if let Some(layer) = show.layers.layers.get(index) {
        return (0..show.layers.size.columns())
            .map(|column| layer.column(column))
            .collect();
    }
    if !show.layers.layers.is_empty() {
        return Vec::new();
    }
    match index {
        0 => show
            .channels
            .iter()
            .map(|ch| Some(LayerItem::Channel(ch.id)))
            .collect(),
        1 => (show.buses.iter())
            .filter(|bus| bus.preset != BusPreset::Main)
            .map(|bus| Some(LayerItem::Bus(bus.id)))
            .collect(),
        _ => (show.dcas.iter().map(|dca| Some(LayerItem::Dca(dca.id))))
            .chain(
                show.mute_groups
                    .iter()
                    .map(|group| Some(LayerItem::MuteGroup(group.id))),
            )
            .collect(),
    }
}

/// The master fader: the fader of the first main bus.
fn master(show: &Show) -> Level {
    show.buses
        .iter()
        .find(|bus| bus.preset == BusPreset::Main)
        .map_or(Level::None, |bus| {
            Level::Param(ParamRef::Bus(bus.id, BusParam::Fader))
        })
}

fn strip_name(show: &Show, strip: StripRef) -> &str {
    show.strip(strip).map_or("", Strip::name)
}

/// What a column of `item` does in `view`, with Rec as `rec` sets it.
fn column(show: &Show, view: &View, rec: RecButton, item: Option<LayerItem>) -> Column {
    let mut column = Column {
        item,
        name: String::new(),
        fader: Level::None,
        pot: Level::None,
        mute: None,
        strip: None,
        rec: None,
    };
    match item {
        Some(LayerItem::Dca(id)) => {
            column.name = show.dca(id).map(|dca| dca.name.clone()).unwrap_or_default();
            column.fader = Level::Param(ParamRef::DcaFader(id));
            column.mute = Some(ParamRef::DcaMute(id));
        }
        Some(LayerItem::MuteGroup(id)) => {
            column.name = (show.mute_group(id).map(|group| group.name.clone())).unwrap_or_default();
            column.mute = Some(ParamRef::MuteGroup(id));
        }
        Some(LayerItem::Channel(_) | LayerItem::Bus(_)) | None => {
            let Some(strip) = item.and_then(LayerItem::strip) else {
                return column;
            };
            strip_name(show, strip).clone_into(&mut column.name);
            column.strip = Some(strip);
            let send = view.mix.and_then(|mix| mix_send(show, mix, strip));
            let (fader, pan, trim, mute) = match strip {
                StripRef::Channel(id) => {
                    let b = show.b_patch(id).is_some();
                    column.rec = (rec == RecButton::Source && b).then_some(id);
                    let param = |param| ParamRef::Channel(id, param);
                    (
                        param(ChannelParam::Fader),
                        param(ChannelParam::Pan),
                        param(ChannelParam::Trim),
                        param(ChannelParam::Mute),
                    )
                }
                StripRef::Bus(id) => {
                    let param = |param| ParamRef::Bus(id, param);
                    (
                        param(BusParam::Fader),
                        param(BusParam::Pan),
                        param(BusParam::Trim),
                        param(BusParam::Mute),
                    )
                }
            };
            column.mute = Some(mute);
            column.fader = match send {
                Some(send) if view.flip => send,
                _ => Level::Param(fader),
            };
            column.pot = match view.pot {
                PotMode::Pan => Level::Param(pan),
                PotMode::Trim => Level::Param(trim),
                PotMode::Send => send.unwrap_or(Level::None),
            };
        }
    }
    column
}

/// The send of column `strip` in the mix of `mix`: its send to a bus mix,
/// or a channel mix's send to the bus `strip`. `None` for the mix's own
/// column and a channel in a channel's mix: they keep their own controls.
fn mix_send(show: &Show, mix: StripRef, strip: StripRef) -> Option<Level> {
    let (from, to) = match (mix, strip) {
        _ if mix == strip => return None,
        (StripRef::Bus(to), from) => (from, to),
        (StripRef::Channel(_), StripRef::Bus(to)) => (mix, to),
        (StripRef::Channel(_), StripRef::Channel(_)) => return None,
    };
    Some(send_level(show, from, to))
}

fn send_level(show: &Show, from: StripRef, to: BusId) -> Level {
    let exists = show
        .strip(from)
        .is_ok_and(|strip| strip.sends().iter().any(|send| send.bus == to));
    if exists {
        Level::Param(ParamRef::Send {
            from,
            to,
            param: SendParam::Level,
        })
    } else {
        Level::NoSend
    }
}

/// The value of a level target, or `None`.
fn number(show: &Show, level: Level) -> Option<(ParamRef, f32, ValueSpec)> {
    let Level::Param(target) = level else {
        return None;
    };
    match show.param(&target).ok()? {
        (ParamValue::Number(value), spec) => Some((target, value, spec)),
        _ => None,
    }
}

/// The 14-bit position of a fader on the console taper.
fn fader_data(show: &Show, level: Level) -> u16 {
    let position = number(show, level).map_or(0.0, |(_, db, _)| fader_position(db));
    lambda_model::MidiMessage::PitchBend.data_at(position)
}

/// The set of a waiting fader level or V-Pot steps, in range.
fn level(show: &Show, action: &Action) -> Option<ParamSet> {
    let (target, value) = match *action {
        Action::Set(target, db) => (target, db),
        Action::Nudge(target, steps) => {
            let (_, value, _) = number(show, Level::Param(target))?;
            #[allow(clippy::cast_precision_loss, reason = "V-Pot steps are small")]
            let steps = steps as f32;
            let value = match target {
                ParamRef::Send { .. } => fader_db(fader_position(value) + SEND_STEP * steps),
                ParamRef::Channel(_, ChannelParam::Trim) | ParamRef::Bus(_, BusParam::Trim) => {
                    value + TRIM_STEP * steps
                }
                _ => value + PAN_STEP * steps,
            };
            (target, value)
        }
        _ => return None,
    };
    let (_, spec) = show.param(&target).ok()?;
    let value = match spec {
        ValueSpec::Number { range, .. } => value.clamp(*range.start(), *range.end()),
        _ => return None,
    };
    let set = ParamSet {
        target,
        value: ParamValue::Number(value),
        ramp: None,
    };
    show.check_set(&set).ok().map(|()| set)
}

/// The LED ring of a V-Pot target: a dot for the pan, from the centre for
/// the trim, from the left for a send level, with the centre lamp while the
/// send is on.
fn ring(show: &Show, level: Level) -> u8 {
    let Some((target, value, spec)) = number(show, level) else {
        return 0;
    };
    let ValueSpec::Number { range, .. } = spec else {
        return 0;
    };
    let (mode, position) = match target {
        ParamRef::Send { from, to, .. } => {
            if value == f32::NEG_INFINITY {
                (ring_mode::WRAP, None)
            } else {
                let on = show
                    .param(&ParamRef::Send {
                        from,
                        to,
                        param: SendParam::On,
                    })
                    .ok();
                let centre = if matches!(on, Some((ParamValue::Switch(true), _))) {
                    0x40
                } else {
                    0
                };
                (ring_mode::WRAP | centre, Some(fader_position(value)))
            }
        }
        ParamRef::Channel(_, ChannelParam::Trim) | ParamRef::Bus(_, BusParam::Trim) => (
            ring_mode::BOOST_CUT,
            Some((value - range.start()) / (range.end() - range.start())),
        ),
        _ => (
            ring_mode::DOT,
            Some((value - range.start()) / (range.end() - range.start())),
        ),
    };
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "1 to 11 after the clamp"
    )]
    let step = position.map_or(0, |position| {
        (1.0 + position.clamp(0.0, 1.0) * 10.0).round() as u8
    });
    mode | step
}

/// The reading of a level target in at most [`CELL`] characters: `-6.0`,
/// `+2.5`, `Off` (a level), `L30`, `C`, `R30` (a pan), `no snd`.
fn level_text(show: &Show, level: Level) -> String {
    if level == Level::NoSend {
        return "no snd".to_owned();
    }
    let Some((target, value, _)) = number(show, level) else {
        return String::new();
    };
    match target {
        ParamRef::Channel(_, ChannelParam::Pan) | ParamRef::Bus(_, BusParam::Pan) => {
            let pan = value.round();
            if pan < 0.0 {
                format!("L{}", -pan)
            } else if pan > 0.0 {
                format!("R{pan}")
            } else {
                "C".to_owned()
            }
        }
        _ if value == f32::NEG_INFINITY => "Off".to_owned(),
        _ if value >= 0.05 => format!("+{value:.1}"),
        _ => format!("{value:.1}"),
    }
}

/// One LCD row of the texts of the 8 columns: each cut to [`CELL`]
/// characters, then a space. A character that the LCD has no glyph for
/// shows as `_`.
fn lcd_row(texts: impl Iterator<Item = String>) -> [u8; ROW] {
    let mut row = [b' '; ROW];
    for (cell, text) in row.chunks_mut(CELL + 1).zip(texts) {
        for (slot, character) in cell[..CELL].iter_mut().zip(text.chars()) {
            *slot = if character.is_ascii_graphic() || character == ' ' {
                u8::try_from(character).unwrap_or(b'_')
            } else {
                b'_'
            };
        }
    }
    row
}

/// The timecode digits from the right (the number of the next scene, at
/// the right, or nothing), then the two-digit display from the right (the
/// layer letter, as the UI names layers: `A` to `Z`, then `AA` on).
fn digits(show: &Show, layer: usize) -> [u8; 12] {
    let next = show.pointers.next.and_then(|id| show.scene(id).ok());
    let timecode = next.map_or_else(String::new, |scene| scene.number.to_string());
    let letters = if layer < 26 {
        vec![b'A' + u8::try_from(layer).unwrap_or(0)]
    } else {
        let (high, low) = (layer / 26 - 1, layer % 26);
        vec![
            b'A' + u8::try_from(high % 26).unwrap_or(0),
            b'A' + u8::try_from(low).unwrap_or(0),
        ]
    };
    let mut digits = [b' '; 12];
    for (digit, character) in digits[..10].iter_mut().zip(timecode.bytes().rev()) {
        *digit = character;
    }
    for (digit, character) in digits[10..].iter_mut().zip(letters.iter().rev()) {
        *digit = *character;
    }
    digits
}

/// The request of a soft key press (one trigger of its action), as the
/// UI's soft key bar sends it: a scene Go names the next scene. `None` for
/// the surface keys (mix, spill and lock), for tap tempo (the surface
/// times it, [`Action::Tap`]) and an invalid target.
fn key_request(show: &Show, action: SoftKeyAction) -> Option<Request> {
    match action {
        SoftKeyAction::Control(MidiAction::Scene(SceneStep::Go)) => {
            lambda_protocol::guarded_go(show).map(Request::Scene)
        }
        SoftKeyAction::Control(action) => super::action_request(show, &action, true, 1.0),
        SoftKeyAction::ClearSolo => Some(Request::ClearSolo),
        // The rule of every surface: a channel with no patch on that side,
        // or that stays live, keeps its source; none in a soundcheck.
        SoftKeyAction::AllSources(side) => Some(Request::AllSources(side)),
        // A surface has no panel to start from: it only returns to live.
        SoftKeyAction::Soundcheck => show
            .soundcheck
            .is_on()
            .then_some(Request::Soundcheck(false, Vec::new())),
        SoftKeyAction::Mix(_)
        | SoftKeyAction::Spill(_)
        | SoftKeyAction::Lock
        | SoftKeyAction::TapTempo => None,
    }
}

#[cfg(test)]
mod tests {
    use lambda_dsp::{FxKind, SampleRate, Width};
    use lambda_model::{
        Bus, BusProfile, BusSend, Channel, ClockSource, FxId, Ramp, RecallScope, Scene, SceneId,
        ShowId, Tap,
    };

    use super::wire::{LOGIC_CONTROL, LOGIC_CONTROL_XT, MCU, MCU_XT};
    use super::*;

    /// Ten channels `Ch 1` to `Ch 10` (the first named `Kick`), an aux bus
    /// `Mon` that channel 1 sends to at -10 dB, and a main bus.
    fn show() -> Show {
        let mut show = Show::new(
            ShowId::generate(),
            "Surface",
            SampleRate::Hz48000,
            ClockSource::Local(String::new()),
        );
        for n in 1..=10 {
            let name = if n == 1 {
                "Kick".to_owned()
            } else {
                format!("Ch {n}")
            };
            show.channels
                .push(Channel::new(ChannelId::generate(), name, Width::Mono));
        }
        let mut mon = Bus::new(
            BusId::generate(),
            BusPreset::Aux,
            Width::Mono,
            BusProfile::In32,
        );
        mon.name = "Mon".into();
        let mut send = BusSend::new(mon.id, Tap::PreFader);
        send.level_db = -10.0;
        show.channels[0].sends.push(send);
        show.buses.push(mon);
        show.buses.push(Bus::new(
            BusId::generate(),
            BusPreset::Main,
            Width::Stereo,
            BusProfile::In32,
        ));
        show.validate().unwrap();
        show
    }

    /// A surface of units that are extenders or not, left to right, on
    /// ports that the state machine does not use.
    fn surface(extenders: &[bool], rec: RecButton) -> Surface {
        Surface::new(&SurfaceSettings {
            units: (extenders.iter())
                .map(|extender| lambda_protocol::SurfaceUnit {
                    input: String::new(),
                    output: String::new(),
                    extender: *extender,
                })
                .collect(),
            rec,
        })
    }

    fn at(start: Instant, ms: u64) -> Instant {
        start + Duration::from_millis(ms)
    }

    fn fader_at(db: f32) -> Vec<u8> {
        let position = fader_position(db);
        wire::fader(0, lambda_model::MidiMessage::PitchBend.data_at(position)).to_vec()
    }

    fn moves_fader(out: &[Vec<u8>], fader: u8) -> bool {
        out.iter().any(|message| message[0] == 0xe0 | fader)
    }

    fn press(surface: &mut Surface, now: Instant, show: &Show, pressed: u8) {
        surface.input(0, now, Some(show), &[0x90, pressed, 0x7f]);
        surface.input(0, now, Some(show), &[0x90, pressed, 0x00]);
    }

    /// A Tap tempo key on F1: the first press sends nothing, and each
    /// later press of the count puts every Delay on the tempo of the taps,
    /// in one request.
    #[test]
    fn a_tap_tempo_key_puts_every_delay_on_the_tapped_tempo() {
        let mut show = show();
        let delays = [FxId::generate(), FxId::generate()];
        for fx in delays {
            show.fx.push(lambda_model::FxInstance::new(
                fx,
                FxKind::Delay,
                Width::Mono,
            ));
        }
        show.soft_keys.push(lambda_model::SoftKey {
            id: lambda_model::SoftKeyId::generate(),
            label: String::new(),
            colour: None,
            action: SoftKeyAction::TapTempo,
        });
        let mut surface = surface(&[false], RecButton::Off);
        let start = Instant::now();
        press(&mut surface, start, &show, note::F1);
        assert_eq!(surface.request(&show), None, "one tap has no tempo");
        let expected = delays.map(|fx| ParamRef::Fx(fx, lambda_model::DELAY_TEMPO));
        for (ms, bpm) in [(500, 120.0), (1_000, 120.0), (1_600, 112.5)] {
            press(&mut surface, at(start, ms), &show, note::F1);
            let Some(Request::Set(sets)) = surface.request(&show) else {
                panic!("a tap after the first sets the tempo");
            };
            assert_eq!(
                sets.iter().map(|set| set.target).collect::<Vec<_>>(),
                expected
            );
            assert!(sets.iter().all(|set| set.value == ParamValue::Number(bpm)));
        }
    }

    /// A fader move sets the level; the motor does not move while the hand
    /// holds it, does not echo the hand after the release, and follows a
    /// change from elsewhere at once.
    #[test]
    #[allow(clippy::float_cmp, reason = "the level is the taper of the data")]
    fn a_fader_sets_its_level_and_the_motor_follows_without_echo() {
        let mut show = show();
        let mut surface = surface(&[false], RecButton::Off);
        let start = Instant::now();
        let out = surface.output(start, Some(&show)).remove(0);
        assert!(
            out.contains(&fader_at(0.0)),
            "the first output sends every fader"
        );

        surface.input(0, at(start, 100), Some(&show), &[0x90, note::TOUCH, 0x7f]);
        surface.input(0, at(start, 110), Some(&show), &[0xe0, 0x00, 0x40]);
        let Some(Request::Set(sets)) = surface.request(&show) else {
            panic!("a fader move sets the level");
        };
        let fader = ParamRef::Channel(show.channels[0].id, ChannelParam::Fader);
        assert_eq!(sets.len(), 1);
        assert_eq!(sets[0].target, fader);
        let hand = fader_db(8192.0 / 16383.0);
        assert_eq!(sets[0].value, ParamValue::Number(hand));
        show.apply_sets(&sets).unwrap();
        // A scene ramp moves the level while the hand holds the fader.
        show.channels[0].fader_db = -20.0;
        assert!(!moves_fader(
            &surface.output(at(start, 500), Some(&show)).remove(0),
            0
        ));
        // The engine has the hand's level at the release: nothing goes.
        show.channels[0].fader_db = hand;
        surface.input(0, at(start, 600), Some(&show), &[0x90, note::TOUCH, 0x00]);
        assert!(!moves_fader(
            &surface.output(at(start, 700), Some(&show)).remove(0),
            0
        ));
        assert!(!moves_fader(
            &surface.output(at(start, 900), Some(&show)).remove(0),
            0
        ));
        // Another client moves it: the motor follows.
        show.channels[0].fader_db = -20.0;
        assert_eq!(
            surface
                .output(at(start, 910), Some(&show))
                .remove(0)
                .iter()
                .filter(|m| m[0] == 0xe0)
                .collect::<Vec<_>>(),
            vec![&fader_at(-20.0)]
        );
    }

    /// The surface pages through the show's layers on its own: the bank
    /// stops at the last full bank, the view buttons pick a layer, and the
    /// LCD and the two-digit display show where it is.
    #[test]
    fn bank_and_layers_move_the_strips_and_the_lcd_names_them() {
        let mut show = show();
        let mut surface = surface(&[false], RecButton::Off);
        let start = Instant::now();
        let out = surface.output(start, Some(&show)).remove(0);
        let mut top = vec![0xf0, 0x00, 0x00, 0x66, MCU, 0x12, 0x00];
        top.extend_from_slice(b"Kick   Ch 2   Ch 3   Ch 4   Ch 5   Ch 6   Ch 7   Ch 8   ");
        top.push(0xf7);
        assert!(out.contains(&top), "the top row names strips 1 to 8");
        assert!(out.contains(&vec![0xb0, 0x4a, 0x01]), "layer A");

        // Bank right stops at the last full bank: channels 3 to 10.
        press(&mut surface, at(start, 10), &show, note::BANK_RIGHT);
        let out = surface.output(at(start, 100), Some(&show)).remove(0);
        let row = out
            .iter()
            .find(|m| m.get(5..7) == Some(&[0x12, 0x00]))
            .unwrap();
        assert_eq!(&row[7..14], b"Ch 3   ");
        assert_eq!(&row[56..63], b"Ch 10  ");
        press(&mut surface, at(start, 110), &show, note::CHANNEL_LEFT);
        let out = surface.output(at(start, 200), Some(&show)).remove(0);
        let row = out
            .iter()
            .find(|m| m.get(5..7) == Some(&[0x12, 0x00]))
            .unwrap();
        assert_eq!(&row[7..14], b"Ch 2   ");

        // The second view button is layer B: the buses that are not main.
        press(&mut surface, at(start, 210), &show, note::VIEW + 1);
        let out = surface.output(at(start, 300), Some(&show)).remove(0);
        let row = out
            .iter()
            .find(|m| m.get(5..7) == Some(&[0x12, 0x00]))
            .unwrap();
        assert_eq!(&row[7..14], b"Mon    ");
        assert!(out.contains(&vec![0xb0, 0x4a, 0x02]), "layer B");

        // Play is Go for the next scene, which the timecode display shows.
        let scene = SceneId::generate();
        show.scenes.push(Scene::new(
            scene,
            12,
            "Verse",
            Ramp::ZERO,
            RecallScope::everything(),
            Default::default(),
        ));
        show.pointers.next = Some(scene);
        let out = surface.output(at(start, 400), Some(&show)).remove(0);
        assert!(out.contains(&vec![0xb0, 0x40, b'2']) && out.contains(&vec![0xb0, 0x41, b'1']));
        assert!(out.contains(&wire::lamp(note::PLAY, Lamp::On).to_vec()));
        // A second press while the Go waits does not fire it again.
        press(&mut surface, at(start, 410), &show, note::PLAY);
        press(&mut surface, at(start, 420), &show, note::PLAY);
        assert_eq!(
            surface.request(&show),
            Some(Request::Scene(SceneRequest::Go(Some(scene))))
        );
        assert_eq!(surface.request(&show), None);
    }

    /// With a bus selected, Flip puts each strip's send to it on the
    /// faders; a strip without that send reads `no snd`.
    #[test]
    fn flip_puts_the_sends_of_the_selected_mix_on_the_faders() {
        let show = show();
        let mut surface = surface(&[false], RecButton::Off);
        let start = Instant::now();
        surface.output(start, Some(&show)).remove(0);
        press(&mut surface, at(start, 10), &show, note::VIEW + 1);
        press(&mut surface, at(start, 20), &show, note::SELECT);
        press(&mut surface, at(start, 30), &show, note::VIEW);
        press(&mut surface, at(start, 40), &show, note::FLIP);
        let out = surface.output(at(start, 100), Some(&show)).remove(0);
        assert!(out.contains(&fader_at(-10.0)), "channel 1's send to Mon");
        assert!(out.contains(&wire::lamp(note::FLIP, Lamp::On).to_vec()));
        let bottom = out
            .iter()
            .find(|m| m.get(5..7) == Some(&[0x12, 0x38]))
            .unwrap();
        assert_eq!(&bottom[14..21], b"no snd ", "channel 2 has no send to Mon");
        surface.input(0, at(start, 200), Some(&show), &[0xe0, 0x7f, 0x7f]);
        let Some(Request::Set(sets)) = surface.request(&show) else {
            panic!("a fader move sets the send");
        };
        assert_eq!(
            sets[0].target,
            ParamRef::Send {
                from: StripRef::Channel(show.channels[0].id),
                to: show.buses[0].id,
                param: SendParam::Level,
            }
        );
        assert_eq!(sets[0].value, ParamValue::Number(10.0));
    }

    /// The host queries the unit, answers a Logic Control challenge, sees
    /// it go silent, and sends everything again when it comes back.
    #[test]
    fn the_handshake_keeps_the_link_and_a_unit_that_returns_gets_everything() {
        let show = show();
        let mut surface = surface(&[false], RecButton::Off);
        let start = Instant::now();
        let out = surface.output(start, Some(&show)).remove(0);
        assert_eq!(
            out[..2],
            [wire::device_query(MCU), wire::device_query(LOGIC_CONTROL)]
        );
        assert!(!surface.connected(0, start));

        let query = [
            [0xf0, 0x00, 0x00, 0x66, LOGIC_CONTROL, 0x01].as_slice(),
            b"LC12345",
            &[1, 2, 3, 4, 0xf7],
        ]
        .concat();
        surface.input(0, at(start, 50), Some(&show), &query);
        assert!(surface.connected(0, at(start, 50)));
        // The reply first; the unit may have ignored all before it, so
        // everything goes again, once.
        let out = surface.output(at(start, 60), Some(&show)).remove(0);
        let reply = wire::connection_reply(LOGIC_CONTROL, *b"LC12345", [1, 2, 3, 4]);
        assert_eq!(out[0], reply);
        assert!(out.contains(&fader_at(0.0)));
        assert!(
            surface
                .output(at(start, 70), Some(&show))
                .remove(0)
                .is_empty()
        );
        // Every ping goes to the unit that answered.
        let out = surface.output(at(start, 2_000), Some(&show)).remove(0);
        assert_eq!(out, vec![wire::device_query(LOGIC_CONTROL)]);
        // Silent for longer than the limit: no answer.
        assert!(!surface.connected(0, at(start, 50) + SILENCE));
        // Back (a power cycle): it gets every fader and lamp again.
        surface.input(0, at(start, 7_000), Some(&show), &query);
        let out = surface.output(at(start, 7_010), Some(&show)).remove(0);
        assert!(out.contains(&fader_at(0.0)));
        assert!(out.contains(&wire::lamp(note::PAN, Lamp::On).to_vec()));
    }

    /// Review finding H3: one bank runs across an extender left of the main
    /// unit and one right of it; only the main unit has the master fader
    /// and the bank buttons, and an extender talks as a Mackie Control XT.
    #[test]
    fn extenders_left_and_right_of_the_main_unit_share_one_bank() {
        let mut show = show();
        for n in 11..=30 {
            let name = format!("Ch {n}");
            (show.channels).push(Channel::new(ChannelId::generate(), name, Width::Mono));
        }
        let mut surface = surface(&[true, false, true], RecButton::Off);
        let start = Instant::now();
        let top = |out: &[Vec<u8>]| -> Vec<u8> {
            let row = out
                .iter()
                .find(|m| m.get(5..7) == Some(&[0x12, 0x00]))
                .unwrap();
            row[7..14].to_vec()
        };
        let out = surface.output(start, Some(&show));
        assert_eq!(
            out[0][..2],
            [
                wire::device_query(MCU_XT),
                wire::device_query(LOGIC_CONTROL_XT)
            ]
        );
        assert_eq!(top(&out[0]), b"Kick   ");
        assert_eq!(top(&out[1]), b"Ch 9   ");
        assert_eq!(top(&out[2]), b"Ch 17  ");
        assert!(moves_fader(&out[1], 8) && !moves_fader(&out[0], 8) && !moves_fader(&out[2], 8));
        // An extender has no bank buttons; the main unit's stop at the last
        // full bank of all 24 strips: channels 7 to 30.
        surface.input(
            0,
            at(start, 10),
            Some(&show),
            &[0x90, note::BANK_RIGHT, 0x7f],
        );
        let out = surface.output(at(start, 100), Some(&show));
        assert!(
            out.iter().flatten().all(|m| m.get(5) != Some(&0x12)),
            "nothing moved"
        );
        surface.input(
            1,
            at(start, 110),
            Some(&show),
            &[0x90, note::BANK_RIGHT, 0x7f],
        );
        let out = surface.output(at(start, 200), Some(&show));
        assert_eq!(top(&out[0]), b"Ch 7   ");
        assert_eq!(top(&out[2]), b"Ch 23  ");
        // Fader 1 of the right extender is channel 23.
        surface.input(2, at(start, 300), Some(&show), &[0xe0, 0x7f, 0x7f]);
        let Some(Request::Set(sets)) = surface.request(&show) else {
            panic!("an extender fader sets a level");
        };
        assert_eq!(
            sets[0].target,
            ParamRef::Channel(show.channels[22].id, ChannelParam::Fader)
        );
    }

    /// Review finding H2: Rec moved a live channel to source B, which may be
    /// silent. By default it does nothing and its lamp is off; set to Source
    /// A/B it acts only on a channel that has a B patch.
    #[test]
    fn rec_is_off_by_default_and_switches_only_a_channel_with_a_b_patch() {
        let mut show = show();
        show.patch.inputs.push(lambda_model::InputPatch {
            channel: show.channels[1].id,
            side: SourceSide::B,
            input: lambda_model::IoChannel(4),
        });
        show.validate().unwrap();
        let start = Instant::now();
        let mut off = surface(&[false], RecButton::Off);
        off.output(start, Some(&show));
        press(&mut off, start, &show, note::REC + 1);
        assert_eq!(off.request(&show), None);

        let mut source = surface(&[false], RecButton::Source);
        source.output(start, Some(&show));
        press(&mut source, start, &show, note::REC);
        assert_eq!(source.request(&show), None, "Kick has no B patch");
        press(&mut source, start, &show, note::REC + 1);
        let Some(Request::Set(sets)) = source.request(&show) else {
            panic!("Rec switches a channel with a B patch");
        };
        assert_eq!(sets[0].value, ParamValue::Source(SourceSide::B));
        show.apply_sets(&sets).unwrap();
        let out = source.output(at(start, 100), Some(&show)).remove(0);
        assert!(out.contains(&wire::lamp(note::REC + 1, Lamp::On).to_vec()));
    }

    /// Review finding H4: Rude Solo is lit while a strip is soloed on Cue
    /// A and blinks while solo in place acts; a strip that solo in place
    /// mutes blinks its Mute lamp, as its own mute is off.
    #[test]
    fn rude_solo_and_mute_lamps_show_solo_and_solo_in_place() {
        let mut show = show();
        let mut surface = surface(&[false], RecButton::Off);
        let start = Instant::now();
        let out = surface.output(start, Some(&show)).remove(0);
        assert!(out.contains(&wire::lamp(note::RUDE_SOLO, Lamp::Off).to_vec()));
        show.channels[0].solo = Solo::Pfl;
        let out = surface.output(at(start, 100), Some(&show)).remove(0);
        assert!(out.contains(&wire::lamp(note::RUDE_SOLO, Lamp::On).to_vec()));
        assert!(out.contains(&wire::lamp(note::SOLO, Lamp::On).to_vec()));
        show.cue.solo_in_place = true;
        let out = surface.output(at(start, 200), Some(&show)).remove(0);
        assert!(out.contains(&wire::lamp(note::RUDE_SOLO, Lamp::Blink).to_vec()));
        assert!(out.contains(&wire::lamp(note::MUTE + 1, Lamp::Blink).to_vec()));
        assert!(!out.contains(&wire::lamp(note::MUTE, Lamp::Blink).to_vec()));
    }
}
