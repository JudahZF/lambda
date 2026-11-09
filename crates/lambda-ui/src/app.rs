//! The app frame: the top bar, the banners, the name bar, the current
//! screen and its overlays.
//!
//! A screen draws from the [`Mirror`] and the [`View`], and asks for engine
//! work by pushing [`Command`]s into its [`Cx`]. The app sends them after
//! the frame. So no screen holds the session while it draws.

use std::time::Duration;

use egui::{Align2, Color32, Pos2, Rect, Sense, Ui, UiBuilder, Vec2};
use lambda_model::{
    BusId, ChannelId, DirectTap, Edit, FxId, InsertSlot, IoChannel, MidiPattern, OutputSource,
    ParamRef, ParamSet, ParamValue, SceneId, SendParam, ShowId, SourceSide, StreamId, StripRef,
};
use lambda_protocol::{ClientToken, EngineKind, PluginRequest, Request, RequestId, ShowRequest};

use crate::connect::Connector;
use crate::edits::{NewBus, NewChannels, SendForm};
use crate::link::{EngineLink, LinkState};
use crate::mirror::Mirror;
use crate::network::NetworkLink;
use crate::screens;
use crate::screens::connect::ConnectView;
use crate::screens::network::NetworkView;
use crate::screens::plugin::PluginView;
use crate::screens::scenes::ScenesView;
use crate::screens::setup::SetupView;
use crate::screens::strip::{adding_send, rail_colour};
use crate::session::Session;
use crate::theme::widgets::{galley, paint_text, pill, tabs, text, toggle};
use crate::theme::{
    self, BANNER, CONTROL, DOT, HAIRLINE, NAME_BAR, Role, TOP_BAR, Token, radius, space,
};

/// A screen of the app. The head shows one tab per screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    /// Channel and bus strips with the main section.
    Mixer,
    /// One strip in full: base parameters, sends, inserts and FX.
    Strip,
    /// Backend inputs to channel sources; buses, cue and channel direct
    /// outputs to outputs; AES67 streams.
    Patch,
    /// Scenes, recall scopes and recall safes.
    Scenes,
    /// Engine status, clock source and PTP, MIDI map and OSC.
    Setup,
    /// Tunnel routes into and out of the engine. Only with a
    /// [`NetworkLink`].
    Network,
    /// Engines to connect to. Only with a [`Connector`].
    Connect,
}

impl Screen {
    /// Every screen, in tab order.
    pub const ALL: [Self; 7] = [
        Self::Mixer,
        Self::Strip,
        Self::Patch,
        Self::Scenes,
        Self::Setup,
        Self::Network,
        Self::Connect,
    ];

    /// The tab label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Mixer => "Mixer",
            Self::Strip => "Strip",
            Self::Patch => "Patch",
            Self::Scenes => "Scenes",
            Self::Setup => "Setup",
            Self::Network => "Network",
            Self::Connect => "Connect",
        }
    }
}

/// A popover or modal. One shows at a time; Esc or an outside click
/// closes it.
#[derive(Clone, Debug, PartialEq)]
pub enum Overlay {
    /// The add-channels form.
    AddChannels(NewChannels),
    /// The add-bus form.
    AddBus(NewBus),
    /// The FX picker for an empty insert position.
    FxPicker(InsertSlot),
    /// The plug-in browser for an empty insert position: the engine's
    /// plug-in catalogue.
    PluginBrowser(InsertSlot),
    /// The bus picker for a new send from a strip.
    AddSend(StripRef),
    /// The strip picker for a new send to a bus.
    AddSource(BusId),
    /// Confirms the removal of a strip.
    RemoveStrip(StripRef),
    /// The backend inputs for one source of a channel.
    InputPicker(ChannelId, SourceSide),
    /// The outputs for a bus, the cue bus or a direct output: a new
    /// output, or with `Some(output)`, another output in place of that
    /// one, or none.
    OutputPicker(OutputSource, Option<IoChannel>),
    /// A new channel direct output: the tap, then the channel. The channel
    /// opens the [`Overlay::OutputPicker`] of that direct output.
    AddDirect(DirectTap),
    /// The source of the cue bus when no strip is soloed.
    CueSource,
    /// The first AES67 input of a receive of the stream that SAP announces
    /// as `session`: a new receive, or a move of the receive with `id`.
    ReceiveInput {
        /// The receive.
        id: StreamId,
        /// The session name of the stream.
        session: String,
    },
    /// The form for a new AES67 send, or for a change to a send.
    SendForm(SendForm),
    /// Every reason of the notice on the banner.
    Reasons,
    /// A strip's name, colour, place and removal.
    StripSettings(StripRef),
    /// The strip picker for a column of the shown layer.
    AssignColumn(usize),
    /// The shown layer's place and removal.
    LayerSettings,
}

