//! MIDI feedback: the messages that show the show's values on a controller,
//! and when the host sends them. Pure: the caller gives the time.
//!
//! - Each binding shows [`MidiAction::data`] of its target, on the scale
//!   of its message (7 bits, or 14 bits for a pitch bend). A recall, a
//!   program change pattern and a binding that an earlier binding of the
//!   same pattern hides show nothing.
//! - After the paired input moves a `SetParam` binding, the output holds
//!   that binding for [`HOLD`]. When the hold ends, the host sends the
//!   engine's value only if it differs from the data that the input sent.
//! - The host sends at most one message per binding each [`INTERVAL`],
//!   always the latest value.

use std::time::{Duration, Instant};

use lambda_model::{MidiAction, MidiBinding, MidiMessage, MidiPattern, Show};

/// How long a controller's own move holds the feedback of that binding.
pub const HOLD: Duration = Duration::from_millis(250);

/// The shortest time between two messages for one binding.
pub const INTERVAL: Duration = Duration::from_millis(20);

/// The message that shows `data` for `pattern`: a control change, a note
/// on (data above 0) or note off, or a pitch bend. `None` for a program
/// change. Data above the scale of the message shows as its full scale.
pub fn message(pattern: MidiPattern, data: u16) -> Option<[u8; 3]> {
    let channel = pattern.channel.get();
    let data = data.min(pattern.message.full_scale());
    let [low, high] = [data & 0x7f, data >> 7].map(|byte| u8::try_from(byte).unwrap_or(0x7f));
    match pattern.message {
        MidiMessage::ControlChange(controller) => Some([0xb0 | channel, controller.get(), low]),
        MidiMessage::Note(note) if data > 0 => Some([0x90 | channel, note.get(), low]),
        MidiMessage::Note(note) => Some([0x80 | channel, note.get(), 0]),
        MidiMessage::PitchBend => Some([0xe0 | channel, low, high]),
        MidiMessage::ProgramChange(_) => None,
    }
}

/// The data that each binding of the show's MIDI map shows now, in map
/// order. `None` for a binding that shows nothing.
pub fn shown(show: &Show) -> Vec<Option<u16>> {
    let map = &show.midi.0;
    map.iter()
        .enumerate()
        .map(|(index, binding)| {
            let hidden = map[..index]
                .iter()
                .any(|earlier| earlier.pattern == binding.pattern);
            if hidden || matches!(binding.pattern.message, MidiMessage::ProgramChange(_)) {
                return None;
            }
            let (value, _) = show.param(&binding.action.target()?).ok()?;
            let at = binding.action.data(value)?;
            Some(binding.pattern.message.data_at(at))
        })
        .collect()
}

/// The state of one binding on one output.
#[derive(Clone, Copy, Debug, Default)]
struct Slot {
    /// The data that the controller shows, as far as the host knows.
    shown: Option<u16>,
    /// When the host last sent a message for the binding.
    sent: Option<Instant>,
    /// The end of the hold after the controller's own move, and the data
    /// that it sent.
    hold: Option<(Instant, u16)>,
}

/// The feedback state of one output, by binding index.
#[derive(Clone, Debug, Default)]
pub struct Feedback {
    slots: Vec<Slot>,
}

impl Feedback {
    /// Forgets what the controller shows: the next [`Feedback::due`] sends
    /// every binding. For an output that opened, a new show or a new map.
    pub fn reset(&mut self) {
        self.slots.clear();
    }

    /// Notes that the paired input moved binding `index` to `data` at
    /// `now`. Only `SetParam` bindings hold: a toggle or a fixed value
    /// shows its new state at once.
    pub fn moved(&mut self, index: usize, action: &MidiAction, data: u16, now: Instant) {
        if matches!(action, MidiAction::SetParam { .. })
            && let Some(slot) = self.slots.get_mut(index)
        {
            slot.hold = Some((now + HOLD, data));
        }
    }

    /// The messages to send at `now`, for the bindings `map` that show
    /// `want` ([`shown`]). Both are in map order.
    pub fn due(&mut self, now: Instant, map: &[MidiBinding], want: &[Option<u16>]) -> Vec<[u8; 3]> {
        self.slots.resize(want.len(), Slot::default());
        let mut messages = Vec::new();
        for ((slot, binding), want) in self.slots.iter_mut().zip(map).zip(want) {
            let Some(want) = *want else {
                slot.shown = None;
                continue;
            };
            if let Some((until, data)) = slot.hold {
                if now < until {
                    continue;
                }
                slot.hold = None;
                slot.shown = Some(data);
            }
            if slot.shown == Some(want) || slot.sent.is_some_and(|sent| now < sent + INTERVAL) {
                continue;
            }
            if let Some(message) = message(binding.pattern, want) {
                messages.push(message);
                slot.shown = Some(want);
                slot.sent = Some(now);
            }
        }
        messages
    }
}

#[cfg(test)]
mod tests {
    use lambda_dsp::{SampleRate, Width};
    use lambda_model::{
        Channel, ChannelId, ChannelParam, ClockSource, MidiChannel, ParamRef, SceneId, ShowId,
        StripRef, U7,
    };

    use super::*;

    fn pattern(message: MidiMessage) -> MidiPattern {
        MidiPattern {
            channel: MidiChannel::new(2).unwrap(),
            message,
        }
    }

