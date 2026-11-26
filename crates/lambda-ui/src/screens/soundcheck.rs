//! The virtual soundcheck: its section on the Patch and Recorder screens,
//! its panel and its mark in the top bar.
//!
//! "Virtual soundcheck…" opens the panel before anything changes. It lists
//! the channels that Start switches to their B source (those with a B
//! patch) and those that stay live (no B patch, or marked "Stay live"),
//! and says where the B sources come from: the player's tracks and its
//! file, or live inputs. Start and Return to live are engine requests
//! (`Request::Soundcheck`): the engine keeps the sources from before and
//! puts them back, so the mode is the same on every client. While it is
//! on, the top bar of every screen says so ([`mark`]) with Return to live.
//!
//! The recording patch is two shortcuts: tie lines from each channel's A
//! input to the recorder's tracks, and the player's tracks to the B source
//! of the same channels, in channel order. A shortcut that replaces a feed
//! asks first, as the patch does.

use egui::{Sense, Ui, Vec2};
use lambda_model::{
    Channel, ChannelId, Edit, InputPatch, IoChannel, OutputPatch, OutputSource, Show, SourceSide,
    StartSource, VIRTUAL_BASE, channel_count,
};
use lambda_protocol::{RecorderState, Request, Transaction};

use crate::app::{Command, Cx, Screen};
use crate::screens::patch::matrix::{Confirm, Device, follow_confirm};
use crate::screens::patch::{io_label, source_name};
use crate::theme::widgets::{
    action, cell, galley, note, paint_state, section as heading, text, toggle, two_step,
};
use crate::theme::{CONTROL, DOT, Role, Token, space};

/// A shortcut that takes two clicks because it replaces feeds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Armed {
    /// Tie lines from the channels' A inputs to the recorder's tracks.
    RecPatch,
    /// The player's tracks to the channels' B sources.
    PlayPatch,
}

/// The width of the name column of the panel.
const NAME: f32 = 120.0;
/// The width of a source column of the panel.
const SOURCE: f32 = 88.0;
/// The width of the column of the source now (and before).
const NOW: f32 = 160.0;
/// The most rows that the channel list shows before it scrolls.
const LIST: f32 = 260.0;

/// `1 channel`, `3 channels`.
fn channels(count: usize) -> String {
    match count {
        1 => "1 channel".to_owned(),
        count => format!("{count} channels"),
    }
}

/// What the mode does now, for the mark and the panel: `24 channels on
/// playback` when every channel on B plays a player track, else `on
/// source B`.
pub(crate) fn on_words(show: &Show) -> String {
    let on_b: Vec<&Channel> = (show.channels.iter())
        .filter(|channel| channel.source == SourceSide::B)
        .collect();
    let playback = on_b.iter().all(|channel| {
        show.b_patch(channel.id)
            .is_some_and(|patch| patch.input.0 >= VIRTUAL_BASE)
    });
    let place = if playback && !on_b.is_empty() {
        "on playback"
    } else {
        "on source B"
    };
    format!("{} {place}", channels(on_b.len()))
}

/// The player tracks from 1 that `inputs` read, as ranges: `Play 1–24`,
/// `Play 1–8, 12`.
fn track_ranges(mut tracks: Vec<u16>) -> String {
    tracks.sort_unstable();
    tracks.dedup();
    let mut ranges: Vec<(u16, u16)> = Vec::new();
    for track in tracks {
        match ranges.last_mut() {
            Some((_, end)) if *end + 1 == track => *end = track,
            _ => ranges.push((track, track)),
        }
    }
    let words: Vec<String> = (ranges.iter())
        .map(|&(first, last)| {
            if first == last {
                format!("{first}")
            } else {
                format!("{first}–{last}")
            }
        })
        .collect();
    format!("Play {}", words.join(", "))
}