/// A change that cannot be undone, after the first click on its action and
/// before the second. See [`crate::theme::widgets::two_step`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Armed {
    /// Remove a scene.
    RemoveScene(SceneId),
    /// Store the current mix into a scene, in place of its values.
    UpdateScene(SceneId),
    /// Remove an FX instance and its settings.
    RemoveFx(FxId),
    /// Remove a send and its level.
    RemoveSend(StripRef, BusId),
    /// Load a stored show in place of the running show.
    LoadShow(ShowId),
    /// Make a new show in place of the running show.
    NewShow,
    /// Remove a stored show from the library.
    DeleteShow(ShowId),
    /// Remove an AES67 receive or send.
    RemoveStream(StreamId),
    /// Remove the layer at this index and its columns.
    RemoveLayer(usize),
}

/// UI state that is not engine state.
#[derive(Clone, Debug, PartialEq)]
pub struct View {
    /// The screen that shows.
    pub screen: Screen,
    /// The selected strip.
    pub selected: Option<StripRef>,
    /// The selected insert position of the selected strip.
    pub insert: Option<u8>,
    /// The open overlay and where it opens.
    pub overlay: Option<(Overlay, Pos2)>,
    /// The name draft while the operator renames the selected strip.
    pub rename: Option<String>,
    /// The armed change, if any. Esc disarms it.
    pub armed: Option<Armed>,
    /// The state of the Scenes screen.
    pub scenes: ScenesView,
    /// The state of the Setup screen.
    pub setup: SetupView,
    /// The state of the Network screen.
    pub network: NetworkView,
    /// The state of the Connect screen.
    pub connect: ConnectView,
    /// The tap that the operator last picked in Add direct output. The
    /// form opens with it, so many direct outputs patch with one tap.
    pub direct_tap: Option<DirectTap>,
    /// The AES67 receive delay draft in microseconds, while it differs
    /// from the show.
    pub receive_delay: Option<u32>,
    /// The plug-in catalogue and parameter lists.
    pub plugins: PluginView,
    /// The layer that the mixer and the name bar show: an index into
    /// [`screens::mixer::layers`].
    pub layer: usize,
    /// Layer edit mode: a click on a column picks its strip, and the rail
    /// offers New and the layer's settings.
    pub layer_edit: bool,
    /// The active mix: a bus whose sends the strip faders set, or a channel
    /// whose sends the bus faders set. `None`: each fader is its strip's.
    pub mix: Option<StripRef>,
    /// The send that a fader move adds in mix mode, until the show holds it.
    pub send_draft: Option<SendDraft>,
}

/// A send that a fader move adds in mix mode. It lives from the first move
/// until the show holds the send, and keeps the level of the latest move, so
/// the level that the operator dragged to is not lost while the engine
/// admits the send. While it lives, no other move adds the same send.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SendDraft {
    /// The sending strip.
    pub from: StripRef,
    /// The bus.
    pub to: BusId,
    /// The level of the latest move, dB.
    pub level_db: f32,
}

impl Default for View {
    fn default() -> Self {
        Self {
            screen: Screen::Mixer,
            selected: None,
            insert: None,
            overlay: None,
            rename: None,
            armed: None,
            scenes: ScenesView::default(),
            setup: SetupView::default(),
            network: NetworkView::default(),
            connect: ConnectView::default(),
            direct_tap: None,
            receive_delay: None,
            plugins: PluginView::default(),
            layer: 0,
            layer_edit: false,
            mix: None,
            send_draft: None,
        }
    }
}

