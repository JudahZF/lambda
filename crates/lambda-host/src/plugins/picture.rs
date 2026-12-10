//! The pictures of streamed editor windows for each client: which pixels a
//! client has not seen, and their encoding. Pure logic for the relays: the
//! streamed editors ([`super::stream`]) and the VM screen
//! (`super::vm::screen`), which is one window.
//!
//! - **Ages.** Each window is a grid of [`TILE`] × [`TILE`] tiles. Each
//!   tile holds the sequence number of its last change ([`Screen::changed`]).
//! - **A client** ([`Viewer`]) holds, per window, the sequence that it saw
//!   and the tiles that it is owed. Its next picture has the tiles that
//!   changed after that sequence and the owed tiles, so a slow client gets
//!   the latest pixels of each tile once, never a queue of frames. A window
//!   that is new to it, or has a new size, or a `full` ask, gets every tile.
//! - **Bounds.** A picture holds at most a byte budget of pixel data. The
//!   tiles that do not fit are owed, and the next picture has them.
//! - **Encoding.** A run of changed tiles in one tile row is one rectangle:
//!   its pixels as RGB rows, compressed with raw DEFLATE at level 1.
//! - **Pace.** A client has one picture request at a time ([`Watch`]). It
//!   gets its answer when something changed for it, at most every
//!   [`PICTURE_INTERVAL`] or the interval that its relay sets
//!   ([`Watch::every`]).

use std::collections::{BTreeSet, HashMap};
use std::time::{Duration, Instant};

use lambda_model::FxId;
use lambda_protocol::{MAX_PICTURE_BYTES, Picture, PictureRect, PictureWindow, RequestId};

/// The least time between two pictures for one client, by default: 40 a
/// second, above the 30 a second that a page needs, so a client that asks
/// again at once gets at least 30.
pub(super) const PICTURE_INTERVAL: Duration = Duration::from_millis(25);

/// The tile edge, in pixels: the streamer's tile size.
pub(super) const TILE: u16 = 64;

/// The most tiles in one rectangle: 1024 pixels wide.
const RUN: usize = 16;

/// The DEFLATE level: the fastest, for the frame rate.
const LEVEL: u8 = 1;

/// The tile ages of one window.
#[derive(Debug)]
struct Ages {
    width: u16,
    height: u16,
    columns: usize,
    tiles: Vec<u64>,
}

impl Ages {
    fn new(width: u16, height: u16, seq: u64) -> Self {
        let columns = usize::from(width.div_ceil(TILE));
        let rows = usize::from(height.div_ceil(TILE));
        Self {
            width,
            height,
            columns,
            tiles: vec![seq; columns * rows],
        }
    }

    /// The pixel rectangle of tile `index`, clipped to the window.
    fn rect(&self, index: usize) -> (u16, u16, u16, u16) {
        let column = u16::try_from(index % self.columns).unwrap_or(u16::MAX);
        let row = u16::try_from(index / self.columns).unwrap_or(u16::MAX);
        let (x, y) = (column * TILE, row * TILE);
        (x, y, TILE.min(self.width - x), TILE.min(self.height - y))
    }
}

/// The tile ages of every streamed window, by window ID.
#[derive(Debug, Default)]
pub(super) struct Screen {
    seq: u64,
    windows: HashMap<u32, Ages>,
}

impl Screen {
    /// Pixels of window `id` (now `width` × `height`) changed in `rects`
    /// (`x`, `y`, width, height). A new size changes every tile.
    pub(super) fn changed(
        &mut self,
        id: u32,
        width: u16,
        height: u16,
        rects: impl IntoIterator<Item = (u16, u16, u16, u16)>,
    ) {
        self.seq += 1;
        let seq = self.seq;
        let ages = self
            .windows
            .entry(id)
            .or_insert_with(|| Ages::new(width, height, seq));
        if (ages.width, ages.height) != (width, height) {
            *ages = Ages::new(width, height, seq);
            return;
        }
        for (x, y, w, h) in rects {
            if w == 0 || h == 0 || x >= width || y >= height {
                continue;
            }
            let (right, bottom) = ((x + w).min(width), (y + h).min(height));
            for row in usize::from(y / TILE)..usize::from(bottom.div_ceil(TILE)) {
                for column in usize::from(x / TILE)..usize::from(right.div_ceil(TILE)) {
                    ages.tiles[row * ages.columns + column] = seq;
                }
            }
        }
    }

    /// Window `id` is gone.
    pub(super) fn closed(&mut self, id: u32) {
        self.windows.remove(&id);
    }

    /// True once pixels of window `id` came.
    pub(super) fn has(&self, id: u32) -> bool {
        self.windows.contains_key(&id)
    }
}

