//! The state mirror: the UI's copy of what the engine says.
//!
//! The mirror keeps a local [`Show`] equal to the engine's running show. It
//! takes a snapshot when it subscribes, then applies each [`Delta`] in
//! revision order with [`Show::apply_change`]. A gap in the revisions, or a
//! change that does not apply, makes it ask for a new snapshot. A hello
//! from a new engine run also makes it take a snapshot; a hello from the
//! same run replays the deltas that it missed.
//!
//! It also keeps the latest host report of the engine, for as long as the
//! session lasts: a link that drops for a moment keeps it until the host
//! sends a new one. So too the latest host settings, and what became of
//! the last settings change.
//!
//! An open effect view asks for its detail meters and spectrum with
//! [`Mirror::watch`] in each frame; the session subscribes to them. The
//! detail meters of a plug-in also carry its live state: its window and
//! the display texts of its values ([`Mirror::plugin`]). A plug-in page
//! that shows a streamed editor or the VM screen asks for its picture with
//! [`Mirror::watch_picture`] in each frame; the session asks the engine for
//! the pictures, and the mirror keeps the pixels ([`Mirror::picture`]). The
//! meters of every strip, the cue bus and the outputs keep the time of
//! their latest over, for the clip latches ([`crate::meters::Clips`]).
//!
//! It keeps what this client may change ([`Mirror::access`]): the server
//! says it before the hello; the in-process link has full access. And the
//! latest list of paired clients and pairing code that this client asked
//! for.
//!
//! The mirror never changes the show on its own: an edit shows only after
//! the engine commits it and the delta comes back.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use lambda_model::{
    Change, CueId, Edit, FxId, FxKind, InsertSlot, LoudnessTap, ModelError, ObjectRef,
    PluginParamId, Show, StripRef,
};
use lambda_protocol::{
    Access, Aes67Report, Capabilities, ClientsRequest, Delta, DspLoad, EditorState, EngineHello,
    EngineMessage, Failure, Goniometer, HostEffect, HostReport, HostRequest, HostSettings,
    LoudnessMeter, MeterFrame, NotReady, PROTOCOL_VERSION, PairedClient, PairingOffer,
    PluginRequest, RackReport, Reason, RefusalReason, Rejected, Request, RequestId, Response,
    Revision, RunId, ScreenRequest, Spectrum, SpectrumTap, StateMode, StateRefusal, TapLimit,
    Telemetry, VmReport,
};

use crate::install::Progress;
use crate::meters::{FxLevels, Levels, MeterId, Peak, StripLevels};
use crate::picture::{EditorPicture, Shown};

/// What a request that waits for its response was.
#[derive(Clone, Debug, PartialEq)]
pub enum Pending {
    /// A subscription.
    Subscribe,
    /// A transaction, with its edits, so a rejection can name the place
    /// of objects that do not exist yet.
    Transaction(Vec<Edit>),
    /// Parameter sets.
    Set,
    /// A show request. Its response waits for [`Mirror::take_answer`].
    Show,
    /// A scene request, or a loudness request. A scene's result comes as a
    /// delta; a failure becomes the notice.
    Scene,
    /// A plug-in request. Its response waits for [`Mirror::take_answer`].
    Plugin,
    /// A picture of a streamed plug-in editor. It goes to
    /// [`Mirror::picture`].
    Picture,
    /// Input for a streamed plug-in editor. Its answer, also a failure, is
    /// not a notice: the picture says who holds the editor.
    Input,
    /// A chunk of an installer for the VM. A failure ends the upload
    /// ([`Mirror::take_install_failed`]) and becomes the notice.
    Install,
    /// A hand-over or another redundancy request. Its result comes in the
    /// host report; a refusal becomes the notice.
    Redundancy,
    /// A host request. Settings go to [`Mirror::host_settings`]; a change
    /// also sets [`Mirror::host_outcome`]; a failure becomes the notice.
    Host(HostRequest),
}

/// What became of the last host settings change or host action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostOutcome {
    /// The host saved it. When each change takes effect, in order.
    Applied(Vec<HostEffect>),
    /// The host accepted a non-settings host action (start driver, clear
    /// costs, VM control).
    Done,
    /// The host refused it, for this reason. Nothing changed.
    Refused(String),
    /// The request failed with this engine/host failure.
    Failed(Failure),
}

