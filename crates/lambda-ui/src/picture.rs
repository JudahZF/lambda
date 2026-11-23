//! The picture of a streamed plug-in editor, or of the screen of the host's
//! Windows plug-in VM ([`Shown`]), as the UI keeps it: one RGBA framebuffer
//! per window (the editor and its pop-ups; the VM screen is one window),
//! built from the engine's pictures ([`lambda_protocol::Picture`]).
//!
//! A window that is new, or has a new size, starts black; each rectangle
//! is raw DEFLATE of RGB rows. The picture counts its changes
//! ([`EditorPicture::version`]) and keeps the latest changed rectangles of
//! each window, so the page uploads only those to its texture.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};

use lambda_model::FxId;
use lambda_protocol::{
    EditorInput, HostRequest, Picture, PictureWindow, PluginRequest, Request, ScreenRequest,
};

/// Monotonic ID for each new [`EditorPicture`] stream so cached textures
/// never reuse pixels from an earlier stream whose version counter was higher.
static NEXT_STREAM: AtomicU64 = AtomicU64::new(1);

/// What a picture shows. Each has its own requests on the engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Shown {
    /// The streamed editor of a plug-in instance.
    Editor(FxId),
    /// The screen of the host's Windows plug-in VM.
    VmScreen,
}

impl Shown {
    /// What `picture` shows.
    pub fn of(picture: &Picture) -> Self {
        picture.fx.map_or(Self::VmScreen, Self::Editor)
    }

    /// The request for the next picture; `full` asks for every pixel.
    pub fn picture(self, full: bool) -> Request {
        match self {
            Self::Editor(fx) => Request::Plugin(PluginRequest::Picture { fx, full }),
            Self::VmScreen => Request::Host(HostRequest::VmScreen(ScreenRequest::Picture { full })),
        }
    }

    /// The request that ends the pictures.
    pub fn stop(self) -> Request {
        match self {
            Self::Editor(_) => Request::Plugin(PluginRequest::StopPicture),
            Self::VmScreen => Request::Host(HostRequest::VmScreen(ScreenRequest::StopPicture)),
        }
    }

    /// The request that sends `input`.
    pub fn input(self, input: EditorInput) -> Request {
        match self {
            Self::Editor(fx) => Request::Plugin(PluginRequest::Input(fx, input)),
            Self::VmScreen => Request::Host(HostRequest::VmScreen(ScreenRequest::Input(input))),
        }
    }
}

/// The changed rectangles that a window keeps for uploads. Older changes
/// make a texture upload the whole window.
const CHANGES: usize = 64;

/// A changed rectangle of a window: `x`, `y`, width and height in pixels.
pub type Area = (u16, u16, u16, u16);

/// One window of the picture and its pixels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowPixels {
    /// Where the window is, relative to the editor window.
    pub window: PictureWindow,
    /// RGBA rows, `width × 4` bytes each.
    pub rgba: Vec<u8>,
    /// The version at which the window started (new, or a new size), or
    /// of the newest change that [`WindowPixels::changes`] no longer
    /// holds. A texture older than it uploads the whole window.
    pub since: u64,
    /// The latest changes and their versions, oldest first.
    pub changes: VecDeque<(u64, Area)>,
}

impl WindowPixels {
    /// The areas to upload to a texture that has the pixels of `seen`:
    /// `None` for the whole window.
    pub fn changed_since(&self, seen: u64) -> Option<Vec<Area>> {
        (seen >= self.since).then(|| {
            (self.changes.iter())
                .filter(|(version, _)| *version > seen)
                .map(|(_, area)| *area)
                .collect()
        })
    }
}

/// The picture of the editor of one plug-in instance, or of the VM screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditorPicture {
    /// What it shows.
    pub shown: Shown,
    /// Unique stream generation, incremented whenever a new picture starts.
    pub stream: u64,
    /// The editor window first, then its pop-ups, bottom to top. Empty
    /// until the first picture.
    pub windows: Vec<WindowPixels>,
    /// True if this client holds the window and may send input.
    pub control: bool,
    /// Counts the pictures that changed pixels.
    pub version: u64,
    /// True when a picture did not decode: the next request asks for every
    /// pixel.
    pub broken: bool,
}

impl EditorPicture {
    /// An empty picture of `shown`.
    pub fn new(shown: Shown) -> Self {
        Self {
            shown,
            stream: NEXT_STREAM.fetch_add(1, Ordering::Relaxed),
            windows: Vec::new(),
            control: false,
            version: 0,
            broken: false,
        }
    }

    /// Takes one picture from the engine.
    pub fn apply(&mut self, picture: &Picture) {
        self.control = picture.control;
        self.version += 1;
        let version = self.version;
        let mut old = std::mem::take(&mut self.windows);
        for window in &picture.windows {
            let pixels = match old.iter().position(|kept| kept.window.id == window.id) {
                Some(index)
                    if (old[index].window.width, old[index].window.height)
                        == (window.width, window.height) =>
                {
                    let mut kept = old.swap_remove(index);
                    kept.window = *window;
                    kept
                }
                _ => WindowPixels {
                    window: *window,
                    rgba: [0, 0, 0, 255]
                        .repeat(usize::from(window.width) * usize::from(window.height)),
                    since: version,
                    changes: VecDeque::new(),
                },
            };
            self.windows.push(pixels);
        }
        for rect in &picture.rects {
            let Some(window) = self.windows.iter_mut().find(|w| w.window.id == rect.window) else {
                continue;
            };
            if !paint(window, rect, version) {
                self.broken = true;
            }
        }
    }

    /// The editor window, once a picture has it.
    pub fn editor(&self) -> Option<&WindowPixels> {
        self.windows.first()
    }
}

/// Paints one rectangle into `window` at `version`; false if it does not
/// fit or decode.
fn paint(window: &mut WindowPixels, rect: &lambda_protocol::PictureRect, version: u64) -> bool {
    let (width, height) = (usize::from(rect.width), usize::from(rect.height));
    let inside = u32::from(rect.x) + u32::from(rect.width) <= u32::from(window.window.width)
        && u32::from(rect.y) + u32::from(rect.height) <= u32::from(window.window.height);
    let Ok(rgb) =
        miniz_oxide::inflate::decompress_to_vec_with_limit(&rect.pixels, width * height * 3)
    else {
        return false;
    };
    if !inside || rgb.len() != width * height * 3 || width == 0 {
        return false;
    }
    let stride = usize::from(window.window.width) * 4;
    for (row, source) in rgb.chunks_exact(width * 3).enumerate() {
        let start = (usize::from(rect.y) + row) * stride + usize::from(rect.x) * 4;
        for (target, pixel) in
            (window.rgba[start..start + width * 4].chunks_exact_mut(4)).zip(source.chunks_exact(3))
        {
            target.copy_from_slice(&[pixel[0], pixel[1], pixel[2], 255]);
        }
    }
    if window.changes.len() == CHANGES
        && let Some((dropped, _)) = window.changes.pop_front()
    {
        window.since = window.since.max(dropped);
    }
    (window.changes).push_back((version, (rect.x, rect.y, rect.width, rect.height)));
    true
}