impl View {
    /// Selects a strip and forgets the insert and rename of the old one.
    pub fn select(&mut self, strip: StripRef) {
        if self.selected != Some(strip) {
            self.selected = Some(strip);
            self.insert = None;
            self.rename = None;
        }
    }

    /// Makes `strip` the active mix and shows the mixer, where the mix
    /// works; or ends the mix when `strip` is the active mix.
    pub fn toggle_mix(&mut self, strip: StripRef) {
        if self.mix == Some(strip) {
            self.mix = None;
        } else {
            self.mix = Some(strip);
            self.screen = Screen::Mixer;
        }
    }
}

/// Engine work that a screen asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// A request as it is.
    Request(Request),
    /// A transaction, based on the mirror's revision when it goes.
    Transact(Vec<Edit>),
    /// A show request. Its answer goes to the show library of the Setup
    /// screen.
    Show(ShowRequest),
    /// A plug-in request. Its answer goes to [`View::plugins`].
    Plugin(PluginRequest),
}

/// What a screen draws with.
pub struct Cx<'a> {
    /// The engine state.
    pub mirror: &'a Mirror,
    /// The UI state.
    pub view: &'a mut View,
    /// The work to send after the frame.
    pub commands: Vec<Command>,
    /// The UI time in seconds, for meters.
    pub now: f64,
    /// True while the link is open and the show is live.
    pub online: bool,
    /// The first MIDI message that the engine's inputs received this
    /// frame, for MIDI learn.
    pub midi: Option<MidiPattern>,
}

impl Cx<'_> {
    /// Asks to set one parameter, with no ramp.
    pub fn set(&mut self, target: ParamRef, value: ParamValue) {
        self.commands
            .push(Command::Request(Request::Set(vec![ParamSet {
                target,
                value,
                ramp: None,
            }])));
    }

    /// Asks for a transaction.
    pub fn transact(&mut self, edits: Vec<Edit>) {
        self.commands.push(Command::Transact(edits));
    }
}

/// How serious a [`HostNotice`] is: the colour of its title.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeLevel {
    /// Something does not work, such as the local engine.
    Fault,
    /// Something waits or is missing, such as the audio device or MIDI.
    Warn,
}

/// What the operator can do about a [`HostNotice`], from its banner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeAction {
    /// Start the engine that this process hosts again, for example after
    /// it halted on DSP faults.
    RestartEngine,
    /// Return control to the main engine of a protected group: the app
    /// sends `Request::HandOver` to the backup engine in control.
    ReturnToMain,
}

impl NoticeAction {
    /// The label of the action.
    pub const fn label(self) -> &'static str {
        match self {
            Self::RestartEngine => "Restart engine",
            Self::ReturnToMain => "Return to main",
        }
    }
}

/// A state of an engine's host, such as an engine fault or a failed MIDI
/// input. It shows on its own banner while the state lasts. The app
/// makes these from the host report of its engine; the program around the
/// app adds its own in [`HostState`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostNotice {
    /// The colour of the title.
    pub level: NoticeLevel,
    /// What the notice is about, such as `Engine` or `MIDI input`.
    pub title: &'static str,
    /// The message, in plain words.
    pub message: String,
    /// The action at the right of the banner, if any.
    pub action: Option<NoticeAction>,
}

/// A request from another client to pair with this machine. The operator
/// reads the code out to the person at that client.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairingRequest {
    /// The name of the client.
    pub name: String,
    /// The code to read out.
    pub code: String,
    /// The time until the request expires.
    pub expires_in: Duration,
}

/// What the operator did with a [`PairingRequest`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PairingAction {
    /// Close the request.
    Dismiss,
    /// Cancel the code and clear the wrong-code lock, then close the
    /// request. Paired clients stay paired.
    Reset,
}

/// What the operator asked of the program around the app in one frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostAction {
    /// An answer to the pairing request.
    Pairing(PairingAction),
    /// The action of a host notice.
    Notice(NoticeAction),
}