/// Where the B sources of `switched` come from, each line with its token:
/// the player's tracks and its file, with a warning when it holds no file
/// or fewer tracks than the patch reads, and the live inputs.
fn source_lines(
    show: &Show,
    switched: &[&Channel],
    recorder: Option<&RecorderState>,
) -> Vec<(String, Token)> {
    let mut tracks = Vec::new();
    let mut live = 0;
    for channel in switched {
        let Some(patch) = show.b_patch(channel.id) else {
            continue;
        };
        match patch.input.0.checked_sub(VIRTUAL_BASE) {
            Some(first) => {
                tracks.extend((0..channel_count(channel.width)).map(|side| first + side + 1));
            }
            None => live += 1,
        }
    }
    let mut lines = Vec::new();
    if let Some(&highest) = tracks.iter().max() {
        let read = track_ranges(tracks);
        match recorder.and_then(|state| state.player.as_ref()) {
            None if recorder.is_none() => lines.push((
                format!("B sources: {read}. This engine reports no player."),
                Token::Warn,
            )),
            None => lines.push((
                format!("B sources: {read}. The player holds no file: they play silence."),
                Token::Warn,
            )),
            Some(player) if player.tracks < highest => lines.push((
                format!(
                    "B sources: {read}, file {}. It has {} tracks: the tracks after {} are \
                     silent.",
                    player.file, player.tracks, player.tracks
                ),
                Token::Warn,
            )),
            Some(player) => {
                let playing = if player.playing {
                    ""
                } else {
                    " The player is stopped."
                };
                let token = if player.playing {
                    Token::Dim
                } else {
                    Token::Warn
                };
                lines.push((
                    format!("B sources: {read}, file {}.{playing}", player.file),
                    token,
                ));
            }
        }
    }
    if live > 0 {
        lines.push((
            format!("{} take B from a live input.", channels(live)),
            Token::Dim,
        ));
    }
    lines
}

/// The tracks of the recording patch: each channel with an A patch, in
/// channel order, with its A input and its first track from 0, while the
/// tracks last. Also the count of channels with an A patch that do not fit.
fn assigned(show: &Show, tracks: u16) -> (Vec<(&Channel, IoChannel, u16)>, usize) {
    let mut next = 0;
    let mut out = Vec::new();
    let mut left_out = 0;
    for channel in &show.channels {
        let Some(a) = (show.patch.inputs.iter())
            .find(|input| input.channel == channel.id && input.side == SourceSide::A)
        else {
            continue;
        };
        let width = channel_count(channel.width);
        if next + width > tracks {
            left_out += 1;
            continue;
        }
        out.push((channel, a.input, next));
        next += width;
    }
    (out, left_out)
}

/// The edits that tie each channel's A input to its recorder tracks,
/// leaving out the ties already in place.
fn rec_edits(show: &Show, tracks: u16) -> Vec<Edit> {
    let (assigned, _) = assigned(show, tracks);
    (assigned.into_iter())
        .flat_map(|(channel, input, track)| {
            (0..channel_count(channel.width)).map(move |side| {
                OutputPatch::new(
                    OutputSource::Tie(IoChannel(input.0 + side)),
                    IoChannel(VIRTUAL_BASE + track + side),
                )
            })
        })
        .filter(|patch| !show.patch.outputs.contains(patch))
        .map(Edit::PatchOutput)
        .collect()
}

/// The edits that put the player tracks on the B source of the same
/// channels, leaving out the B patches already in place.
fn play_edits(show: &Show, tracks: u16) -> Vec<Edit> {
    let (assigned, _) = assigned(show, tracks);
    (assigned.into_iter())
        .map(|(channel, _, track)| InputPatch {
            channel: channel.id,
            side: SourceSide::B,
            input: IoChannel(VIRTUAL_BASE + track),
        })
        .filter(|patch| !show.patch.inputs.contains(patch))
        .map(Edit::PatchInput)
        .collect()
}

/// The section of the Patch and Recorder screens: the action that opens
/// the panel, or the panel while it is open or the mode is on.
pub fn section(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    heading(ui, "Virtual soundcheck");
    if show.soundcheck.is_on() || cx.view.patch.soundcheck {
        panel(ui, cx, show);
        return;
    }
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        if action(ui, "Virtual soundcheck…", cx.online, false)
            .on_hover_text("Shows what changes before anything does")
            .clicked()
        {
            cx.view.patch.soundcheck = true;
        }
        let with_b = (show.channels.iter())
            .filter(|channel| show.b_patch(channel.id).is_some())
            .count();
        text(
            ui,
            format!("{with_b} of {} have a B patch", show.channels.len()),
            Role::Body,
            Token::Dim,
        );
    });
}

/// A soundcheck Start that waits for its second press: the B sources that
/// the first press saw and the channels that would play silence.
pub type StartPrompt = (Vec<StartSource>, Vec<ChannelId>);