/// One window of a picture: where it is and its pixels, RGBA rows of
/// `width × 4` bytes.
pub(super) struct Layer<'a> {
    pub(super) window: PictureWindow,
    pub(super) rgba: &'a [u8],
}

/// What one client saw of one window.
#[derive(Debug)]
struct Seen {
    width: u16,
    height: u16,
    seq: u64,
    owed: BTreeSet<usize>,
}

/// What one client saw of the editor of one plug-in instance, or of the VM
/// screen (no instance).
#[derive(Debug)]
pub(super) struct Viewer {
    pub(super) fx: Option<FxId>,
    seen: HashMap<u32, Seen>,
    /// The windows and the control flag of the last picture.
    known: Option<(Vec<PictureWindow>, bool)>,
}

impl Viewer {
    pub(super) fn new(fx: Option<FxId>) -> Self {
        Self {
            fx,
            seen: HashMap::new(),
            known: None,
        }
    }

    /// The next picture of `layers` (the editor first, then its pop-ups) for
    /// this client: the windows, and the tiles that it has not seen, in at
    /// most `budget` bytes of pixel data (at least one rectangle). `full`
    /// sends every tile. `None` when nothing changed for it.
    pub(super) fn picture(
        &mut self,
        screen: &Screen,
        layers: &[Layer<'_>],
        full: bool,
        control: bool,
        budget: usize,
    ) -> Option<Picture> {
        self.seen
            .retain(|id, _| layers.iter().any(|layer| layer.window.id == *id));
        let windows: Vec<PictureWindow> = layers.iter().map(|layer| layer.window).collect();
        let changed = self.known.as_ref() != Some(&(windows.clone(), control));
        let mut rects = Vec::new();
        let mut spent = 0;
        for layer in layers {
            let window = layer.window;
            let Some(ages) = screen.windows.get(&window.id) else {
                continue;
            };
            if (ages.width, ages.height) != (window.width, window.height)
                || layer.rgba.len() != usize::from(window.width) * usize::from(window.height) * 4
            {
                continue;
            }
            let seen = self.seen.entry(window.id).or_insert_with(|| Seen {
                width: 0,
                height: 0,
                seq: 0,
                owed: BTreeSet::new(),
            });
            if full || (seen.width, seen.height) != (window.width, window.height) {
                *seen = Seen {
                    width: window.width,
                    height: window.height,
                    seq: 0,
                    owed: (0..ages.tiles.len()).collect(),
                };
            }
            let mut tiles = std::mem::take(&mut seen.owed);
            tiles.extend(
                (ages.tiles.iter().enumerate())
                    .filter_map(|(index, age)| (*age > seen.seq).then_some(index)),
            );
            seen.seq = screen.seq;
            let mut tiles = tiles.into_iter().peekable();
            while let Some(first) = tiles.next() {
                let mut last = first;
                while last - first + 1 < RUN
                    && last % ages.columns + 1 < ages.columns
                    && tiles.next_if_eq(&(last + 1)).is_some()
                {
                    last += 1;
                }
                if spent >= budget && !rects.is_empty() {
                    seen.owed.extend(first..=last);
                    seen.owed.extend(tiles.by_ref());
                    break;
                }
                let rect = encode(ages, layer, first, last);
                spent += rect.pixels.len();
                rects.push(rect);
            }
        }
        if rects.is_empty() && !changed {
            return None;
        }
        self.known = Some((windows.clone(), control));
        Some(Picture {
            fx: self.fx,
            windows,
            rects,
            control,
        })
    }

    /// True if a picture would have something for this client now.
    pub(super) fn waits(&self, screen: &Screen, layers: &[Layer<'_>], control: bool) -> bool {
        let windows: Vec<PictureWindow> = layers.iter().map(|layer| layer.window).collect();
        self.known.as_ref() != Some(&(windows, control))
            || layers.iter().any(|layer| {
                let (Some(ages), Some(seen)) = (
                    screen.windows.get(&layer.window.id),
                    self.seen.get(&layer.window.id),
                ) else {
                    return screen.windows.contains_key(&layer.window.id);
                };
                !seen.owed.is_empty()
                    || (seen.width, seen.height) != (ages.width, ages.height)
                    || ages.tiles.iter().any(|age| *age > seen.seq)
            })
    }
}

/// One client's pictures: what it saw, and its picture request that waits.
#[derive(Debug)]
pub(super) struct Watch {
    pub(super) viewer: Viewer,
    /// The picture request that waits, and whether it asks for every pixel.
    asked: Option<(RequestId, bool)>,
    /// When the client got its last picture.
    sent: Option<Instant>,
    /// The least time between two pictures.
    interval: Duration,
}

/// What [`Watch::poll`] found for a client.
#[derive(Debug)]
pub(super) enum Poll {
    /// No request waits, or nothing changed for the client.
    Idle,
    /// Something changed, and the next picture is due after this time.
    Wait(Duration),
    /// The answer to the request that waited.
    Ready(RequestId, Picture),
}

impl Watch {
    pub(super) fn new(fx: Option<FxId>) -> Self {
        Self {
            viewer: Viewer::new(fx),
            asked: None,
            sent: None,
            interval: PICTURE_INTERVAL,
        }
    }

    /// The same, with at least `interval` between two pictures.
    pub(super) fn every(self, interval: Duration) -> Self {
        Self { interval, ..self }
    }

    /// The picture request that waits.
    pub(super) fn asked(&self) -> Option<RequestId> {
        self.asked.map(|(id, _)| id)
    }

    /// A new picture request. Returns the request that waited: the relay
    /// answers it with `Done`.
    pub(super) fn ask(&mut self, id: RequestId, full: bool) -> Option<RequestId> {
        self.asked.replace((id, full)).map(|(earlier, _)| earlier)
    }

    /// The request does not wait any more: the relay answered it.
    pub(super) fn answered(&mut self) -> Option<RequestId> {
        self.asked.take().map(|(id, _)| id)
    }

    /// The picture of `layers` for the request that waits, when something
    /// changed for the client and a picture is due at `now`.
    pub(super) fn poll(
        &mut self,
        screen: &Screen,
        layers: &[Layer<'_>],
        control: bool,
        now: Instant,
    ) -> Poll {
        let Some((id, full)) = self.asked else {
            return Poll::Idle;
        };
        if !full && !self.viewer.waits(screen, layers, control) {
            return Poll::Idle;
        }
        let due = self.sent.map_or(now, |sent| sent + self.interval);
        if due > now {
            return Poll::Wait(due - now);
        }
        let Some(picture) = (self.viewer).picture(screen, layers, full, control, MAX_PICTURE_BYTES)
        else {
            return Poll::Idle;
        };
        self.asked = None;
        self.sent = Some(now);
        Poll::Ready(id, picture)
    }
}

/// The rectangle of tiles `first..=last` (one tile row) of `layer`.
fn encode(ages: &Ages, layer: &Layer<'_>, first: usize, last: usize) -> PictureRect {
    let (x, y, _, height) = ages.rect(first);
    let (end_x, _, end_width, _) = ages.rect(last);
    let width = end_x + end_width - x;
    let stride = usize::from(layer.window.width) * 4;
    let mut rgb = Vec::with_capacity(usize::from(width) * usize::from(height) * 3);
    for row in usize::from(y)..usize::from(y + height) {
        let start = row * stride + usize::from(x) * 4;
        for pixel in layer.rgba[start..start + usize::from(width) * 4].chunks_exact(4) {
            rgb.extend_from_slice(&pixel[..3]);
        }
    }
    PictureRect {
        window: layer.window.id,
        x,
        y,
        width,
        height,
        pixels: miniz_oxide::deflate::compress_to_vec(&rgb, LEVEL),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FX: FxId = FxId(uuid::Uuid::from_u128(5));

    fn window(width: u16, height: u16) -> PictureWindow {
        PictureWindow {
            id: 7,
            x: 0,
            y: 0,
            width,
            height,
        }
    }

    /// A window's pixels with some noise, so the encoding does not shrink
    /// them to nothing.
    fn pixels(width: u16, height: u16) -> Vec<u8> {
        (0..usize::from(width) * usize::from(height) * 4)
            .map(|index| u8::try_from((index * 7919) % 251).unwrap_or(0))
            .collect()
    }

    fn area(picture: &Picture) -> usize {
        (picture.rects.iter())
            .map(|rect| usize::from(rect.width) * usize::from(rect.height))
            .sum()
    }

    /// Spec: the first picture covers the window; then a client gets only
    /// the tiles that changed, and nothing when nothing changed. The pixels
    /// decode to the window's RGB.
    #[test]
    fn a_full_picture_first_then_only_changed_tiles() {
        let (width, height) = (200, 130);
        let rgba = pixels(width, height);
        let layers = [Layer {
            window: window(width, height),
            rgba: &rgba,
        }];
        let mut screen = Screen::default();
        screen.changed(7, width, height, []);
        let mut viewer = Viewer::new(Some(FX));
        let first = viewer
            .picture(&screen, &layers, false, true, usize::MAX)
            .expect("the first picture");
        assert_eq!(area(&first), 200 * 130, "every pixel once");
        assert!(first.control);
        let row = &first.rects[0];
        assert_eq!((row.x, row.y, row.width, row.height), (0, 0, 200, 64));
        let rgb = miniz_oxide::inflate::decompress_to_vec(&row.pixels).expect("DEFLATE");
        assert_eq!(
            &rgb[..6],
            &[rgba[0], rgba[1], rgba[2], rgba[4], rgba[5], rgba[6]]
        );
        assert!(
            viewer
                .picture(&screen, &layers, false, true, usize::MAX)
                .is_none()
        );
        assert!(!viewer.waits(&screen, &layers, true));
        screen.changed(7, width, height, [(70, 70, 2, 2)]);
        assert!(viewer.waits(&screen, &layers, true));
        let change = viewer
            .picture(&screen, &layers, false, true, usize::MAX)
            .expect("a change");
        assert_eq!(change.rects.len(), 1);
        let rect = &change.rects[0];
        assert_eq!((rect.x, rect.y, rect.width, rect.height), (64, 64, 64, 64));
        let full = viewer
            .picture(&screen, &layers, true, true, usize::MAX)
            .expect("a full ask");
        assert_eq!(area(&full), 200 * 130);
    }

    /// Spec: a slow client that asks after many changes gets each changed
    /// tile once, with its latest pixels, not one picture per change; and
    /// a picture over the byte budget leaves the rest for the next one.
    #[test]
    fn a_slow_client_gets_the_latest_tiles_once_within_the_budget() {
        let (width, height) = (512, 256);
        let rgba = pixels(width, height);
        let layers = [Layer {
            window: window(width, height),
            rgba: &rgba,
        }];
        let mut screen = Screen::default();
        screen.changed(7, width, height, []);
        let mut fast = Viewer::new(Some(FX));
        let mut slow = Viewer::new(Some(FX));
        fast.picture(&screen, &layers, false, false, usize::MAX);
        slow.picture(&screen, &layers, false, false, usize::MAX);
        for _ in 0..50 {
            screen.changed(7, width, height, [(0, 0, 10, 10)]);
            fast.picture(&screen, &layers, false, false, usize::MAX);
        }
        screen.changed(7, width, height, [(300, 200, 10, 10)]);
        let late = slow
            .picture(&screen, &layers, false, false, usize::MAX)
            .expect("the changes");
        assert_eq!(late.rects.len(), 2, "two tiles, once each");
        screen.changed(7, width, height, [(0, 0, width, height)]);
        let one_row = fast
            .picture(&screen, &layers, false, false, 1)
            .expect("a part");
        assert_eq!(area(&one_row), 512 * 64, "one rectangle over the budget");
        let mut rest = 0;
        while let Some(part) = fast.picture(&screen, &layers, false, false, 1) {
            rest += area(&part);
        }
        assert_eq!(rest, 512 * 192, "the owed tiles follow");
    }

    /// Spec: a new size, a new pop-up and a pop-up that closes each make a
    /// picture; a new window comes whole.
    #[test]
    fn window_changes_make_a_picture() {
        let rgba = pixels(100, 100);
        let menu_rgba = pixels(40, 30);
        let mut screen = Screen::default();
        screen.changed(7, 100, 100, []);
        let mut viewer = Viewer::new(Some(FX));
        let editor = Layer {
            window: window(100, 100),
            rgba: &rgba,
        };
        viewer.picture(&screen, &[editor], false, false, usize::MAX);
        screen.changed(9, 40, 30, []);
        let menu = PictureWindow {
            id: 9,
            x: 50,
            y: 90,
            width: 40,
            height: 30,
        };
        let layers = [
            Layer {
                window: window(100, 100),
                rgba: &rgba,
            },
            Layer {
                window: menu,
                rgba: &menu_rgba,
            },
        ];
        let opened = viewer
            .picture(&screen, &layers, false, false, usize::MAX)
            .expect("the pop-up");
        assert_eq!(opened.windows, [window(100, 100), menu]);
        assert!(opened.rects.iter().all(|rect| rect.window == 9));
        assert_eq!(area(&opened), 40 * 30);
        let editor = Layer {
            window: window(100, 100),
            rgba: &rgba,
        };
        let closed = viewer
            .picture(&screen, &[editor], false, false, usize::MAX)
            .expect("the pop-up closed");
        assert_eq!((closed.windows.len(), closed.rects.len()), (1, 0));
        let small = pixels(80, 60);
        screen.changed(7, 80, 60, []);
        let resized = viewer
            .picture(
                &screen,
                &[Layer {
                    window: window(80, 60),
                    rgba: &small,
                }],
                false,
                false,
                usize::MAX,
            )
            .expect("a new size");
        assert_eq!(area(&resized), 80 * 60);
    }
}
