//! [`FakeLink`]: a test double that answers like an engine.
//!
//! It runs the control contract on `lambda-model` alone: hello and
//! capabilities, subscriptions with snapshots and delta replay, stale
//! checks, transactions with a simple admission rule, parameter sets, and
//! deltas to the subscriber. Scene requests store, update, scope and
//! recall scenes in the show (a recall applies its values at once, with no
//! ramp). Show requests list, save, load, make, save as, rename and delete
//! shows in a library in memory; a new show has [`IO_CHANNELS`] each way;
//! uploads and downloads fail with [`Failure::Unsupported`]. After each
//! hello it sends its host report. Tests can send other host reports, MIDI
//! messages (to a subscriber that asks for MIDI), and connection failures,
//! limit the FX kinds that it runs, and mark the link as local.
//!
//! Preset requests answer as the engine's preset store does, from user
//! presets in memory and the factory presets of `lambda-model`, which are
//! read-only: the list (factory first, then user presets by name, pages of
//! [`MAX_PRESET_PAGE`]), get, save, rename, delete and their failures, and
//! the export and import of preset files.
//!
//! Plug-in requests answer from a fixed catalogue of two plug-ins
//! ([`fake_plugins`]), each with six parameters (a hidden one, a read-only
//! one and the plug-in's own bypass among them); a state request returns
//! the state that the show holds. Tests can declare plug-in editors in the
//! capabilities ([`FakeLink::set_editors`]); then an editor request of a
//! plug-in instance answers `Done`, else `Failed(Unsupported)`. The fake
//! keeps every plug-in request ([`FakeLink::plugin_requests`]). The live
//! state of a plug-in comes in the detail meters that a test sends
//! ([`FakeLink::send_meters`]). With streamed editors, a test gives the
//! editor a window of one colour ([`FakeLink::set_window`]), or the VM a
//! screen ([`FakeLink::set_vm_screen`]): a picture
//! request gets the whole window first, then waits until the test paints
//! a rectangle ([`FakeLink::paint`]). Input answers `Done`.
//!
//! Host requests read and change host settings in memory, with the
//! effects of [`HostChange::effect`]. A change refuses a block size of 0,
//! an empty name and an interface without an IPv4 address. A device
//! listing sends the capabilities again; a restart is a new run with a new
//! hello. Tests can name the channels of the local device and count the
//! host requests.
//!
//! Preamp drivers are the ones of the host report that a test sends, with
//! their states and counters; their settings are in the host settings.
//! `DriverOn` stores the switch and moves the driver to running or off;
//! `DriverSetting` stores the value; `StartDriver` moves a stopped driver
//! to running. Each refuses a driver that is not installed and sends the
//! host report again, as a host does. Driver targets, with their offers
//! and names, are preamps of the report that a test sends.
//!
//! It runs AES67 as a PC engine declares it. With the AES67 clock, its
//! host report carries an AES67 part that it makes itself, as a host does:
//! the PTP state, three streams that SAP finds, and the state of each show
//! stream. It sends the report again when that part changes. Tests can set
//! the PTP state, or remove AES67 from the capabilities.
//!
//! Clones share one fake engine, so a test keeps a clone to drive it while
//! the session owns the other.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::net::Ipv4Addr;
use std::rc::Rc;

use lambda_model::{
    AES67_CHANNELS, BusProfile, Change, ClockSource, CueId, DirectTap, Edit, FxId, FxKind,
    MAX_PAYLOAD_BYTES, MAX_STREAM_CHANNELS, MidiPattern, ModelError, ObjectRef, PacketTime,
    ParamSet, PluginParamId, PluginPlatform, PluginRef, Preset, PtpDomain, Scene, SceneId,
    ScenePointers, Show, ShowId, factory_preset, factory_presets,
};
use lambda_protocol::{
    Accepted, Aes67Report, Aes67Support, Backend, BackendKind, Budget, BudgetBasis, Capabilities,
    ClientHello, ClientMessage, ClockIdentity, ClockReport, Delta, DriverReport, DriverSettings,
    DriverState, DriverValue, DspLoad, EditorInput, EditorMode, EngineHello, EngineId, EngineKind,
    EngineMessage, ExtraDevice, Failure, FoundStream, FxSupport, GroupLatency, HostChange,
    HostReport, HostRequest, HostSettings, InputReport, Limit, LoudnessRequest, LoudnessSupport,
    MAX_PRESET_PAGE, MeterFrame, MeterSupport, PROTOCOL_VERSION, PackageHash, Picture, PictureRect,
    PictureWindow, PluginLimits, PluginParam, PluginRequest, PresetEntry, PresetPage,
    PresetRequest, PtpState, RackFloor, RackPlatform, Reason, RefClock, Refusal, RefusalReason,
    Rejected, Request, RequestId, Response, Revision, RunId, SceneRequest, ScreenRequest,
    ShowEntry, ShowRequest, StateMode, StreamEncoding, StreamReport, StreamState, Subscribe,
    Subscribed, Transaction, VmRequest,
};
use uuid::Uuid;

use crate::connect::ConnectError;
use crate::link::{EngineLink, LinkClosed, LinkState};

/// The block size that the fake declares, in frames.
const BLOCK_FRAMES: u16 = 64;
/// The fake DSP cost of one channel, bus or FX instance, in nanoseconds per
/// block.
pub const OBJECT_COST_NS: u64 = 50_000;
/// The name of the fake's local device.
pub const LOCAL_DEVICE: &str = "fake-device";
/// The I/O channels of each fake backend, in and out. The AES67 backend
/// has [`AES67_CHANNELS`].
pub const IO_CHANNELS: u16 = 16;
/// The PTP grandmaster of the fake's network.
pub const GRANDMASTER: ClockIdentity =
    ClockIdentity([0x39, 0xa7, 0x94, 0xff, 0xfe, 0x07, 0xcb, 0xd0]);

/// A fake engine behind an [`EngineLink`].
#[derive(Clone)]
pub struct FakeLink(Rc<RefCell<FakeEngine>>);

#[allow(
    clippy::struct_excessive_bools,
    reason = "each bool is one independent switch of the fake"
)]
struct FakeEngine {
    state: LinkState,
    engine: EngineId,
    run: RunId,
    show: Show,
    library: Vec<Show>,
    /// The chunks of a show or preset file upload so far.
    upload: Vec<u8>,
    presets: Vec<Preset>,
    revision: Revision,
    structural: Revision,
    history: Vec<Delta>,
    budget: Option<u64>,
    subscription: Option<Subscribe>,
    staged: Vec<Delta>,
    outbox: VecDeque<EngineMessage>,
    failure: Option<ConnectError>,
    host: HostReport,
    fx: Vec<FxKind>,
    local: bool,
    aes67: bool,
    ptp: PtpState,
    found: Vec<FoundStream>,
    hand_overs: usize,
    vm_requests: Vec<VmRequest>,
    clear_solos: usize,
    held: bool,
    settings: HostSettings,
    host_requests: Vec<HostRequest>,
    port_names: (Vec<String>, Vec<String>),
    /// The local devices in place of the JACK device, if set.
    local_backends: Option<Vec<Backend>>,
    meters: Option<MeterSupport>,
    loudness: Option<LoudnessSupport>,
    loudness_requests: Vec<LoudnessRequest>,
    /// How the capabilities declare plug-in editors.
    editors: Option<EditorMode>,
    /// The window of the streamed editor of an instance, or of the VM
    /// screen (no instance): its size and colour.
    window: Option<(Option<FxId>, u16, u16, [u8; 3])>,
    /// True once the client got the whole window.
    window_sent: bool,
    /// The picture request that waits for a change.
    picture: Option<RequestId>,
    /// Every plug-in request, in order.
    plugin_requests: Vec<PluginRequest>,
    /// The sets that take back the last recall, and the pointers before it.
    undo: Option<(Vec<ParamSet>, ScenePointers)>,
    /// The client's access, which the fake checks as the server does.
    access: lambda_protocol::Access,
    /// The requests that the access refused, in order.
    refused: Vec<Request>,
    /// The paired clients that a clients request lists.
    clients: Vec<lambda_protocol::PairedClient>,
    /// The autosave generations that an autosaves request lists.
    autosaves: Vec<lambda_protocol::AutosaveEntry>,
}

