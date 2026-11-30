//! The files of the recordings folder on the Recorder screen: load,
//! download, upload, rename and delete.
//!
//! A download asks the engine for one part ([`MAX_CHUNK`]) at a time and
//! gives each part to the operator's file ([`FileLink::append`]); an upload
//! reads one part of the chosen file at a time and sends it. So a file of
//! any size moves without sitting in memory, where the [`FileLink`] can
//! write in parts (the desktop app). A browser holds a download in memory
//! until it saves it, so it takes files up to its
//! [`FileLink::create_limit`]. One transfer runs at a time, with its
//! progress and Cancel.

use std::fmt::Write;

use egui::{Sense, Ui, Vec2};
use lambda_model::SampleRate;
use lambda_protocol::{
    Chunk, FileKind, HostRequest, MAX_CHUNK, RecorderRequest, RecorderState, RecordingFile,
    Request, RequestId, Response,
};

use super::{Armed, clock, format_name, send};
use crate::app::{self, Cx};
use crate::link::{FileLink, TransferAnswer};
use crate::session::Session;
use crate::theme::widgets::{action, list_row, note, text, text_field, two_step};
use crate::theme::{CONTROL, Role, Token, space};

/// Under this width a file's name has its own row over its buttons.
const NARROW: f32 = 600.0;

/// A recording that moves between the engine and the operator's files,
/// the last result, and the rename that the operator types.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Transfers {
    job: Option<Job>,
    /// The result of the last transfer, and true if it failed.
    outcome: Option<(String, bool)>,
    /// The file that the operator renames, and the new name so far.
    rename: Option<(String, String)>,
}

/// A transfer that runs.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Job {
    /// From the engine to a file: the file, its size, the bytes so far,
    /// and true once the operator chose where to keep it.
    Download {
        name: String,
        total: u64,
        done: u64,
        ready: bool,
        waiting: Option<RequestId>,
    },
    /// From a file to the engine: the file once chosen, its size, the
    /// bytes that the engine took, and the size of the part on its way.
    Upload {
        name: Option<String>,
        total: u64,
        done: u64,
        sending: u64,
        waiting: Option<RequestId>,
    },
}

impl Job {
    fn waiting(&mut self) -> &mut Option<RequestId> {
        match self {
            Self::Download { waiting, .. } | Self::Upload { waiting, .. } => waiting,
        }
    }
}

/// What a step of a transfer leads to.
enum Next {
    /// The transfer goes on.
    Wait,
    /// Ask the engine for this.
    Ask(RecorderRequest),
    /// It ended: the words, and true if it failed.
    End(String, bool),
}

