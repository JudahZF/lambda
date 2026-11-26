//! A session: one engine link and the mirror of that engine.
//!
//! [`Session::pump`] runs once per UI frame. It sends the hello when the
//! link opens, feeds every waiting engine message to the [`Mirror`],
//! subscribes again when the mirror asks, and keeps the meter subscription
//! equal to every strip of the show, on every screen: the clip latches see
//! them all, and the engine meters every strip anyway. It also subscribes
//! to the MIDI messages that the engine's inputs receive, for MIDI learn,
//! to the cue and output meters, and to the detail meters and spectrum
//! that an open effect view asks for ([`Mirror::watch`]), as far as the
//! engine's `Capabilities::meters` offers them. Each subscription replaces
//! the last one. While a page shows a streamed editor or the VM screen
//! ([`Mirror::watch_picture`]), it keeps one picture request in flight
//! ([`Shown::picture`]), and stops them ([`Shown::stop`]) after a frame
//! that shows none. Screens read
//! [`Session::mirror`] and send requests with [`Session::request`],
//! [`Session::transact`] and [`Session::change`].

use lambda_model::{CueId, Edit, FxId, LoudnessTap, MidiPattern, ParamSet, Strip, StripRef};
use lambda_protocol::{
    ClientHello, ClientMessage, ClientToken, EditorMode, EngineMessage, PROTOCOL_VERSION,
    RefusalReason, Request, RequestId, Response, SpectrumTap, StateMode, Subscribe, Transaction,
};

use crate::connect::ConnectError;
use crate::install::{Installer, Upload};
use crate::link::{EngineLink, LinkClosed, LinkState};
use crate::mirror::{Mirror, Notice, Pending, Watch};
use crate::picture::Shown;

/// One engine link and its mirror.
pub struct Session {
    link: Box<dyn EngineLink>,
    token: Option<ClientToken>,
    mirror: Mirror,
    next_id: u32,
    greeted: bool,
    /// The link's open count when this session last looked
    /// ([`EngineLink::opens`]).
    opens: u32,
    /// The meters of the last subscription.
    metered: Option<Metered>,
    /// What an effect view asked to meter in the last frame.
    watch: Option<Watch>,
    /// The metered tap whose goniometer a view showed in the last frame.
    goniometer: Option<LoudnessTap>,
    /// The instance whose key an effect view listened to in the last frame.
    listen: Option<FxId>,
    /// The first MIDI message since the last [`Session::take_midi`].
    midi: Option<MidiPattern>,
    /// The picture that the session asks for, and the picture request in
    /// flight.
    picture: Option<(Shown, Option<RequestId>)>,
    /// The installer on its way to the host's VM.
    install: Option<Upload>,
}

/// The chunks of an installer that go in one pump. The next ones go when
/// the engine answered the last of them.
const INSTALL_CHUNKS: usize = 4;

/// The meters that a subscription asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Metered {
    strips: Vec<StripRef>,
    cue_and_outputs: bool,
    fx: Option<FxId>,
    spectra: Vec<SpectrumTap>,
    listen: Option<FxId>,
    loudness: bool,
    goniometer: Option<LoudnessTap>,
    cue_bus: CueId,
}

impl Session {
    /// A session on `link`. `token` goes in the hello; the in-process link
    /// needs none.
    pub fn new(link: Box<dyn EngineLink>, token: Option<ClientToken>) -> Self {
        Self {
            link,
            token,
            mirror: Mirror::default(),
            next_id: 1,
            greeted: false,
            opens: 0,
            metered: None,
            watch: None,
            goniometer: None,
            listen: None,
            midi: None,
            picture: None,
            install: None,
        }
    }

    /// The mirror of the engine.
    pub fn mirror(&self) -> &Mirror {
        &self.mirror
    }

    /// The state of the link.
    pub fn link_state(&self) -> LinkState {
        self.link.state()
    }