impl FakeLink {
    /// A connected fake engine that runs `show`, at revision 0.
    pub fn new(show: Show) -> Self {
        Self(Rc::new(RefCell::new(FakeEngine {
            state: LinkState::Connected,
            engine: EngineId(Uuid::now_v7()),
            run: RunId::generate(),
            show,
            library: Vec::new(),
            upload: Vec::new(),
            presets: Vec::new(),
            revision: Revision(0),
            structural: Revision(0),
            history: Vec::new(),
            budget: None,
            subscription: None,
            staged: Vec::new(),
            access: lambda_protocol::Access::Full,
            refused: Vec::new(),
            clients: Vec::new(),
            autosaves: Vec::new(),
            outbox: VecDeque::new(),
            failure: None,
            host: HostReport {
                clock: ClockReport::Running,
                fault: None,
                unadmitted: Vec::new(),
                midi: InputReport::Running,
                osc: InputReport::Off,
                aes67: None,
                racks: Vec::new(),
                redundancy: None,
                devices: None,
                vm: None,
                preamps: Vec::new(),
                compensation: None,
                renderers: Vec::new(),
                drivers: Vec::new(),
                recovery: None,
                recall: None,
                surface: Vec::new(),
                plugins: None,
            },
            fx: FxKind::ALL.to_vec(),
            local: false,
            aes67: true,
            ptp: PtpState::Following,
            found: found_streams(),
            hand_overs: 0,
            vm_requests: Vec::new(),
            clear_solos: 0,
            held: false,
            settings: HostSettings {
                name: "Fake engine".to_owned(),
                block: BLOCK_FRAMES,
                blocks: None,
                midi_inputs: Vec::new(),
                midi_available: Some(vec!["X-Touch".to_owned(), "Keys".to_owned()]),
                tunnel_interfaces: vec!["10.0.0.2/24".to_owned()],
                aes67_interface: Some("192.168.10.2/24".to_owned()),
                aes67_master: Some(250),
                workers: None,
                budget: None,
                midi_outputs: Vec::new(),
                midi_outputs_available: Some(vec!["X-Touch".to_owned(), "Lamps".to_owned()]),
                devices: Vec::new(),
                plugins: Some(fake_plugin_limits()),
                preamp_owner: Vec::new(),
                drivers: Vec::new(),
                surface: None,
            },
            host_requests: Vec::new(),
            port_names: (Vec::new(), Vec::new()),
            local_backends: None,
            meters: None,
            loudness: None,
            loudness_requests: Vec::new(),
            editors: None,
            window: None,
            window_sent: false,
            picture: None,
            plugin_requests: Vec::new(),
            undo: None,
        })))
    }

    /// The host requests that the fake answered, in order.
    pub fn host_requests(&self) -> Vec<HostRequest> {
        self.0.borrow().host_requests.clone()
    }

    /// The host settings of the fake.
    pub fn host_settings(&self) -> HostSettings {
        self.0.borrow().settings.clone()
    }

    /// The preamp drivers of the fake's host report, as the driver changes
    /// leave them.
    pub fn drivers(&self) -> Vec<DriverReport> {
        self.0.borrow().host.drivers.clone()
    }

    /// Replaces the host settings, as a change on the engine's machine
    /// does. A screen sees them at its next read.
    pub fn set_host_settings(&self, settings: HostSettings) {
        self.0.borrow_mut().settings = settings;
    }

    /// Lists `backends` as the local devices in place of the JACK device,
    /// from the next hello. A `Devices` change takes its new devices from
    /// them.
    pub fn set_local_backends(&self, backends: Vec<Backend>) {
        self.0.borrow_mut().local_backends = Some(backends);
    }

    /// Names the input and output channels of the local device, from the
    /// next hello.
    pub fn set_port_names(&self, inputs: Vec<String>, outputs: Vec<String>) {
        self.0.borrow_mut().port_names = (inputs, outputs);
    }

    /// The `HandOver` requests that the fake answered.
    pub fn hand_overs(&self) -> usize {
        self.0.borrow().hand_overs
    }

    /// The VM requests that the fake answered, in order.
    pub fn vm_requests(&self) -> Vec<VmRequest> {
        self.0.borrow().vm_requests.clone()
    }

    /// The user presets, in the order they were first saved.
    pub fn presets(&self) -> Vec<Preset> {
        self.0.borrow().presets.clone()
    }

    /// Stores user presets as a save from another client does.
    ///
    /// # Panics
    ///
    /// A preset that a save would refuse (a test error).
    pub fn store_presets(&self, presets: impl IntoIterator<Item = Preset>) {
        let mut engine = self.0.borrow_mut();
        for preset in presets {
            let answer = engine.preset_request(PresetRequest::Save(Box::new(preset)));
            assert_eq!(answer, Response::Done, "a fake preset must save");
        }
    }

    /// The `ClearSolo` requests that the fake answered.
    pub fn clear_solos(&self) -> usize {
        self.0.borrow().clear_solos
    }

    /// The running show.
    pub fn show(&self) -> Show {
        self.0.borrow().show.clone()
    }

    /// The stored shows, in the order they came.
    pub fn library(&self) -> Vec<Show> {
        self.0.borrow().library.clone()
    }

    /// The revision of the running show.
    pub fn revision(&self) -> Revision {
        self.0.borrow().revision
    }

    /// Every delta that the fake committed in this run, in order.
    pub fn history(&self) -> Vec<Delta> {
        self.0.borrow().history.clone()
    }

    /// Holds the messages to the client while `held`, as a slow link
    /// does: the engine still commits at once, and its messages come, in
    /// order, when the hold ends.
    pub fn hold(&self, held: bool) {
        self.0.borrow_mut().held = held;
    }

    /// Sets the DSP budget in nanoseconds per block. Every channel, bus and
    /// FX instance costs [`OBJECT_COST_NS`]. A transaction above the budget
    /// is rejected and names the objects it adds. `None`: no limit.
    pub fn set_budget(&self, budget_ns: Option<u64>) {
        self.0.borrow_mut().budget = budget_ns;
    }

    /// Commits a change from another client, MIDI or a recall.
    ///
    /// # Panics
    ///
    /// The change does not apply to the running show (a test error).
    pub fn commit(&self, change: Change) {
        let mut engine = self.0.borrow_mut();
        let groups = FakeLink::group_latencies(&engine.show);
        let applied = engine.show.apply_change(&change);
        assert_eq!(applied, Ok(()), "a fake commit must apply");
        engine.commit(change);
        if FakeLink::group_latencies(&engine.show) != groups {
            let capabilities = engine.capabilities_message();
            engine.outbox.push_back(capabilities);
        }
        engine.flush();
        engine.report_aes67();
    }

    /// Sends a meter frame to the subscriber.
    pub fn send_meters(&self, frame: MeterFrame) {
        self.0
            .borrow_mut()
            .outbox
            .push_back(EngineMessage::Meters(frame));
    }

    /// Gives the client `access`, as the server does: the access message,
    /// and from now on every request that it refuses fails.
    pub fn set_access(&self, access: lambda_protocol::Access) {
        let mut engine = self.0.borrow_mut();
        engine.access = access.clone();
        engine.outbox.push_back(EngineMessage::Access(access));
    }

    /// Sets the paired clients that a clients request lists.
    pub fn set_clients(&self, clients: Vec<lambda_protocol::PairedClient>) {
        self.0.borrow_mut().clients = clients;
    }

    /// Sets the autosave generations that an autosaves request lists.
    pub fn set_autosaves(&self, autosaves: Vec<lambda_protocol::AutosaveEntry>) {
        self.0.borrow_mut().autosaves = autosaves;
    }

    /// The requests that the access refused, in order.
    pub fn refused(&self) -> Vec<Request> {
        self.0.borrow().refused.clone()
    }

    /// Sends any message, for example a delta out of order.
    pub fn push(&self, message: EngineMessage) {
        self.0.borrow_mut().outbox.push_back(message);
    }

    /// Reports a MIDI message that the engine received, if the subscriber
    /// asks for MIDI.
    pub fn send_midi(&self, pattern: MidiPattern) {
        let mut engine = self.0.borrow_mut();
        if engine
            .subscription
            .as_ref()
            .is_some_and(|subscribe| subscribe.midi)
        {
            engine.outbox.push_back(EngineMessage::Midi(pattern));
        }
    }

    /// Sends a new host report while the link is open, and after each
    /// later hello. The AES67 part is the fake's own.
    pub fn send_host(&self, mut report: HostReport) {
        let mut engine = self.0.borrow_mut();
        report.aes67 = engine.aes67_report();
        if engine.state == LinkState::Connected {
            engine
                .outbox
                .push_back(EngineMessage::Host(Box::new(report.clone())));
        }
        engine.host = report;
    }

    /// Runs only the FX kinds in `kinds`, from the next hello.
    pub fn set_fx(&self, kinds: &[FxKind]) {
        self.0.borrow_mut().fx = kinds.to_vec();
    }

    /// Declares FX detail meters and the analyser in the capabilities, from
    /// the next hello. `None` (the default): strip meters only.
    pub fn set_meters(&self, meters: Option<MeterSupport>) {
        self.0.borrow_mut().meters = meters;
    }

    /// Declares the metered-tap meters in the capabilities, from the next
    /// hello. `None` (the default): none.
    pub fn set_loudness(&self, loudness: Option<LoudnessSupport>) {
        self.0.borrow_mut().loudness = loudness;
    }