/// What the program around the app shows through it in one frame.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostState {
    /// One banner each, under the notice of the engine and the notices
    /// of its host report.
    pub notices: Vec<HostNotice>,
    /// A pairing request, shown as a modal popover.
    pub pairing: Option<PairingRequest>,
}

/// The Lambda operator app.
pub struct LambdaApp {
    session: Session,
    view: View,
    network: Option<Box<dyn NetworkLink>>,
    connector: Option<Box<dyn Connector>>,
}

impl LambdaApp {
    /// An app on `link`. Installs the theme on `ctx`. `token` goes in
    /// the hello; the in-process link needs none.
    pub fn new(ctx: &egui::Context, link: Box<dyn EngineLink>, token: Option<ClientToken>) -> Self {
        theme::install(ctx);
        Self {
            session: Session::new(link, token),
            view: View::default(),
            network: None,
            connector: None,
        }
    }

    /// Adds the Network screen, on the engine's Tunnel control.
    #[must_use]
    pub fn with_network(mut self, network: Box<dyn NetworkLink>) -> Self {
        self.network = Some(network);
        self
    }

    /// Adds the Connect screen, which opens links through `connector`.
    #[must_use]
    pub fn with_connector(mut self, connector: Box<dyn Connector>) -> Self {
        self.connector = Some(connector);
        self
    }

    /// Talks to another engine: a new session on `link`. The screen stays;
    /// the strip selection, any overlay and MIDI learn go.
    pub fn replace_link(&mut self, link: Box<dyn EngineLink>, token: Option<ClientToken>) {
        self.session = Session::new(link, token);
        self.view.selected = None;
        self.view.insert = None;
        self.view.overlay = None;
        self.view.rename = None;
        self.view.armed = None;
        self.view.mix = None;
        self.view.send_draft = None;
        self.view.scenes = ScenesView::default();
        self.view.receive_delay = None;
        self.view.setup.forget_engine();
    }

    /// True if the app has `screen`: the Network and Connect screens need
    /// what the desktop app gives.
    pub fn has_screen(&self, screen: Screen) -> bool {
        match screen {
            Screen::Network => self.network.is_some(),
            Screen::Connect => self.connector.is_some(),
            _ => true,
        }
    }

    /// The session.
    pub fn session(&self) -> &Session {
        &self.session
    }

    /// True if the notices show the host report of an engine in this
    /// process. Until then, the app that hosts the engine shows its state
    /// itself: a hello waits while the engine is down, so no report comes.
    pub fn shows_local_report(&self) -> bool {
        self.session.is_local()
            && self.session.link_state() == LinkState::Connected
            && self.session.mirror().host().is_some()
    }

    /// The session, to send requests from outside the screens.
    pub fn session_mut(&mut self) -> &mut Session {
        &mut self.session
    }

    /// The UI state.
    pub fn view_mut(&mut self) -> &mut View {
        &mut self.view
    }

    /// Runs one frame with no host state. See [`Self::frame_with_host`].
    pub fn frame(&mut self, ui: &mut Ui) {
        self.frame_with_host(ui, &HostState::default());
    }

