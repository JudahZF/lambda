//! DCA and mute groups and the cue bus monitor on the mixer: a new DCA's
//! column, mix mode on a group and its Member switch, the "Muted" state
//! of a strip that a group mutes, and the cue column's Clear solo and Dim.

mod support;

use lambda_model::{
    Change, CueParam, Dca, DcaId, Edit, GroupRef, MuteGroup, MuteGroupId, ParamRef, ParamValue,
    Solo, StripRef,
};
use lambda_ui::{FakeLink, Screen};
use support::harness::{Harness, Painted, contains, find, last_edits};
use support::{KICK, demo_show};
use uuid::Uuid;

const DRUMS: DcaId = DcaId(Uuid::from_u128(0x91));
const BAND: MuteGroupId = MuteGroupId(Uuid::from_u128(0x93));

/// "+ DCA" adds a DCA in one transaction, and its column (name, Mute,
/// Mix, Settings and fader) shows on the automatic layer after the buses.
#[test]
fn add_dca_puts_a_dca_column_on_the_mixer() {
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.open(Screen::Mixer);
    // "+ Add…" in the rail holds "+ DCA".
    ui.click_text("+ Add…");
    ui.click_text("+ DCA");
    ui.frames(2);
    let edits = last_edits(&fake);
    assert!(matches!(&edits[..], [Edit::AddDca { dca, at: 0 }] if dca.name == "DCA 1"));
    // The group layer is the last automatic layer.
    ui.app.view_mut().layer = usize::MAX;
    let painted = ui.frames(3);
    for text in ["DCA 1", "DCA · 0", "Settings…", "D1"] {
        assert!(contains(&painted, text), "{text}");
    }
}

/// Mix on a DCA makes it the active group mix; the strip columns then show
/// a Member switch, and a click on one sends the one membership edit.
#[test]
fn mix_on_a_dca_then_member_sends_the_membership_edit() {
    let mut show = demo_show();
    show.dcas.push(Dca::new(DRUMS, "Drums"));
    let fake = FakeLink::new(show);
    let mut ui = Harness::new(&fake);
    ui.open(Screen::Mixer);
    ui.app.view_mut().layer = usize::MAX;
    let painted = ui.frames(3);
    // The DCA column's Mix is the top-most Mix on the group layer.
    ui.click(find(&painted, "Mix").center());
    ui.frames(1);
    assert_eq!(ui.app.view_mut().group_mix, Some(GroupRef::Dca(DRUMS)));
    ui.app.view_mut().layer = 0;
    let painted = ui.frames(3);
    assert!(
        contains(&painted, "Mix · Drums"),
        "the top bar names the mix"
    );
    // Kick is the left-most column.
    let kick = painted
        .iter()
        .filter(|line| line.text == "Member")
        .map(|line| line.rect.center())
        .min_by(|a, b| a.x.total_cmp(&b.x))
        .expect("a Member switch");
    ui.click(kick);
    ui.frames(2);
    assert_eq!(
        last_edits(&fake),
        [Edit::SetMember {
            group: GroupRef::Dca(DRUMS),
            strip: StripRef::Channel(KICK),
            member: true,
        }]
    );
}

/// A strip that a mute group mutes shows "Muted" and the group's name on
/// its column and its name tile; its own Mute stays off.
#[test]
fn a_strip_muted_by_a_group_says_so_and_keeps_its_own_mute() {
    let mut show = demo_show();
    let mut band = MuteGroup::new(BAND, "Band");
    band.members.push(StripRef::Channel(KICK));
    band.on = true;
    show.mute_groups.push(band);
    let fake = FakeLink::new(show);
    let mut ui = Harness::new(&fake);
    let painted = ui.open(Screen::Mixer);
    // The column's Mute button says it; the name tile names the group
    // (in full where the tile has room).
    let names = |p: &&Painted| p.text == "Band" || p.text == "Muted · Band";
    let column = (painted.iter()).any(|p| names(&p) && p.rect.top() < 850.0);
    let tile = (painted.iter()).any(|p| names(&p) && p.rect.top() > 850.0);
    assert!(column && tile, "on the column and the tile");
    assert!(
        !fake.show().channels[0].mute,
        "the strip's own mute stays off"
    );
    assert!(fake.show().acting_mute(StripRef::Channel(KICK)));
}

/// Clear solo sends the one request; Dim sets the cue dim.
#[test]
fn cue_column_sends_clear_solo_and_dim() {
    let mut show = demo_show();
    show.channels[0].solo = Solo::Pfl;
    show.channels[1].solo = Solo::Afl;
    let fake = FakeLink::new(show);
    let mut ui = Harness::new(&fake);
    ui.open(Screen::Mixer);
    ui.click_text("Clear solo");
    ui.frames(2);
    assert_eq!(fake.clear_solos(), 1);
    assert!(fake.show().channels.iter().all(|ch| ch.solo == Solo::Off));
    ui.click_text("Dim");
    ui.frames(2);
    let last = fake.history().last().map(|delta| delta.change.clone());
    let Some(Change::Sets(sets)) = last else {
        panic!("the last change is not a set: {last:?}");
    };
    assert_eq!(sets[0].target, ParamRef::Cue(CueParam::Dim));
    assert_eq!(sets[0].value, ParamValue::Switch(true));
}