    /// The loudness requests that the fake took, in order.
    pub fn loudness_requests(&self) -> Vec<LoudnessRequest> {
        self.0.borrow().loudness_requests.clone()
    }

    /// The latest subscription, while the link is open.
    pub fn subscription(&self) -> Option<Subscribe> {
        self.0.borrow().subscription.clone()
    }

    /// Declares AES67 in the capabilities, or not, from the next hello.
    pub fn set_aes67(&self, aes67: bool) {
        self.0.borrow_mut().aes67 = aes67;
    }

    /// Sets the PTP state of the AES67 clock. The grandmaster goes while
    /// unlocked.
    pub fn set_ptp(&self, state: PtpState) {
        let mut engine = self.0.borrow_mut();
        engine.ptp = state;
        if engine.state == LinkState::Connected {
            engine.report_aes67();
        }
    }

    /// Declares how the capabilities show plug-in editors, from the next
    /// hello.
    pub fn set_editors(&self, editors: Option<EditorMode>) {
        self.0.borrow_mut().editors = editors;
    }

    /// Gives the streamed editor of `fx` a `width` × `height` window of one
    /// colour. A picture request that waits gets it at once.
    pub fn set_window(&self, fx: FxId, width: u16, height: u16, rgb: [u8; 3]) {
        self.show_window(Some(fx), width, height, rgb);
    }

    /// Gives the VM a `width` × `height` screen of one colour. A picture
    /// request that waits gets it at once.
    pub fn set_vm_screen(&self, width: u16, height: u16, rgb: [u8; 3]) {
        self.show_window(None, width, height, rgb);
    }

    fn show_window(&self, fx: Option<FxId>, width: u16, height: u16, rgb: [u8; 3]) {
        let mut engine = self.0.borrow_mut();
        engine.window = Some((fx, width, height, rgb));
        engine.window_sent = false;
        if let Some(id) = engine.picture.take() {
            let picture = engine.window_picture(None);
            engine.answer_picture(id, picture);
        }
    }

    /// Paints a rectangle of the window in `rgb`. A picture request that
    /// waits gets it; else the fake drops it.
    pub fn paint(&self, (x, y, width, height): (u16, u16, u16, u16), rgb: [u8; 3]) {
        let mut engine = self.0.borrow_mut();
        if let Some(id) = engine.picture.take() {
            let picture = engine.window_picture(Some((x, y, width, height, rgb)));
            engine.answer_picture(id, picture);
        }
    }

    /// The input that the streamed editors got, in order.
    pub fn editor_inputs(&self) -> Vec<EditorInput> {
        (self.0.borrow().plugin_requests.iter())
            .filter_map(|request| match request {
                PluginRequest::Input(_, input) => Some(input.clone()),
                _ => None,
            })
            .collect()
    }

    /// Every plug-in request so far, in order.
    pub fn plugin_requests(&self) -> Vec<PluginRequest> {
        self.0.borrow().plugin_requests.clone()
    }

    /// Marks the link as local: this process hosts the engine.
    pub fn set_local(&self, local: bool) {
        self.0.borrow_mut().local = local;
    }

    /// Closes the link because of `failure`.
    pub fn fail(&self, failure: ConnectError) {
        self.set_state(LinkState::Disconnected);
        self.0.borrow_mut().failure = Some(failure);
    }

    /// Opens or closes the link. Closing drops the subscription and every
    /// message in flight.
    pub fn set_state(&self, state: LinkState) {
        let mut engine = self.0.borrow_mut();
        engine.state = state;
        engine.failure = None;
        if state != LinkState::Connected {
            engine.subscription = None;
            engine.outbox.clear();
        }
    }

    /// Restarts the engine: a new run ID and an empty delta history. The
    /// revision counts from 0 again. The link stays as it is.
    pub fn restart(&self) {
        let mut engine = self.0.borrow_mut();
        engine.run = RunId::generate();
        engine.revision = Revision(0);
        engine.structural = Revision(0);
        engine.history.clear();
        engine.subscription = None;
        engine.outbox.clear();
    }

    /// The capabilities of the fake: a PC engine that runs the FX kinds
    /// `fx`, every bus profile and direct output tap, at the show's rate,
    /// with a JACK device and Tunnel of [`IO_CHANNELS`] in and out each. With `aes67`, it runs AES67 as a PC engine does, and has
    /// the AES67 backend.
    pub fn capabilities(show: &Show, fx: &[FxKind], aes67: bool) -> Capabilities {
        let backend = |kind, name: &str, channels| Backend {
            kind,
            name: name.to_owned(),
            inputs: channels,
            outputs: channels,
            input_names: Vec::new(),
            output_names: Vec::new(),
        };
        let mut backends = vec![
            backend(BackendKind::Jack, LOCAL_DEVICE, IO_CHANNELS),
            backend(BackendKind::Tunnel, "Tunnel", IO_CHANNELS),
        ];
        if aes67 {
            backends.push(backend(BackendKind::Aes67, "AES67", AES67_CHANNELS));
        }
        let load = DspLoad {
            used_ns: 0,
            budget_ns: 933_333,
        };
        Capabilities {
            kind: EngineKind::Pc,
            rates: vec![show.rate],
            block_frames: BLOCK_FRAMES,
            latency: u32::from(BLOCK_FRAMES),
            backends,
            fx: fx
                .iter()
                .map(|&kind| FxSupport { kind, schema: 1 })
                .collect(),
            bus_profiles: BusProfile::ALL.to_vec(),
            workers: 1,
            budget: Budget {
                basis: BudgetBasis::Estimate,
                load,
            },
            direct_taps: DirectTap::ALL.to_vec(),
            aes67: aes67.then(|| Aes67Support {
                packet_times: PacketTime::ALL.to_vec(),
                max_payload: MAX_PAYLOAD_BYTES,
                max_channels: MAX_STREAM_CHANNELS,
            }),
            meters: None,
            key_lags: Vec::new(),
            plugin_editors: None,
            max_channel_delay_ms: *lambda_model::range::ALIGN_MS.end(),
            bus_formats: lambda_model::BusFormat::ALL.to_vec(),
            loudness: None,
            groups: FakeLink::group_latencies(show),
            renderers: vec![lambda_model::RendererProtocol::AdmOsc],
            automix: true,
        }
    }

    /// The latency of each alignment group of `show`, as an engine with no
    /// path latency gives it: one block, or the fixed latency if that is
    /// longer; "over" when the fixed latency is under one block.
    pub fn group_latencies(show: &Show) -> Vec<GroupLatency> {
        let block = u32::from(BLOCK_FRAMES);
        let group = |group, fixed_us: Option<u32>| {
            let fixed = fixed_us.map(|us| {
                let frames = (u64::from(us) * u64::from(show.rate.hz())).div_ceil(1_000_000);
                u32::try_from(frames).unwrap_or(u32::MAX)
            });
            GroupLatency {
                group,
                latency: fixed.map_or(block, |fixed| fixed.max(block)),
                fixed,
                over: fixed.is_some_and(|fixed| fixed < block),
            }
        };
        std::iter::once(group(None, show.patch.default_fixed_us))
            .chain((show.patch.groups.iter()).map(|g| group(Some(g.id), g.fixed_us)))
            .collect()
    }
}

/// The streams that the fake's SAP finds: a stage box that the demo show
/// at 48 kHz receives, a recorder at 96 kHz, and a stream in an encoding
/// that Lambda does not receive.
fn found_streams() -> Vec<FoundStream> {
    let ptp = RefClock::Ptp {
        grandmaster: GRANDMASTER,
        domain: PtpDomain::default(),
    };
    let stream =
        |session: &str, host: u8, channels, rate_hz, encoding, packet_frames| FoundStream {
            session: session.to_owned(),
            source: Ipv4Addr::new(192, 168, 1, host),
            group: Ipv4Addr::new(239, 69, 0, host),
            port: 5004,
            channels,
            rate_hz,
            encoding,
            packet_frames,
            refclk: ptp,
        };
    vec![
        stream("Stage box", 20, 8, 48_000, StreamEncoding::L24, 48),
        stream("Recorder", 21, 2, 96_000, StreamEncoding::L24, 96),
        stream("Video", 22, 2, 48_000, StreamEncoding::Other, 48),
    ]
}

impl EngineLink for FakeLink {
    fn send(&mut self, message: ClientMessage) -> Result<(), LinkClosed> {
        let mut engine = self.0.borrow_mut();
        if engine.state != LinkState::Connected {
            return Err(LinkClosed);
        }
        match message {
            ClientMessage::Hello(hello) => engine.hello(hello),
            ClientMessage::Request(id, request) => engine.request(id, request),
            ClientMessage::Ping => engine.outbox.push_back(EngineMessage::Pong),
        }
        Ok(())
    }

    fn poll(&mut self) -> Option<EngineMessage> {
        let mut engine = self.0.borrow_mut();
        if engine.held {
            return None;
        }
        engine.outbox.pop_front()
    }