impl Pending {
    /// The pending record of `request`.
    pub fn of(request: &Request) -> Self {
        match request {
            Request::Subscribe(_) => Self::Subscribe,
            Request::Transaction(transaction) | Request::Changes { transaction, .. } => {
                Self::Transaction(transaction.edits.clone())
            }
            Request::Set(_)
            | Request::ClearSolo
            | Request::Soundcheck(..)
            | Request::AllSources(_) => Self::Set,
            // A preset answer waits for `take_answer`, as a show answer does.
            Request::Show(_) | Request::Preset(_) => Self::Show,
            Request::Scene(_) | Request::Loudness(_) => Self::Scene,
            Request::Plugin(PluginRequest::Picture { .. } | PluginRequest::StopPicture)
            | Request::Host(HostRequest::VmScreen(
                ScreenRequest::Picture { .. } | ScreenRequest::StopPicture,
            )) => Self::Picture,
            Request::Plugin(PluginRequest::Input(..))
            | Request::Host(HostRequest::VmScreen(ScreenRequest::Input(_))) => Self::Input,
            Request::Plugin(_) => Self::Plugin,
            Request::Host(HostRequest::VmInstall { .. }) => Self::Install,
            Request::HandOver | Request::Peer(_) => Self::Redundancy,
            Request::Host(request) => Self::Host(request.clone()),
        }
    }
}

/// A transaction that the engine did not admit, and the edits it held.
#[derive(Clone, Debug, PartialEq)]
pub struct Rejection {
    /// The engine's reply.
    pub rejected: Rejected,
    /// The edits of the transaction.
    pub edits: Vec<Edit>,
}

impl Rejection {
    /// The strips that the reasons name: named strips, and the strips that
    /// hold (or were to hold) named FX instances.
    pub fn strips(&self, show: &Show) -> BTreeSet<StripRef> {
        self.objects()
            .filter_map(|object| match object {
                ObjectRef::Channel(id) => Some(StripRef::Channel(id)),
                ObjectRef::Bus(id) => Some(StripRef::Bus(id)),
                ObjectRef::Fx(fx) => show
                    .fx_owner(fx)
                    .or_else(|| self.new_fx_slot(fx).map(|slot| slot.strip)),
                ObjectRef::Scene(_)
                | ObjectRef::Template(_)
                | ObjectRef::Stream(_)
                | ObjectRef::Layer(_)
                | ObjectRef::Dca(_)
                | ObjectRef::MuteGroup(_)
                | ObjectRef::SoftKey(_)
                | ObjectRef::Preamp(_)
                | ObjectRef::AlignmentGroup(_)
                | ObjectRef::Renderer(_)
                | ObjectRef::AutomixGroup(_)
                | ObjectRef::Gang(_)
                | ObjectRef::CueList(_) => None,
            })
            .collect()
    }

    /// The insert positions that the reasons name: positions of named FX
    /// instances, existing or new.
    pub fn slots(&self, show: &Show) -> BTreeSet<(StripRef, u8)> {
        self.objects()
            .filter_map(|object| match object {
                ObjectRef::Fx(fx) => {
                    let slot = self.new_fx_slot(fx).or_else(|| {
                        let strip = show.fx_owner(fx)?;
                        let index = show
                            .strip(strip)
                            .ok()?
                            .inserts()
                            .iter()
                            .position(|position| *position == Some(fx))?;
                        Some(InsertSlot {
                            strip,
                            index: u8::try_from(index).ok()?,
                        })
                    })?;
                    Some((slot.strip, slot.index))
                }
                _ => None,
            })
            .collect()
    }

    fn objects(&self) -> impl Iterator<Item = ObjectRef> + '_ {
        self.rejected
            .reasons
            .iter()
            .flat_map(|reason| reason.objects.iter().copied())
    }

    /// The position where the transaction creates or moves `fx`.
    fn new_fx_slot(&self, fx: FxId) -> Option<InsertSlot> {
        self.edits.iter().find_map(|edit| match edit {
            Edit::CreateFx { fx: instance, slot } if instance.id == fx => Some(*slot),
            Edit::MoveFx { fx: id, slot } if *id == fx => Some(*slot),
            _ => None,
        })
    }
}

/// Something that went wrong with a request, or with the link. The UI shows
/// the latest one until the operator dismisses it or a transaction commits.
#[derive(Clone, Debug, PartialEq)]
pub enum Notice {
    /// A transaction does not fit the engine.
    Rejected(Rejection),
    /// A request breaks a model rule.
    Invalid(ModelError),
    /// A structural change came first; the transaction did not apply.
    Stale,
    /// A show or scene request failed.
    Failed(Failure),
    /// The engine refused the hello.
    Refused(RefusalReason),
    /// A hand-over was refused: the other engine is not ready, for these
    /// reasons (none: it does not follow).
    PeerNotReady(Vec<NotReady>),
    /// A line from the UI itself, such as what a paste did or why it did
    /// not. It stays until it is dismissed or another notice comes.
    Note {
        /// The title, such as `Paste`.
        title: &'static str,
        /// The line.
        line: String,
        /// True when the UI refused the action.
        refused: bool,
    },
}