impl Transfers {
    /// Takes the engine's answer and the file's answers of the transfer
    /// that runs, and sends its next request. The app calls it every
    /// frame, on any screen.
    pub fn follow(&mut self, session: &mut Session, files: Option<&mut (dyn FileLink + '_)>) {
        let (Some(files), Some(job)) = (files, self.job.as_mut()) else {
            return;
        };
        let mut next = Next::Wait;
        if let Some(id) = *job.waiting() {
            let answer = session.take_answer(id);
            if answer.is_some() || !session.mirror().pending().contains_key(&id) {
                *job.waiting() = None;
                next = engine_answer(job, answer, files);
            }
        }
        while matches!(next, Next::Wait)
            && let Some(answer) = files.poll_transfer()
        {
            next = file_answer(job, answer, files);
        }
        match next {
            Next::Wait => {}
            Next::Ask(request) => {
                if let Ok(id) = session.request(Request::Host(HostRequest::Recorder(request))) {
                    *job.waiting() = Some(id);
                } else {
                    files.cancel();
                    self.end("The link to the engine closed".into(), true);
                }
            }
            Next::End(words, failed) => {
                if failed {
                    files.cancel();
                }
                self.end(words, failed);
            }
        }
    }

    fn end(&mut self, words: String, failed: bool) {
        self.job = None;
        self.outcome = (!words.is_empty()).then_some((words, failed));
    }
}

/// The step after the engine's answer to the request of `job`.
fn engine_answer(job: &mut Job, answer: Option<Response>, files: &mut dyn FileLink) -> Next {
    let failed = |why: String| Next::End(why, true);
    match (job, answer) {
        (_, None) => failed("The link to the engine closed".into()),
        (_, Some(Response::HostRefused(why))) => failed(why),
        (
            Job::Download {
                name, total, done, ..
            },
            Some(Response::RecordingChunk(chunk)),
        ) => {
            if chunk.offset != *done || chunk.total != *total || chunk.data.is_empty() {
                return failed(format!("{name} changed on the engine"));
            }
            *done += chunk.data.len() as u64;
            files.append(chunk.data);
            if *done < *total {
                Next::Ask(RecorderRequest::Download {
                    name: name.clone(),
                    offset: *done,
                })
            } else {
                // The file answers Saved when it has every byte.
                Next::Wait
            }
        }
        (
            Job::Upload {
                name: Some(name),
                total,
                done,
                sending,
                ..
            },
            Some(Response::Done),
        ) => {
            *done += *sending;
            *sending = 0;
            if *done < *total {
                files.read(*done, part(*total - *done));
                Next::Wait
            } else {
                Next::End(format!("Uploaded {name}."), false)
            }
        }
        (_, Some(Response::Failed(failure))) => {
            failed(format!("The engine refused it: {failure:?}"))
        }
        (_, Some(_)) => failed("The engine sent an answer out of order".into()),
    }
}

/// The step after an answer of the operator's file.
fn file_answer(job: &mut Job, answer: TransferAnswer, files: &mut dyn FileLink) -> Next {
    match (job, answer) {
        (_, TransferAnswer::Cancelled) => Next::End(String::new(), false),
        (_, TransferAnswer::Failed(why)) => Next::End(format!("{why}."), true),
        (Job::Download { name, ready, .. }, TransferAnswer::Ready) => {
            *ready = true;
            Next::Ask(RecorderRequest::Download {
                name: name.clone(),
                offset: 0,
            })
        }
        (Job::Download { .. }, TransferAnswer::Saved(place)) => {
            Next::End(format!("Saved to {place}."), false)
        }
        (Job::Upload { name, total, .. }, TransferAnswer::Chosen { name: chosen, size }) => {
            if size == 0 {
                return Next::End(format!("{chosen} is empty."), true);
            }
            *name = Some(chosen);
            *total = size;
            files.read(0, part(size));
            Next::Wait
        }
        (
            Job::Upload {
                name: Some(name),
                total,
                done,
                sending,
                ..
            },
            TransferAnswer::Read(data),
        ) => {
            if data.is_empty() {
                return Next::End(format!("{name} ended early."), true);
            }
            *sending = data.len() as u64;
            Next::Ask(RecorderRequest::Upload {
                name: name.clone(),
                chunk: Chunk {
                    offset: *done,
                    total: *total,
                    data,
                },
            })
        }
        _ => Next::End("The file sent an answer out of order".into(), true),
    }
}

/// The size of the next part when `left` bytes are left.
fn part(left: u64) -> usize {
    usize::try_from(left).map_or(MAX_CHUNK, |left| left.min(MAX_CHUNK))
}

/// The Files part: the header with Refresh and Upload, the transfer that
/// runs, then one row per file with its actions.
pub(super) fn list(ui: &mut Ui, cx: &mut Cx<'_>, rate: SampleRate, now: &RecorderState) {
    let transfers = cx.files.as_deref().is_some_and(FileLink::transfers);
    let busy = cx.view.recorder.job.is_some();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        text(ui, "Files", Role::Label, Token::Dim);
        if action(ui, "Refresh", cx.online, false)
            .on_hover_text("Read the recordings folder again")
            .clicked()
        {
            send(cx, RecorderRequest::Refresh);
        }
        let upload = action(ui, "Upload…", cx.online && transfers && !busy, false)
            .on_hover_text(
                "Send a WAV or FLAC file to the recordings folder. A file at another rate \
                 than the engine plays resampled",
            )
            .on_disabled_hover_text(if busy {
                "A transfer runs"
            } else {
                "This app does not move files: copy them over SSH or a USB drive"
            });
        if upload.clicked()
            && let Some(files) = cx.files.as_deref_mut()
        {
            files.choose(&["wav", "flac"]);
            cx.view.recorder.outcome = None;
            cx.view.recorder.job = Some(Job::Upload {
                name: None,
                total: 0,
                done: 0,
                sending: 0,
                waiting: None,
            });
        }
    });
    progress(ui, cx);
    let limit = cx.files.as_deref().and_then(FileLink::create_limit);
    match (transfers, limit) {
        (false, _) => note(
            ui,
            "This app does not move recordings: copy them over SSH or a USB drive.",
            Token::Dim,
        ),
        (true, Some(limit)) => note(
            ui,
            &format!(
                "A browser holds a download in memory: it takes files up to {} MiB.",
                limit / (1024 * 1024)
            ),
            Token::Dim,
        ),
        (true, None) => {}
    }
    if now.files.is_empty() {
        text(ui, "No recordings yet.", Role::Body, Token::Dim);
    }
    for file in &now.files {
        row(ui, cx, rate, now, file);
    }
}