    /// Runs one frame: talks to the engine, then draws the app into `ui`,
    /// with the notices of the engine's host report, then the notices and
    /// pairing request of `host`. Returns what the operator asked of the
    /// host: an answer to the pairing request or the action of a notice.
    pub fn frame_with_host(&mut self, ui: &mut Ui, host: &HostState) -> Option<HostAction> {
        let now = ui.input(|input| input.time);
        self.session.pump(now);
        self.take_answers();
        if !self.has_screen(self.view.screen) {
            self.view.screen = Screen::Mixer;
        }
        let screens: Vec<Screen> = Screen::ALL
            .into_iter()
            .filter(|screen| self.has_screen(*screen))
            .collect();
        let link = self.session.link_state();
        let failure = self.session.link_failure();
        let midi = self.session.take_midi();
        let engine_notices = self.report_notices(link, now);
        // While the pairing modal shows, Esc is for it alone. Else it
        // closes the overlay, disarms, ends the mix, or dismisses the
        // notice: the first that applies.
        if host.pairing.is_none()
            && ui.input(|input| input.key_pressed(egui::Key::Escape))
            && self.view.overlay.take().is_none()
            && self.view.armed.take().is_none()
            && self.view.mix.take().is_none()
        {
            self.session.dismiss_notice();
        }
        let pointer_down = ui.input(|input| input.pointer.any_down());
        let mut dismiss = false;
        let mut cx = Cx {
            mirror: self.session.mirror(),
            view: &mut self.view,
            commands: Vec::new(),
            now,
            online: link == LinkState::Connected && self.session.mirror().is_live(),
            midi,
        };
        settle_mix(&mut cx, pointer_down);
        bars(ui, &mut cx, link, &screens);
        let fault_panel = |id: egui::Id| {
            egui::Panel::top(id)
                .exact_size(BANNER)
                .resizable(false)
                .show_separator_line(false)
                .frame(egui::Frame::new().fill(Token::Base.color()))
        };
        if link == LinkState::Disconnected {
            let connect = screens.contains(&Screen::Connect);
            fault_panel(egui::Id::new("link-fault")).show_inside(ui, |ui| {
                if screens::notice::link_line(ui, failure, connect) {
                    cx.view.screen = Screen::Connect;
                    cx.view.overlay = None;
                }
            });
        }
        if cx.mirror.notice().is_some() {
            fault_panel(egui::Id::new("fault"))
                .show_inside(ui, |ui| dismiss = screens::notice::fault_line(ui, &mut cx));
        }
        let mut host_action = None;
        for (index, notice) in engine_notices.iter().chain(&host.notices).enumerate() {
            fault_panel(egui::Id::new(("host-fault", index))).show_inside(ui, |ui| {
                if let Some(action) = screens::notice::host_line(ui, notice) {
                    host_action = Some(HostAction::Notice(action));
                }
            });
        }
        let mut new_link = None;
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(Token::Base.color()))
            .show_inside(ui, |ui| match cx.view.screen {
                Screen::Mixer => screens::mixer::show(ui, &mut cx),
                Screen::Strip => screens::editor::show(ui, &mut cx),
                Screen::Patch => screens::patch::show(ui, &mut cx),
                Screen::Scenes => screens::scenes::show(ui, &mut cx),
                Screen::Setup => screens::setup::show(ui, &mut cx),
                Screen::Network => {
                    if let Some(network) = self.network.as_deref_mut() {
                        screens::network::show(ui, &mut cx, network);
                    }
                }
                Screen::Connect => {
                    if let Some(connector) = self.connector.as_deref_mut() {
                        new_link = screens::connect::show(ui, &mut cx, connector, link, failure);
                    }
                }
            });
        screens::overlay::show(ui.ctx(), &mut cx);
        let pairing = host
            .pairing
            .as_ref()
            .and_then(|request| screens::overlay::pairing(ui.ctx(), request))
            .map(HostAction::Pairing);
        let commands = std::mem::take(&mut cx.commands);
        if dismiss {
            self.session.dismiss_notice();
        }
        self.send(commands);
        if let Some(link) = new_link {
            self.replace_link(link, None);
        }
        // Meters move at the engine's 30 Hz frame rate.
        ui.ctx().request_repaint_after(Duration::from_millis(33));
        pairing.or(self.engine_action(host_action))
    }

    /// Sends the engine's own notice action to the engine; gives the others
    /// to the program around the app.
    fn engine_action(&mut self, action: Option<HostAction>) -> Option<HostAction> {
        if action == Some(HostAction::Notice(NoticeAction::ReturnToMain)) {
            // A closed link drops it; the top bar shows the link state.
            let _ = self.session.request(Request::HandOver);
            return None;
        }
        action
    }
}

impl LambdaApp {
    /// The notices of the engine's host report while the link is open.
    fn report_notices(&self, link: LinkState, now: f64) -> Vec<HostNotice> {
        let mirror = self.session.mirror();
        match (link, mirror.host()) {
            (LinkState::Connected, Some((report, at))) => screens::notice::report_notices(
                report,
                now - at,
                mirror.show(),
                self.session.is_local(),
            ),
            _ => Vec::new(),
        }
    }