/// The UI's copy of the engine state.
#[derive(Clone, Debug, Default)]
pub struct Mirror {
    access: Access,
    paired: Option<Vec<PairedClient>>,
    pairing_offer: Option<PairingOffer>,
    hello: Option<EngineHello>,
    capabilities: Option<Capabilities>,
    show: Option<Show>,
    revision: Revision,
    run: Option<RunId>,
    subscribed: bool,
    load: Option<DspLoad>,
    pending: BTreeMap<RequestId, Pending>,
    /// The note that shows when the engine commits a request, such as
    /// what a paste did ([`Mirror::note_when_done`]).
    done: BTreeMap<RequestId, Notice>,
    /// The edits of accepted transactions whose delta did not come yet, by
    /// the revision that commits them.
    accepted: BTreeMap<Revision, Vec<Edit>>,
    answers: BTreeMap<RequestId, Response>,
    notice: Option<Notice>,
    meters: HashMap<StripRef, StripLevels>,
    cue: Levels,
    /// One per I/O output channel, in channel order.
    outputs: Vec<Levels>,
    reduction: HashMap<FxId, Peak>,
    telemetry: Option<Telemetry>,
    host: Option<(HostReport, f64)>,
    /// The latest state of the host's recorder and player.
    recorder: Option<lambda_protocol::RecorderState>,
    host_settings: Option<HostSettings>,
    host_request: Option<RequestId>,
    host_outcome: Option<(RequestId, HostOutcome)>,
    fx_levels: HashMap<FxId, FxLevels>,
    plugins: HashMap<FxId, PluginState>,
    picture: Option<EditorPicture>,
    /// The installer that the session sends to the VM, and how far it is.
    install: Option<Progress>,
    /// True when the host refused a chunk of that installer.
    install_failed: bool,
    /// The picture that a page showed in the frame since the session last
    /// took it.
    picture_watch: Cell<Option<Shown>>,
    /// The spectra of the subscribed taps, in subscription order.
    spectra: Vec<SpectrumLevels>,
    /// What an effect view asked to meter in the frame since the session
    /// last took it.
    watch: Cell<Option<Watch>>,
    /// The instance whose key an effect view listens to in the frame
    /// since the session last took it.
    listen: Cell<Option<FxId>>,
    /// The cue bus of this client ([`crate::app::View::cue`]), for the
    /// subscription.
    cue_bus: Cell<CueId>,
    /// The meters of the metered taps, from the latest frame that had them.
    loudness: Vec<LoudnessMeter>,
    goniometer: Option<Goniometer>,
    /// The metered tap whose goniometer a view showed in the frame since
    /// the session last took it.
    goniometer_watch: Cell<Option<LoudnessTap>>,
    /// The ramp of the last recall or undo that this client saw commit:
    /// the UI time when it ends ([`Mirror::ramp_ends`]).
    ramp_ends: Option<f64>,
}

/// What an open effect view asks to meter: the detail meters of one FX
/// instance, and the spectra of up to two taps (its before and after).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Watch {
    /// The FX instance.
    pub fx: FxId,
    /// The taps to analyse, while the view shows an analyser.
    pub spectra: [Option<SpectrumTap>; lambda_protocol::CLIENT_SPECTRA],
}

/// The live state of a running plug-in instance that a view watches.
#[derive(Clone, Debug, PartialEq)]
pub struct PluginState {
    /// Its window on the engine's screen.
    pub editor: EditorState,
    /// The latest display text of each value that came, with the value it
    /// shows.
    pub texts: HashMap<PluginParamId, (f32, String)>,
    /// True if the engine's parameter list comes from the running plug-in.
    pub params: bool,
    /// The parameter that the operator changed last in the plug-in's
    /// window.
    pub touched: Option<PluginParamId>,
    /// Why the engine did not keep the plug-in's last saved state.
    pub refused: Option<StateRefusal>,
    /// The parameters whose value the engine could not read: no scene
    /// stores them.
    pub unread: Vec<PluginParamId>,
}

/// The latest spectrum of one tap.
#[derive(Clone, Debug, PartialEq)]
pub struct SpectrumLevels {
    /// The tap.
    pub tap: SpectrumTap,
    /// One falling reading per band, in dB. Empty while refused.
    pub bands: Vec<Peak>,
    /// Why the engine does not analyse the tap, while it does not.
    pub refused: Option<TapLimit>,
}

impl Mirror {
    /// What this client may change: full until the server says less.
    pub fn access(&self) -> &Access {
        &self.access
    }

    /// The paired clients of the engine, from the latest list or change.
    pub fn paired(&self) -> Option<&[PairedClient]> {
        self.paired.as_deref()
    }

    /// The latest pairing code that this client asked for.
    pub fn pairing_offer(&self) -> Option<&PairingOffer> {
        self.pairing_offer.as_ref()
    }

    /// The engine hello of the open link, if any.
    pub fn hello(&self) -> Option<&EngineHello> {
        self.hello.as_ref()
    }