/// The transfer that runs, with its progress and Cancel, or the result of
/// the last one.
fn progress(ui: &mut Ui, cx: &mut Cx<'_>) {
    let transfers = &cx.view.recorder;
    let Some(job) = &transfers.job else {
        if let Some((words, failed)) = &transfers.outcome {
            note(ui, words, if *failed { Token::Warn } else { Token::Dim });
        }
        return;
    };
    let (words, done, total) = match job {
        Job::Download {
            name, ready: false, ..
        } => (format!("Downloading {name}: choose where to keep it"), 0, 1),
        Job::Download {
            name, done, total, ..
        } => (format!("Downloading {name}"), *done, *total),
        Job::Upload { name: None, .. } => ("Uploading: choose a file".to_owned(), 0, 1),
        Job::Upload {
            name: Some(name),
            done,
            total,
            ..
        } => (format!("Uploading {name}"), *done, *total),
    };
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        reason = "a fraction for the bar"
    )]
    let fraction = (done as f64 / total.max(1) as f64) as f32;
    let mut cancel = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = space::S8;
        text(
            ui,
            format!("{words} · {} %", (fraction * 100.0).floor()),
            Role::Body,
            Token::Text,
        );
        let width = ui.available_width().min(200.0) - 80.0;
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width.max(40.0), 8.0), Sense::hover());
        ui.painter()
            .rect_filled(rect, 2.0, Token::SegmentOff.color());
        let mut filled = rect;
        filled.set_right(rect.left() + rect.width() * fraction.clamp(0.0, 1.0));
        ui.painter().rect_filled(filled, 2.0, Token::Accent.color());
        cancel = action(ui, "Cancel", true, false).clicked();
    });
    if cancel {
        if let Some(files) = cx.files.as_deref_mut() {
            files.cancel();
        }
        cx.view.recorder.end("Cancelled.".into(), false);
    }
}

/// One file: Load by a click on the row, then Download, Rename and Delete,
/// or the rename field while the operator renames it.
fn row(ui: &mut Ui, cx: &mut Cx<'_>, rate: SampleRate, now: &RecorderState, file: &RecordingFile) {
    let name = file.name.as_str();
    let current = (now.player.as_ref()).is_some_and(|player| player.file == name);
    let recording = (now.recording.as_ref()).and_then(|take| take.file.as_deref()) == Some(name);
    let (detail, refused) = detail(file, rate, now.players);
    let plays = refused.is_none();
    // On a phone the name has its own row over the buttons, so it is
    // whole.
    let narrow = ui.available_width() < NARROW;
    let renaming = (cx.view.recorder.rename.as_ref()).is_some_and(|(from, _)| from == name);
    let mut row_clicked = false;
    if narrow && !renaming {
        row_clicked = list_row(ui, name, &detail, current, cx.online && plays).clicked();
    }
    // A row as tall as its buttons.
    let size = egui::vec2(ui.available_width(), CONTROL);
    let layout = egui::Layout::right_to_left(egui::Align::Center);
    ui.allocate_ui_with_layout(size, layout, |ui| {
        ui.spacing_mut().item_spacing.x = space::S4;
        if let Some((_, draft)) = cx
            .view
            .recorder
            .rename
            .as_mut()
            .filter(|(from, _)| from == name)
        {
            let mut done = action(ui, "Cancel", true, false).clicked();
            let apply = action(ui, "Apply", cx.online, false).clicked();
            let hint = match file.kind {
                FileKind::Wav => "new-name.wav",
                FileKind::Flac => "new-name.flac",
            };
            let field = text_field(ui, draft, hint, ui.available_width());
            let entered =
                field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            if (apply || entered) && cx.online {
                let to = draft.trim().to_owned();
                send(
                    cx,
                    RecorderRequest::Rename {
                        from: name.to_owned(),
                        to,
                    },
                );
                done = true;
            }
            if done {
                cx.view.recorder.rename = None;
            }
            return;
        }
        let in_use = current || recording;
        let why = if recording {
            "It records now"
        } else {
            "It is in the player: unload it first"
        };
        let step = app::Armed::Recorder(Armed::Delete(name.to_owned()));
        if two_step(
            ui,
            &mut cx.view.armed,
            step,
            "Delete",
            "Confirm delete",
            cx.online && !in_use,
        ) {
            send(cx, RecorderRequest::Delete(name.to_owned()));
        }
        if action(ui, "Rename", cx.online && !in_use, false)
            .on_disabled_hover_text(why)
            .clicked()
        {
            cx.view.recorder.rename = Some((name.to_owned(), name.to_owned()));
        }
        download(ui, cx, file, recording);
        let load = match refused {
            _ if current => "It is in the player",
            Some(why) => why,
            None => "Load it into the player, paused at its start",
        };
        let loads = action(ui, "Load", cx.online && plays && !current, false)
            .on_hover_text(load)
            .on_disabled_hover_text(load)
            .clicked();
        // A click on the row loads it too.
        let row = row_clicked
            || (!narrow && list_row(ui, name, &detail, current, cx.online && plays).clicked());
        if (loads || row) && !current {
            send(cx, RecorderRequest::Load(Some(name.to_owned())));
        }
    });
}