    /// Gives the show library and the plug-in view the answers to their
    /// requests, once they came or were lost with the link.
    fn take_answers(&mut self) {
        if let Some(id) = self.view.setup.library.waiting() {
            let answer = self.session.take_answer(id);
            if answer.is_some() || !self.session.mirror().pending().contains_key(&id) {
                self.view.setup.library.answered(answer.as_ref());
            }
        }
        let waiting: Vec<RequestId> = self.view.plugins.waiting().collect();
        for id in waiting {
            let answer = self.session.take_answer(id);
            if answer.is_some() || !self.session.mirror().pending().contains_key(&id) {
                self.view.plugins.answered(id, answer.as_ref());
            }
        }
    }

    /// Sends the commands of a frame. A closed link drops them; the head
    /// shows the link state.
    fn send(&mut self, commands: Vec<Command>) {
        for command in commands {
            let _ = match command {
                Command::Request(request) => self.session.request(request),
                Command::Transact(edits) => self.session.transact(edits),
                Command::Show(request) => {
                    let asked = request.clone();
                    self.session
                        .request(Request::Show(request))
                        .inspect(|id| self.view.setup.library.sent(*id, &asked))
                }
                Command::Plugin(request) => self
                    .session
                    .request(Request::Plugin(request))
                    .inspect(|id| self.view.plugins.sent(*id, request)),
            };
        }
    }
}

impl eframe::App for LambdaApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.frame(ui);
    }
}

/// Keeps mix mode true to the show. Ends a mix whose strip is gone, unless
/// a transaction in flight adds it (an FX return that its form put in mix
/// mode). Finishes a [`SendDraft`]: once the show holds the send, sets the
/// level of the latest move. A draft whose send the engine did not admit
/// goes when the pointer is up, so one drag adds a send once at most.
fn settle_mix(cx: &mut Cx<'_>, pointer_down: bool) {
    let Some(show) = cx.mirror.show() else {
        return;
    };
    if let Some(mix) = cx.view.mix
        && show.strip(mix).is_err()
        && !cx.mirror.in_flight().any(|edit| {
            matches!((edit, mix), (Edit::AddBus { bus, .. }, StripRef::Bus(id)) if bus.id == id)
        })
    {
        cx.view.mix = None;
    }
    let Some(draft) = cx.view.send_draft else {
        return;
    };
    let send = show.strip(draft.from).ok().and_then(|strip| {
        strip
            .sends()
            .iter()
            .find(|send| send.bus == draft.to)
            .copied()
    });
    match send {
        Some(send) => {
            if send.level_db.total_cmp(&draft.level_db).is_ne() {
                let target = ParamRef::Send {
                    from: draft.from,
                    to: draft.to,
                    param: SendParam::Level,
                };
                cx.set(target, ParamValue::Number(draft.level_db));
            }
            cx.view.send_draft = None;
        }
        None if !pointer_down && !adding_send(cx.mirror, draft.from, draft.to) => {
            cx.view.send_draft = None;
        }
        None => {}
    }
}

/// The top bar and the name bar, around every screen.
fn bars(ui: &mut Ui, cx: &mut Cx<'_>, link: LinkState, screens: &[Screen]) {
    let panel = |panel: egui::Panel, size| {
        panel
            .exact_size(size)
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(Token::Base.color()))
    };
    panel(egui::Panel::top("head"), TOP_BAR).show_inside(ui, |ui| top_bar(ui, cx, link, screens));
    panel(egui::Panel::bottom("names"), NAME_BAR)
        .show_inside(ui, |ui| screens::names::show(ui, cx));
}

