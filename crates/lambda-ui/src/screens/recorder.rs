//! The Recorder screen: the host's recorder and player.
//!
//! The recorder records the engine's "Rec" outputs to a WAV file on the
//! engine's disk; the player plays a file of that folder into the "Play"
//! inputs. Both are patched on the Patch screen. Record and Stop take two
//! clicks, so one touch cannot start a take over nothing or end a take by
//! accident. Every value on the screen is the engine's state: a click asks,
//! the next state shows the answer. While a take runs, the top bar shows
//! "Recording" and its time on every screen ([`mark`]). The files of the
//! folder load, download, upload, rename and delete ([`files`]).

use egui::{Id, Pos2, Rect, Sense, Ui, Vec2};
use lambda_model::{SampleRate, Show, VIRTUAL_BASE, format_channels};
use lambda_protocol::{
    HostRequest, RECORDER_RESERVE_BYTES, RecorderRequest, RecorderState, Recording, Request,
    SampleFormat,
};

use crate::app::{self, Command, Cx, Screen};
use crate::meters::Peak;
use crate::screens::patch::{io_label, source_format, source_name};
use crate::theme::widgets::Hint as _;
use crate::theme::widgets::{
    action, card_columns, galley, note, paint_state, paint_text, state, text, titled_card, toggle,
    two_step, vertical_meter,
};
use crate::theme::{CONTROL, DOT, LINE, ROW, Role, Token, least, space};

mod files;

pub use files::Transfers;

/// A step that takes two clicks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Armed {
    /// Start a recording.
    Record,
    /// Stop the recording.
    Stop,
    /// Delete the file of this name.
    Delete(String),
}

/// The take that the operator sets up, kept in egui's memory.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Setup {
    /// Every patched track, not only tracks 1 and 2.
    patched: bool,
    /// 32-bit float, not 24-bit integer.
    float: bool,
}

/// The height of a level meter.
const METER: f32 = 72.0;
/// The width of one track of a level meter.
const TRACK: f32 = 8.0;
/// The height of the player's position bar.
const BAR: f32 = 12.0;