    /// Why the link failed, if it did. A hello refused for the version,
    /// by the engine or by this client, is a failure of the link too: the
    /// Connect screen shows it.
    pub fn link_failure(&self) -> Option<ConnectError> {
        let version = matches!(
            self.mirror.notice(),
            Some(Notice::Refused(RefusalReason::UnsupportedVersion))
        );
        if version {
            return Some(ConnectError::Version);
        }
        self.link.failure()
    }

    /// True if this process hosts the engine of the link.
    pub fn is_local(&self) -> bool {
        self.link.is_local()
    }

    /// The first MIDI message that the engine's inputs received since the
    /// last call. Drops the others: MIDI learn binds only the next message.
    pub fn take_midi(&mut self) -> Option<MidiPattern> {
        self.midi.take()
    }

    /// Clears the notice.
    pub fn dismiss_notice(&mut self) {
        self.mirror.dismiss();
    }

    /// Shows a note of the UI as the notice.
    pub fn note(&mut self, note: Notice) {
        self.mirror.note(note);
    }

    /// Takes the response to a show request, once it came.
    pub fn take_answer(&mut self, id: RequestId) -> Option<Response> {
        self.mirror.take_answer(id)
    }

    /// Talks to the engine. Call once per frame with the UI time in
    /// seconds. Returns true when the link dropped in this call.
    pub fn pump(&mut self, now: f64) -> bool {
        let mut dropped = false;
        self.watch = self.mirror.take_watch();
        self.listen = self.mirror.take_listen();
        self.goniometer = self.mirror.take_goniometer_watch();
        let connected = self.link.state() == LinkState::Connected;
        // A link that opened again since the last call is a new link,
        // also when this call never saw it closed.
        let opens = self.link.opens();
        if opens != self.opens {
            self.opens = opens;
            if self.greeted {
                self.greeted = false;
                self.mirror.disconnected();
                dropped = true;
            }
        }
        if connected && !self.greeted {
            let hello = ClientHello {
                version: PROTOCOL_VERSION,
                token: self.token,
            };
            self.greeted = self.link.send(ClientMessage::Hello(hello)).is_ok();
            self.metered = None;
            self.picture = None;
        } else if !connected && self.greeted {
            self.greeted = false;
            self.mirror.disconnected();
            dropped = true;
        }
        while let Some(message) = self.link.poll() {
            if let EngineMessage::Midi(pattern) = message {
                self.midi.get_or_insert(pattern);
            } else if let Some(state) = self.mirror.receive(message, now) {
                self.subscribe(state);
            }
        }
        if let (true, Some(run)) = (self.mirror.is_live(), self.mirror.run())
            && self.metered.as_ref() != Some(&self.wanted())
        {
            self.subscribe(StateMode::Since {
                run,
                revision: self.mirror.revision(),
            });
        }
        self.ask_picture();
        self.send_install();
        dropped
    }

    /// Starts to send `installer` to the host's VM, in place of one that
    /// is on its way. [`Mirror::install`] shows how far it is; the host
    /// runs it after its last chunk.
    pub fn install(&mut self, installer: Installer) {
        let name = installer.name.clone();
        match Upload::open(installer) {
            Ok(upload) => {
                self.mirror.take_install_failed();
                self.install = Some(upload);
            }
            Err(error) => self.install_stopped(&name, &error),
        }
    }

    fn install_stopped(&mut self, name: &str, error: &std::io::Error) {
        self.install = None;
        self.mirror.set_install(None);
        self.mirror.note(Notice::Note {
            title: "Install",
            line: format!("{name} could not be read: {error}"),
            refused: true,
        });
    }