/// The top bar: the wordmark, the show and the screen tabs at the left;
/// the engine readouts and the engine pill at the right. The readouts go
/// in order of need, health first; the ones that do not fit are left out
/// whole.
fn top_bar(ui: &mut Ui, cx: &mut Cx<'_>, link: LinkState, screens: &[Screen]) {
    let rect = ui.max_rect();
    ui.painter().hline(
        rect.x_range(),
        rect.bottom() - HAIRLINE / 2.0,
        Token::Hairline.hairline(),
    );
    let inner = rect.shrink2(Vec2::new(space::S12, 0.0));
    let mut left = ui.new_child(
        UiBuilder::new()
            .max_rect(inner)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    left.spacing_mut().item_spacing.x = space::S6;
    text(&mut left, "λ", Role::Wordmark, Token::Accent);
    text(&mut left, "Lambda", Role::Wordmark, Token::Text);
    left.add_space(space::S12);
    if let Some(show) = cx.mirror.show() {
        text(&mut left, &show.name, Role::Body, Token::Text);
        let count = |count: usize, one: &str, many: &str| {
            format!("{count} {}", if count == 1 { one } else { many })
        };
        let counts = format!(
            "· {} · {}",
            count(show.channels.len(), "channel", "channels"),
            count(show.buses.len(), "bus", "buses")
        );
        text(&mut left, counts, Role::Body, Token::Dim);
        left.add_space(space::S12);
    }
    let labels: Vec<&str> = screens.iter().map(|screen| screen.label()).collect();
    let selected = screens
        .iter()
        .position(|screen| *screen == cx.view.screen)
        .unwrap_or(0);
    if let Some(index) = tabs(&mut left, &labels, selected)
        && let Some(screen) = screens.get(index)
    {
        cx.view.screen = *screen;
        cx.view.overlay = None;
    }
    let mix = cx
        .view
        .mix
        .and_then(|mix| Some((mix, cx.mirror.show()?.strip(mix).ok()?)));
    if let Some((mix, strip)) = mix {
        left.add_space(space::S12);
        let colour = rail_colour(strip.colour());
        if mix_state(&mut left, mix, strip.name(), colour) {
            cx.view.mix = None;
        }
    }
    let right_rect = Rect::from_min_max(
        Pos2::new(left.min_rect().right() + space::S24, inner.top()),
        inner.max,
    );
    let mut right = ui.new_child(
        UiBuilder::new()
            .max_rect(right_rect)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    right.set_clip_rect(right_rect.intersect(ui.clip_rect()));
    right.spacing_mut().item_spacing.x = space::S12;
    let (dot, engine) = engine_state(cx.mirror, link);
    pill(&mut right, dot, &engine);
    let mut room = right.available_width();
    let cells: Vec<_> = readouts(cx.mirror)
        .into_iter()
        .take_while(|(label, value, _)| {
            let width = readout_width(&right, label, value) + space::S12;
            let fits = width <= room;
            room -= width;
            fits
        })
        .collect();
    for (label, value, token) in cells.iter().rev() {
        readout(&mut right, label, value, *token);
    }
    ui.allocate_rect(rect, Sense::hover());
}

/// The active mix in the top bar: a box in the mix strip's colour that
/// names it, then End mix. Every fader of the mixer then means something
/// else, so it must not be missed. Returns true when the operator ends it.
fn mix_state(ui: &mut Ui, mix: StripRef, name: &str, colour: Color32) -> bool {
    let label = format!("Mix · {name}");
    let hint = match mix {
        StripRef::Bus(_) => format!("The faders set the sends to {name}. Esc ends the mix."),
        StripRef::Channel(_) => {
            format!("The bus faders set the sends of {name}. Esc ends the mix.")
        }
    };
    let pad = space::S10;
    let text_galley = galley(ui, &label, Role::Strong, Token::Text, 220.0);
    let size = Vec2::new(pad * 2.0 + DOT + space::S6 + text_galley.size().x, CONTROL);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, radius::CONTROL, Token::Surface.color());
    painter.rect_filled(rect, radius::CONTROL, colour.gamma_multiply(0.16));
    painter.rect_stroke(
        rect,
        radius::CONTROL,
        egui::Stroke::new(HAIRLINE, colour),
        egui::StrokeKind::Inside,
    );
    painter.circle_filled(
        Pos2::new(rect.left() + pad + DOT / 2.0, rect.center().y),
        DOT / 2.0,
        colour,
    );
    paint_text(
        ui,
        Pos2::new(rect.left() + pad + DOT + space::S6, rect.center().y),
        Align2::LEFT_CENTER,
        &label,
        Role::Strong,
        Token::Text,
        f32::INFINITY,
    );
    response
        .on_hover_text(hint)
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, &label));
    toggle(ui, "End mix", true, false, Token::Text, None)
        .on_hover_text("Esc also ends it")
        .clicked()
}