    fn state(&self) -> LinkState {
        self.0.borrow().state
    }

    fn failure(&self) -> Option<ConnectError> {
        self.0.borrow().failure
    }

    fn is_local(&self) -> bool {
        self.0.borrow().local
    }
}

impl FakeEngine {
    fn hello(&mut self, hello: ClientHello) {
        if !PROTOCOL_VERSION.is_compatible(hello.version) {
            self.outbox.push_back(EngineMessage::Refused(Refusal {
                version: PROTOCOL_VERSION,
                reason: RefusalReason::UnsupportedVersion,
            }));
            return;
        }
        self.outbox.push_back(EngineMessage::Hello(EngineHello {
            version: PROTOCOL_VERSION,
            engine: self.engine,
            run: self.run,
        }));
        let capabilities = self.capabilities_message();
        self.outbox.push_back(capabilities);
        self.host.aes67 = self.aes67_report();
        self.outbox
            .push_back(EngineMessage::Host(Box::new(self.host.clone())));
    }

    /// The capabilities now, with the names of the local device.
    fn capabilities_message(&self) -> EngineMessage {
        let mut capabilities = FakeLink::capabilities(&self.show, &self.fx, self.aes67);
        capabilities.meters = self.meters;
        capabilities.loudness = self.loudness;
        if let Some(local) = &self.local_backends {
            capabilities
                .backends
                .retain(|backend| matches!(backend.kind, BackendKind::Tunnel | BackendKind::Aes67));
            capabilities.backends.splice(0..0, local.iter().cloned());
        }
        capabilities.plugin_editors = self.editors;
        if let Some(local) = capabilities
            .backends
            .iter_mut()
            .find(|backend| backend.name == LOCAL_DEVICE)
        {
            (local.input_names, local.output_names) = self.port_names.clone();
        }
        EngineMessage::Capabilities(Box::new(capabilities))
    }

    /// Answers a host request as a host does, on settings in memory.
    fn host_request(&mut self, request: HostRequest, then: &mut Vec<EngineMessage>) -> Response {
        self.host_requests.push(request.clone());
        match request {
            HostRequest::Vm(request) if self.host.vm.is_some() => {
                self.vm_requests.push(request);
                Response::Done
            }
            HostRequest::VmScreen(_) if self.host.vm.is_some() => {
                if let Some(earlier) = self.picture.take() {
                    self.outbox
                        .push_back(EngineMessage::Response(earlier, Box::new(Response::Done)));
                }
                Response::Done
            }
            HostRequest::VmInstall { .. } if self.host.vm.is_some() => Response::Done,
            HostRequest::Vm(_) | HostRequest::VmScreen(_) | HostRequest::VmInstall { .. } => {
                Response::Failed(Failure::NoVm)
            }
            // As a host with no MIDI output and no network: a MIDI send
            // names no output of its settings; an OSC send goes.
            HostRequest::SendNow(lambda_model::SceneSend::Midi { .. }) => {
                Response::HostRefused("the host settings name no such MIDI output".to_owned())
            }
            HostRequest::Read => Response::HostSettings {
                settings: Box::new(self.settings.clone()),
                effects: Vec::new(),
            },
            HostRequest::Change(changes) => {
                let mut settings = self.settings.clone();
                let mut drivers = self.host.drivers.clone();
                for change in &changes {
                    let local = self.local_backends.as_deref().unwrap_or_default();
                    if let Err(reason) = fake_change(&mut settings, &mut drivers, change, local) {
                        return Response::HostRefused(reason.to_owned());
                    }
                }
                self.settings = settings;
                if drivers != self.host.drivers {
                    self.host.drivers = drivers;
                    then.push(EngineMessage::Host(Box::new(self.host.clone())));
                }
                Response::HostSettings {
                    settings: Box::new(self.settings.clone()),
                    effects: changes
                        .iter()
                        .map(|change| change.effect(&self.show.clock))
                        .collect(),
                }
            }
            HostRequest::Devices => {
                then.push(self.capabilities_message());
                Response::Done
            }
            HostRequest::ClearPluginCosts(class) => {
                if let Some(limits) = &mut self.settings.plugins {
                    (limits.costs)
                        .retain(|cost| class.as_ref().is_some_and(|c| cost.class_id != *c));
                }
                Response::Done
            }
            HostRequest::SendNow(lambda_model::SceneSend::Osc { .. })
            | HostRequest::ScanPlugins
            | HostRequest::Restart
            | HostRequest::MeasureCosts
            | HostRequest::ClearCompensation(_) => Response::Done,
            // The fake has no server: the paired clients are those set.
            HostRequest::Clients(_) => Response::Clients(self.clients.clone()),
            // The fake has no recorder; the requests are recorded above.
            HostRequest::Recorder(_) => Response::Failed(Failure::Unsupported),
            HostRequest::DismissRecovery => {
                if self.host.recovery.take().is_some() {
                    then.push(EngineMessage::Host(Box::new(self.host.clone())));
                }
                Response::Done
            }
            HostRequest::StartDriver(name) => {
                let Some(driver) = (self.host.drivers.iter_mut()).find(|d| d.name == name) else {
                    return Response::HostRefused(NOT_INSTALLED.to_owned());
                };
                match driver.state {
                    DriverState::Off | DriverState::Changed | DriverState::Unusable(_) => {
                        Response::HostRefused("the preamp driver is not on".to_owned())
                    }
                    DriverState::Starting | DriverState::Running => Response::Done,
                    DriverState::Stopped(_) => {
                        driver.state = DriverState::Running;
                        then.push(EngineMessage::Host(Box::new(self.host.clone())));
                        Response::Done
                    }
                }
            }
        }
    }

    /// Starts or ends the virtual soundcheck as the engine does: its own
    /// change from the running show.
    fn soundcheck(&mut self, on: bool) -> Response {
        let change = if on {
            self.show.soundcheck_start()
        } else {
            self.show.soundcheck_return()
        };
        let Some((edits, sets)) = change else {
            return Response::Committed(self.revision);
        };
        let base = self.revision;
        match self.transaction(Transaction { base, edits }, sets) {
            Response::Accepted(accepted) => Response::Committed(accepted.revision),
            refused => refused,
        }
    }

    /// Restarts the engine: the answer to request `id`, then a new run
    /// with a new greeting.
    fn restart(&mut self, id: RequestId) {
        let mut then = Vec::new();
        self.host_request(HostRequest::Restart, &mut then);
        self.run = RunId::generate();
        self.revision = Revision(0);
        self.structural = Revision(0);
        self.history.clear();
        self.subscription = None;
        self.outbox
            .push_back(EngineMessage::Response(id, Box::new(Response::Done)));
        self.hello(ClientHello {
            version: PROTOCOL_VERSION,
            token: None,
        });
    }

    fn request(&mut self, id: RequestId, request: Request) {
        if !self.access.allows(&request) {
            let failure = self.access.refusal();
            self.refused.push(request);
            let response = Response::Failed(failure);
            self.outbox
                .push_back(EngineMessage::Response(id, Box::new(response)));
            return;
        }
        let mut then = Vec::new();
        let response = match request {
            Request::Subscribe(subscribe) => self.subscribe(subscribe, &mut then),
            Request::Transaction(transaction) => self.transaction(transaction, Vec::new()),
            Request::Changes { transaction, sets } => self.transaction(transaction, sets),
            Request::Soundcheck(true, shown)
                if !self.show.soundcheck.is_on() && shown != self.show.soundcheck_preview() =>
            {
                Response::Failed(Failure::PatchChanged)
            }
            Request::Soundcheck(on, _) => self.soundcheck(on),
            // As the engine: resolved now, refused in a soundcheck.
            Request::AllSources(_) if self.show.soundcheck.is_on() => {
                Response::Failed(Failure::Soundcheck)
            }
            Request::AllSources(side) => {
                let sets = self.show.all_to(side);
                if !sets.is_empty() && self.show.apply_sets(&sets).is_ok() {
                    self.commit(Change::Sets(sets));
                }
                Response::Committed(self.revision)
            }
            Request::Set(mut sets) => {
                // The solo mode, as the engine applies it.
                let extra = self.show.solo_rule(&sets);
                sets.extend(extra);
                match self.show.apply_sets(&sets) {
                    Ok(()) => {
                        self.commit(Change::Sets(sets));
                        Response::Committed(self.revision)
                    }
                    Err(error) => Response::Invalid {
                        revision: self.revision,
                        error,
                    },
                }
            }
            Request::ClearSolo => {
                self.clear_solos += 1;
                let cue =
                    (self.subscription.as_ref()).map_or(CueId::A, |subscribe| subscribe.cue_bus);
                let sets = self.show.clear_solo(cue);

                if !sets.is_empty() && self.show.apply_sets(&sets).is_ok() {
                    self.commit(Change::Sets(sets));
                }
                Response::Committed(self.revision)
            }
            Request::Scene(scene) => self.scene(scene),
            Request::Show(show) => self.show_request(&show),
            Request::Plugin(PluginRequest::Picture { fx, full })
                if self.editors == Some(EditorMode::Stream) =>
            {
                self.plugin_requests
                    .push(PluginRequest::Picture { fx, full });
                let Some(picture) = self.picture_request(id, Some(fx), full) else {
                    return;
                };
                picture
            }
            Request::Host(HostRequest::VmScreen(ScreenRequest::Picture { full }))
                if self.host.vm.is_some() =>
            {
                (self.host_requests).push(HostRequest::VmScreen(ScreenRequest::Picture { full }));
                let Some(picture) = self.picture_request(id, None, full) else {
                    return;
                };
                picture
            }
            Request::Plugin(plugin) => self.plugin_request(&plugin),
            Request::HandOver => {
                self.hand_overs += 1;
                Response::Done
            }
            Request::Peer(_) => Response::Failed(Failure::NotProtected),
            Request::Preset(preset) => self.preset_request(preset),
            Request::Host(HostRequest::Restart) => {
                self.restart(id);
                return;
            }
            Request::Host(host) => self.host_request(host, &mut then),
            Request::Loudness(request) => {
                self.loudness_requests.push(request);
                Response::Done
            }
        };
        // The response goes before the deltas that the request committed.
        self.outbox
            .push_back(EngineMessage::Response(id, Box::new(response)));
        self.flush();
        self.outbox.extend(then);
        self.report_aes67();
    }