/// The Download action of `file`, off with the reason when it cannot go.
fn download(ui: &mut Ui, cx: &mut Cx<'_>, file: &RecordingFile, recording: bool) {
    let files = cx.files.as_deref();
    let Some(files) = files.filter(|files| files.transfers()) else {
        return;
    };
    let limit = files.create_limit().filter(|limit| file.bytes > *limit);
    let ask = lambda_protocol::Request::Host(lambda_protocol::HostRequest::Recorder(
        RecorderRequest::Download {
            name: file.name.clone(),
            offset: 0,
        },
    ));
    let denied = crate::screens::access::refused(cx.mirror.access(), &ask, "download recordings");
    let why = match (recording, cx.view.recorder.job.is_some(), limit) {
        _ if denied.is_some() => denied,
        (true, ..) => Some("It records now: download it after Stop".to_owned()),
        (_, true, _) => Some("A transfer runs".to_owned()),
        (.., Some(limit)) => Some(format!(
            "A browser holds a download in memory, at most {} MiB. Use the desktop app, SSH or \
             a USB drive",
            limit / (1024 * 1024)
        )),
        _ => None,
    };
    let response = action(ui, "Download", cx.online && why.is_none(), false)
        .on_disabled_hover_text(why.as_deref().unwrap_or("Offline"));
    if response.clicked()
        && let Some(files) = cx.files.as_deref_mut()
    {
        files.create(&file.name, file.bytes);
        cx.view.recorder.outcome = None;
        cx.view.recorder.job = Some(Job::Download {
            name: file.name.clone(),
            total: file.bytes,
            done: 0,
            ready: false,
            waiting: None,
        });
    }
}

/// The detail of a file in the list, and why the player cannot play it
/// (`None`: it can). A file at another rate says that it plays resampled; a
/// take that lost frames says how long.
fn detail(file: &RecordingFile, rate: SampleRate, players: u16) -> (String, Option<&'static str>) {
    let kind = match file.kind {
        FileKind::Wav => "",
        FileKind::Flac => "FLAC ",
    };
    let khz = |hz: u32| f64::from(hz) / 1000.0;
    // A take of an hour is tens of GB: GB with one decimal from 1 GB on.
    #[allow(clippy::cast_precision_loss, reason = "a file size in GB")]
    let size = if file.bytes >= 1_000_000_000 {
        format!("{:.1} GB", file.bytes as f64 / 1e9)
    } else {
        format!("{} MB", file.bytes.div_ceil(1_000_000))
    };
    let mut words = format!(
        "{} tracks · {} kHz · {kind}{} · {size}",
        file.tracks,
        khz(file.rate),
        format_name(file.format),
    );
    if file.rate != rate.hz() {
        let _ = write!(words, " · resampled to {} kHz", khz(rate.hz()));
    }
    if file.lost > 0 {
        #[allow(clippy::cast_precision_loss, reason = "a time in seconds")]
        let lost = file.lost as f64 / f64::from(file.rate.max(1));
        let _ = write!(words, " · {lost:.1} s lost: the disk did not keep up");
    }
    if file.tracks > players {
        let why = "It has more tracks than the player";
        return (format!("{words} · more tracks than the player"), Some(why));
    }
    // The length at the engine rate, as the player counts it.
    let length = u128::from(rate.hz()) * u128::from(file.frames) / u128::from(file.rate.max(1));
    let length = u64::try_from(length).unwrap_or(u64::MAX);
    // The player refuses a file with no frames at the engine rate.
    if length == 0 {
        return (format!("{words} · no audio"), Some("It has no audio"));
    }
    (format!("{words} · {}", clock(length, rate)), None)
}