/// `frames` at `rate` as `h:mm:ss`.
fn clock(frames: u64, rate: SampleRate) -> String {
    let seconds = frames / u64::from(rate.hz());
    format!(
        "{}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

/// The name of a sample format.
const fn format_name(format: SampleFormat) -> &'static str {
    match format {
        SampleFormat::Int16 => "16-bit",
        SampleFormat::Int24 => "24-bit",
        SampleFormat::Int32 => "32-bit",
        SampleFormat::Float32 => "32-bit float",
    }
}

fn send(cx: &mut Cx<'_>, request: RecorderRequest) {
    (cx.commands).push(Command::Request(Request::Host(HostRequest::Recorder(
        request,
    ))));
}

/// The words of the top bar mark while a take runs: "Recording 0:12:34",
/// or with `short` (a narrow top bar) the time alone. `None` without a take.
fn mark_words(cx: &Cx<'_>, short: bool) -> Option<String> {
    let (state, show) = (cx.mirror.recorder()?, cx.mirror.show()?);
    let recording = state.recording.as_ref()?;
    let word = if short { "" } else { "Recording " };
    Some(format!("{word}{}", clock(recording.frames, show.rate)))
}

/// The width of [`mark`]: 0 without a take.
pub fn mark_width(ui: &Ui, cx: &Cx<'_>, short: bool) -> f32 {
    mark_words(cx, short).map_or(0.0, |words| {
        let width = galley(ui, &words, Role::Body, Token::Fault, f32::INFINITY)
            .size()
            .x
            + DOT
            + space::S6;
        least(Vec2::new(width, CONTROL)).x
    })
}

/// The top bar mark while a take runs: a fault dot and [`mark_words`] in
/// the fault colour. A click opens the Recorder screen.
pub fn mark(left: &mut Ui, cx: &mut Cx<'_>, short: bool) {
    let Some(words) = mark_words(cx, short) else {
        return;
    };
    let width = mark_width(left, cx, short);
    let size = least(Vec2::new(width, CONTROL));
    let (rect, response) = left.allocate_exact_size(size, Sense::click());
    paint_state(
        left,
        rect.left(),
        rect.center().y,
        Token::Fault,
        &words,
        Token::Fault,
        width,
    );
    if response
        .hint("A recording runs. Open the Recorder")
        .clicked()
    {
        cx.view.screen = Screen::Recorder;
        cx.view.overlay = None;
    }
}

/// The banners of the gaps of the recording: each time an engine session
/// restart stopped it, until a new recording starts. They show on every
/// screen.
pub fn gap_notices(state: Option<&RecorderState>) -> Vec<app::HostNotice> {
    let gaps = state.map_or(&[][..], |state| &state.gaps[..]);
    gaps.iter()
        .map(|gap| {
            #[allow(clippy::cast_precision_loss, reason = "a time in ms")]
            let seconds = gap.millis as f64 / 1000.0;
            let message = match &gap.resumed {
                Some(resumed) if gap.millis > 0 => format!(
                    "The audio session restarted: about {seconds:.1} s is not recorded between \
                     {} and {resumed}.",
                    gap.stopped
                ),
                Some(resumed) => format!(
                    "The audio session restarted: {} stopped and the recording goes on in \
                     {resumed}.",
                    gap.stopped
                ),
                None => format!(
                    "The audio session restarted: the recording stopped after {}.",
                    gap.stopped
                ),
            };
            app::HostNotice {
                level: app::NoticeLevel::Warn,
                title: "Recorder",
                message,
                actions: Vec::new(),
            }
        })
        .collect()
}

/// Draws the Recorder screen.
pub fn show(ui: &mut Ui, cx: &mut Cx<'_>) {
    let (Some(state), Some(show)) = (cx.mirror.recorder(), cx.mirror.show()) else {
        ui.add_space(space::S16);
        text(ui, "This engine has no recorder.", Role::Body, Token::Dim);
        return;
    };
    // Two columns of cards, as on Setup: the recorder with the virtual
    // soundcheck, and the player with its files.
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| {
            ui.add_space(space::S12);
            ui.horizontal_top(|ui| {
                ui.add_space(space::S12);
                ui.vertical(|ui| {
                    card_columns(ui, 2, |ui, column, width| {
                        if column == 0 {
                            titled_card(ui, width, "Recorder", |ui| {
                                if let Some(notice) = &state.notice {
                                    note(ui, notice, Token::Warn);
                                }
                                recorder(ui, cx, show, state);
                                super::soundcheck::section(ui, cx, show);
                            });
                        } else {
                            titled_card(ui, width, "Player", |ui| {
                                player(ui, cx, show, state);
                                note(
                                    ui,
                                    "The files are in the recordings folder of the engine's \
                                     data directory.",
                                    Token::Dim,
                                );
                            });
                        }
                    });
                });
            });
            ui.add_space(space::S24);
        });
}

/// The highest recorder track that the patch feeds, from 1; 0 for none.
fn patched_tracks(show: &Show) -> u16 {
    (show.patch.outputs.iter())
        .filter_map(|patch| {
            let first = patch.output.0.checked_sub(VIRTUAL_BASE)?;
            let width = format_channels(source_format(show, patch.source));
            Some(first + width)
        })
        .max()
        .unwrap_or(0)
}

/// What feeds each patched recorder range: `Rec 1–2: Main`.
fn feeds(show: &Show) -> Vec<String> {
    let mut feeds: Vec<(u16, String)> = (show.patch.outputs.iter())
        .filter(|patch| patch.output.0 >= VIRTUAL_BASE)
        .map(|patch| {
            let width = format_channels(source_format(show, patch.source));
            let name = source_name(show, patch.source);
            let label = io_label(crate::screens::patch::Port::Out, patch.output, width);
            (patch.output.0, format!("{label}: {name}"))
        })
        .collect();
    feeds.sort();
    feeds.into_iter().map(|(_, line)| line).collect()
}

