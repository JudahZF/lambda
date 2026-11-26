//! The operator's files on the desktop, for show and preset export and import and
//! for recordings: the system file dialogs (`rfd`). Each dialog runs on
//! its own thread, so the UI frame never waits for it. A transfer in parts
//! runs on its own thread too: it writes each part to the chosen file, or
//! reads each part from it, so a file of any size never sits in memory.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::mpsc;

use eframe::egui;
use lambda_ui::{FileAnswer, FileKind, FileLink, TransferAnswer};

/// A step of a transfer in parts, for its thread.
enum Step {
    /// Write these bytes at the end of the file.
    Append(Vec<u8>),
    /// Read at most this many bytes from this offset.
    Read(u64, usize),
}

/// The transfer in parts that runs: its thread's steps and answers.
struct Transfer {
    steps: mpsc::Sender<Step>,
    answers: mpsc::Receiver<TransferAnswer>,
}

/// System file dialogs for [`FileLink`].
pub struct DesktopFiles {
    ctx: egui::Context,
    /// The answer of the dialog that is open. A new dialog replaces it.
    answer: Option<mpsc::Receiver<FileAnswer>>,
    /// The transfer in parts that runs. Dropping it ends its thread.
    transfer: Option<Transfer>,
}

impl DesktopFiles {
    /// File dialogs that wake the UI of `ctx` when they answer.
    pub fn new(ctx: egui::Context) -> Self {
        Self {
            ctx,
            answer: None,
            transfer: None,
        }
    }

    /// Runs a transfer in parts on its own thread: `work` gets the steps
    /// and sends the answers, each of which wakes the UI.
    fn transfer(
        &mut self,
        work: impl FnOnce(&mpsc::Receiver<Step>, &dyn Fn(TransferAnswer)) + Send + 'static,
    ) {
        let (steps, inbox) = mpsc::channel();
        let (answer, answers) = mpsc::channel();
        let ctx = self.ctx.clone();
        let started = std::thread::Builder::new()
            .name("lambda-file-transfer".into())
            .spawn(move || {
                let send = |message| {
                    let _ = answer.send(message);
                    ctx.request_repaint();
                };
                work(&inbox, &send);
            });
        if let Err(error) = started {
            let (answer, answers) = mpsc::channel();
            let _ = answer.send(TransferAnswer::Failed(format!(
                "The file transfer did not start: {error}"
            )));
            self.transfer = Some(Transfer { steps, answers });
            return;
        }
        self.transfer = Some(Transfer { steps, answers });
    }

    fn step(&self, step: Step) {
        if let Some(transfer) = &self.transfer {
            let _ = transfer.steps.send(step);
        }
    }

    /// Runs `dialog` on its own thread; its answer comes from `poll`.
    fn run(&mut self, dialog: impl FnOnce() -> FileAnswer + Send + 'static) {
        let (sender, receiver) = mpsc::sync_channel(1);
        let ctx = self.ctx.clone();
        let started = std::thread::Builder::new()
            .name("lambda-file-dialog".into())
            .spawn(move || {
                let _ = sender.send(dialog());
                ctx.request_repaint();
            });
        self.answer = Some(receiver);
        if let Err(error) = started {
            let (sender, receiver) = mpsc::sync_channel(1);
            let _ = sender.send(FileAnswer::Failed(format!(
                "The file dialog did not open: {error}"
            )));
            self.answer = Some(receiver);
        }
    }
}

impl FileLink for DesktopFiles {
    fn open(&mut self, kind: FileKind) {
        self.run(move || {
            let picked = pollster::block_on(
                rfd::AsyncFileDialog::new()
                    .set_title(format!("Import {}", kind.noun()))
                    .add_filter(format!("Lambda {}", kind.noun()), kind.extensions())
                    .pick_file(),
            );
            let Some(file) = picked else {
                return FileAnswer::Cancelled;
            };
            let path: PathBuf = file.path().to_owned();
            match std::fs::read(&path) {
                Ok(bytes) => FileAnswer::Opened {
                    name: file.file_name(),
                    bytes,
                },
                Err(error) => {
                    FileAnswer::Failed(format!("{} cannot be read: {error}", path.display()))
                }
            }
        });
    }

