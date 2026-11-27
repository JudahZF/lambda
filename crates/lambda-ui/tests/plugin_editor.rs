//! The streamed plug-in editor in the plug-in page, against the fake
//! engine: the picture from the engine's pictures, input in window pixels,
//! the card that opens and closes the editor, the picture that fits the
//! card, and the touch-and-slide fader. Also the screen of the Windows
//! plug-in VM in Setup, which is the same picture.

mod support;

use egui::{Pos2, Rect, Vec2};
use lambda_model::{FxId, FxInstance, PluginParamId, Show, StripRef, Width};
use lambda_protocol::{
    ClockReport, EditorButton, EditorInput, EditorMode, EditorState, FxMeters, HostReport,
    HostRequest, InputReport, MeterFrame, ParamText, PluginLive, PluginRequest, ScreenRequest,
    VmReport, VmState,
};
use lambda_ui::fake::fake_plugins;
use lambda_ui::picture::Shown;
use lambda_ui::{FakeLink, Screen};
use support::harness::{Harness, Painted, contains, find, shows};
use support::{VOX, demo_show};

/// The editor window's size in pixels: wider than the page, so the page
/// scales it down.
const WINDOW: (u16, u16) = (1600, 400);

/// The demo show with Glue Compressor in insert 2 of Vox.
fn plugin_show() -> (Show, FxId) {
    let mut show = demo_show();
    let (plugin, _) = fake_plugins().remove(0);
    let fx = FxInstance::plugin(FxId::generate(), Width::Mono, plugin);
    let id = fx.id;
    show.channels[1].inserts[1] = Some(id);
    show.fx.push(fx);
    (show, id)
}

/// The engine's live state of `fx`: its window and the touched parameter.
fn live(fake: &FakeLink, fx: FxId, editor: EditorState, touched: Option<u32>) {
    fake.send_meters(MeterFrame {
        fx: vec![FxMeters {
            fx,
            input: vec![-20.0],
            output: vec![-20.0],
            values: vec![],
            plugin: Some(PluginLive {
                editor,
                texts: vec![ParamText {
                    id: PluginParamId(1),
                    value: 0.5,
                    text: "-12.0".into(),
                }],
                params: false,
                touched: touched.map(PluginParamId),
                unread: Vec::new(),
                refused: None,
            }),
        }],
        ..MeterFrame::default()
    });
}

/// A fake engine that streams editors, with the open editor of the
/// plug-in, and the Strip screen at its insert.
fn streamed() -> (FakeLink, FxId, Harness) {
    let (show, id) = plugin_show();
    let fake = FakeLink::new(show);
    fake.set_editors(Some(EditorMode::Stream));
    fake.set_window(id, WINDOW.0, WINDOW.1, [200, 40, 10]);
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.app.view_mut().select(StripRef::Channel(VOX));
    ui.app.view_mut().insert = Some(1);
    ui.open(Screen::Strip);
    live(&fake, id, EditorState::Open, None);
    ui.frames(4);
    (fake, id, ui)
}

/// The rectangle of the editor's picture: the largest image painted.
fn picture(ui: &Harness) -> Rect {
    (ui.images.iter())
        .map(|(_, rect)| *rect)
        .max_by(|a, b| a.area().total_cmp(&b.area()))
        .expect("the picture is painted")
}