/// A level meter of `levels`, one column per track.
fn levels(ui: &mut Ui, cx: &Cx<'_>, id: Id, levels: &[f32]) {
    if levels.is_empty() {
        return;
    }
    let now = cx.now;
    let peaks = ui.data_mut(|data| {
        let peaks = data.get_temp_mut_or_default::<Vec<Peak>>(id);
        peaks.resize(levels.len(), Peak::default());
        for (peak, level) in peaks.iter_mut().zip(levels) {
            peak.update(20.0 * level.max(1e-6).log10(), now);
        }
        peaks.clone()
    });
    // One meter per track with a gap, a wider gap after each eight, and the
    // number of the first track of each eight under it: a track reads at a
    // glance. The eights that do not fit the width go on to the next rows,
    // so every track shows.
    let (per_row, rows, width) = meter_grid(ui.available_width(), levels.len().div_ceil(8));
    let row_height = METER + LINE + space::S4;
    #[allow(clippy::cast_precision_loss, reason = "a few rows")]
    let size = Vec2::new(width, rows as f32 * row_height);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    for (track, peak) in peaks.iter().enumerate() {
        let (group, row) = (track / 8 % per_row, track / 8 / per_row);
        #[allow(clippy::cast_precision_loss, reason = "at most 64 tracks")]
        let at = Pos2::new(
            rect.left() + group as f32 * EIGHT + (track % 8) as f32 * STEP,
            rect.top() + row as f32 * row_height,
        );
        let meter = Rect::from_min_size(at, Vec2::new(TRACK, METER));
        vertical_meter(ui, meter, std::slice::from_ref(peak), now, cx.online);
        if track % 8 == 0 {
            paint_text(
                ui,
                Pos2::new(meter.left(), meter.bottom() + LINE / 2.0),
                egui::Align2::LEFT_CENTER,
                (track + 1).to_string(),
                Role::MonoSmall,
                Token::Dim,
                f32::INFINITY,
            );
        }
    }
}

/// One track meter and the gap after it.
const STEP: f32 = TRACK + space::S2;
/// Eight track meters and the wider gap after them.
const EIGHT: f32 = 8.0 * STEP + space::S6;

/// The grid of `groups` eights of track meters in `available` points: the
/// eights per row (at least one), the rows, and the width that the meters
/// take, with no gap after the last meter.
fn meter_grid(available: f32, groups: usize) -> (usize, usize, f32) {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a small positive count"
    )]
    let per_row = (((available + space::S6 + space::S2) / EIGHT).floor() as usize).clamp(1, groups);
    #[allow(clippy::cast_precision_loss, reason = "a few eights")]
    let width = per_row as f32 * EIGHT - space::S6 - space::S2;
    (per_row, groups.div_ceil(per_row), width)
}

/// The take that runs, its lost time and its levels; or `Stopped`.
fn take_line(ui: &mut Ui, cx: &Cx<'_>, rate: SampleRate, recording: Option<&Recording>) {
    match recording {
        Some(recording) => {
            let file = recording.file.as_deref().unwrap_or("a new file");
            // Wraps on a narrow screen: the file, tracks and format stay whole.
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = space::S8;
                let words = format!("Recording {}", clock(recording.frames, rate));
                state(ui, Token::Fault, &words, Token::Fault);
                let detail = format!(
                    "{file} · {} tracks · {}",
                    recording.tracks,
                    format_name(recording.format)
                );
                text(ui, detail, Role::Body, Token::Dim);
            });
            if recording.dropped > 0 {
                #[allow(clippy::cast_precision_loss, reason = "a time in seconds")]
                let seconds = recording.dropped as f64 / f64::from(rate.hz());
                note(
                    ui,
                    &format!(
                        "{seconds:.1} s lost: the disk did not keep up. The file is shorter by \
                         as much."
                    ),
                    Token::Warn,
                );
            }
            ui.add_space(space::S4);
            levels(ui, cx, Id::new("recorder-levels"), &recording.levels);
        }
        None => text(ui, "Stopped", Role::Body, Token::Dim),
    }
}