/// The channels of `shown` that would play silence: their B source is a
/// Play track that the player's file does not have (or the player holds
/// none). A B source that is not a Play track never counts.
fn silent(shown: &[StartSource], recorder: Option<&RecorderState>) -> Vec<ChannelId> {
    let tracks =
        (recorder.and_then(|state| state.player.as_ref())).map_or(0, |player| player.tracks);
    (shown.iter())
        .filter(|(patch, span)| {
            (patch.input.0.checked_sub(VIRTUAL_BASE)).is_some_and(|first| first + span > tracks)
        })
        .map(|(patch, _)| patch.channel)
        .collect()
}

/// The panel: what Start does or what the mode did, the channel list with
/// "Stay live", Start or Return to live, and the recording patch.
fn panel(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    let on = show.soundcheck.is_on();
    let switched: Vec<&Channel> = (show.channels.iter())
        .filter(|channel| show.switches_to(channel, SourceSide::B))
        .collect();
    let live = show.channels.len() - switched.len();
    if on {
        note(
            ui,
            &format!(
                "On: {}. Scene recalls leave source A and B as they are; a scene that you \
                 store keeps the live source.",
                on_words(show)
            ),
            Token::Warn,
        );
    } else {
        note(
            ui,
            &format!(
                "Start puts {} on their B source. {} stay live.",
                channels(switched.len()),
                channels(live)
            ),
            Token::Text,
        );
    }
    for (line, token) in source_lines(show, &switched, cx.mirror.recorder()) {
        note(ui, &line, token);
    }
    ui.add_space(space::S4);
    channel_list(ui, cx, show, on);
    ui.add_space(space::S8);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        if on {
            if action(ui, "Return to live", cx.online, true)
                .on_hover_text("Puts every channel back on the source it had before Start")
                .clicked()
            {
                cx.commands
                    .push(Command::Request(Request::Soundcheck(false, Vec::new())));
            }
        } else {
            // The B sources that the list shows: the engine refuses a Start
            // whose list no longer holds.
            let shown = show.soundcheck_preview();
            // Channels that would play silence need a second press, bound
            // to the sources and the silent channels that the first one
            // saw: any change, or leaving the panel, ends the prompt.
            let silent = silent(&shown, cx.mirror.recorder());
            let count = silent.len();
            let prompt: StartPrompt = (shown, silent);
            let view = &mut cx.view.patch;
            let pass = ui.ctx().cumulative_pass_nr();
            if view.start_shown + 1 < pass || view.start_armed.as_ref() != Some(&prompt) {
                view.start_armed = None;
            }
            view.start_shown = pass;
            let to_b = format!("Start: {} to B", channels(switched.len()));
            let start = if count == 0 {
                action(ui, &to_b, cx.online && !switched.is_empty(), true)
                    .on_disabled_hover_text("No channel has a B patch to switch to")
                    .clicked()
            } else {
                two_step(
                    ui,
                    &mut view.start_armed,
                    prompt.clone(),
                    &format!("{to_b} · {count} will be silent"),
                    &format!("{} will be silent. Start anyway", channels(count)),
                    cx.online,
                )
            };
            if start {
                cx.commands
                    .push(Command::Request(Request::Soundcheck(true, prompt.0)));
            }
            if action(ui, "Close", true, false).clicked() {
                cx.view.patch.soundcheck = false;
                cx.view.patch.start_armed = None;
            }
        }
    });
    recording_patch(ui, cx, show);
}

