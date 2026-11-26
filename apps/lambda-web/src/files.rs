//! The operator's files in a browser, for show and preset export and import: a file
//! input for an import and a download for an export. The browser answers
//! in its event loop; the handlers only store the answer, and
//! [`FileLink::poll`] takes it on the UI frame.
//!
//! Recordings move in parts. An upload reads each part from the chosen
//! file (`Blob.slice`), so its size has no limit. A download collects its
//! parts in memory and saves them at the end, as the export does: the
//! browsers have no common way to stream a download to a file, so a
//! download takes at most [`DOWNLOAD_LIMIT`].

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use lambda_ui::{FileAnswer, FileKind, FileLink, TransferAnswer};
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{Blob, BlobPropertyBag, HtmlAnchorElement, HtmlInputElement, Url};

/// The answer that waits for the UI frame.
type Answer = Rc<RefCell<Option<FileAnswer>>>;

/// The answers of the transfer in parts that wait for the UI frame.
type TransferAnswers = Rc<RefCell<VecDeque<TransferAnswer>>>;

/// The largest download of a recording: the browser holds it in memory
/// until it saves it (512 MiB).
pub const DOWNLOAD_LIMIT: u64 = 512 * 1024 * 1024;

/// An open file input and its handlers. Dropping it detaches them.
struct Picker {
    input: HtmlInputElement,
    _change: Closure<dyn FnMut()>,
    _cancel: Closure<dyn FnMut()>,
}

impl Drop for Picker {
    fn drop(&mut self) {
        self.input.set_onchange(None);
        self.input.set_oncancel(None);
    }
}

/// Browser files for [`FileLink`].
pub struct WebFiles {
    ctx: egui::Context,
    answer: Answer,
    picker: Option<Picker>,
    /// The answers of the transfer in parts.
    transfer: TransferAnswers,
    /// The download that collects its parts: name, size and bytes.
    download: Option<(String, u64, Vec<u8>)>,
    /// The file that an upload reads, once the operator chose it.
    chosen: Rc<RefCell<Option<web_sys::File>>>,
    /// The file input of an upload.
    chooser: Option<Picker>,
}

impl WebFiles {
    /// Browser files that wake the UI of `ctx` when they answer.
    pub fn new(ctx: egui::Context) -> Self {
        Self {
            ctx,
            answer: Rc::new(RefCell::new(None)),
            picker: None,
            transfer: Rc::new(RefCell::new(VecDeque::new())),
            download: None,
            chosen: Rc::new(RefCell::new(None)),
            chooser: None,
        }
    }

    /// Stores a transfer answer and wakes the UI.
    fn answer(&self, answer: TransferAnswer) {
        store_transfer(&self.transfer, &self.ctx, answer);
    }
}

/// Stores `answer` in `slot` and wakes the UI.
fn store_transfer(slot: &TransferAnswers, ctx: &egui::Context, answer: TransferAnswer) {
    slot.borrow_mut().push_back(answer);
    ctx.request_repaint();
}

/// A new file input that takes files of `accept`.
fn file_input(accept: &str) -> Option<HtmlInputElement> {
    let document = web_sys::window().and_then(|window| window.document())?;
    let input: HtmlInputElement = document.create_element("input").ok()?.dyn_into().ok()?;
    input.set_type("file");
    input.set_accept(accept);
    Some(input)
}

/// Starts a browser download of `bytes` as `name`.
fn download(name: &str, bytes: &[u8]) -> Result<(), JsValue> {
    let array = js_sys::Uint8Array::from(bytes);
    let parts = js_sys::Array::of1(&array);
    let options = BlobPropertyBag::new();
    options.set_type("application/octet-stream");
    let blob = Blob::new_with_u8_array_sequence_and_options(&parts, &options)?;
    let url = Url::create_object_url_with_blob(&blob)?;
    let document = web_sys::window()
        .and_then(|window| window.document())
        .ok_or_else(|| JsValue::from_str("no document"))?;
    let anchor: HtmlAnchorElement = document.create_element("a")?.dyn_into()?;
    anchor.set_href(&url);
    anchor.set_download(name);
    anchor.click();
    Url::revoke_object_url(&url)
}