/// The tracks and the format of this client's next take.
fn take_choice(ui: &mut Ui, setup: &mut Setup, patched: u16) {
    ui.add_space(space::S8);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(space::S4, space::S4);
        text(ui, "Tracks", Role::Label, Token::Dim);
        let all = format!("Rec 1–{patched} (patched)");
        let choices = [("Rec 1–2", false), (all.as_str(), true)];
        let count = if patched > 2 { 2 } else { 1 };
        let labels: Vec<&str> = choices
            .iter()
            .take(count)
            .map(|(label, _)| *label)
            .collect();
        let at = choices
            .iter()
            .take(count)
            .position(|(_, more)| *more == setup.patched);
        if let Some(index) = crate::theme::widgets::choice(ui, &labels, at, true) {
            setup.patched = choices[index].1;
        }
        ui.add_space(space::S12);
        text(ui, "Format", Role::Label, Token::Dim);
        let at = Some(usize::from(setup.float));
        if let Some(index) =
            crate::theme::widgets::choice(ui, &["24-bit", "32-bit float"], at, true)
        {
            setup.float = index == 1;
        }
    });
}

fn recorder(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, now: &RecorderState) {
    let rate = show.rate;
    let id = Id::new("recorder-setup");
    let mut setup: Setup = ui.data(|data| data.get_temp(id).unwrap_or_default());
    // The choice of more tracks shows while the patch feeds more than two.
    let patched = patched_tracks(show);
    setup.patched &= patched > 2;
    let tracks = if setup.patched { patched } else { 2 };
    let format = if setup.float {
        SampleFormat::Float32
    } else {
        SampleFormat::Int24
    };
    take_line(ui, cx, rate, now.recording.as_ref());
    // While a take runs, its own tracks and format count, as the engine
    // says, the same on every client; else this client's choice.
    let (shown_tracks, shown_format) = now
        .recording
        .as_ref()
        .map_or((tracks, format), |take| (take.tracks, take.format));
    let per_second =
        u64::from(shown_tracks) * u64::from(shown_format.bytes()) * u64::from(rate.hz());
    let free = now.free_bytes;
    let low = free.is_some_and(|free| free < RECORDER_RESERVE_BYTES);
    let room = match free {
        Some(free) => {
            let seconds = free.saturating_sub(RECORDER_RESERVE_BYTES) / per_second.max(1);
            let left = clock(seconds.saturating_mul(u64::from(rate.hz())), rate);
            let what = format!("{shown_tracks} tracks, {}", format_name(shown_format));
            if now.recording.is_some() {
                format!("Free: {left} left for this take ({what})")
            } else {
                format!("Free: {left} at {what}")
            }
        }
        None => "Free space: not known".to_owned(),
    };
    text(ui, room, Role::Body, Token::Dim);
    let idle = now.recording.is_none();
    // The choice of the next take: hidden while a take runs, whose own
    // tracks and format the lines above give.
    if idle {
        take_choice(ui, &mut setup, patched);
    }
    ui.data_mut(|data| data.insert_temp(id, setup));
    ui.add_space(space::S8);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        let armed = &mut cx.view.armed;
        let clicked = if idle {
            let step = app::Armed::Recorder(Armed::Record);
            two_step(
                ui,
                armed,
                step,
                "Record",
                "Confirm record",
                cx.online && !low,
            )
            .then_some(RecorderRequest::Record { tracks, format })
        } else {
            let step = app::Armed::Recorder(Armed::Stop);
            two_step(ui, armed, step, "Stop", "Confirm stop", cx.online)
                .then_some(RecorderRequest::Stop)
        };
        if low && idle {
            text(
                ui,
                "Record is off: the disk has less than 1 GiB free",
                Role::Body,
                Token::Warn,
            );
        }
        if let Some(request) = clicked {
            send(cx, request);
        }
    });
    let feeds = feeds(show);
    ui.add_space(space::S4);
    if feeds.is_empty() {
        note(
            ui,
            "Nothing feeds the recorder. On Patch, add an output of a bus or a direct \
             output on Rec 1 and up.",
            Token::Dim,
        );
    } else {
        // The first few by name; a multitrack patch says how many more,
        // which the Patch screen lists.
        const NAMED: usize = 3;
        let mut line = feeds[..feeds.len().min(NAMED)].join(" · ");
        if feeds.len() > NAMED {
            line = format!("{line} · and {} more on Patch", feeds.len() - NAMED);
        }
        note(ui, &line, Token::Dim);
    }
}