/// The engine pill: a dot and the engine's kind and state.
fn engine_state(mirror: &Mirror, link: LinkState) -> (Token, String) {
    match link {
        LinkState::Connected if mirror.hello().is_some() => {
            let kind = match mirror.capabilities().map(|caps| caps.kind) {
                Some(EngineKind::Qubit) => "Qubit",
                _ => "PC",
            };
            (Token::Success, format!("{kind} · Online"))
        }
        LinkState::Connected | LinkState::Connecting => (Token::Warn, "Connecting".to_owned()),
        LinkState::Disconnected => (Token::Fault, "Offline".to_owned()),
    }
}

/// The width of a readout: its label, a gap and its value.
fn readout_width(ui: &Ui, label: &str, value: &str) -> f32 {
    let width = |text: &str| {
        galley(ui, text, Role::Mono, Token::Text, f32::INFINITY)
            .size()
            .x
    };
    width(label) + space::S4 + width(value)
}

/// One readout: a dim mono label, then the value in mono.
fn readout(ui: &mut Ui, label: &str, value: &str, token: Token) {
    let size = Vec2::new(readout_width(ui, label, value), theme::LINE);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    let label_rect = paint_text(
        ui,
        rect.left_center(),
        egui::Align2::LEFT_CENTER,
        label,
        Role::Mono,
        Token::Dim,
        f32::INFINITY,
    );
    paint_text(
        ui,
        egui::Pos2::new(label_rect.right() + space::S4, rect.center().y),
        egui::Align2::LEFT_CENTER,
        value,
        Role::Mono,
        token,
        f32::INFINITY,
    );
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::WidgetType::Label, true, label);
        info.current_text_value = Some(value.to_owned());
        info
    });
}

/// The engine readouts of the top bar, in order of need: label, value and
/// colour.
fn readouts(mirror: &Mirror) -> Vec<(&'static str, String, Token)> {
    let capabilities = mirror.capabilities();
    let mut cells = Vec::new();
    if let Some(load) = mirror.load().filter(|load| load.budget_ns > 0) {
        let percent = f64::from(load.used_ns) * 100.0 / f64::from(load.budget_ns);
        let token = if percent >= 85.0 {
            Token::Warn
        } else {
            Token::Text
        };
        cells.push(("DSP", format!("{percent:.0}%"), token));
    }
    if let Some(telemetry) = mirror.telemetry() {
        let count = |count: u64| {
            let token = if count > 0 { Token::Warn } else { Token::Text };
            (count.to_string(), token)
        };
        let (misses, misses_token) = count(telemetry.deadline_misses);
        cells.push(("misses", misses, misses_token));
        let (underruns, underruns_token) = count(telemetry.underruns);
        cells.push(("underruns", underruns, underruns_token));
    }
    let applying = mirror
        .pending()
        .values()
        .any(|pending| matches!(pending, crate::mirror::Pending::Transaction(_)));
    if applying {
        cells.push(("transaction", "waiting".to_owned(), Token::Warn));
    }
    let rate = mirror.show().map(|show| show.rate.hz());
    if let Some(hz) = rate {
        cells.push(("rate", format!("{} kHz", hz / 1000), Token::Text));
    }
    if let Some(caps) = capabilities {
        let latency = rate.map_or_else(
            || format!("{} smp", caps.latency),
            |hz| format!("{:.2} ms", f64::from(caps.latency) * 1000.0 / f64::from(hz)),
        );
        cells.extend([
            ("block", caps.block_frames.to_string(), Token::Text),
            ("latency", latency, Token::Text),
            ("workers", caps.workers.to_string(), Token::Text),
        ]);
    }
    cells
}