    /// The latest capabilities.
    pub fn capabilities(&self) -> Option<&Capabilities> {
        self.capabilities.as_ref()
    }

    /// True if the engine runs FX of `kind`. A show can hold other kinds:
    /// the engine passes audio through them and keeps their settings
    /// (placeholders). True before the capabilities come.
    pub fn runs_fx(&self, kind: FxKind) -> bool {
        self.capabilities
            .as_ref()
            .is_none_or(|caps| caps.fx.iter().any(|support| support.kind == kind))
    }

    /// The latest host report and the UI time when it came.
    pub fn host(&self) -> Option<(&HostReport, f64)> {
        self.host.as_ref().map(|(report, at)| (report, *at))
    }

    /// The latest state of the host's recorder and player, if the host
    /// has them.
    pub fn recorder(&self) -> Option<&lambda_protocol::RecorderState> {
        self.recorder.as_ref()
    }

    /// The latest host settings, from a read or a change.
    pub fn host_settings(&self) -> Option<&HostSettings> {
        self.host_settings.as_ref()
    }

    /// What became of the last settings change or host action.
    pub fn host_outcome(&self) -> Option<&HostOutcome> {
        self.host_outcome.as_ref().map(|(_, outcome)| outcome)
    }

    /// What became of the tracked host request `id`, once its reply came.
    pub fn host_outcome_for(&self, id: RequestId) -> Option<&HostOutcome> {
        self.host_outcome
            .as_ref()
            .and_then(|(got, outcome)| (*got == id).then_some(outcome))
    }

    /// True while a host request like `matches` waits for its answer.
    pub fn waits_for_host(&self, matches: impl Fn(&HostRequest) -> bool) -> bool {
        self.pending
            .values()
            .any(|pending| matches!(pending, Pending::Host(request) if matches(request)))
    }

    /// The AES67 state of the latest host report: PTP, the streams that
    /// SAP announces, and the state of the show's streams. Present while
    /// the show clock is AES67.
    pub fn aes67(&self) -> Option<&Aes67Report> {
        self.host.as_ref()?.0.aes67.as_ref()
    }

    /// The rack of the running plan that holds plug-in instance `fx`, from
    /// the latest host report.
    pub fn rack(&self, fx: FxId) -> Option<&RackReport> {
        let (report, _) = self.host.as_ref()?;
        report.racks.iter().find(|rack| rack.fx.contains(&fx))
    }

    /// The host's Windows plug-in VM, from the latest host report. `None`
    /// on a host without a VM.
    pub fn vm(&self) -> Option<&VmReport> {
        self.host.as_ref()?.0.vm.as_ref()
    }

    /// The local copy of the running show, after the first snapshot. It
    /// stays visible, possibly old, while the link is down.
    pub fn show(&self) -> Option<&Show> {
        self.show.as_ref()
    }

    /// The revision of the local show.
    pub fn revision(&self) -> Revision {
        self.revision
    }

    /// The engine run that the local show belongs to.
    pub fn run(&self) -> Option<RunId> {
        self.run
    }

    /// True if the show is subscribed and deltas apply.
    pub fn is_live(&self) -> bool {
        self.subscribed && self.show.is_some()
    }

    /// The DSP use of the running graph: from the latest accepted
    /// transaction or capabilities.
    pub fn load(&self) -> Option<DspLoad> {
        self.load
    }

    /// The requests that wait for a response.
    pub fn pending(&self) -> &BTreeMap<RequestId, Pending> {
        &self.pending
    }

    /// True while a scene request of this client waits for its answer. Go
    /// waits then on every surface that shows the next scene: the next
    /// scene may be about to change.
    pub fn scene_waits(&self) -> bool {
        (self.pending.values()).any(|pending| matches!(pending, Pending::Scene))
    }

    /// The edits of the transactions that the UI sent and that the show
    /// does not hold yet: those that wait for a response, and those that the
    /// engine accepted and whose delta did not come.
    pub fn in_flight(&self) -> impl Iterator<Item = &Edit> {
        let waiting = self.pending.values().filter_map(|pending| match pending {
            Pending::Transaction(edits) => Some(edits),
            _ => None,
        });
        waiting.chain(self.accepted.values()).flatten()
    }

    /// Takes the response to a show request, once it came.
    pub fn take_answer(&mut self, id: RequestId) -> Option<Response> {
        self.answers.remove(&id)
    }

    /// The latest notice.
    pub fn notice(&self) -> Option<&Notice> {
        self.notice.as_ref()
    }

    /// The latest rejection, if it is the latest notice.
    pub fn rejection(&self) -> Option<&Rejection> {
        match &self.notice {
            Some(Notice::Rejected(rejection)) => Some(rejection),
            _ => None,
        }
    }

    /// The reasons of the latest rejection that name `object`.
    pub fn reasons_for(&self, object: ObjectRef) -> impl Iterator<Item = &Reason> {
        self.rejection()
            .into_iter()
            .flat_map(|rejection| &rejection.rejected.reasons)
            .filter(move |reason| reason.objects.contains(&object))
    }