/// Spec: the page draws the editor from the engine's pictures, scaled down
/// to fit and never stretched; a click on it sends the press and the
/// release at the window pixel under the pointer. A click beside it sends
/// nothing.
#[test]
fn the_picture_comes_from_the_engine_and_a_click_maps_to_window_pixels() {
    let (fake, id, mut ui) = streamed();
    let shown = ui.session_picture(Shown::Editor(id));
    assert_eq!(shown, Some((WINDOW.0, WINDOW.1, [200, 40, 10])));
    let rect = picture(&ui);
    let scale = rect.width() / f32::from(WINDOW.0);
    assert!(scale < 1.0, "scaled down to fit: {rect:?}");
    assert!(
        (rect.height() / f32::from(WINDOW.1) - scale).abs() < 0.01,
        "the aspect stays"
    );
    // A painted change reaches the picture.
    fake.paint((0, 0, 8, 8), [1, 2, 3]);
    ui.frames(2);
    assert_eq!(ui.session_pixel(0, 0), Some([1, 2, 3]));
    assert_eq!(ui.session_pixel(9, 0), Some([200, 40, 10]));

    let before = fake.editor_inputs().len();
    ui.click(rect.left_top() + rect.size() * Vec2::new(0.25, 0.5));
    let sent = fake.editor_inputs()[before..].to_vec();
    let presses: Vec<_> = (sent.iter())
        .filter_map(|input| match input {
            EditorInput::Button {
                x,
                y,
                button: EditorButton::Left,
                pressed,
            } => Some((*x, *y, *pressed)),
            _ => None,
        })
        .collect();
    assert_eq!(presses.len(), 2, "press and release: {sent:?}");
    for (x, y, _) in &presses {
        assert!((x - 400).abs() <= 1 && (y - 200).abs() <= 1, "{presses:?}");
    }
    assert!(presses[0].2 && !presses[1].2);

    let before = fake.editor_inputs().len();
    ui.click(Pos2::new(rect.left() - 30.0, rect.top() + 10.0));
    assert_eq!(fake.editor_inputs().len(), before, "beside the picture");
}

/// Spec: a click gives the picture the keys: typed text goes to the
/// plug-in, not to Lambda's shortcuts; Esc takes the keys back, and so
/// does leaving the page.
#[test]
fn the_picture_takes_the_keys_after_a_click() {
    let (fake, _, mut ui) = streamed();
    let rect = picture(&ui);
    ui.click(rect.center());
    ui.type_text("q");
    assert!(
        fake.editor_inputs()
            .contains(&EditorInput::Text("q".into())),
        "{:?}",
        fake.editor_inputs()
    );
    assert!(lambda_ui::screens::plugin::holds_keys(&ui.ctx));
    ui.key(egui::Key::Escape);
    let before = fake.editor_inputs().len();
    ui.type_text("w");
    assert_eq!(fake.editor_inputs().len(), before, "Esc took the keys back");
    assert!(!lambda_ui::screens::plugin::holds_keys(&ui.ctx));

    // A page that goes while the picture has the keys gives them back.
    ui.click(rect.center());
    assert!(lambda_ui::screens::plugin::holds_keys(&ui.ctx));
    ui.open(Screen::Mixer);
    assert!(!lambda_ui::screens::plugin::holds_keys(&ui.ctx));
}

/// Turns the insert menu's "Parameters" over: the card shows the parameter
/// list in place of the editor, or the editor again.
fn toggle_parameters(ui: &mut Harness) -> Vec<Painted> {
    ui.click_text("…");
    ui.click_text("Parameters")
}

/// Spec: the card opens the plug-in's editor when it opens, and closes it
/// when it closes; one client holds an editor. The insert menu's
/// "Parameters" swaps the picture for the parameter list, and "Show the
/// editor" swaps it back. Leaving the page stops the pictures and leaves
/// the window open.
#[test]
fn the_card_opens_and_closes_the_editor_and_the_menu_shows_the_parameters() {
    let (show, id) = plugin_show();
    let fake = FakeLink::new(show);
    fake.set_editors(Some(EditorMode::Stream));
    fake.set_window(id, WINDOW.0, WINDOW.1, [200, 40, 10]);
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.app.view_mut().select(StripRef::Channel(VOX));
    ui.open(Screen::Strip);
    live(&fake, id, EditorState::Closed, None);
    ui.frames(2);
    assert!(
        !fake
            .plugin_requests()
            .contains(&PluginRequest::OpenEditor(id))
    );
    ui.app.view_mut().insert = Some(1);
    ui.frames(2);
    let opens = |fake: &FakeLink| {
        (fake.plugin_requests().iter())
            .filter(|request| **request == PluginRequest::OpenEditor(id))
            .count()
    };
    assert_eq!(opens(&fake), 1, "the card opened the editor");
    live(&fake, id, EditorState::Open, None);
    let painted = ui.frames(4);
    assert!(
        !shows(&painted, "Editor") && !shows(&painted, "Close editor"),
        "no tabs"
    );
    assert!(!ui.images.is_empty(), "the picture");
    assert!(!contains(&painted, "Latency reserve"));

    let painted = toggle_parameters(&mut ui);
    assert!(contains(&painted, "Threshold") && contains(&painted, "Latency reserve"));
    assert!(ui.images.is_empty(), "no picture under the parameters");
    let painted = ui.click_text("Show the editor");
    assert!(!contains(&painted, "Latency reserve"));
    // The picture comes back in the frame after the request.
    ui.frames(1);
    assert!(!ui.images.is_empty(), "the picture again");

    ui.open(Screen::Mixer);
    let requests = fake.plugin_requests();
    assert_eq!(requests.last(), Some(&PluginRequest::StopPicture));
    assert!(!requests.contains(&PluginRequest::CloseEditor(id)));
    ui.open(Screen::Strip);
    assert_eq!(opens(&fake), 1, "the same card: no second open");

    ui.click_text("×");
    assert!(
        fake.plugin_requests()
            .contains(&PluginRequest::CloseEditor(id)),
        "closing the card closes the editor"
    );
}

