//! A session: one engine link and the mirror of that engine.
//!
//! [`Session::pump`] runs once per UI frame. It sends the hello when the
//! link opens, feeds every waiting engine message to the [`Mirror`],
//! subscribes again when the mirror asks, and keeps the meter subscription
//! equal to the strips of the show. It also subscribes to the MIDI
//! messages that the engine's inputs receive, for MIDI learn. Screens read
//! [`Session::mirror`] and send requests with [`Session::request`] and
//! [`Session::transact`].

use lambda_model::{Edit, MidiPattern, Strip, StripRef};
use lambda_protocol::{
    ClientHello, ClientMessage, ClientToken, EngineMessage, PROTOCOL_VERSION, Request, RequestId,
    Response, StateMode, Subscribe, Transaction,
};

use crate::connect::ConnectError;
use crate::link::{EngineLink, LinkClosed, LinkState};
use crate::mirror::{Mirror, Notice, Pending};

/// One engine link and its mirror.
pub struct Session {
    link: Box<dyn EngineLink>,
    token: Option<ClientToken>,
    mirror: Mirror,
    next_id: u32,
    greeted: bool,
    metered: Option<Vec<StripRef>>,
    /// The first MIDI message since the last [`Session::take_midi`].
    midi: Option<MidiPattern>,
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
            midi: None,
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
        let connected = self.link.state() == LinkState::Connected;
        if connected && !self.greeted {
            let hello = ClientHello {
                version: PROTOCOL_VERSION,
                token: self.token,
            };
            self.greeted = self.link.send(ClientMessage::Hello(hello)).is_ok();
            self.metered = None;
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
            && self.metered.as_ref() != Some(&self.strips())
        {
            self.subscribe(StateMode::Since {
                run,
                revision: self.mirror.revision(),
            });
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

    /// Every strip of the show, sorted: the meter subscription.
    fn strips(&self) -> Vec<StripRef> {
        let mut strips: Vec<StripRef> = self
            .mirror
            .show()
            .map(|show| show.strips().map(Strip::strip_ref).collect())
            .unwrap_or_default();
        strips.sort_unstable();
        strips
    }

    fn subscribe(&mut self, state: StateMode) {
        let meters = self.strips();
        let subscribe = Subscribe {
            state,
            meters: meters.clone(),
            telemetry: true,
            // The host limits the rate, so learn can listen all the time.
            midi: true,
            ..Subscribe::default()
        };
        if self.request(Request::Subscribe(subscribe)).is_ok() {
            self.metered = Some(meters);
        }
    }
}
