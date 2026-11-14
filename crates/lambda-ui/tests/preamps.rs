//! The remote preamp part of the strip page and the mixer's gain readout,
//! in each state: owner, not owner, offline, no preamp and a split input;
//! and the held press that phantom power needs.

#![allow(clippy::float_cmp, reason = "the gains are exact device steps")]

mod support;

use lambda_model::{
    ChannelId, Edit, InputPatch, IoChannel, Preamp, PreampId, PreampTarget, PreampValue,
    PreampValues, Show, SourceSide, StripRef,
};
use lambda_protocol::{
    ClockReport, CompensationReport, GainSpan, HighPassRange, HostReport, InputOffset, InputReport,
    PreampOffer, PreampReport,
};
use lambda_ui::{FakeLink, Screen};
use support::harness::{Harness, Painted, contains, find, in_row, shows};
use support::{KEYS, KICK, VOX, demo_show};
use uuid::Uuid;

const STAGE_1: PreampId = PreampId(Uuid::from_u128(0xa1));
const STAGE_2: PreampId = PreampId(Uuid::from_u128(0xa2));

fn target(input: u16) -> PreampTarget {
    PreampTarget::Local {
        device: "stage".into(),
        input,
    }
}

const VALUES: PreampValues = PreampValues {
    gain_db: 39.6,
    pad: false,
    phantom: false,
    high_pass_hz: None,
};

/// The demo show with Kick on input 1 and Vox on input 2, each with a
/// preamp. Keys has no input.
fn show() -> Show {
    let mut show = demo_show();
    for (channel, input) in [(KICK, 0), (VOX, 1)] {
        show.patch.inputs.push(InputPatch {
            channel,
            side: SourceSide::A,
            input: IoChannel(input),
        });
    }
    show.preamps = vec![
        Preamp {
            id: STAGE_1,
            target: target(0),
            values: VALUES,
        },
        Preamp {
            id: STAGE_2,
            target: target(1),
            values: VALUES,
        },
    ];
    show.validate().unwrap();
    show
}

/// Phonon's offer.
fn offer() -> PreampOffer {
    PreampOffer {
        gain: vec![
            GainSpan {
                min: 5.6,
                max: 5.6,
                step: 0.0,
            },
            GainSpan {
                min: 13.6,
                max: 68.6,
                step: 1.0,
            },
        ],
        pad: true,
        phantom: true,
        high_pass: Some(HighPassRange {
            min_hz: 20.0,
            max_hz: 400.0,
        }),
    }
}

/// A host report: input 1 owned by this engine, input 2 by another
/// controller, each with `state`.
fn report(state: Option<PreampValues>) -> HostReport {
    let preamp = |input: u16, owner| PreampReport {
        target: target(input),
        name: format!("Stage {}", input + 1),
        inputs: vec![IoChannel(input)],
        offer: offer(),
        state,
        owner,
    };
    HostReport {
        clock: ClockReport::Running,
        fault: None,
        unadmitted: Vec::new(),
        midi: InputReport::Off,
        osc: InputReport::Off,
        aes67: None,
        racks: Vec::new(),
        redundancy: None,
        devices: None,
        preamps: vec![preamp(0, true), preamp(1, false)],
        compensation: None,
    }
}

/// Opens the strip page of `channel`.
fn open(ui: &mut Harness, channel: ChannelId) -> Vec<Painted> {
    ui.frames(4);
    let view = ui.app.view_mut();
    view.select(StripRef::Channel(channel));
    view.insert = None;
    ui.open(Screen::Strip)
}

/// The owner steps the gain in the device's steps. Another controller's
/// preamp is read-only and points at the trim. An offline device reads
/// "Offline" with the show's values.
#[test]
fn an_owned_preamp_steps_its_gain_and_others_are_read_only_or_offline() {
    let fake = FakeLink::new(show());
    fake.send_host(report(Some(VALUES)));
    let mut ui = Harness::new(&fake);
    let painted = open(&mut ui, KICK);
    for words in ["Preamp", "Stage 1", "Gain", "39.6 dB", "Pad", "48V", "HPF"] {
        assert!(shows(&painted, words), "the part lacks {words:?}");
    }
    assert!(!shows(&painted, "Read-only"));
    ui.click(in_row(&painted, "Gain", "+"));
    ui.frames(2);
    assert_eq!(fake.show().preamp(STAGE_1).unwrap().values.gain_db, 40.6);

    let painted = open(&mut ui, VOX);
    assert!(shows(&painted, "Read-only"));
    assert!(contains(&painted, "Use the channel's trim here"));
    let before = fake.history().len();
    ui.click(in_row(&painted, "Gain", "+"));
    ui.frames(2);
    assert_eq!(
        fake.history().len(),
        before,
        "a read-only part sends nothing"
    );

    fake.send_host(report(None));
    let painted = open(&mut ui, KICK);
    assert!(shows(&painted, "Offline"));
    assert!(shows(&painted, "40.6 dB"), "offline shows the show's value");
}