/// Spec: the editor's picture is never cut and the card never scrolls. A
/// 1200 × 750 window shows at one point per window pixel at 2000 × 1250;
/// at 1600 × 1000 and 1280 × 800 it scales down to fit, and the
/// touch-and-slide fader shows whole under it.
#[test]
fn the_picture_fits_the_card_at_every_size() {
    const LARGE: (u16, u16) = (1200, 750);
    for (width, height) in [(2000.0, 1250.0), (1600.0, 1000.0), (1280.0, 800.0)] {
        let place = format!("{width} × {height}");
        let (show, id) = plugin_show();
        let fake = FakeLink::new(show);
        fake.set_editors(Some(EditorMode::Stream));
        fake.set_window(id, LARGE.0, LARGE.1, [200, 40, 10]);
        let mut ui = Harness::new(&fake);
        ui.size = Vec2::new(width, height);
        ui.frames(4);
        ui.app.view_mut().select(StripRef::Channel(VOX));
        ui.app.view_mut().insert = Some(1);
        ui.open(Screen::Strip);
        live(&fake, id, EditorState::Open, None);
        let painted = ui.frames(4);
        let rect = picture(&ui);
        let fader = (painted.iter())
            .find(|line| line.text.starts_with("Touch a control"))
            .expect("the fader");
        assert!(fader.clip.contains_rect(rect), "{place}: cut {rect:?}");
        assert!(fader.clip.contains_rect(fader.rect), "{place}: the fader");
        assert!(rect.bottom() < fader.rect.top(), "{place}: over the fader");
        let natural = Vec2::new(f32::from(LARGE.0), f32::from(LARGE.1));
        if width >= 2000.0 {
            assert_eq!(rect.size(), natural, "{place}: one point per pixel");
        } else {
            let scale = rect.width() / natural.x;
            assert!(scale < 1.0, "{place}: scaled down");
            assert!(
                (rect.height() / natural.y - scale).abs() < 0.01,
                "{place}: aspect"
            );
        }
        let title = find(&painted, "Insert 2 · Vox").center();
        ui.scroll(title, Vec2::new(0.0, -2_000.0));
        assert_eq!(picture(&ui), rect, "{place}: the card scrolls");
    }
}