    /// The meter readings of `strip`.
    pub fn levels(&self, strip: StripRef) -> Option<&StripLevels> {
        self.meters.get(&strip)
    }

    /// The cue bus meter, after the cue level. No peaks until a frame
    /// with the cue meter comes.
    pub fn cue(&self) -> &Levels {
        &self.cue
    }

    /// The meter of each I/O output channel, in channel order. Empty until
    /// a frame with the output meters comes.
    pub fn outputs(&self) -> &[Levels] {
        &self.outputs
    }

    /// The UI time of the latest over of `meter`.
    pub fn over_at(&self, meter: MeterId) -> Option<f64> {
        match meter {
            MeterId::Strip(strip) => self.meters.get(&strip)?.over_at,
            MeterId::Output(channel) => self.outputs.get(usize::from(channel.0))?.over_at,
            MeterId::Cue => self.cue.over_at,
        }
    }

    /// The gain reduction of `fx`, in positive dB.
    pub fn reduction(&self, fx: FxId) -> Option<&Peak> {
        self.reduction.get(&fx)
    }

    /// The detail meters of `fx`, while an effect view meters it.
    pub fn fx_levels(&self, fx: FxId) -> Option<&FxLevels> {
        self.fx_levels.get(&fx)
    }

    /// The live state of plug-in instance `fx`, once a frame of its detail
    /// meters came.
    pub fn plugin(&self, fx: FxId) -> Option<&PluginState> {
        self.plugins.get(&fx)
    }

    /// The picture that the session asks for: a streamed editor or the VM
    /// screen.
    pub fn picture(&self) -> Option<&EditorPicture> {
        self.picture.as_ref()
    }

    /// Asks for the picture of `shown`. A page calls it in every frame
    /// that shows it; the session asks the engine at its next pump and
    /// stops after a frame with no call.
    pub fn watch_picture(&self, shown: Shown) {
        self.picture_watch.set(Some(shown));
    }

    /// Takes the picture that a page asked for since the last call.
    pub(crate) fn take_picture_watch(&self) -> Option<Shown> {
        self.picture_watch.take()
    }

    /// Starts an empty picture of `shown`, or ends the picture.
    pub(crate) fn set_picture(&mut self, shown: Option<Shown>) {
        self.picture = shown.map(EditorPicture::new);
    }

    /// The installer that the session sends to the host's VM, and how far
    /// it is.
    pub fn install(&self) -> Option<&Progress> {
        self.install.as_ref()
    }

    pub(crate) fn set_install(&mut self, install: Option<Progress>) {
        self.install = install;
    }

    /// True once after the host refused a chunk of the installer.
    pub(crate) fn take_install_failed(&mut self) -> bool {
        std::mem::take(&mut self.install_failed)
    }

    /// The picture of `fx` needs every pixel again: it did not decode.
    pub(crate) fn picture_broken(&mut self) -> bool {
        self.picture
            .as_mut()
            .is_some_and(|picture| std::mem::take(&mut picture.broken))
    }

    /// The latest spectrum of `tap`.
    pub fn spectrum(&self, tap: SpectrumTap) -> Option<&SpectrumLevels> {
        self.spectra.iter().find(|spectrum| spectrum.tap == tap)
    }

    /// The meters of the metered taps, in show order. Empty before the
    /// first frame that has them, or on an engine without them.
    pub fn loudness(&self) -> &[LoudnessMeter] {
        &self.loudness
    }

    /// The latest goniometer of `tap`.
    pub fn goniometer(&self, tap: LoudnessTap) -> Option<&Goniometer> {
        self.goniometer.as_ref().filter(|gonio| gonio.tap == tap)
    }

    /// Asks for the goniometer of `tap`. A view calls it in every frame that
    /// shows it; the session subscribes at its next pump and stops after a
    /// frame with no call.
    pub fn watch_goniometer(&self, tap: LoudnessTap) {
        self.goniometer_watch.set(Some(tap));
    }

    /// Takes the tap whose goniometer a view showed since the last call.
    pub(crate) fn take_goniometer_watch(&self) -> Option<LoudnessTap> {
        self.goniometer_watch.take()
    }

    /// Asks to meter an open effect view. A view calls it in every frame
    /// that it shows; the session subscribes at its next pump and stops
    /// after a frame with no call. The last call of a frame wins.
    pub fn watch(&self, watch: Watch) {
        self.watch.set(Some(watch));
    }

    /// Takes what a view asked to meter since the last call.
    pub(crate) fn take_watch(&self) -> Option<Watch> {
        self.watch.take()
    }