/// One row per channel: its name, its B source, its source now (and
/// before, while on), and "Stay live".
fn channel_list(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, on: bool) {
    let side = |side: SourceSide| match side {
        SourceSide::A => "A",
        SourceSide::B => "B",
    };
    egui::ScrollArea::vertical()
        .id_salt("soundcheck-channels")
        .max_height(LIST)
        .show(ui, |ui| {
            for channel in &show.channels {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = space::S8;
                    cell(ui, &channel.name, NAME, Role::Body, Token::Text);
                    let b = show.b_patch(channel.id).map(|patch| {
                        io_label(
                            crate::screens::patch::Port::In,
                            patch.input,
                            channel_count(channel.width),
                        )
                    });
                    let b_words = b.as_deref().unwrap_or("No B patch");
                    let b_token = if b.is_some() {
                        Token::Dim
                    } else {
                        Token::Faint
                    };
                    cell(ui, b_words, SOURCE, Role::Body, b_token);
                    let switches = show.switches_to(channel, SourceSide::B);
                    let (now, token) = match show.soundcheck.kept(channel.id).filter(|_| on) {
                        Some(before) => {
                            let expected = if switches { SourceSide::B } else { before };
                            let changed = if channel.source == expected {
                                ""
                            } else {
                                " · changed by hand"
                            };
                            let token = if changed.is_empty() {
                                Token::Text
                            } else {
                                Token::Warn
                            };
                            (
                                format!(
                                    "On {}, before {}{changed}",
                                    side(channel.source),
                                    side(before)
                                ),
                                token,
                            )
                        }
                        None => (format!("On {}", side(channel.source)), Token::Text),
                    };
                    cell(ui, &now, NOW, Role::Body, token);
                    stay_live(ui, cx, show, channel, on);
                });
            }
        });
}

/// The "Stay live" switch of `channel`. A channel without a B patch stays
/// live anyway; while the mode is on, the choice waits for the next Start.
fn stay_live(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, channel: &Channel, on: bool) {
    let has_b = show.b_patch(channel.id).is_some();
    let live = show.soundcheck.live.contains(&channel.id);
    let enabled = cx.online && has_b && !on;
    let response = toggle(ui, "Stay live", enabled, live || !has_b, Token::Info, None);
    let why = if has_b {
        "It stays live until Return to live; the choice counts at the next Start"
    } else {
        "No B patch: it stays live"
    };
    if response.on_disabled_hover_text(why).clicked() {
        cx.transact(vec![Edit::SetStaysLive {
            channel: channel.id,
            live: !live,
        }]);
    }
}