    /// The AES67 part of the host report: present with the AES67 clock. A
    /// receive runs when SAP finds its stream at the show rate.
    fn aes67_report(&self) -> Option<Aes67Report> {
        if !matches!(self.show.clock, ClockSource::Aes67 { .. }) {
            return None;
        }
        let rate = self.show.rate.hz();
        let receives = self.show.aes67.receives.iter().map(|receive| {
            let found = self
                .found
                .iter()
                .find(|found| found.session == receive.session);
            let state = match found {
                None => StreamState::Waiting,
                Some(found) if found.rate_hz != rate => {
                    StreamState::Failed(format!("the stream runs at {} Hz", found.rate_hz))
                }
                Some(_) => StreamState::Running,
            };
            StreamReport {
                stream: receive.id,
                state,
            }
        });
        let sends = self.show.aes67.sends.iter().map(|send| StreamReport {
            stream: send.id,
            state: StreamState::Running,
        });
        Some(Aes67Report {
            ptp: self.ptp,
            grandmaster: (self.ptp != PtpState::Unlocked).then_some(GRANDMASTER),
            found: self.found.clone(),
            streams: receives.chain(sends).collect(),
        })
    }

    /// Sends the host report again when its AES67 part changed.
    fn report_aes67(&mut self) {
        let aes67 = self.aes67_report();
        if aes67 != self.host.aes67 {
            self.host.aes67 = aes67;
            self.outbox
                .push_back(EngineMessage::Host(Box::new(self.host.clone())));
        }
    }

    /// Moves the staged deltas to the outbox.
    fn flush(&mut self) {
        let staged = std::mem::take(&mut self.staged);
        self.outbox
            .extend(staged.into_iter().map(EngineMessage::Delta));
    }

    fn subscribe(&mut self, subscribe: Subscribe, then: &mut Vec<EngineMessage>) -> Response {
        let snapshot = match subscribe.state {
            StateMode::Off => None,
            StateMode::Since { run, revision }
                if run == self.run
                    && revision <= self.revision
                    && self
                        .history
                        .first()
                        .is_none_or(|first| first.revision <= revision.next()) =>
            {
                then.extend(
                    self.history
                        .iter()
                        .filter(|delta| delta.revision > revision)
                        .cloned()
                        .map(EngineMessage::Delta),
                );
                None
            }
            // A snapshot holds the scene heads only, as the engine's.
            StateMode::Snapshot | StateMode::Since { .. } => Some(Box::new(Show {
                scene_data: lambda_model::SceneData::default(),
                ..self.show.clone()
            })),
        };
        self.subscription = Some(subscribe);
        Response::Subscribed(Subscribed {
            revision: self.revision,
            snapshot,
            recall: None,
        })
    }

    /// A transaction, and the sets of a combined change on the show after
    /// its edits: both commit, or neither.
    fn transaction(&mut self, transaction: Transaction, mut sets: Vec<ParamSet>) -> Response {
        if transaction.base < self.structural || transaction.base > self.revision {
            return Response::Stale(self.revision);
        }
        // As the engine: Update FX in scenes commits as the new heads.
        let mut edits = Vec::with_capacity(transaction.edits.len());
        for edit in transaction.edits {
            match edit {
                Edit::UpdateFxInScenes { fx, scenes } => {
                    let mut data = std::mem::take(&mut self.show.scene_data);
                    let puts = self.show.update_fx_edits(fx, &scenes, &mut data);
                    self.show.scene_data = data;
                    match puts {
                        Ok(puts) => edits.extend(puts),
                        Err(error) => return self.invalid(error),
                    }
                }
                other => edits.push(other),
            }
        }
        let transaction = Transaction {
            edits,
            ..transaction
        };
        let mut candidate = self.show.clone();
        let applied = candidate.apply(&transaction.edits).and_then(|()| {
            let extra = candidate.solo_rule(&sets);
            sets.extend(extra);
            candidate.apply_sets(&sets)
        });
        if let Err(error) = applied {
            return Response::Invalid {
                revision: self.revision,
                error,
            };
        }
        let needed = cost(&candidate);
        if let Some(available) = self.budget.filter(|budget| needed > *budget) {
            return Response::Rejected(Rejected {
                revision: self.revision,
                reasons: vec![Reason {
                    limit: Limit::DspBudget,
                    needed,
                    available,
                    objects: added(&self.show, &candidate),
                }],
            });
        }
        let groups_before = FakeLink::group_latencies(&self.show);
        self.show = candidate;
        // One revision, as the engine commits it.
        self.commit(if sets.is_empty() {
            Change::Edits(transaction.edits)
        } else {
            Change::Combined {
                edits: transaction.edits,
                sets,
            }
        });
        if FakeLink::group_latencies(&self.show) != groups_before {
            let capabilities = self.capabilities_message();
            self.outbox.push_back(capabilities);
        }
        Response::Accepted(Accepted {
            revision: self.revision,
            load: DspLoad {
                used_ns: 0,
                budget_ns: 933_333,
            },
            latency: u32::from(BLOCK_FRAMES),
        })
    }

    /// Runs a scene request as the engine does: as an edit, or as the
    /// parameter sets of a recall.
    fn scene(&mut self, request: SceneRequest) -> Response {
        let edit = match request {
            SceneRequest::Store {
                id,
                number,
                name,
                ramp,
                scope,
            } => (self.show)
                .capture_scene(id, number, name, ramp, scope)
                .map(Edit::PutScene),
            SceneRequest::Go(expected) => {
                let guard = expected.map_or(
                    lambda_protocol::GoGuard::None,
                    lambda_protocol::GoGuard::Scene,
                );
                return match lambda_protocol::go_scene(&self.show, guard) {
                    Ok(id) => self.recall(id, true),
                    Err(failure) => Response::Failed(failure),
                };
            }
            SceneRequest::GoCue { list, cue, scene } => {
                let guard = lambda_protocol::GoGuard::Cue(list, cue, scene);
                return match lambda_protocol::go_scene(&self.show, guard) {
                    Ok(id) => self.recall(id, true),
                    Err(failure) => Response::Failed(failure),
                };
            }
            SceneRequest::Undo => return self.undo(),
            SceneRequest::Next => Ok(Edit::SetScenePointers(self.show.next_pointers())),
            SceneRequest::Previous => Ok(Edit::SetScenePointers(self.show.previous_pointers())),
            SceneRequest::SetNext(next) => match self.show.set_next_pointers(next) {
                Some(pointers) => Ok(Edit::SetScenePointers(pointers)),
                None => return Response::Failed(Failure::NotInList),
            },
            SceneRequest::SetNextCue(cue) => match self.show.set_next_cue_pointers(cue) {
                Some(pointers) => Ok(Edit::SetScenePointers(pointers)),
                None => return Response::Failed(Failure::NotInList),
            },
            SceneRequest::ActivateList(list) => self
                .show
                .activate_pointers(list)
                .map(Edit::SetScenePointers),
            SceneRequest::CopyScope { from, to } => {
                return match self.show.copy_scope_edits(from, &to) {
                    Ok(edits) if edits.is_empty() => Response::Committed(self.revision),
                    Ok(edits) => self.commit_edits(edits),
                    Err(error) => self.invalid(error),
                };
            }
            SceneRequest::Capture(capture) => return self.capture(capture),
            SceneRequest::Update(id) => self.show.scene(id).cloned().and_then(|scene| {
                let content = self.show.capture_content(&scene.scope);
                let (body, counts) = content.write(&mut self.show.scene_data)?;
                Ok(Edit::PutScene(Scene {
                    body,
                    counts,
                    stored: Some(lambda_model::Stored::of(&scene.scope)),
                    ..scene
                }))
            }),
            SceneRequest::Scope { scene, scope } => self.show.scene(scene).map(|scene| {
                Edit::PutScene(Scene {
                    scope,
                    stored: Some(scene.stored().into_owned()),
                    ..scene.clone()
                })
            }),
            SceneRequest::Safes(scope) => Ok(Edit::SetSafes(scope)),
            SceneRequest::Recall(id) => return self.recall(id, false),
        };
        if edit
            .as_ref()
            .is_ok_and(|edit| *edit == Edit::SetScenePointers(self.show.pointers))
        {
            return Response::Done;
        }
        let applied = edit.and_then(|edit| {
            self.show.apply(std::slice::from_ref(&edit))?;
            Ok(edit)
        });
        match applied {
            Ok(edit) => {
                self.commit(Change::Edits(vec![edit]));
                Response::Committed(self.revision)
            }
            Err(error) => self.invalid(error),
        }
    }