    /// Asks to hear the side-chain key of `fx` on the cue bus (key
    /// listen). A view calls it in every frame that listens; the session
    /// subscribes at its next pump and stops after a frame with no call.
    pub fn listen(&self, fx: FxId) {
        self.listen.set(Some(fx));
    }

    /// Takes the instance that a view listened to since the last call.
    pub(crate) fn take_listen(&self) -> Option<FxId> {
        self.listen.take()
    }

    /// Sets the cue bus of this client. The session subscribes with it at
    /// its next pump.
    pub fn set_cue_bus(&self, cue: CueId) {
        self.cue_bus.set(cue);
    }

    /// The cue bus of this client.
    pub(crate) fn cue_bus(&self) -> CueId {
        self.cue_bus.get()
    }

    /// The latest telemetry.
    pub fn telemetry(&self) -> Option<&Telemetry> {
        self.telemetry.as_ref()
    }

    /// Shows `note` when the engine commits the request `id`, which was
    /// sent. A refusal shows its own reason in place of it.
    pub(crate) fn note_when_done(&mut self, id: RequestId, note: Notice) {
        if self.pending.contains_key(&id) {
            self.done.insert(id, note);
        }
    }

    /// Records a request that was sent.
    pub fn sent(&mut self, id: RequestId, pending: Pending) {
        if matches!(
            &pending,
            Pending::Host(
                HostRequest::Change(_)
                    | HostRequest::StartDriver(_)
                    | HostRequest::ClearPluginCosts(_)
                    | HostRequest::Vm(_)
                    | HostRequest::Clients(
                        ClientsRequest::Pair(_)
                            | ClientsRequest::SetAccess { .. }
                            | ClientsRequest::Revoke(_)
                    )
            )
        ) {
            self.host_request = Some(id);
            self.host_outcome = None;
        }
        self.pending.insert(id, pending);
    }

    /// Clears the notice.
    pub fn dismiss(&mut self) {
        self.notice = None;
    }

    /// Shows a note of the UI as the notice.
    pub fn note(&mut self, note: Notice) {
        self.notice = Some(note);
    }

    /// The link closed: no response will come, and deltas stop. The show
    /// and the host report stay for display.
    pub fn disconnected(&mut self) {
        self.hello = None;
        self.subscribed = false;
        self.pending.clear();
        self.done.clear();
        self.accepted.clear();
        self.host_request = None;
    }

    /// Takes one engine message at UI time `now`. Returns the state mode
    /// to subscribe with, when the mirror must subscribe again.
    pub fn receive(&mut self, message: EngineMessage, now: f64) -> Option<StateMode> {
        match message {
            // An engine of another build (one from before this check
            // accepts every hello of version 1): this client stops here,
            // before a snapshot that it could not read.
            EngineMessage::Hello(hello) if !PROTOCOL_VERSION.is_compatible(hello.version) => {
                self.hello = None;
                self.subscribed = false;
                self.notice = Some(Notice::Refused(RefusalReason::UnsupportedVersion));
            }
            EngineMessage::Hello(hello) => {
                self.hello = Some(hello);
                self.subscribed = false;
                // The engine sends every text again after the subscription,
                // and every pixel of a picture.
                self.plugins.clear();
                self.picture = None;
                if matches!(self.notice, Some(Notice::Refused(_))) {
                    self.notice = None;
                }
                return Some(match self.run {
                    Some(run) if run == hello.run && self.show.is_some() => StateMode::Since {
                        run,
                        revision: self.revision,
                    },
                    _ => StateMode::Snapshot,
                });
            }
            EngineMessage::Refused(refusal) => {
                self.notice = Some(Notice::Refused(refusal.reason));
            }
            EngineMessage::Capabilities(capabilities) => {
                self.load = Some(capabilities.budget.load);
                self.capabilities = Some(*capabilities);
            }
            EngineMessage::Response(id, response) => self.respond(id, *response),
            EngineMessage::Delta(delta) => {
                self.see_recall(&delta.change, now);
                return self.apply(&delta);
            }
            EngineMessage::Meters(frame) => self.meter(&frame, now),
            EngineMessage::Telemetry(telemetry) => self.telemetry = Some(telemetry),
            EngineMessage::Host(report) => self.host = Some((*report, now)),
            EngineMessage::Recorder(state) => self.recorder = Some(*state),
            // MIDI learn is not engine state: the session takes these. A
            // pong is for the link.
            EngineMessage::Midi(_) | EngineMessage::Pong => {}
            EngineMessage::Access(access) => self.access = access,
        }
        None
    }

