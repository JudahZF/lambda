//! The remote preamp part of the strip page and the mixer's gain readout,
//! in each state: owner, not owner, offline, no preamp and a split input;
//! the held press that phantom power needs, which a drag away cancels;
//! the "48 V differs" and "Not confirmed" states; the gain drag's rate;
//! and the mixer's preamp popover with the two linked preamps of a stereo
//! channel.

#![allow(clippy::float_cmp, reason = "the gains are exact device steps")]

mod support;

use lambda_model::{
    ChannelId, Edit, InputPatch, IoChannel, Preamp, PreampId, PreampTarget, PreampValue,
    PreampValues, Show, SourceSide, StripRef, Width,
};
use lambda_protocol::{
    ClockReport, CompensationReport, GainSpan, HighPassRange, HostReport, InputOffset, InputReport,
    PreampOffer, PreampReport,
};
use lambda_ui::screens::setup::Section;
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
            link: Vec::new(),
        },
        Preamp {
            id: STAGE_2,
            target: target(1),
            values: VALUES,
            link: Vec::new(),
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
        pad_settle_ms: 0,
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
        unconfirmed: Vec::new(),
        phantom_differs: None,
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
        vm: None,
        preamps: vec![preamp(0, true), preamp(1, false)],
        compensation: None,
        renderers: Vec::new(),
        drivers: Vec::new(),
        recovery: None,
        recall: None,
        surface: Vec::new(),
        plugins: None,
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

/// A channel whose input has no preamp has no preamp row. An
/// input that feeds two channels shows its preamp on each, with a note
/// that it is shared; the mixer column reads its gain.
#[test]
fn a_channel_with_no_preamp_has_no_row_and_a_split_input_is_shared() {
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
    assert!(shows(&painted, "+39.6"), "the mixer reads the gain");

    let painted = open(&mut ui, VOX);
    assert!(
        shows(
            &painted,
            "No remote preamp: this input has digital trim only."
        ) && !shows(&painted, "Gain")
    );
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

/// The phantom edits that the client sent, in order.
fn phantom_edits(fake: &FakeLink) -> Vec<bool> {
    (fake.history().iter())
        .filter_map(|delta| match &delta.change {
            lambda_model::Change::Edits(edits) => match edits.as_slice() {
                [
                    Edit::SetPreamp {
                        value: PreampValue::Phantom(on),
                        ..
                    },
                ] => Some(*on),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// Review of plan F1, finding 11: a press on 48V that drags off the button
/// with the button still down is cancelled: held well past a second,
/// with a return onto the button, it switches nothing. A key press does
/// nothing either.
#[test]
fn a_press_that_drags_off_48v_is_cancelled() {
    let fake = FakeLink::new(show());
    fake.send_host(report(Some(VALUES)));
    let mut ui = Harness::new(&fake);
    let painted = open(&mut ui, KICK);
    let rect = find(&painted, "48V");
    let away = rect.center() + egui::Vec2::new(0.0, 80.0);
    ui.drag(rect.center(), away, 4, true);
    ui.frames(70);
    ui.drag(away, rect.center(), 2, true);
    ui.frames(10);
    ui.release(rect.center());
    ui.frames(2);
    assert_eq!(
        phantom_edits(&fake),
        [],
        "a press that left switches nothing"
    );

    for key in [egui::Key::Enter, egui::Key::Space] {
        for _ in 0..70 {
            ui.key(key);
        }
    }
    assert_eq!(phantom_edits(&fake), [], "a key does not hold it");

    ui.drag(rect.center(), rect.center(), 1, true);
    ui.frames(70);
    ui.release(rect.center());
    ui.frames(2);
    assert_eq!(phantom_edits(&fake), [true], "a press that stays switches");
}

/// Review of plan F1, finding 1: the show says phantom on and the device
/// is off (a show load, for example), so the host switched nothing. The
/// part reads "48 V differs" and "Not confirmed"; the held press applies
/// the show's value as an edit of its own, and "Keep the device's 48 V"
/// sets the show to off.
#[test]
fn a_phantom_difference_reads_48v_differs_and_the_press_applies_the_show() {
    let mut show = show();
    show.preamps[0].values.phantom = true;
    let fake = FakeLink::new(show);
    let mut differs = report(Some(VALUES));
    differs.preamps[0].phantom_differs = Some(true);
    differs.preamps[0].unconfirmed = vec![PreampValue::Gain(40.6)];
    fake.send_host(differs);
    let mut ui = Harness::new(&fake);
    let painted = open(&mut ui, KICK);
    assert!(
        contains(&painted, "48 V differs: show on, device off"),
        "the difference is shown"
    );
    assert!(contains(
        &painted,
        "Not confirmed by the device: gain 40.6 dB"
    ));

    let button = find(&painted, "48V").center();
    ui.drag(button, button, 1, true);
    ui.frames(70);
    ui.release(button);
    ui.frames(2);
    assert_eq!(
        phantom_edits(&fake),
        [true],
        "the show's value, not a toggle"
    );

    let painted = ui.frames(2);
    ui.click(find(&painted, "Keep the device's 48 V").center());
    ui.frames(2);
    assert_eq!(phantom_edits(&fake), [true, false]);
    assert!(!fake.show().preamp(STAGE_1).unwrap().values.phantom);
}

/// Setup lists the preamp targets; the owner switch sends the whole new
/// owner list as one host settings change.
#[test]
fn the_setup_owner_switch_sends_the_owner_list() {
    let fake = FakeLink::new(show());
    fake.send_host(report(Some(VALUES)));
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    let painted = ui.open_setup(Section::Audio);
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
        rejected: 0,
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

/// The gains that the client set on `preamp`, in order.
fn gains(fake: &FakeLink, preamp: PreampId) -> Vec<f32> {
    (fake.history().iter())
        .filter_map(|delta| match &delta.change {
            lambda_model::Change::Edits(edits) => Some(edits.clone()),
            _ => None,
        })
        .flatten()
        .filter_map(|edit| match edit {
            Edit::SetPreamp {
                preamp: id,
                value: PreampValue::Gain(db),
            } if id == preamp => Some(db),
            _ => None,
        })
        .collect()
}

/// Review finding: gain was only − and +. A drag on the gain track moves
/// the gain on the device's grid. It sends at most one value per 100 ms
/// while it moves (not one per frame) and the last value on release.
#[test]
fn a_drag_on_the_gain_track_sends_grid_values_at_a_limited_rate() {
    let fake = FakeLink::new(show());
    fake.send_host(report(Some(VALUES)));
    let mut ui = Harness::new(&fake);
    let painted = open(&mut ui, KICK);
    let minus = in_row(&painted, "Gain", "−");
    let plus = in_row(&painted, "Gain", "+");
    let from = minus + (plus - minus) / 2.0;
    // 30 frames of 1/60 s: half a second of moves.
    ui.drag(from, from + egui::Vec2::new(60.0, 0.0), 30, false);
    ui.frames(2);
    let sent = gains(&fake, STAGE_1);
    assert!(
        (2..=7).contains(&sent.len()),
        "a few sends, not one per frame: {sent:?}"
    );
    let grid = offer().gain_steps();
    assert!(sent.iter().all(|db| grid.contains(db)), "{sent:?}");
    let last = fake.show().preamp(STAGE_1).unwrap().values.gain_db;
    assert_eq!(sent.last(), Some(&last), "the release sends the last value");
    assert!(last > VALUES.gain_db);
}

/// Review findings: the mixer could not change gain, and a stereo channel
/// showed only its first preamp. A click on the mixer's gain reading of a
/// stereo channel opens a popover with both preamps, linked: + moves both
/// by one step in one transaction. Unlinked, + moves one.
#[test]
fn the_mixer_gain_opens_both_linked_preamps_of_a_stereo_channel() {
    const LEFT: PreampId = PreampId(Uuid::from_u128(0xa3));
    const RIGHT: PreampId = PreampId(Uuid::from_u128(0xa4));
    let gain = |gain_db| PreampValues { gain_db, ..VALUES };
    let mut show = show();
    if let Some(keys) = show.channels.iter_mut().find(|channel| channel.id == KEYS) {
        keys.width = Width::Stereo;
    }
    show.patch.inputs.push(InputPatch {
        channel: KEYS,
        side: SourceSide::A,
        input: IoChannel(2),
    });
    for (id, input, db) in [(LEFT, 2, 30.6), (RIGHT, 3, 32.6)] {
        show.preamps.push(Preamp {
            id,
            target: target(input),
            values: gain(db),
            link: Vec::new(),
        });
    }
    show.validate().unwrap();
    let fake = FakeLink::new(show);
    let mut host = report(Some(VALUES));
    for (input, db) in [(2, 30.6), (3, 32.6)] {
        host.preamps.push(PreampReport {
            target: target(input),
            name: format!("Stage {}", input + 1),
            inputs: vec![IoChannel(input)],
            offer: offer(),
            state: Some(gain(db)),
            owner: true,
            unconfirmed: Vec::new(),
            phantom_differs: None,
        });
    }
    fake.send_host(host);
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    let painted = ui.open(Screen::Mixer);
    ui.click(find(&painted, "+30.6").center());
    let painted = ui.frames(2);
    for words in ["Preamp L", "Preamp R", "Stage 3", "Stage 4", "Linked"] {
        assert!(shows(&painted, words), "the popover lacks {words:?}");
    }
    let before = fake.history().len();
    ui.click(in_row(&painted, "Gain", "+"));
    ui.frames(2);
    assert_eq!(fake.history().len(), before + 1, "one transaction");
    let values = |id| fake.show().preamp(id).unwrap().values.gain_db;
    assert_eq!((values(LEFT), values(RIGHT)), (31.6, 33.6));

    let painted = ui.frames(1);
    ui.click(find(&painted, "Linked").center());
    let painted = ui.frames(2);
    assert!(shows(&painted, "Link"));
    ui.click(in_row(&painted, "Gain", "+"));
    ui.frames(2);
    assert_eq!((values(LEFT), values(RIGHT)), (32.6, 33.6));
}