    /// A picture request for the window of `fx`: the whole window at once
    /// when the client does not have it or asks for it, else `None`, and
    /// the request waits for a change.
    fn picture_request(&mut self, id: RequestId, fx: Option<FxId>, full: bool) -> Option<Response> {
        let shows = self.window.is_some_and(|(window, ..)| window == fx);
        if let Some(earlier) = self.picture.take() {
            self.outbox
                .push_back(EngineMessage::Response(earlier, Box::new(Response::Done)));
        }
        if !shows || (self.window_sent && !full) {
            self.picture = Some(id);
            return None;
        }
        Some(self.window_picture(None))
    }

    /// The window's picture: the whole window, or one painted rectangle.
    fn window_picture(&mut self, painted: Option<(u16, u16, u16, u16, [u8; 3])>) -> Response {
        let Some((fx, width, height, rgb)) = self.window else {
            return Response::Failed(Failure::Unsupported);
        };
        let (x, y, w, h, rgb) = painted.unwrap_or((0, 0, width, height, rgb));
        self.window_sent = true;
        let pixels = rgb.repeat(usize::from(w) * usize::from(h));
        Response::Picture(Box::new(Picture {
            fx,
            windows: vec![PictureWindow {
                id: 1,
                x: 0,
                y: 0,
                width,
                height,
            }],
            rects: vec![PictureRect {
                window: 1,
                x,
                y,
                width: w,
                height: h,
                pixels: miniz_oxide::deflate::compress_to_vec(&pixels, 1),
            }],
            control: true,
        }))
    }

    fn answer_picture(&mut self, id: RequestId, picture: Response) {
        self.outbox
            .push_back(EngineMessage::Response(id, Box::new(picture)));
    }

    /// Answers a plug-in request from the fake catalogue.
    fn plugin_request(&mut self, request: &PluginRequest) -> Response {
        self.plugin_requests.push(request.clone());
        let plugin_of = |fx| {
            let instance = self.show.fx(fx).ok()?;
            instance.plugin.as_deref()
        };
        match *request {
            PluginRequest::Catalog => {
                Response::Plugins(fake_plugins().into_iter().map(|(p, _)| p).collect())
            }
            PluginRequest::StopPicture | PluginRequest::Input(..)
                if self.editors == Some(EditorMode::Stream) =>
            {
                if let Some(earlier) = self.picture.take() {
                    self.outbox
                        .push_back(EngineMessage::Response(earlier, Box::new(Response::Done)));
                }
                Response::Done
            }
            PluginRequest::Picture { .. }
            | PluginRequest::StopPicture
            | PluginRequest::Input(..)
            | PluginRequest::PutState(_)
            | PluginRequest::GetState { .. } => Response::Failed(Failure::Unsupported),
            PluginRequest::Params(fx) => {
                let params = plugin_of(fx).and_then(|data| {
                    let (_, params) = fake_plugins()
                        .into_iter()
                        .find(|(plugin, _)| plugin.class_id == data.plugin.class_id)?;
                    Some(params)
                });
                params.map_or(
                    Response::Failed(Failure::Unsupported),
                    Response::PluginParams,
                )
            }
            PluginRequest::State(fx) => plugin_of(fx)
                .map_or(Response::Failed(Failure::Unsupported), |data| {
                    Response::PluginState(data.state.clone())
                }),
            PluginRequest::OpenEditor(fx) | PluginRequest::CloseEditor(fx) => {
                if self.editors.is_some() && plugin_of(fx).is_some() {
                    Response::Done
                } else {
                    Response::Failed(Failure::Unsupported)
                }
            }
        }
    }

    /// Answers a preset request as the engine's preset store does.
    fn preset_request(&mut self, request: PresetRequest) -> Response {
        let user = |presets: &[Preset], id| presets.iter().position(|stored| stored.id == id);
        match request {
            PresetRequest::List { filter, offset } => {
                let mut users: Vec<&Preset> = self.presets.iter().collect();
                users.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
                let all: Vec<PresetEntry> = factory_presets()
                    .map(|preset| PresetEntry::of(&preset))
                    .chain(users.into_iter().map(PresetEntry::of))
                    .filter(|entry| filter.matches(entry.kind))
                    .collect();
                Response::PresetList(PresetPage {
                    offset,
                    total: u32::try_from(all.len()).unwrap_or(u32::MAX),
                    entries: all
                        .into_iter()
                        .skip(usize::try_from(offset).unwrap_or(usize::MAX))
                        .take(MAX_PRESET_PAGE)
                        .collect(),
                })
            }
            PresetRequest::Get(id) if id.is_factory() => factory_preset(id)
                .map_or(Response::Failed(Failure::PresetNotFound), |preset| {
                    Response::Preset(Box::new(preset))
                }),
            PresetRequest::Get(id) => user(&self.presets, id)
                .map_or(Response::Failed(Failure::PresetNotFound), |at| {
                    Response::Preset(Box::new(self.presets[at].clone()))
                }),
            PresetRequest::Save(preset) if preset.factory || preset.id.is_factory() => {
                Response::Failed(Failure::ReadOnly)
            }
            PresetRequest::Save(preset) => {
                if preset.validate().is_err() {
                    return Response::Failed(Failure::BadDocument);
                }
                match user(&self.presets, preset.id) {
                    Some(at) => self.presets[at] = *preset,
                    None => self.presets.push(*preset),
                }
                Response::Done
            }
            PresetRequest::Rename { preset, .. } | PresetRequest::Delete(preset)
                if preset.is_factory() =>
            {
                Response::Failed(Failure::ReadOnly)
            }
            PresetRequest::Rename { preset, name } => {
                let Some(at) = user(&self.presets, preset) else {
                    return Response::Failed(Failure::PresetNotFound);
                };
                let mut renamed = self.presets[at].clone();
                renamed.name = name;
                if renamed.validate().is_err() {
                    return Response::Failed(Failure::BadDocument);
                }
                self.presets[at] = renamed;
                Response::Done
            }
            PresetRequest::Delete(preset) => match user(&self.presets, preset) {
                Some(at) => {
                    self.presets.remove(at);
                    Response::Done
                }
                None => Response::Failed(Failure::PresetNotFound),
            },
            PresetRequest::Export { preset, offset } => {
                let presets = match preset {
                    Some(id) => match user(&self.presets, id) {
                        Some(at) => vec![self.presets[at].clone()],
                        None => return Response::Failed(Failure::PresetNotFound),
                    },
                    None => self.presets.clone(),
                };
                let file = lambda_model::cbor::encode(&lambda_model::PresetFile::new(presets));
                let start = usize::try_from(offset)
                    .unwrap_or(usize::MAX)
                    .min(file.len());
                let end = file.len().min(start + lambda_protocol::MAX_CHUNK);
                Response::PresetChunk(lambda_protocol::Chunk {
                    offset,
                    total: file.len() as u64,
                    data: file[start..end].to_vec(),
                })
            }
            PresetRequest::Import(chunk) => self.import_presets(&chunk),
        }
    }

    /// A chunk of a preset file import, as the engine's store takes it.
    fn import_presets(&mut self, chunk: &lambda_protocol::Chunk) -> Response {
        if chunk.offset != self.upload.len() as u64 {
            self.upload.clear();
            return Response::Failed(Failure::ChunkOrder);
        }
        self.upload.extend_from_slice(&chunk.data);
        if (self.upload.len() as u64) < chunk.total {
            return Response::Done;
        }
        match lambda_model::PresetFile::load(&std::mem::take(&mut self.upload)) {
            Ok(presets) => {
                for preset in presets {
                    match self
                        .presets
                        .iter()
                        .position(|stored| stored.id == preset.id)
                    {
                        Some(at) => self.presets[at] = preset,
                        None => self.presets.push(preset),
                    }
                }
                Response::Done
            }
            Err(_) => Response::Failed(Failure::BadDocument),
        }
    }