/// An input with no preamp in the show reads "Digital trim only". An
/// input that feeds two channels shows its preamp on each, with a note
/// that it is shared; the mixer column reads its gain.
#[test]
fn no_preamp_reads_digital_trim_only_and_a_split_input_is_shared() {
    let mut show = show();
    show.preamps.retain(|preamp| preamp.id != STAGE_2);
    show.patch.inputs.push(InputPatch {
        channel: KEYS,
        side: SourceSide::A,
        input: IoChannel(0),
    });
    let fake = FakeLink::new(show);
    fake.send_host(report(Some(VALUES)));
    let mut ui = Harness::new(&fake);
    for channel in [KICK, KEYS] {
        let painted = open(&mut ui, channel);
        assert!(shows(&painted, "Stage 1"));
        assert!(shows(&painted, "Shared: this input feeds 2 channels"));
    }
    let painted = ui.open(Screen::Mixer);
    assert!(shows(&painted, "39.6"), "the mixer reads the gain");

    let painted = open(&mut ui, VOX);
    assert!(shows(&painted, "Digital trim only"));
    assert!(!shows(&painted, "Gain"));
}

/// A click on 48V does nothing; a press held for a second switches
/// phantom power once.
#[test]
fn phantom_switches_only_on_a_held_press() {
    let fake = FakeLink::new(show());
    fake.send_host(report(Some(VALUES)));
    let mut ui = Harness::new(&fake);
    let painted = open(&mut ui, KICK);
    let button = find(&painted, "48V").center();
    let before = fake.history().len();
    ui.click(button);
    ui.frames(30);
    assert_eq!(fake.history().len(), before, "a click alone does nothing");

    ui.drag(button, button, 1, true);
    ui.frames(70);
    ui.release(button);
    ui.frames(2);
    assert!(fake.show().preamp(STAGE_1).unwrap().values.phantom);
    let phantom_edits = (fake.history().iter())
        .filter(|delta| {
            matches!(&delta.change, lambda_model::Change::Edits(edits)
            if edits.iter().any(|edit| matches!(edit, Edit::SetPreamp {
                value: PreampValue::Phantom(_), ..
            })))
        })
        .count();
    assert_eq!(phantom_edits, 1, "one held press switches once");
}

/// Setup lists the preamp targets; the owner switch sends the whole new
/// owner list as one host settings change.
#[test]
fn the_setup_owner_switch_sends_the_owner_list() {
    let fake = FakeLink::new(show());
    fake.send_host(report(Some(VALUES)));
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    let painted = ui.open(Screen::Setup);
    assert!(shows(&painted, "Preamps") && shows(&painted, "Stage 2"));
    ui.click(find(&painted, "Owner").center());
    ui.frames(2);
    assert_eq!(
        fake.host_requests().last(),
        Some(&lambda_protocol::HostRequest::Change(vec![
            lambda_protocol::HostChange::PreampOwner(vec![target(0)])
        ]))
    );
    assert_eq!(fake.host_settings().preamp_owner, [target(0)]);
}

/// Plan F2: a preamp that another controller steps shows its analogue
/// gain, the input's compensation offset and the channel's trim as three
/// values. "Clear compensation" asks the host to clear that input. With
/// no offset, the part shows no compensation.
#[test]
fn a_compensated_input_shows_gain_offset_and_trim_and_clears() {
    let fake = FakeLink::new(show());
    let mut stepped = report(Some(PreampValues {
        gain_db: 45.6,
        ..VALUES
    }));
    stepped.compensation = Some(CompensationReport {
        offsets: vec![InputOffset {
            input: IoChannel(1),
            db: -6.0,
        }],
        late: 0,
        late_frames: 0,
    });
    fake.send_host(stepped);
    let mut ui = Harness::new(&fake);
    let painted = open(&mut ui, VOX);
    for words in ["45.6 dB", "Compensation", "−6.0 dB", "Trim", "+0.0 dB"] {
        assert!(shows(&painted, words), "the part lacks {words:?}");
    }
    ui.click(find(&painted, "Clear compensation").center());
    ui.frames(2);
    assert_eq!(
        fake.host_requests().last(),
        Some(&lambda_protocol::HostRequest::ClearCompensation(IoChannel(
            1
        )))
    );

    let painted = open(&mut ui, KICK);
    assert!(!shows(&painted, "Compensation"), "input 1 has no offset");
}
