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
//! the last one. While a plug-in page shows a streamed editor
//! ([`Mirror::watch_picture`]), it keeps one picture request in flight
//! (`PluginRequest::Picture`), and stops them (`StopPicture`) after a frame
//! that shows none. Screens read
//! [`Session::mirror`] and send requests with [`Session::request`] and
//! [`Session::transact`].

use lambda_model::{Edit, FxId, LoudnessTap, MidiPattern, Strip, StripRef};
use lambda_protocol::{
    ClientHello, ClientMessage, ClientToken, EditorMode, EngineMessage, PROTOCOL_VERSION,
    PluginRequest, Request, RequestId, Response, SpectrumTap, StateMode, Subscribe, Transaction,
};

use crate::connect::ConnectError;
use crate::link::{EngineLink, LinkClosed, LinkState};
use crate::mirror::{Mirror, Notice, Pending, Watch};

/// One engine link and its mirror.
pub struct Session {
    link: Box<dyn EngineLink>,
    token: Option<ClientToken>,
    mirror: Mirror,
    next_id: u32,
    greeted: bool,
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
    /// The plug-in whose editor picture the session asks for, and the
    /// picture request in flight.
    picture: Option<(FxId, Option<RequestId>)>,
}

/// The meters that a subscription asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Metered {
    strips: Vec<StripRef>,
    cue_and_outputs: bool,
    fx: Option<FxId>,
    spectrum: Option<SpectrumTap>,
    listen: Option<FxId>,
    loudness: bool,
    goniometer: Option<LoudnessTap>,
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
            metered: None,
            watch: None,
            goniometer: None,
            listen: None,
            midi: None,
            picture: None,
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

    /// Why the link failed, if it did.
    pub fn link_failure(&self) -> Option<ConnectError> {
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
    /// seconds.
    pub fn pump(&mut self, now: f64) {
        self.watch = self.mirror.take_watch();
        self.listen = self.mirror.take_listen();
        self.goniometer = self.mirror.take_goniometer_watch();
        let connected = self.link.state() == LinkState::Connected;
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
    }

    /// Keeps one picture request in flight for the editor that a page
    /// shows, and stops the pictures when no page shows one.
    fn ask_picture(&mut self) {
        let streams = (self.mirror.capabilities())
            .is_some_and(|caps| caps.plugin_editors == Some(EditorMode::Stream));
        let wanted = self
            .mirror
            .take_picture_watch()
            .filter(|_| streams && self.mirror.is_live());
        match (wanted, self.picture) {
            (None, None) => {}
            (None, Some(_)) => {
                self.picture = None;
                self.mirror.set_picture(None);
                let _ = self.request(Request::Plugin(PluginRequest::StopPicture));
            }
            (Some(fx), shown) => {
                // A new engine run forgets the pictures that it sent.
                let new = shown.is_none_or(|(shown, _)| shown != fx)
                    || self.mirror.picture().is_none_or(|picture| picture.fx != fx);
                if new {
                    self.mirror.set_picture(Some(fx));
                }
                let waiting = shown
                    .filter(|_| !new)
                    .and_then(|(_, asked)| asked)
                    .is_some_and(|id| self.mirror.pending().contains_key(&id));
                if waiting {
                    return;
                }
                let full = new || self.mirror.picture_broken();
                let asked = self
                    .request(Request::Plugin(PluginRequest::Picture { fx, full }))
                    .ok();
                self.picture = Some((fx, asked));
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
            spectrum: watch
                .filter(|_| support.is_some_and(|support| support.spectrum_taps > 0))
                .and_then(|watch| watch.spectrum),
            listen: self
                .listen
                .filter(|_| support.is_some_and(|support| support.cue_and_outputs)),
            loudness: self.loudness_support(),
            goniometer: self.goniometer.filter(|_| self.loudness_support()),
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
            spectrum: metered.spectrum,
            listen: metered.listen,
            loudness: metered.loudness,
            goniometer: metered.goniometer,
        };
        if self.request(Request::Subscribe(subscribe)).is_ok() {
            self.metered = Some(metered);
        }
    }
}