/// The two shortcuts of the recording patch. Each acts at once when it
/// replaces nothing, else on a second click, with the words of what it
/// replaces from the show of this frame.
fn recording_patch(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show) {
    ui.add_space(space::S12);
    text(ui, "Recording patch", Role::Label, Token::Dim);
    let Some(state) = cx.mirror.recorder() else {
        note(ui, "This engine has no recorder.", Token::Dim);
        return;
    };
    let (tracks, players) = (state.tracks, state.players);
    let (_, left_out) = assigned(show, tracks.min(players));
    // Tie lines, not direct outputs: a tie line records the input as it
    // comes, before trim and processing, so playback through the same
    // channel sounds as the live input did.
    let rec = rec_edits(show, tracks);
    let replaced = super::patch::matrix::replaced(show, &rec);
    let mut names: Vec<String> = Vec::new();
    for route in &replaced {
        let name = source_name(show, route.source);
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let rec_words = (!names.is_empty())
        .then(|| format!("This replaces {} on the Rec tracks.", names.join(", ")));
    let device: Device = super::patch::active_backend(show, cx.mirror.capabilities())
        .map(|backend| (backend.kind, backend.name.clone()));
    let at = (show, &device);
    shortcut(
        ui,
        cx,
        at,
        (Armed::RecPatch, "Patch all channel inputs to Rec"),
        &rec,
        rec_words,
        "Each channel's A input goes to the next Rec tracks as a tie line: the input as it comes.",
    );
    let play = play_edits(show, players);
    let changed: Vec<&str> = (play.iter())
        .filter_map(|edit| match edit {
            Edit::PatchInput(patch) => show.b_patch(patch.channel).map(|_| patch.channel),
            _ => None,
        })
        .filter_map(|id| show.channel(id).ok().map(|channel| channel.name.as_str()))
        .collect();
    let play_words = (!changed.is_empty()).then(|| {
        format!(
            "This replaces the B source of {}: {}.",
            channels(changed.len()),
            changed.join(", ")
        )
    });
    shortcut(
        ui,
        cx,
        at,
        (Armed::PlayPatch, "Patch Play tracks to source B"),
        &play,
        play_words,
        "The Play tracks go to source B of the same channels, in the same order.",
    );
    if left_out > 0 {
        note(
            ui,
            &format!(
                "{} do not fit on the {} tracks and are left out.",
                channels(left_out),
                tracks.min(players)
            ),
            Token::Warn,
        );
    }
}

/// One shortcut: `edits` at once when `replaces` is `None`, else on a
/// second click while the words show. The prompt is the matrix's
/// [`Confirm`]: it holds the edits, the device, what they replace and all
/// their spans, and the revision shown, and it ends ("The patch changed.
/// Select again.") when any of them differs; Replace sends on the revision
/// shown. Done when there is nothing to do.
fn shortcut(
    ui: &mut Ui,
    cx: &mut Cx<'_>,
    (show, device): (&Show, &Device),
    (this, label): (Armed, &str),
    edits: &[Edit],
    replaces: Option<String>,
    hint: &str,
) {
    let revision = cx.mirror.revision();
    let view = &mut cx.view.patch;
    if ui.input(|input| input.key_pressed(egui::Key::Escape)) {
        view.shortcut = None;
    }
    match view.shortcut.take() {
        Some((armed, confirm)) if armed == this => {
            let mut held = Some(confirm);
            let same = follow_confirm(&mut held, show, revision, device)
                && held.as_ref().is_some_and(|confirm| confirm.edits == edits);
            if same {
                view.shortcut = held.map(|confirm| (this, confirm));
            } else {
                view.shortcut_stale = Some(this);
            }
        }
        other => view.shortcut = other,
    }
    let armed = (view.shortcut.as_ref())
        .and_then(|(armed, confirm)| (*armed == this).then_some(confirm.clone()));
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        if edits.is_empty() {
            action(ui, label, false, false).on_disabled_hover_text("It is in place");
            text(ui, "In place", Role::Body, Token::Dim);
            return;
        }
        let shown = if armed.is_some() { "Replace" } else { label };
        let clicked = action(ui, shown, cx.online, armed.is_some())
            .on_hover_text(hint)
            .clicked();
        // Touch has no Esc.
        if armed.is_some() && action(ui, "Cancel", true, false).clicked() {
            cx.view.patch.shortcut = None;
        }
        if !clicked {
            return;
        }
        let view = &mut cx.view.patch;
        view.shortcut_stale = None;
        match (armed, &replaces) {
            (Some(confirm), _) => {
                view.shortcut = None;
                cx.commands
                    .push(Command::Request(Request::Transaction(Transaction {
                        base: confirm.revision,
                        edits: confirm.edits,
                    })));
            }
            (None, None) => cx.transact(edits.to_vec()),
            (None, Some(_)) => {
                let confirm = Confirm::new(show, edits.to_vec(), revision, device.clone());
                view.shortcut = Some((this, confirm));
            }
        }
    });
    let armed = (cx.view.patch.shortcut.as_ref()).is_some_and(|(armed, _)| *armed == this);
    if let (Some(words), true) = (replaces, armed) {
        note(ui, &format!("{words} Esc or Cancel ends it."), Token::Warn);
    } else if cx.view.patch.shortcut_stale == Some(this) {
        note(ui, "The patch changed. Select again.", Token::Warn);
    }
}

/// The mark of the top bar while the mode is on, on every screen:
/// `Virtual soundcheck: 24 channels on playback`, then Return to live. A
/// click on the words opens the panel on the Patch screen.
pub fn mark(left: &mut Ui, cx: &mut Cx<'_>) {
    let Some(words) = (cx.mirror.show())
        .filter(|show| show.soundcheck.is_on())
        .map(|show| format!("Virtual soundcheck: {}", on_words(show)))
    else {
        return;
    };
    left.add_space(space::S12);
    let width = galley(left, &words, Role::Body, Token::Warn, f32::INFINITY)
        .size()
        .x
        + DOT
        + space::S6;
    let size = crate::theme::Density::of(left.ctx()).least(Vec2::new(width, CONTROL));
    let (rect, response) = left.allocate_exact_size(size, Sense::click());
    paint_state(
        left,
        rect.left(),
        rect.center().y,
        Token::Warn,
        &words,
        Token::Warn,
        width,
    );
    if response
        .on_hover_text("The channels play source B. Scene recalls leave A and B. Open the panel")
        .clicked()
    {
        cx.view.screen = Screen::Patch;
        cx.view.overlay = None;
        cx.view.patch.soundcheck = true;
    }
    if toggle(left, "Return to live", cx.online, false, Token::Text, None)
        .on_hover_text("Puts every channel back on the source it had before Start")
        .clicked()
    {
        cx.commands
            .push(Command::Request(Request::Soundcheck(false, Vec::new())));
    }
}