    #[allow(clippy::too_many_lines, reason = "one short arm per response")]
    fn respond(&mut self, id: RequestId, response: Response) {
        let pending = self.pending.remove(&id);
        let done = self.done.remove(&id);
        self.record_host_outcome(id, pending.as_ref(), &response);
        match &response {
            Response::Subscribed(subscribed) => {
                if let Some(snapshot) = &subscribed.snapshot {
                    self.accepted.clear();
                    self.show = Some(Show::clone(snapshot));
                    self.revision = subscribed.revision;
                    self.run = self.hello.map(|hello| hello.run);
                }
                self.subscribed = self.show.is_some();
            }
            Response::Accepted(accepted) => {
                self.load = Some(accepted.load);
                if let Some(Pending::Transaction(edits)) = &pending
                    && accepted.revision > self.revision
                {
                    self.accepted.insert(accepted.revision, edits.clone());
                }
                if !matches!(self.notice, Some(Notice::Refused(_) | Notice::Note { .. })) {
                    self.notice = None;
                }
            }
            Response::Rejected(rejected) => {
                let edits = match pending {
                    Some(Pending::Transaction(ref edits)) => edits.clone(),
                    _ => Vec::new(),
                };
                self.notice = Some(Notice::Rejected(Rejection {
                    rejected: rejected.clone(),
                    edits,
                }));
            }
            Response::Invalid { error, .. } => self.notice = Some(Notice::Invalid(error.clone())),
            Response::Stale(_) => self.notice = Some(Notice::Stale),
            Response::Failed(_) if matches!(pending, Some(Pending::Input | Pending::Picture)) => {}
            // "Send now" on an engine that follows: only the engine in
            // control sends a scene's messages.
            Response::Failed(Failure::NotInControl)
                if matches!(pending, Some(Pending::Host(HostRequest::SendNow(_)))) =>
            {
                self.notice = Some(Notice::Note {
                    title: "Send now",
                    line: "This engine is not in control. Send from the engine in control."
                        .to_owned(),
                    refused: true,
                });
            }
            Response::Failed(failure) => {
                self.install_failed |= matches!(pending, Some(Pending::Install));
                self.notice = Some(Notice::Failed(*failure));
            }
            Response::Picture(picture) => {
                let shown =
                    (self.picture.as_mut()).filter(|shown| shown.shown == Shown::of(picture));
                if let Some(shown) = shown {
                    shown.apply(picture);
                }
            }
            Response::PeerNotReady(reasons) => {
                self.notice = Some(Notice::PeerNotReady(reasons.clone()));
            }
            Response::HostSettings { settings, .. } => {
                self.host_settings = Some(HostSettings::clone(settings));
            }
            Response::Clients(clients) => self.paired = Some(clients.clone()),
            Response::PairingCode(offer) => self.pairing_offer = Some(offer.clone()),
            // "Send now" of a scene's message: the banner says why it did
            // not go.
            Response::HostRefused(reason)
                if matches!(pending, Some(Pending::Host(HostRequest::SendNow(_)))) =>
            {
                self.notice = Some(Notice::Note {
                    title: "Send now",
                    line: reason.clone(),
                    refused: true,
                });
            }
            Response::HostRefused(_)
            | Response::Done
            | Response::Released(_)
            | Response::Committed(_)
            | Response::ShowList(_)
            | Response::Autosaves(_)
            | Response::ShowChunk(_)
            | Response::StateChunk(_)
            | Response::RecordingChunk(_)
            | Response::PresetChunk(_)
            | Response::Plugins(_)
            | Response::PluginParams(_)
            | Response::PluginState(_)
            | Response::PresetList(_)
            | Response::Preset(_) => {}
        }
        if let (Some(done), Response::Accepted(_) | Response::Committed(_) | Response::Done) =
            (done, &response)
        {
            self.notice = Some(done);
        }
        // A recording's transfer takes its answers as a show transfer does.
        let transfer = matches!(
            pending,
            Some(Pending::Host(HostRequest::Recorder(
                lambda_protocol::RecorderRequest::Download { .. }
                    | lambda_protocol::RecorderRequest::Upload { .. }
            )))
        );
        if transfer || matches!(pending, Some(Pending::Show | Pending::Plugin)) {
            self.answers.insert(id, response);
        }
    }

    /// Records the inline Setup outcome for the latest tracked host request.
    fn record_host_outcome(
        &mut self,
        id: RequestId,
        pending: Option<&Pending>,
        response: &Response,
    ) {
        if self.host_request != Some(id) {
            return;
        }
        self.host_outcome = match response {
            Response::HostSettings { effects, .. }
                if matches!(pending, Some(Pending::Host(HostRequest::Change(_)))) =>
            {
                Some((id, HostOutcome::Applied(effects.clone())))
            }
            Response::HostRefused(reason) => Some((id, HostOutcome::Refused(reason.clone()))),
            Response::Done | Response::Clients(_) | Response::PairingCode(_)
                if matches!(
                    pending,
                    Some(Pending::Host(
                        HostRequest::StartDriver(_)
                            | HostRequest::ClearPluginCosts(_)
                            | HostRequest::Vm(_)
                            | HostRequest::Clients(_)
                    ))
                ) =>
            {
                Some((id, HostOutcome::Done))
            }
            Response::Failed(failure) => Some((id, HostOutcome::Failed(*failure))),
            Response::Invalid { .. } | Response::Stale(_) => None,
            _ => self.host_outcome.take(),
        };
    }