/// Spec: the touch-and-slide fader shows a hint until a parameter is
/// touched, then follows the parameter touched last in the plug-in's
/// window (with its name and the plug-in's text) or on a slider of the
/// list; a drag on it sets that parameter.
#[test]
fn the_touch_fader_follows_the_touched_parameter_and_sets_it() {
    let (fake, id, mut ui) = streamed();
    let painted = ui.frames(1);
    assert!(contains(
        &painted,
        "Touch a control in the plug-in's window"
    ));

    live(&fake, id, EditorState::Open, Some(1));
    let painted = ui.frames(2);
    assert!(shows(&painted, "Threshold") && shows(&painted, "-12.0 dB"));
    let name = find(&painted, "Threshold");
    let fader = Pos2::new(name.left() + 200.0, name.bottom() + 16.0);
    ui.drag(fader, fader + Vec2::new(120.0, 0.0), 6, false);
    ui.frames(2);
    let value = |fake: &FakeLink, param| {
        fake.show()
            .fx(id)
            .unwrap()
            .plugin
            .as_ref()
            .unwrap()
            .values
            .0
            .get(&PluginParamId(param))
            .copied()
    };
    let threshold = value(&fake, 1).expect("the fader set Threshold");
    assert!(threshold > 0.5, "{threshold}");

    // A slider of the list makes its parameter the touched one.
    let painted = toggle_parameters(&mut ui);
    let mix = find(&painted, "Mix");
    let track = Pos2::new(mix.left() + 100.0, mix.bottom() + 6.0);
    ui.drag(track, track - Vec2::new(60.0, 0.0), 4, false);
    let painted = ui.click_text("Show the editor");
    assert!(shows(&painted, "Mix"), "the touched parameter is Mix");
    assert!(value(&fake, 2).is_some_and(|mix| mix < 1.0));
}

/// The picture as the session keeps it: size and the first pixel, and one
/// pixel by position.
trait SessionPicture {
    fn session_picture(&self, shown: Shown) -> Option<(u16, u16, [u8; 3])>;
    fn session_pixel(&self, x: usize, y: usize) -> Option<[u8; 3]>;
}

impl SessionPicture for Harness {
    fn session_picture(&self, shown: Shown) -> Option<(u16, u16, [u8; 3])> {
        let picture = self.app.session().mirror().picture()?;
        let editor = picture.editor().filter(|_| picture.shown == shown)?;
        Some((
            editor.window.width,
            editor.window.height,
            [editor.rgba[0], editor.rgba[1], editor.rgba[2]],
        ))
    }

    fn session_pixel(&self, x: usize, y: usize) -> Option<[u8; 3]> {
        let editor = self.app.session().mirror().picture()?.editor()?;
        let at = (y * usize::from(editor.window.width) + x) * 4;
        Some([editor.rgba[at], editor.rgba[at + 1], editor.rgba[at + 2]])
    }
}

/// Spec: a streamed editor that failed to open shows the reason and the
/// parameter list; on an engine that shows editors on its own screen, the
/// touch-and-slide fader heads the parameter list and there is no switch.
#[test]
fn a_failed_editor_shows_the_parameters_and_the_screen_mode_has_the_fader() {
    let (fake, id, mut ui) = streamed();
    live(
        &fake,
        id,
        EditorState::Failed("The plug-in did not open its window.".into()),
        None,
    );
    let painted = ui.frames(2);
    assert!(shows(&painted, "The plug-in did not open its window."));
    assert!(contains(&painted, "Threshold") && shows(&painted, "Open editor"));
    assert!(ui.images.is_empty());

    let (show, id) = plugin_show();
    let fake = FakeLink::new(show);
    fake.set_editors(Some(EditorMode::Screen));
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.app.view_mut().select(StripRef::Channel(VOX));
    ui.app.view_mut().insert = Some(1);
    ui.open(Screen::Strip);
    live(&fake, id, EditorState::Open, Some(1));
    let painted = ui.frames(3);
    assert!(!shows(&painted, "Parameters"), "no switch");
    assert!(shows(&painted, "Show editor") && shows(&painted, "-12.0 dB"));
    assert!(
        painted
            .iter()
            .filter(|line| line.text == "Threshold")
            .count()
            >= 2,
        "the fader and the row"
    );
}