/// Stores `answer` in `slot` and wakes the UI.
fn store(slot: &Answer, ctx: &egui::Context, answer: FileAnswer) {
    *slot.borrow_mut() = Some(answer);
    ctx.request_repaint();
}

/// The text of a JavaScript error.
fn js_text(error: &JsValue) -> String {
    error.as_string().unwrap_or_else(|| format!("{error:?}"))
}

impl FileLink for WebFiles {
    fn open(&mut self, kind: FileKind) {
        let document = web_sys::window().and_then(|window| window.document());
        let input = document
            .and_then(|document| document.create_element("input").ok())
            .and_then(|element| element.dyn_into::<HtmlInputElement>().ok());
        let Some(input) = input else {
            let failed = FileAnswer::Failed("The browser gave no file input".into());
            return store(&self.answer, &self.ctx, failed);
        };
        input.set_type("file");
        let accept: Vec<String> = (kind.extensions().iter())
            .map(|extension| format!(".{extension}"))
            .collect();
        input.set_accept(&accept.join(","));
        let change = {
            let (slot, ctx, input) = (Rc::clone(&self.answer), self.ctx.clone(), input.clone());
            Closure::<dyn FnMut()>::new(move || {
                let Some(file) = input.files().and_then(|files| files.get(0)) else {
                    return store(&slot, &ctx, FileAnswer::Cancelled);
                };
                let (slot, ctx) = (Rc::clone(&slot), ctx.clone());
                wasm_bindgen_futures::spawn_local(async move {
                    let read = wasm_bindgen_futures::JsFuture::from(file.array_buffer()).await;
                    let answer = match read {
                        Ok(buffer) => FileAnswer::Opened {
                            name: file.name(),
                            bytes: js_sys::Uint8Array::new(&buffer).to_vec(),
                        },
                        Err(error) => FileAnswer::Failed(format!(
                            "{} cannot be read: {}",
                            file.name(),
                            js_text(&error)
                        )),
                    };
                    store(&slot, &ctx, answer);
                });
            })
        };
        let cancel = {
            let (slot, ctx) = (Rc::clone(&self.answer), self.ctx.clone());
            Closure::<dyn FnMut()>::new(move || store(&slot, &ctx, FileAnswer::Cancelled))
        };
        input.set_onchange(Some(change.as_ref().unchecked_ref()));
        input.set_oncancel(Some(cancel.as_ref().unchecked_ref()));
        input.click();
        self.picker = Some(Picker {
            input,
            _change: change,
            _cancel: cancel,
        });
    }

    fn save(&mut self, _: FileKind, name: &str, bytes: Vec<u8>) {
        let saved = download(name, &bytes);
        let answer = match saved {
            Ok(()) => FileAnswer::Saved(format!("{name} in the browser's downloads")),
            Err(error) => {
                FileAnswer::Failed(format!("The download did not start: {}", js_text(&error)))
            }
        };
        store(&self.answer, &self.ctx, answer);
    }

    fn transfers(&self) -> bool {
        true
    }

    fn create_limit(&self) -> Option<u64> {
        Some(DOWNLOAD_LIMIT)
    }

    fn create(&mut self, name: &str, size: u64) {
        self.transfer.borrow_mut().clear();
        if size > DOWNLOAD_LIMIT {
            self.download = None;
            return self.answer(TransferAnswer::Failed(format!(
                "A browser holds a download in memory: {name} is {} MiB, and the most is {} MiB",
                size / (1024 * 1024),
                DOWNLOAD_LIMIT / (1024 * 1024)
            )));
        }
        let capacity = usize::try_from(size).unwrap_or(0);
        self.download = Some((name.to_owned(), size, Vec::with_capacity(capacity)));
        self.answer(TransferAnswer::Ready);
    }