    /// When `change` is a recall or the undo of one (the engine commits
    /// either with its pointers and more: a lone pointer edit is a step),
    /// notes when its ramp ends: the ramp of the recalled scene, or of the
    /// scene that an undo takes back.
    fn see_recall(&mut self, change: &Change, now: f64) {
        let (Change::Combined { edits, .. } | Change::Edits(edits)) = change else {
            return;
        };
        let Some(pointers) = edits.iter().find_map(|edit| match edit {
            Edit::SetScenePointers(pointers) => Some(*pointers),
            _ => None,
        }) else {
            return;
        };
        if edits.len() < 2 && matches!(change, Change::Edits(_)) {
            return;
        }
        let Some(show) = &self.show else {
            return;
        };
        // An undo clears the flag and names the scene before the recall.
        let scene = if pointers.undo {
            pointers.last
        } else {
            show.pointers.last
        };
        if let Some(scene) = scene.and_then(|id| show.scene(id).ok()) {
            self.ramp_ends = Some(now + f64::from(scene.ramp.ms()) / 1000.0);
        }
    }

    /// The UI time when the ramp of the last recall or undo that this
    /// client saw ends.
    pub fn ramp_ends(&self) -> Option<f64> {
        self.ramp_ends
    }

    /// Applies the next delta. Skips one that the show already holds.
    fn apply(&mut self, delta: &Delta) -> Option<StateMode> {
        if !self.subscribed {
            return None;
        }
        let show = self.show.as_mut()?;
        if delta.revision <= self.revision {
            return None;
        }
        if delta.revision == self.revision.next() && show.apply_change(&delta.change).is_ok() {
            self.revision = delta.revision;
            self.accepted
                .retain(|revision, _| *revision > delta.revision);
            return None;
        }
        // A gap, or the copy no longer matches the engine: start again.
        self.subscribed = false;
        Some(StateMode::Snapshot)
    }

    fn meter(&mut self, frame: &MeterFrame, now: f64) {
        for strip in &frame.strips {
            self.meters
                .entry(strip.strip)
                .or_default()
                .update(strip, now);
            for reduction in &strip.reduction {
                self.reduction
                    .entry(reduction.fx)
                    .or_default()
                    .update(reduction.db, now);
            }
        }
        if !frame.cue.is_empty() {
            self.cue.update(&frame.cue, now);
        }
        if !frame.outputs.is_empty() {
            self.outputs
                .resize_with(frame.outputs.len(), Levels::default);
            for (levels, db) in self.outputs.iter_mut().zip(&frame.outputs) {
                levels.update(std::slice::from_ref(db), now);
            }
        }
        for meters in &frame.fx {
            self.fx_levels
                .entry(meters.fx)
                .or_default()
                .update(meters, now);
            if let Some(live) = &meters.plugin {
                let state = self
                    .plugins
                    .entry(meters.fx)
                    .or_insert_with(|| PluginState {
                        editor: EditorState::None,
                        texts: HashMap::new(),
                        params: false,
                        touched: None,
                        refused: None,
                        unread: Vec::new(),
                    });
                state.editor = live.editor.clone();
                state.params = live.params;
                state.touched = live.touched;
                state.refused.clone_from(&live.refused);
                state.unread.clone_from(&live.unread);
                for text in &live.texts {
                    state.texts.insert(text.id, (text.value, text.text.clone()));
                }
            }
        }
        // A tap that the frame no longer has is gone; one that it has
        // keeps its falling readings.
        self.spectra.retain(|levels| {
            frame
                .spectra
                .iter()
                .any(|spectrum| spectrum.tap == levels.tap)
        });
        for spectrum in &frame.spectra {
            self.spectrum_frame(spectrum, now);
        }
        if !frame.loudness.is_empty() {
            self.loudness.clone_from(&frame.loudness);
        }
        self.goniometer.clone_from(&frame.goniometer);
    }

    fn spectrum_frame(&mut self, spectrum: &Spectrum, now: f64) {
        let at = (self.spectra.iter()).position(|levels| levels.tap == spectrum.tap);
        let levels = if let Some(at) = at {
            &mut self.spectra[at]
        } else {
            self.spectra.push(SpectrumLevels {
                tap: spectrum.tap,
                bands: Vec::new(),
                refused: None,
            });
            let last = self.spectra.len() - 1;
            &mut self.spectra[last]
        };
        levels.refused = spectrum.refused;
        levels.bands.resize(spectrum.bands.len(), Peak::default());
        for (peak, db) in levels.bands.iter_mut().zip(&spectrum.bands) {
            peak.update(*db, now);
        }
    }
}