    /// Sends the next chunks of the installer, when the engine answered
    /// the last ones. A refused chunk or a closed link ends the upload.
    fn send_install(&mut self) {
        let Some(mut upload) = self.install.take() else {
            return;
        };
        let failed = self.mirror.take_install_failed();
        if failed || !self.mirror.is_live() {
            self.mirror.set_install(None);
            if !failed {
                self.mirror.note(Notice::Note {
                    title: "Install",
                    line: format!(
                        "{} stopped: the link to the engine closed.",
                        upload.progress.name
                    ),
                    refused: true,
                });
            }
            return;
        }
        if (upload.asked).is_some_and(|id| self.mirror.pending().contains_key(&id)) {
            self.install = Some(upload);
            return;
        }
        if upload.done() {
            self.mirror.set_install(None);
            return;
        }
        for _ in 0..INSTALL_CHUNKS {
            match upload.next().map(|chunk| self.request(chunk)) {
                Ok(Ok(asked)) => upload.asked = Some(asked),
                Ok(Err(_)) => {
                    self.mirror.set_install(None);
                    self.mirror.note(Notice::Note {
                        title: "Install",
                        line: format!(
                            "{} stopped: the link to the engine closed.",
                            upload.progress.name
                        ),
                        refused: true,
                    });
                    return;
                }
                Err(error) => {
                    self.install_stopped(&upload.progress.name, &error);
                    return;
                }
            }
            if upload.done() {
                break;
            }
        }
        self.mirror.set_install(Some(upload.progress.clone()));
        self.install = Some(upload);
    }

    /// Keeps one picture request in flight for the editor or the VM screen
    /// that a page shows, and stops the pictures when no page shows one.
    fn ask_picture(&mut self) {
        let streams = (self.mirror.capabilities())
            .is_some_and(|caps| caps.plugin_editors == Some(EditorMode::Stream));
        let wanted = self.mirror.take_picture_watch().filter(|shown| {
            self.mirror.is_live()
                && match shown {
                    Shown::Editor(_) => streams,
                    Shown::VmScreen => self.mirror.vm().is_some(),
                }
        });
        // The editors and the VM screen have a relay each: a change from
        // one to the other ends the pictures of the first.
        let other_relay = |a: Shown, b: Shown| (a == Shown::VmScreen) != (b == Shown::VmScreen);
        match (wanted, self.picture) {
            (None, None) => {}
            (None, Some((shown, _))) => {
                self.picture = None;
                self.mirror.set_picture(None);
                let _ = self.request(shown.stop());
            }
            (Some(wanted), shown) => {
                if let Some((earlier, _)) =
                    shown.filter(|(earlier, _)| other_relay(*earlier, wanted))
                {
                    let _ = self.request(earlier.stop());
                }
                // A new engine run forgets the pictures that it sent.
                let new = shown.is_none_or(|(shown, _)| shown != wanted)
                    || (self.mirror.picture()).is_none_or(|picture| picture.shown != wanted);
                if new {
                    self.mirror.set_picture(Some(wanted));
                }
                let waiting = shown
                    .filter(|_| !new)
                    .and_then(|(_, asked)| asked)
                    .is_some_and(|id| self.mirror.pending().contains_key(&id));
                if waiting {
                    return;
                }
                let full = new || self.mirror.picture_broken();
                let asked = self.request(wanted.picture(full)).ok();
                self.picture = Some((wanted, asked));
            }
        }
    }

    /// Sends a request.
    ///
    /// # Errors
    ///
    /// [`LinkClosed`] when the link is not connected.
    pub fn request(&mut self, request: Request) -> Result<RequestId, LinkClosed> {
        let id = RequestId(self.next_id);
        let pending = Pending::of(&request);
        self.link.send(ClientMessage::Request(id, request))?;
        self.next_id = self.next_id.wrapping_add(1);
        self.mirror.sent(id, pending);
        Ok(id)
    }

    /// Sends a request; `done` becomes the notice when the engine answers
    /// that it committed it, or that it was done.
    ///
    /// # Errors
    ///
    /// [`LinkClosed`] when the link is not connected.
    pub fn request_noted(
        &mut self,
        request: Request,
        done: Notice,
    ) -> Result<RequestId, LinkClosed> {
        let id = self.request(request)?;
        self.mirror.note_when_done(id, done);
        Ok(id)
    }