    fn save(&mut self, kind: FileKind, name: &str, bytes: Vec<u8>) {
        let name = name.to_owned();
        self.run(move || {
            let picked = pollster::block_on(
                rfd::AsyncFileDialog::new()
                    .set_title(format!("Export {}", kind.noun()))
                    .add_filter(format!("Lambda {}", kind.noun()), kind.extensions())
                    .set_file_name(name)
                    .save_file(),
            );
            let Some(file) = picked else {
                return FileAnswer::Cancelled;
            };
            let path: PathBuf = file.path().to_owned();
            match std::fs::write(&path, bytes) {
                Ok(()) => FileAnswer::Saved(path.display().to_string()),
                Err(error) => {
                    FileAnswer::Failed(format!("{} cannot be written: {error}", path.display()))
                }
            }
        });
    }

    fn transfers(&self) -> bool {
        true
    }

    fn create(&mut self, name: &str, size: u64) {
        let name = name.to_owned();
        self.transfer(move |steps, send| {
            let picked = pollster::block_on(
                rfd::AsyncFileDialog::new()
                    .set_title("Download a recording")
                    .set_file_name(name)
                    .save_file(),
            );
            let Some(picked) = picked else {
                return send(TransferAnswer::Cancelled);
            };
            let path: PathBuf = picked.path().to_owned();
            let mut file = match File::create(&path) {
                Ok(file) => file,
                Err(error) => {
                    return send(TransferAnswer::Failed(format!(
                        "{} cannot be written: {error}",
                        path.display()
                    )));
                }
            };
            send(TransferAnswer::Ready);
            let mut written = 0;
            // A closed channel is a cancel: the part file goes.
            while let Ok(step) = steps.recv() {
                let Step::Append(bytes) = step else { continue };
                written += bytes.len() as u64;
                let done = file.write_all(&bytes).and_then(|()| {
                    if written >= size {
                        file.sync_all()
                    } else {
                        Ok(())
                    }
                });
                match done {
                    Err(error) => {
                        send(TransferAnswer::Failed(format!(
                            "{} cannot be written: {error}",
                            path.display()
                        )));
                        break;
                    }
                    Ok(()) if written >= size => {
                        return send(TransferAnswer::Saved(path.display().to_string()));
                    }
                    Ok(()) => {}
                }
            }
            drop(file);
            let _ = std::fs::remove_file(&path);
        });
    }

    fn append(&mut self, bytes: Vec<u8>) {
        self.step(Step::Append(bytes));
    }

    fn choose(&mut self, extensions: &[&str]) {
        let extensions: Vec<String> = extensions.iter().map(|ext| (*ext).to_owned()).collect();
        self.transfer(move |steps, send| {
            let picked = pollster::block_on(
                rfd::AsyncFileDialog::new()
                    .set_title("Upload a file to the recordings")
                    .add_filter("Audio", &extensions)
                    .pick_file(),
            );
            let Some(picked) = picked else {
                return send(TransferAnswer::Cancelled);
            };
            let path: PathBuf = picked.path().to_owned();
            let opened = File::open(&path).and_then(|file| Ok((file.metadata()?.len(), file)));
            let (size, mut file) = match opened {
                Ok(opened) => opened,
                Err(error) => {
                    return send(TransferAnswer::Failed(format!(
                        "{} cannot be read: {error}",
                        path.display()
                    )));
                }
            };
            send(TransferAnswer::Chosen {
                name: picked.file_name(),
                size,
            });
            while let Ok(step) = steps.recv() {
                let Step::Read(offset, len) = step else {
                    continue;
                };
                let mut bytes = Vec::with_capacity(len);
                let read = file
                    .seek(SeekFrom::Start(offset))
                    .and_then(|_| (&mut file).take(len as u64).read_to_end(&mut bytes));
                match read {
                    Ok(_) => send(TransferAnswer::Read(bytes)),
                    Err(error) => {
                        return send(TransferAnswer::Failed(format!(
                            "{} cannot be read: {error}",
                            path.display()
                        )));
                    }
                }
            }
        });
    }

    fn read(&mut self, offset: u64, len: usize) {
        self.step(Step::Read(offset, len));
    }

    fn cancel(&mut self) {
        // The thread sees its steps end and removes a part file.
        self.transfer = None;
    }

    fn poll_transfer(&mut self) -> Option<TransferAnswer> {
        let transfer = self.transfer.as_ref()?;
        match transfer.answers.try_recv() {
            Ok(answer) => Some(answer),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.transfer = None;
                None
            }
        }
    }

    fn poll(&mut self) -> Option<FileAnswer> {
        let answer = match self.answer.as_ref()?.try_recv() {
            Ok(answer) => answer,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => {
                FileAnswer::Failed("The file dialog stopped".to_owned())
            }
        };
        self.answer = None;
        Some(answer)
    }
}