/// Spec (macOS): an editor that the stream cannot picture (only a blank
/// picture came) is open on the engine's screen. The page says so in words, shows
/// no picture, lists the parameters, and has "Show editor", which brings
/// the window to the front there. The card closes it when it closes.
#[test]
fn an_editor_on_the_engines_screen_says_so_and_lists_the_parameters() {
    let (fake, id, mut ui) = streamed();
    live(&fake, id, EditorState::OnScreen, None);
    let painted = ui.frames(2);
    assert!(contains(&painted, "It is open on the engine's screen."));
    assert!(contains(&painted, "Threshold"), "the parameters");
    assert!(ui.images.is_empty(), "no picture");
    ui.click_text("Show editor");
    assert!(
        fake.plugin_requests()
            .contains(&PluginRequest::OpenEditor(id)),
        "to the front on the engine's screen"
    );
}

/// Spec (the first Mac report): an open editor whose picture does not come
/// waits a set time, then says why and lists the parameters. While no
/// picture shows, there is nothing to take over (this client opened it) and
/// no touch-and-slide fader stands in for the editor.
#[test]
fn an_editor_without_a_picture_stops_waiting_and_lists_the_parameters() {
    let (show, id) = plugin_show();
    let fake = FakeLink::new(show);
    fake.set_editors(Some(EditorMode::Stream));
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.app.view_mut().select(StripRef::Channel(VOX));
    ui.app.view_mut().insert = Some(1);
    ui.open(Screen::Strip);
    live(&fake, id, EditorState::Open, Some(1));
    let painted = ui.frames(4);
    assert!(shows(&painted, "Waiting for the editor's picture…"));
    assert!(!shows(&painted, "Take over"), "this client opened it");
    assert!(!contains(&painted, "Touch a control"), "no fader");
    assert!(!shows(&painted, "-12.0 dB"), "no fader");

    ui.time += 6.0;
    let painted = ui.frames(2);
    assert!(!shows(&painted, "Waiting for the editor's picture…"));
    assert!(contains(
        &painted,
        "The engine sent no picture of the editor in 5 s."
    ));
    assert!(contains(&painted, "Threshold") && contains(&painted, "Mix"));
    assert!(!shows(&painted, "Take over"));
}

/// The report of a host with a Windows plug-in VM that is ready.
fn vm_report() -> HostReport {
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
        vm: Some(VmReport {
            state: VmState::Ready,
            ports: 2,
            dead_ports: Vec::new(),
            update_needed: false,
            installing: false,
        }),
        preamps: Vec::new(),
        compensation: None,
        renderers: Vec::new(),
        drivers: Vec::new(),
        recovery: None,
        recall: None,
        surface: Vec::new(),
        plugins: None,
    }
}