    /// Sends a transaction based on the mirror's revision.
    ///
    /// # Errors
    ///
    /// [`LinkClosed`] when the link is not connected.
    pub fn transact(&mut self, edits: Vec<Edit>) -> Result<RequestId, LinkClosed> {
        self.request(Request::Transaction(Transaction {
            base: self.mirror.revision(),
            edits,
        }))
    }

    /// Sends edits and parameter sets as one request that the engine
    /// commits or refuses as a whole: a transaction, parameter sets, or
    /// both as `Request::Changes`. `done` becomes the notice when the
    /// engine commits it. With neither edits nor sets, `done` shows at
    /// once and nothing goes.
    ///
    /// # Errors
    ///
    /// [`LinkClosed`] when the link is not connected.
    pub fn change(
        &mut self,
        edits: Vec<Edit>,
        sets: Vec<ParamSet>,
        done: Option<Notice>,
    ) -> Result<(), LinkClosed> {
        let transaction = Transaction {
            base: self.mirror.revision(),
            edits,
        };
        let request = match (transaction.edits.is_empty(), sets.is_empty()) {
            (true, true) => {
                if let Some(done) = done {
                    self.mirror.note(done);
                }
                return Ok(());
            }
            (false, true) => Request::Transaction(transaction),
            (true, false) => Request::Set(sets),
            (false, false) => Request::Changes { transaction, sets },
        };
        let id = self.request(request)?;
        if let Some(done) = done {
            self.mirror.note_when_done(id, done);
        }
        Ok(())
    }

    /// The meters to subscribe to: every strip of the show, sorted, the
    /// cue and output meters, and what the open effect view asks for (its
    /// meters, and key listen), as far as the engine sends them.
    fn wanted(&self) -> Metered {
        let mut strips: Vec<StripRef> = self
            .mirror
            .show()
            .map(|show| show.strips().map(Strip::strip_ref).collect())
            .unwrap_or_default();
        strips.sort_unstable();
        let support = self
            .mirror
            .capabilities()
            .and_then(|capabilities| capabilities.meters);
        let watch = self.watch.as_ref();
        Metered {
            strips,
            cue_and_outputs: support.is_some_and(|support| support.cue_and_outputs),
            fx: watch
                .filter(|_| support.is_some_and(|support| support.fx))
                .map(|watch| watch.fx),
            spectra: watch
                .filter(|_| support.is_some_and(|support| support.spectrum_taps > 0))
                .map(|watch| watch.spectra.iter().flatten().copied().collect())
                .unwrap_or_default(),
            listen: self
                .listen
                .filter(|_| support.is_some_and(|support| support.cue_and_outputs)),
            loudness: self.loudness_support(),
            goniometer: self.goniometer.filter(|_| self.loudness_support()),
            cue_bus: self.mirror.cue_bus(),
        }
    }

    /// True if the engine meters the metered taps.
    fn loudness_support(&self) -> bool {
        (self.mirror.capabilities()).is_some_and(|capabilities| capabilities.loudness.is_some())
    }

    fn subscribe(&mut self, state: StateMode) {
        let metered = self.wanted();
        let subscribe = Subscribe {
            state,
            meters: metered.strips.clone(),
            telemetry: true,
            // The host limits the rate, so learn can listen all the time.
            midi: true,
            fx: metered.fx.into_iter().collect(),
            cue: metered.cue_and_outputs,
            outputs: metered.cue_and_outputs,
            spectra: metered.spectra.clone(),
            listen: metered.listen,
            loudness: metered.loudness,
            goniometer: metered.goniometer,
            cue_bus: metered.cue_bus,
        };

        if self.request(Request::Subscribe(subscribe)).is_ok() {
            self.metered = Some(metered);
        }
    }
}