    fn show_request(&mut self, request: &ShowRequest) -> Response {
        match request {
            ShowRequest::List => Response::ShowList(
                self.library
                    .iter()
                    .map(|show| ShowEntry {
                        id: show.id,
                        name: show.name.clone(),
                    })
                    .collect(),
            ),
            ShowRequest::Save => {
                let id = self.show.id;
                self.library.retain(|stored| stored.id != id);
                self.library.push(self.show.clone());
                Response::Done
            }
            ShowRequest::Load(id) => {
                let Some(stored) = self.library.iter().find(|stored| stored.id == *id) else {
                    return Response::Failed(Failure::ShowNotFound);
                };
                let mut show = stored.clone();
                show.pointers.undo = false;
                self.show = show;
                self.undo = None;
                self.commit(Change::Show(Box::new(self.show.clone())));
                Response::Committed(self.revision)
            }
            ShowRequest::New { name, starter } => {
                let mut show = Show::new(
                    ShowId::generate(),
                    name.clone(),
                    self.show.rate,
                    self.show.clock.clone(),
                );
                if let Err(error) = starter
                    .edits(IO_CHANNELS, IO_CHANNELS)
                    .and_then(|edits| show.apply(&edits))
                {
                    return self.invalid(error);
                }
                self.show = show;
                self.undo = None;
                self.commit(Change::Show(Box::new(self.show.clone())));
                Response::Committed(self.revision)
            }
            ShowRequest::Autosaves => Response::Autosaves(self.autosaves.clone()),
            ShowRequest::LoadAutosave(_) => Response::Failed(Failure::ShowNotFound),
            ShowRequest::SaveAs { name } => {
                self.show.id = ShowId::generate();
                self.show.name.clone_from(name);
                self.library.push(self.show.clone());
                self.commit(Change::Show(Box::new(self.show.clone())));
                Response::Committed(self.revision)
            }
            ShowRequest::Delete(id) => {
                let before = self.library.len();
                self.library.retain(|stored| stored.id != *id);
                if self.library.len() == before {
                    Response::Failed(Failure::ShowNotFound)
                } else {
                    Response::Done
                }
            }
            ShowRequest::Rename { show, name } => {
                let Some(stored) = self.library.iter_mut().find(|stored| stored.id == *show) else {
                    return Response::Failed(Failure::ShowNotFound);
                };
                stored.name.clone_from(name);
                if self.show.id != *show {
                    return Response::Done;
                }
                let edits = vec![Edit::RenameShow(name.clone())];
                if let Err(error) = self.show.apply(&edits) {
                    return self.invalid(error);
                }
                self.commit(Change::Edits(edits));
                Response::Committed(self.revision)
            }
            ShowRequest::Upload(_) | ShowRequest::Download { .. } => self.transfer(request),
        }
    }

    /// A chunk of a show upload or download, as the engine's store takes
    /// and gives them.
    fn transfer(&mut self, request: &ShowRequest) -> Response {
        match request {
            ShowRequest::Upload(chunk) => {
                if chunk.offset != self.upload.len() as u64 {
                    self.upload.clear();
                    return Response::Failed(Failure::ChunkOrder);
                }
                self.upload.extend_from_slice(&chunk.data);
                if (self.upload.len() as u64) < chunk.total {
                    return Response::Done;
                }
                match lambda_model::load_show(&std::mem::take(&mut self.upload)) {
                    Ok(show) => {
                        self.library.retain(|stored| stored.id != show.id);
                        self.library.push(show);
                        Response::Done
                    }
                    Err(_) => Response::Failed(Failure::BadDocument),
                }
            }
            ShowRequest::Download { show, offset } => {
                let Some(stored) = self.library.iter().find(|stored| stored.id == *show) else {
                    return Response::Failed(Failure::ShowNotFound);
                };
                let document = lambda_model::cbor::encode(stored);
                let start = usize::try_from(*offset)
                    .unwrap_or(usize::MAX)
                    .min(document.len());
                let end = document.len().min(start + lambda_protocol::MAX_CHUNK);
                Response::ShowChunk(lambda_protocol::Chunk {
                    offset: *offset,
                    total: document.len() as u64,
                    data: document[start..end].to_vec(),
                })
            }
            _ => Response::Failed(Failure::Unsupported),
        }
    }

    /// Applies `edits` and commits them, as the engine's own edits.
    fn commit_edits(&mut self, edits: Vec<Edit>) -> Response {
        match self.show.apply(&edits) {
            Ok(()) => {
                self.commit(Change::Edits(edits));
                Response::Committed(self.revision)
            }
            Err(error) => self.invalid(error),
        }
    }

    /// A capture into scenes at once, as the engine commits it.
    fn capture(&mut self, capture: lambda_protocol::SceneCapture) -> Response {
        let heads = self
            .show
            .capture_scenes(&capture.scenes)
            .and_then(|scenes| {
                let reference = (capture.reference)
                    .map(|id| {
                        self.show
                            .scene(id)
                            .and_then(|scene| self.show.scene_content(scene))
                    })
                    .transpose()?;
                let run = lambda_model::Capture::new(&self.show, capture.part, reference.as_ref());
                let mut data = std::mem::take(&mut self.show.scene_data);
                let heads = run.run(&scenes, &mut data);
                self.show.scene_data = data;
                heads
            });
        match heads {
            Ok(heads) if heads.is_empty() => Response::Committed(self.revision),
            Ok(heads) => self.commit_edits(heads.into_iter().map(Edit::PutScene).collect()),
            Err(error) => self.invalid(error),
        }
    }

    /// Applies the recall plan of a scene at once, then sets the pointers
    /// (by Go: `go`), keeps the undo record and runs the scene's actions,
    /// as the engine does.
    fn recall(&mut self, id: SceneId, go: bool) -> Response {
        let plan = match (self.show.scene(id)).and_then(|scene| {
            let content = self.show.scene_content(scene)?;
            Ok(self.show.plan_recall(scene, &content))
        }) {
            Ok(plan) => plan,
            Err(error) => return self.invalid(error),
        };
        let sets: Vec<_> = plan.start.into_iter().chain(plan.end).collect();
        let back = sets
            .iter()
            .filter_map(|set| {
                let (value, _) = self.show.param(&set.target).ok()?;
                Some(ParamSet {
                    value,
                    ramp: None,
                    ..*set
                })
            })
            .collect();
        let before = self.show.pointers;
        if let Err(error) = self.apply_sets(sets) {
            return self.invalid(error);
        }
        self.undo = Some((
            back,
            ScenePointers {
                undo: false,
                ..before
            },
        ));
        let pointers = self.show.recall_pointers(id, go);
        let response = self.set_pointers(pointers);
        let actions = (self.show.scene(id).ok()).map(|scene| self.show.scene_action_sets(scene));
        if let Err(error) = self.apply_sets(actions.unwrap_or_default()) {
            return self.invalid(error);
        }
        if matches!(response, Response::Committed(_)) {
            Response::Committed(self.revision)
        } else {
            response
        }
    }

    /// Takes back the last recall at once.
    fn undo(&mut self) -> Response {
        let Some((sets, pointers)) = self.undo.take() else {
            return Response::Failed(Failure::NothingToRecall);
        };
        if let Err(error) = self.apply_sets(sets) {
            return self.invalid(error);
        }
        self.set_pointers(pointers)
    }

    /// Applies and commits `sets`, if there are any.
    fn apply_sets(&mut self, sets: Vec<ParamSet>) -> Result<(), ModelError> {
        if !sets.is_empty() {
            self.show.apply_sets(&sets)?;
            self.commit(Change::Sets(sets));
        }
        Ok(())
    }

    /// Commits `pointers` as one edit, if they differ from the show's.
    fn set_pointers(&mut self, pointers: ScenePointers) -> Response {
        if pointers != self.show.pointers {
            let edit = Edit::SetScenePointers(pointers);
            self.show.pointers = pointers;
            self.commit(Change::Edits(vec![edit]));
        }
        Response::Committed(self.revision)
    }

    fn invalid(&self, error: ModelError) -> Response {
        Response::Invalid {
            revision: self.revision,
            error,
        }
    }

    /// Records a change that the show already holds, and stages its delta
    /// for the subscriber.
    fn commit(&mut self, change: Change) {
        self.revision = self.revision.next();
        if matches!(
            change,
            Change::Edits(_) | Change::Combined { .. } | Change::Show(_)
        ) {
            self.structural = self.revision;
        }
        let delta = Delta {
            revision: self.revision,
            change,
            recall: None,
        };
        self.history.push(delta.clone());
        let wants_state = self
            .subscription
            .as_ref()
            .is_some_and(|subscribe| subscribe.state != StateMode::Off);
        if wants_state {
            self.staged.push(delta);
        }
    }
}