fn player(ui: &mut Ui, cx: &mut Cx<'_>, show: &Show, now: &RecorderState) {
    let rate = show.rate;
    if let Some(player) = &now.player {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = space::S8;
            let (word, token) = if player.playing {
                ("Playing", Token::Success)
            } else {
                ("Paused", Token::Dim)
            };
            state(ui, token, word, Token::Text);
            let words = format!(
                "{} · {} / {} · {} tracks",
                player.file,
                clock(player.position, rate),
                clock(player.frames, rate),
                player.tracks
            );
            text(ui, words, Role::Body, Token::Text);
        });
        position_bar(ui, cx, player.position, player.frames);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(space::S4, space::S4);
            let (label, request) = if player.playing {
                ("Pause", RecorderRequest::Pause)
            } else {
                ("Play", RecorderRequest::Play)
            };
            if action(ui, label, cx.online, player.playing).clicked() {
                send(cx, request);
            }
            let step = u64::from(rate.hz()) * 10;
            let moves = [
                ("To start", 0),
                ("−10 s", player.position.saturating_sub(step)),
                (
                    "+10 s",
                    player.position.saturating_add(step).min(player.frames),
                ),
            ];
            for (label, frame) in moves {
                if action(ui, label, cx.online, false).clicked() {
                    send(cx, RecorderRequest::Locate(frame));
                }
            }
            if toggle(ui, "Loop", cx.online, player.looping, Token::Text, None).clicked() {
                send(cx, RecorderRequest::Loop(!player.looping));
            }
            if action(ui, "Unload", cx.online, false).clicked() {
                send(cx, RecorderRequest::Load(None));
            }
        });
        if player.underruns > 0 {
            note(
                ui,
                &format!(
                    "{} blocks played silence: the disk did not keep up.",
                    player.underruns
                ),
                Token::Warn,
            );
        }
        levels(ui, cx, Id::new("player-levels"), &player.levels);
        note(
            ui,
            &format!(
                "On Patch, set source B of channels to {}; All to B plays them.",
                io_label(
                    crate::screens::patch::Port::In,
                    lambda_model::IoChannel(VIRTUAL_BASE),
                    player.tracks
                )
            ),
            Token::Dim,
        );
    }
    ui.add_space(space::S8);
    files::list(ui, cx, rate, now);
}

/// The player's position as a bar. A click or a touch on it locates there.
fn position_bar(ui: &mut Ui, cx: &mut Cx<'_>, position: u64, frames: u64) {
    let width = ui.available_width().min(480.0);
    // The bar takes a finger: the area is a row high.
    let height = (BAR + LINE).max(ROW);
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    let bar = Rect::from_center_size(rect.center(), Vec2::new(width, BAR));
    let painter = ui.painter();
    painter.rect_filled(bar, 2.0, Token::SegmentOff.color());
    #[allow(clippy::cast_precision_loss, reason = "a fraction of the length")]
    let done = if frames == 0 {
        0.0
    } else {
        position as f32 / frames as f32
    };
    let mut filled = bar;
    filled.set_right(bar.left() + bar.width() * done.clamp(0.0, 1.0));
    painter.rect_filled(filled, 2.0, Token::Accent.color());
    if cx.online
        && response.clicked()
        && let Some(pointer) = response.interact_pointer_pos()
    {
        let at = ((pointer.x - bar.left()) / bar.width()).clamp(0.0, 1.0);
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss,
            reason = "a frame of the file"
        )]
        let frame = (f64::from(at) * frames as f64) as u64;
        send(cx, RecorderRequest::Locate(frame));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Finding D8 (pass 8): the track meters take no more than the width
    /// that the screen has, at every width where one eight fits.
    #[test]
    fn the_track_meters_fit_the_width() {
        let (_, _, one) = meter_grid(0.0, 8);
        for tenth in 0..8000_u16 {
            let available = one + f32::from(tenth) / 10.0;
            let (_, _, width) = meter_grid(available, 8);
            assert!(width <= available, "{width} in {available}");
        }
    }
}