    fn cc(number: u8) -> MidiPattern {
        pattern(MidiMessage::ControlChange(U7::new(number).unwrap()))
    }

    fn fader() -> MidiBinding {
        MidiBinding {
            pattern: cc(7),
            action: MidiAction::SetParam {
                target: ParamRef::Channel(ChannelId::generate(), ChannelParam::Fader),
                min: -80.0,
                max: 10.0,
            },
        }
    }

    #[test]
    fn messages_and_what_each_binding_shows() {
        assert_eq!(message(cc(7), 5), Some([0xb2, 7, 5]));
        let note = pattern(MidiMessage::Note(U7::new(60).unwrap()));
        assert_eq!(message(note, 127), Some([0x92, 60, 127]));
        assert_eq!(message(note, 0), Some([0x82, 60, 0]));
        let program = pattern(MidiMessage::ProgramChange(U7::new(1).unwrap()));
        assert_eq!(message(program, 127), None);
        // A pitch bend sends 14 bits, least significant 7 first.
        let bend = pattern(MidiMessage::PitchBend);
        assert_eq!(message(bend, 0x2a05), Some([0xe2, 0x05, 0x54]));
        assert_eq!(message(bend, u16::MAX), Some([0xe2, 0x7f, 0x7f]));

        let mut show = Show::new(
            ShowId::generate(),
            "Feedback",
            SampleRate::Hz48000,
            ClockSource::Local(String::new()),
        );
        let id = ChannelId::generate();
        show.channels.push(Channel::new(id, "One", Width::Mono));
        show.channels[0].mute = true;
        show.channels[0].fader_db = 10.0;
        let mute = MidiAction::ToggleMute(StripRef::Channel(id));
        let level = MidiAction::SetParam {
            target: ParamRef::Channel(id, ChannelParam::Fader),
            min: -80.0,
            max: 10.0,
        };
        show.midi.0 = vec![
            MidiBinding {
                pattern: note,
                action: mute,
            },
            MidiBinding {
                pattern: cc(7),
                action: level,
            },
            // Hidden by the first binding of the same note.
            MidiBinding {
                pattern: note,
                action: level,
            },
            MidiBinding {
                pattern: program,
                action: mute,
            },
            MidiBinding {
                pattern: cc(8),
                action: MidiAction::RecallScene(SceneId::generate()),
            },
        ];
        assert_eq!(shown(&show), vec![Some(127), Some(127), None, None, None]);
    }

    /// A motor fader is not pushed against the hand, lands on the true
    /// value, and gets at most one message each 20 ms.
    #[test]
    fn hold_after_a_move_then_the_true_value_at_most_once_per_interval() {
        let map = [fader()];
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut output = Feedback::default();
        assert_eq!(output.due(at(0), &map, &[Some(10)]), vec![[0xb2, 7, 10]]);
        // Within the interval the latest value waits, then goes alone.
        assert!(output.due(at(5), &map, &[Some(11)]).is_empty());
        assert!(output.due(at(19), &map, &[Some(12)]).is_empty());
        assert_eq!(output.due(at(20), &map, &[Some(12)]), vec![[0xb2, 7, 12]]);
        assert!(output.due(at(60), &map, &[Some(12)]).is_empty());

        // The hand moves the fader: no echo while it holds.
        output.moved(0, &map[0].action, 40, at(100));
        assert!(output.due(at(110), &map, &[Some(40)]).is_empty());
        output.moved(0, &map[0].action, 41, at(200));
        assert!(output.due(at(400), &map, &[Some(39)]).is_empty());
        // The hold ends: the engine has what the hand sent, so nothing goes.
        output.moved(0, &map[0].action, 39, at(420));
        assert!(output.due(at(670), &map, &[Some(39)]).is_empty());
        assert!(output.due(at(700), &map, &[Some(39)]).is_empty());
        // The engine's value differs when the hold ends: it goes at once.
        output.moved(0, &map[0].action, 50, at(800));
        assert!(output.due(at(1049), &map, &[Some(48)]).is_empty());
        assert_eq!(output.due(at(1050), &map, &[Some(48)]), vec![[0xb2, 7, 48]]);
    }

    #[test]
    fn a_toggle_shows_its_state_at_once_and_a_reset_sends_every_binding() {
        let toggle = MidiBinding {
            pattern: pattern(MidiMessage::Note(U7::new(60).unwrap())),
            action: MidiAction::Toggle(ParamRef::Channel(
                ChannelId::generate(),
                ChannelParam::InvertLeft,
            )),
        };
        let map = [fader(), toggle];
        let start = Instant::now();
        let mut output = Feedback::default();
        let want = [Some(64), Some(0)];
        assert_eq!(
            output.due(start, &map, &want),
            vec![[0xb2, 7, 64], [0x82, 60, 0]]
        );
        output.moved(1, &map[1].action, 100, start);
        let later = start + INTERVAL;
        assert_eq!(
            output.due(later, &map, &[Some(64), Some(127)]),
            vec![[0x92, 60, 127]]
        );
        // An output that opens again, or a new show, gets every binding.
        output.reset();
        assert_eq!(
            output.due(later, &map, &[Some(64), Some(127)]),
            vec![[0xb2, 7, 64], [0x92, 60, 127]]
        );
    }
}