/// The fake host's plug-in limits by default: native racks at 64 and
/// 128 frames, 16 workers.
pub fn fake_plugin_limits() -> PluginLimits {
    let row = |block, floor_us| RackFloor {
        platform: RackPlatform::Native,
        block,
        floor_us,
        changed: false,
    };
    PluginLimits {
        rows: vec![row(64, 300), row(128, 600)],
        max_workers: 16,
        costs: Vec::new(),
    }
}

/// The refusal of a change for a driver that is not installed.
const NOT_INSTALLED: &str = "no preamp driver of this name is installed";

/// The stored settings of driver `name`, added when it has none.
fn driver_settings<'a>(settings: &'a mut HostSettings, name: &str) -> &'a mut DriverSettings {
    let index = (settings.drivers.iter())
        .position(|stored| stored.name == name)
        .unwrap_or_else(|| {
            settings.drivers.push(DriverSettings {
                name: name.to_owned(),
                on: None,
                values: Vec::new(),
            });
            settings.drivers.len() - 1
        });
    &mut settings.drivers[index]
}

/// Applies one settings change as the fake host checks it. A new extra
/// device takes its name and counts from the `local` backends. A driver
/// change needs the driver in `drivers`; the switch moves its state.
#[allow(clippy::too_many_lines, reason = "one arm per settings change")]
fn fake_change(
    settings: &mut HostSettings,
    drivers: &mut [DriverReport],
    change: &HostChange,
    local: &[Backend],
) -> Result<(), &'static str> {
    let ipv4 = |text: &str| {
        text.split('/')
            .next()
            .is_some_and(|address| address.parse::<Ipv4Addr>().is_ok())
    };
    match change {
        HostChange::PreampOwner(targets) => settings.preamp_owner.clone_from(targets),
        HostChange::DriverOn { name, on } => {
            let driver = (drivers.iter_mut())
                .find(|driver| driver.name == *name)
                .ok_or(NOT_INSTALLED)?;
            driver_settings(settings, name).on = on.then_some(PackageHash([0; 32]));
            if !matches!(driver.state, DriverState::Unusable(_)) {
                driver.state = if *on {
                    DriverState::Running
                } else {
                    DriverState::Off
                };
            }
        }
        HostChange::DriverSetting { name, key, value } => {
            if !drivers.iter().any(|driver| driver.name == *name) {
                return Err(NOT_INSTALLED);
            }
            let stored = driver_settings(settings, name);
            match stored.values.iter_mut().find(|stored| stored.key == *key) {
                Some(stored) => stored.value.clone_from(value),
                None => stored.values.push(DriverValue {
                    key: key.clone(),
                    value: value.clone(),
                }),
            }
        }
        HostChange::Block(frames) => {
            if !(1..=1024).contains(frames) {
                return Err("the block size must be 1 to 1024 frames");
            }
            settings.block = *frames;
        }
        HostChange::MidiInputs(names) => settings.midi_inputs.clone_from(names),
        HostChange::MidiOutputs(names) => settings.midi_outputs.clone_from(names),
        HostChange::Surface(ports) => settings.surface.clone_from(ports),
        HostChange::TunnelInterfaces(texts) => {
            if texts.len() > 2 || !texts.iter().all(|text| ipv4(text)) {
                return Err("the Tunnel interface needs an IPv4 address");
            }
            settings.tunnel_interfaces.clone_from(texts);
        }
        HostChange::Aes67Interface(text) => {
            if text.as_deref().is_some_and(|text| !ipv4(text)) {
                return Err("the AES67 interface needs an IPv4 address");
            }
            settings.aes67_interface.clone_from(text);
        }
        HostChange::Aes67Master(master) => settings.aes67_master = *master,
        HostChange::Workers(workers) => settings.workers = Some(*workers),
        HostChange::Budget(percent) => settings.budget = Some(*percent),
        HostChange::Name(name) => {
            if name.is_empty() {
                return Err("the engine name must be 1 to 128 bytes");
            }
            settings.name.clone_from(name);
        }
        HostChange::Devices(uids) => {
            let mut devices = Vec::new();
            for uid in uids {
                if let Some(device) = settings.devices.iter().find(|device| device.uid == *uid) {
                    devices.push(device.clone());
                    continue;
                }
                let backend = local
                    .iter()
                    .find(|backend| backend.name == *uid)
                    .ok_or("no audio device has this UID")?;
                devices.push(ExtraDevice {
                    uid: uid.clone(),
                    name: uid.clone(),
                    inputs: backend.inputs,
                    outputs: backend.outputs,
                    present: true,
                });
            }
            settings.devices = devices;
        }
        HostChange::RackFloor {
            platform,
            block,
            floor_us,
        } => {
            let limits = settings
                .plugins
                .as_mut()
                .ok_or("this engine runs no plug-ins")?;
            if !(1..=256).contains(block) || !(1..=100_000).contains(floor_us) {
                return Err("the rack time must be 1 to 100000 µs");
            }
            let row = RackFloor {
                platform: *platform,
                block: *block,
                floor_us: *floor_us,
                changed: true,
            };
            match (limits.rows.iter_mut())
                .find(|other| (other.platform, other.block) == (*platform, *block))
            {
                Some(other) => *other = row,
                None => limits.rows.push(row),
            }
        }
        HostChange::ResetRackFloors => {
            let limits = settings
                .plugins
                .as_mut()
                .ok_or("this engine runs no plug-ins")?;
            limits.rows = fake_plugin_limits().rows;
        }
        HostChange::PluginWorkers(workers) => {
            let limits = settings
                .plugins
                .as_mut()
                .ok_or("this engine runs no plug-ins")?;
            if !(1..=64).contains(workers) {
                return Err("the plug-in worker cap must be 1 to 64");
            }
            limits.max_workers = *workers;
        }
    }
    Ok(())
}

/// The fake DSP cost of a show, in nanoseconds per block. A disabled FX
/// costs nothing.
pub fn cost(show: &Show) -> u64 {
    let fx = show.fx.iter().filter(|fx| !fx.disabled).count();
    let objects = show.channels.len() + show.buses.len() + fx;
    u64::try_from(objects)
        .unwrap_or(u64::MAX)
        .saturating_mul(OBJECT_COST_NS)
}

/// The channels, buses and FX instances in `after` that `before` lacks or
/// had disabled: what a refusal names.
fn added(before: &Show, after: &Show) -> Vec<ObjectRef> {
    let channels = after
        .channels
        .iter()
        .filter(|ch| before.channel(ch.id).is_err())
        .map(|ch| ObjectRef::Channel(ch.id));
    let buses = after
        .buses
        .iter()
        .filter(|bus| before.bus(bus.id).is_err())
        .map(|bus| ObjectRef::Bus(bus.id));
    let fx = after
        .fx
        .iter()
        .filter(|fx| !fx.disabled && before.fx(fx.id).map_or(true, |was| was.disabled))
        .map(|fx| ObjectRef::Fx(fx.id));
    channels.chain(buses).chain(fx).collect()
}

/// The fake's plug-in catalogue: a native compressor and a Windows
/// reverb, each with a gain (1), a mix (2), a two-step mode (3), a hidden
/// oversampling switch (4), a read-only gain reduction (5) and the
/// plug-in's own bypass (6).
pub fn fake_plugins() -> Vec<(PluginRef, Vec<PluginParam>)> {
    let params = |first: &str| {
        let param = |id, name: &str, unit: &str, default, steps| PluginParam {
            id: PluginParamId(id),
            name: name.to_owned(),
            unit: unit.to_owned(),
            default,
            steps,
            read_only: false,
            hidden: false,
            list: false,
            bypass: false,
        };
        vec![
            param(1, first, "dB", 0.5, 0),
            param(2, "Mix", "%", 1.0, 0),
            param(3, "Mode", "", 0.0, 1),
            PluginParam {
                hidden: true,
                ..param(4, "Oversampling", "", 0.0, 1)
            },
            PluginParam {
                read_only: true,
                ..param(5, "Gain reduction", "dB", 0.0, 0)
            },
            PluginParam {
                bypass: true,
                ..param(6, "Bypass", "", 0.0, 1)
            },
        ]
    };
    vec![
        (
            PluginRef {
                class_id: "F00DC0DE000000000000000000000001".to_owned(),
                name: "Glue Compressor".to_owned(),
                vendor: "Fake Audio".to_owned(),
                version: "2.1.0".to_owned(),
                platform: PluginPlatform::Native,
            },
            params("Threshold"),
        ),
        (
            PluginRef {
                class_id: "F00DC0DE000000000000000000000002".to_owned(),
                name: "Hall Reverb".to_owned(),
                vendor: "Old Windows Audio".to_owned(),
                version: "1.0.4".to_owned(),
                platform: PluginPlatform::Windows,
            },
            params("Size"),
        ),
    ]
}