    fn append(&mut self, bytes: Vec<u8>) {
        let Some((name, size, held)) = &mut self.download else {
            return;
        };
        held.extend_from_slice(&bytes);
        if (held.len() as u64) < *size {
            return;
        }
        let answer = match download(name, held) {
            Ok(()) => TransferAnswer::Saved(format!("{name} in the browser's downloads")),
            Err(error) => {
                TransferAnswer::Failed(format!("The download did not start: {}", js_text(&error)))
            }
        };
        self.download = None;
        self.answer(answer);
    }

    fn choose(&mut self, extensions: &[&str]) {
        self.transfer.borrow_mut().clear();
        let accept: Vec<String> = extensions.iter().map(|ext| format!(".{ext}")).collect();
        let Some(input) = file_input(&accept.join(",")) else {
            return self.answer(TransferAnswer::Failed(
                "The browser gave no file input".into(),
            ));
        };
        let change = {
            let (slot, ctx, input, chosen) = (
                Rc::clone(&self.transfer),
                self.ctx.clone(),
                input.clone(),
                Rc::clone(&self.chosen),
            );
            Closure::<dyn FnMut()>::new(move || {
                let answer = match input.files().and_then(|files| files.get(0)) {
                    Some(file) => {
                        #[allow(
                            clippy::cast_possible_truncation,
                            clippy::cast_sign_loss,
                            reason = "a file size in bytes"
                        )]
                        let size = file.size() as u64;
                        let name = file.name();
                        *chosen.borrow_mut() = Some(file);
                        TransferAnswer::Chosen { name, size }
                    }
                    None => TransferAnswer::Cancelled,
                };
                store_transfer(&slot, &ctx, answer);
            })
        };
        let cancel = {
            let (slot, ctx) = (Rc::clone(&self.transfer), self.ctx.clone());
            Closure::<dyn FnMut()>::new(move || {
                store_transfer(&slot, &ctx, TransferAnswer::Cancelled);
            })
        };
        input.set_onchange(Some(change.as_ref().unchecked_ref()));
        input.set_oncancel(Some(cancel.as_ref().unchecked_ref()));
        input.click();
        self.chooser = Some(Picker {
            input,
            _change: change,
            _cancel: cancel,
        });
    }

    #[allow(clippy::cast_precision_loss, reason = "offsets below 2^53")]
    fn read(&mut self, offset: u64, len: usize) {
        let Some(file) = self.chosen.borrow().clone() else {
            return self.answer(TransferAnswer::Failed("No file is chosen".into()));
        };
        let start = offset as f64;
        let part = match file.slice_with_f64_and_f64(start, start + len as f64) {
            Ok(part) => part,
            Err(error) => return self.answer(TransferAnswer::Failed(js_text(&error))),
        };
        let (slot, ctx) = (Rc::clone(&self.transfer), self.ctx.clone());
        wasm_bindgen_futures::spawn_local(async move {
            let read = wasm_bindgen_futures::JsFuture::from(part.array_buffer()).await;
            let answer = match read {
                Ok(buffer) => TransferAnswer::Read(js_sys::Uint8Array::new(&buffer).to_vec()),
                Err(error) => TransferAnswer::Failed(format!(
                    "{} cannot be read: {}",
                    file.name(),
                    js_text(&error)
                )),
            };
            store_transfer(&slot, &ctx, answer);
        });
    }

    fn cancel(&mut self) {
        self.download = None;
        self.chosen.borrow_mut().take();
        self.chooser = None;
        self.transfer.borrow_mut().clear();
    }

    fn poll_transfer(&mut self) -> Option<TransferAnswer> {
        self.transfer.borrow_mut().pop_front()
    }

    fn poll(&mut self) -> Option<FileAnswer> {
        let answer = self.answer.borrow_mut().take()?;
        self.picker = None;
        Some(answer)
    }
}