/// Spec: on a host with a VM, "Show screen" in Setup takes the VM screen
/// for this client and docks its picture; a click goes to the guest at the
/// screen pixel under the pointer; "Hide screen" ends the pictures.
#[test]
fn setup_shows_the_vm_screen_and_sends_its_input_to_the_guest() {
    const SCREEN: (u16, u16) = (800, 600);
    let fake = FakeLink::new(demo_show());
    fake.set_vm_screen(SCREEN.0, SCREEN.1, [0, 90, 200]);
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    fake.send_host(vm_report());
    ui.open(Screen::Setup);
    assert!(ui.images.is_empty(), "the screen shows on request only");
    let screen_requests = |fake: &FakeLink| -> Vec<ScreenRequest> {
        (fake.host_requests().into_iter())
            .filter_map(|request| match request {
                HostRequest::VmScreen(request) => Some(request),
                _ => None,
            })
            .collect()
    };

    ui.click_text("Show screen");
    ui.frames(4);
    assert_eq!(screen_requests(&fake)[0], ScreenRequest::Open);
    assert_eq!(
        ui.session_picture(Shown::VmScreen),
        Some((SCREEN.0, SCREEN.1, [0, 90, 200]))
    );
    let rect = picture(&ui);
    assert!(
        rect.width() >= 600.0,
        "VM screen should dock wide, not inside the 320 px column: {rect:?}"
    );
    let before = screen_requests(&fake).len();
    ui.click(rect.left_top() + rect.size() * Vec2::new(0.5, 0.5));
    let presses: Vec<_> = (screen_requests(&fake)[before..].iter())
        .filter_map(|request| match request {
            ScreenRequest::Input(EditorInput::Button { x, y, pressed, .. }) => {
                Some((*x, *y, *pressed))
            }
            _ => None,
        })
        .collect();
    assert_eq!(presses.len(), 2, "press and release: {presses:?}");
    for (x, y, _) in &presses {
        assert!((x - 400).abs() <= 1 && (y - 300).abs() <= 1, "{presses:?}");
    }

    ui.click_text("Hide screen");
    ui.frames(2);
    assert_eq!(
        screen_requests(&fake).last(),
        Some(&ScreenRequest::StopPicture)
    );
    assert!(ui.images.is_empty());

    // Reopening the VM screen at the same size after advancing the picture
    // version starts a fresh picture stream and uploads the new pixels to the
    // rendered texture (instead of skipping them against a higher cached version).
    let first_stream = {
        ui.click_text("Show screen");
        ui.frames(4);
        fake.set_vm_screen(SCREEN.0, SCREEN.1, [10, 100, 210]);
        ui.frames(3);
        fake.set_vm_screen(SCREEN.0, SCREEN.1, [20, 110, 220]);
        ui.frames(3);
        let tex_id = ui.images[0].0;
        assert_eq!(ui.textures.get(&tex_id), Some(&[20, 110, 220]));
        let picture = ui.app.session().mirror().picture().unwrap();
        assert!(
            picture.version > 1,
            "version must exceed the reopened first frame"
        );
        picture.stream
    };
    ui.click_text("Hide screen");
    ui.frames(2);
    fake.set_vm_screen(SCREEN.0, SCREEN.1, [200, 40, 20]);
    ui.click_text("Show screen");
    ui.frames(4);
    let reopened = ui.app.session().mirror().picture().unwrap();
    assert_ne!(reopened.stream, first_stream);
    let tex_id = ui.images[0].0;
    assert_eq!(
        ui.textures.get(&tex_id),
        Some(&[200, 40, 20]),
        "reopened VM screen must upload its new pixels instead of keeping stale texture"
    );
}

/// Spec: a file that the operator drops on Setup goes to the host's VM in
/// chunks, in order, with its name and size; Setup shows how far it is. A
/// host without a VM gets no chunk.
#[test]
fn a_dropped_installer_goes_to_the_vm_in_chunks() {
    let installs = |fake: &FakeLink| -> Vec<(String, u64, u64, usize)> {
        (fake.host_requests().into_iter())
            .filter_map(|request| match request {
                HostRequest::VmInstall { name, chunk } => {
                    Some((name, chunk.offset, chunk.total, chunk.data.len()))
                }
                _ => None,
            })
            .collect()
    };
    let installer = || egui::DroppedFile {
        name: "Setup.exe".into(),
        bytes: Some(vec![7; 150_000].into()),
        ..egui::DroppedFile::default()
    };
    let fake = FakeLink::new(demo_show());
    let mut ui = Harness::new(&fake);
    ui.frames(4);
    ui.open(Screen::Setup);
    ui.dropped = vec![installer()];
    ui.frames(3);
    assert!(installs(&fake).is_empty(), "no VM: no VM section");

    fake.send_host(vm_report());
    let painted = ui.frames(2);
    assert!(contains(&painted, "drop its installer"));
    ui.dropped = vec![installer()];
    let painted = ui.frames(2);
    assert!(
        contains(&painted, "Sending Setup.exe"),
        "the progress shows"
    );
    ui.frames(4);
    let name = || "Setup.exe".to_owned();
    assert_eq!(
        installs(&fake),
        [
            (name(), 0, 150_000, 65_536),
            (name(), 65_536, 150_000, 65_536),
            (name(), 131_072, 150_000, 18_928),
        ]
    );
    assert!(!contains(&ui.frames(1), "Sending Setup.exe"));

    // A non-installer file type is refused before upload starts.
    let before = installs(&fake).len();
    ui.dropped = vec![egui::DroppedFile {
        name: "notes.txt".into(),
        bytes: Some(vec![1; 16].into()),
        ..egui::DroppedFile::default()
    }];
    let painted = ui.frames(2);
    assert_eq!(installs(&fake).len(), before);
    assert!(contains(&painted, "only .exe and .msi"));
}
