//! Shared console state for the browser and desktop. CBOR and show edits
//! stay in Rust. JavaScript receives only the fields it draws.
use lambda_model::{
    BusParam, Change, ChannelParam, ParamRef, ParamSet, ParamValue, Show, ShowId, StripRef, cbor,
};
use lambda_protocol::{
    Access, ClientHello, ClientMessage, ClientToken, ClockReport, EngineMessage, MAX_MESSAGE_BYTES,
    MAX_SHOW_BYTES, PROTOCOL_VERSION, Request, RequestId, Response, Revision, RunId, ShowRequest,
    StateMode, Subscribe,
};
use serde_json::{Value, json};
use uuid::Uuid;
use wasm_bindgen::prelude::*;

fn key(strip: StripRef) -> Uuid {
    match strip {
        StripRef::Channel(id) => id.0,
        StripRef::Bus(id) => id.0,
    }
}

fn target(strip: StripRef, mute: bool) -> ParamRef {
    match strip {
        StripRef::Channel(id) => ParamRef::Channel(
            id,
            if mute {
                ChannelParam::Mute
            } else {
                ChannelParam::Fader
            },
        ),
        StripRef::Bus(id) => ParamRef::Bus(
            id,
            if mute {
                BusParam::Mute
            } else {
                BusParam::Fader
            },
        ),
    }
}

fn request(id: u32, body: Request) -> Vec<u8> {
    cbor::encode(&ClientMessage::Request(RequestId(id), body))
}

/// Browser heartbeat. The WebSocket bridge answers it even during engine restart.
#[wasm_bindgen]
pub fn ping() -> Vec<u8> {
    cbor::encode(&ClientMessage::Ping)
}

/// The separate /pair exchange uses the tuple tags in `lambda-client::wire`.
/// # Errors
/// The operator supplied a code other than six decimal digits.
#[wasm_bindgen]
pub fn pairing(code: Option<String>) -> Result<Vec<u8>, String> {
    match code {
        None => Ok(cbor::encode(&(0_u8, "Lambda web"))),
        Some(pin) if pin.len() == 6 && pin.bytes().all(|b| b.is_ascii_digit()) => {
            Ok(cbor::encode(&(1_u8, pin)))
        }
        Some(_) => Err("Enter the six-digit code from the engine".into()),
    }
}

/// Empty on `PairReady`, the bearer token on `PairOk`. Browser TLS checks trust.
/// # Errors
/// A failed, malformed or out-of-order pairing response.
#[wasm_bindgen]
pub fn paired(bytes: &[u8], submitted: bool) -> Result<Vec<u8>, String> {
    match cbor::decode::<(u8, u16)>(bytes) {
        Ok((4, _)) if !submitted => return Ok(Vec::new()),
        Ok((3, reason)) => {
            return Err(match reason {
                0 => "Wrong pairing code",
                1 => "Pairing is locked or disabled",
                2 => "Pairing code expired",
                3 => "Engine could not save the token",
                _ => "Pairing failed",
            }
            .into());
        }
        _ => {}
    }
    if submitted && let Ok((2, token, _)) = cbor::decode::<(u8, ClientToken, ClientToken)>(bytes) {
        return Ok(token.0.to_vec());
    }
    Err("Invalid pairing response".into())
}

/// One engine's confirmed state. Retain across reconnects to the same
/// endpoint only. Offline documents use a separate instance.
#[wasm_bindgen]
#[derive(Default)]
pub struct Mirror {
    show: Option<Show>,
    run: Option<RunId>,
    revision: Revision,
    access: Access,
    subscribed: bool,
    replay: Option<(u32, Revision)>,
    subscription: Option<RequestId>,
    offline: bool,
    queued: Vec<ParamSet>,
}

impl Mirror {
    fn current(&self) -> Result<&Show, String> {
        self.show
            .as_ref()
            .ok_or_else(|| "Waiting for a show".into())
    }

    fn response(&mut self, id: RequestId, response: Response) -> Result<Value, String> {
        let id = id.0;
        Ok(match response {
            Response::Subscribed(s) => {
                if self.subscription != Some(RequestId(id)) {
                    return Ok(Value::Null);
                }
                self.subscription = None;
                if let Some(snapshot) = s.snapshot {
                    self.queued.clear();
                    snapshot.validate().map_err(|e| e.to_string())?;
                    self.show = Some(*snapshot);
                    self.revision = s.revision;
                }
                self.replay = None;
                // The host sends Subscribed before the catch-up deltas. Keep
                // controls disabled until the whole requested range arrived.
                if !self.subscribed && self.show.is_some() && s.revision > self.revision {
                    self.replay = Some((id, s.revision));
                    return Ok(Value::Null);
                }
                if self.show.is_none() {
                    self.subscribed = false;
                    self.show = None;
                    return Ok(json!({"kind":"resync","id":id}));
                }
                self.subscribed = true;
                json!({"kind":"ready","id":id})
            }
            Response::ShowList(list) => {
                let shows: Vec<_> = list
                    .iter()
                    .map(|s| json!({"id":s.id.0.to_string(),"name":s.name}))
                    .collect();
                json!({"kind":"shows","id":id,"shows":shows})
            }
            Response::Done | Response::Committed(_) | Response::Accepted(_) => {
                json!({"kind":"done","id":id})
            }
            other => {
                self.queued.clear();
                let error = match other {
                    Response::Rejected(r) => format!("Show does not fit: {:?}", r.reasons),
                    Response::Invalid { error, .. } => error.to_string(),
                    Response::Failed(reason) => format!("Request failed: {reason:?}"),
                    Response::HostRefused(reason) => reason,
                    Response::Stale(_) => "The show changed. Try again.".into(),
                    _ => "Unexpected response".into(),
                };
                json!({"kind":"error","id":id,"error":error})
            }
        })
    }

    fn receive(&mut self, message: EngineMessage) -> Result<Value, String> {
        Ok(match message {
            EngineMessage::Access(access) => {
                self.access = access;
                self.queued.clear();
                json!({"kind":"access"})
            }
            EngineMessage::Hello(hello) => {
                if !PROTOCOL_VERSION.is_compatible(hello.version) {
                    return Err("Incompatible engine version".into());
                }
                if self.run != Some(hello.run) {
                    self.show = None;
                }
                self.run = Some(hello.run);
                self.subscription = None;
                self.replay = None;
                self.queued.clear();
                self.subscribed = false;
                json!({"kind":"hello"})
            }
            EngineMessage::Refused(r) => return Err(format!("Connection refused: {:?}", r.reason)),
            EngineMessage::Response(id, response) => return self.response(id, *response),
            EngineMessage::Delta(delta) => {
                let Some(show) = self.show.as_mut() else {
                    return Ok(Value::Null);
                };
                // Updating the meter subscription can replay a revision we
                // already received on the old subscription.
                if delta.revision <= self.revision {
                    return Ok(Value::Null);
                }
                if self.revision.next() != delta.revision
                    || show.apply_change(&delta.change).is_err()
                {
                    self.show = None;
                    self.subscribed = false;
                    self.replay = None;
                    self.queued.clear();
                    return Ok(json!({"kind":"resync"}));
                }
                self.revision = delta.revision;
                let structural = !matches!(delta.change, Change::Sets(_));
                if structural {
                    self.queued.clear();
                }
                if let Some((id, revision)) = self.replay
                    && revision == self.revision
                {
                    self.replay = None;
                    self.subscribed = true;
                    return Ok(json!({"kind":"ready","id":id}));
                }
                json!({"kind":"delta","structural":structural})
            }
            EngineMessage::Meters(frame) if self.subscribed => {
                let peaks: Vec<_> = frame
                    .strips
                    .iter()
                    .map(|s| {
                        let left = s.post_fader.first().copied().unwrap_or(f32::NEG_INFINITY);
                        let right = s.post_fader.get(1).copied().unwrap_or(left);
                        json!([key(s.strip).to_string(), left.max(-90.), right.max(-90.)])
                    })
                    .collect();
                json!({"kind":"meters","peaks":peaks})
            }
            EngineMessage::Host(host) => {
                if let Some(fault) = host.fault {
                    self.subscribed = false;
                    self.subscription = None;
                    self.replay = None;
                    self.queued.clear();
                    return Ok(json!({"kind":"fault","status":format!("Engine fault: {fault:?}")}));
                }
                let status = if let ClockReport::Waiting(reason) = host.clock {
                    format!("No audio · {reason}")
                } else if !host.unadmitted.is_empty() {
                    format!("Show not running: {:?}", host.unadmitted)
                } else {
                    "Audio running".into()
                };
                json!({"kind":"audio","status":status})
            }
            _ => Value::Null,
        })
    }

    fn queue(&mut self, id: &str, value: ParamValue) -> Result<(), String> {
        if !self.subscribed && !self.offline {
            return Err("Not synchronized".into());
        }
        let uuid = Uuid::parse_str(id).map_err(|e| e.to_string())?;
        let show = self.current()?;
        let strip = show
            .strips()
            .map(lambda_model::Strip::strip_ref)
            .find(|s| key(*s) == uuid)
            .ok_or("Strip was removed")?;
        let target = target(strip, matches!(value, ParamValue::Switch(_)));
        if !self.access.allows_param(&target) {
            return Err("Access denied".into());
        }
        let set = ParamSet {
            target,
            value,
            ramp: None,
        };
        show.check_set(&set).map_err(|e| e.to_string())?;
        if let Some(old) = self.queued.iter_mut().find(|old| old.target == set.target) {
            *old = set;
        } else {
            self.queued.push(set);
        }
        Ok(())
    }
}

#[wasm_bindgen]
impl Mirror {
    /// Creates an empty client with no simulated state.
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self::default()
    }

    /// Starts a transport session, dropping all unsent commands.
    /// # Errors
    /// Rejects malformed credentials and switching an offline document to live.
    pub fn hello(&mut self, token: &[u8], local: bool) -> Result<Vec<u8>, String> {
        if self.offline {
            return Err("Use a separate live session".into());
        }
        self.subscribed = false;
        self.subscription = None;
        self.replay = None;
        self.access = if local { Access::Full } else { Access::View };
        self.queued.clear();
        let token = if token.is_empty() {
            None
        } else {
            Some(ClientToken(token.try_into().map_err(|_| "Invalid token")?))
        };
        Ok(cbor::encode(&ClientMessage::Hello(ClientHello {
            version: PROTOCOL_VERSION,
            token,
        })))
    }

    /// Applies one server frame and reports which part of the view changed.
    /// # Errors
    /// Invalid messages, protocol version or credentials.
    pub fn feed(&mut self, bytes: &[u8]) -> Result<String, String> {
        if self.offline || bytes.len() > MAX_MESSAGE_BYTES {
            return Err("Unexpected engine message".into());
        }
        match cbor::decode(bytes) {
            Ok(message) => self.receive(message).map(|event| event.to_string()),
            Err(cbor::CborError::UnknownValue) => Ok("null".into()),
            Err(e) => Err(format!("Invalid engine message: {e}")),
        }
    }

    /// Subscribe after hello or change the list of metered strips.
    /// # Errors
    /// No accepted hello yet.
    pub fn subscribe(&mut self, id: u32) -> Result<Vec<u8>, String> {
        let run = self.run.ok_or("Waiting for hello")?;
        self.subscription = Some(RequestId(id));
        let mut sub = Subscribe {
            state: StateMode::Snapshot,
            ..Subscribe::default()
        };
        if let Some(show) = &self.show {
            sub.state = StateMode::Since {
                run,
                revision: self.revision,
            };
            sub.meters = show.strips().map(lambda_model::Strip::strip_ref).collect();
        }
        Ok(request(id, Request::Subscribe(sub)))
    }

    /// Returns a projection of the confirmed mix. JSON null represents minus infinity.
    /// # Errors
    /// No synchronized state.
    pub fn view(&self) -> Result<String, String> {
        let show = self.current()?;
        let main = show
            .buses
            .iter()
            .find(|b| b.preset == lambda_model::BusPreset::Main)
            .map(|b| b.id.0.to_string());
        let lookup = show.lookup();
        let mut strips = Vec::new();
        for s in show.strips() {
            let strip = s.strip_ref();
            let fader = target(strip, false);
            let Some(ParamValue::Number(db)) = lookup.known_value(&fader) else {
                return Err("Unknown fader".into());
            };
            let mutes = show.mutes(strip);
            let cause = if mutes.solo_in_place.is_some() {
                Some("Solo in place")
            } else {
                mutes.groups.first().and_then(|g| show.group_name(*g).ok())
            };
            let c = s.colour();
            strips.push(json!({
                "id":key(strip).to_string(), "name":s.name(), "bus":matches!(strip,StripRef::Bus(_)),
                "mute":mutes.own, "cause":cause, "db":db, "stereo":s.channels()>1,
                "color":format!("#{:02x}{:02x}{:02x}",c.r,c.g,c.b),
                "editable":self.access.allows_param(&fader)
            }));
        }
        let access = match self.access {
            Access::Full => "full",
            Access::Mix(_) => "mix",
            Access::View => "view",
        };
        Ok(
            json!({"name":show.name,"id":show.id.0.to_string(),"rate":show.rate.hz(),
            "main":main,"access":access,"revision":self.revision.0.to_string(),"strips":strips})
            .to_string(),
        )
    }

    /// Stage the latest level of one strip for the next frame.
    /// # Errors
    /// Unknown, unavailable or invalid fader.
    pub fn fader(&mut self, id: &str, db: f32) -> Result<(), String> {
        self.queue(id, ParamValue::Number(db))
    }

    /// Stage an explicit mute value.
    /// # Errors
    /// Unknown or unavailable mute.
    pub fn mute(&mut self, id: &str, on: bool) -> Result<(), String> {
        self.queue(id, ParamValue::Switch(on))
    }

    /// Drains the queue once. An offline document applies edits locally.
    /// # Errors
    /// Invalid offline edit.
    pub fn flush(&mut self, id: u32) -> Result<Vec<u8>, String> {
        let mut sets = std::mem::take(&mut self.queued);
        if sets.is_empty() {
            return Ok(Vec::new());
        }
        if self.offline {
            let show = self.show.as_mut().ok_or("No document")?;
            sets.extend(show.gang_sets(&sets));
            show.apply_sets(&sets).map_err(|e| e.to_string())?;
            self.revision = self.revision.next();
            return Ok(Vec::new());
        }
        Ok(request(id, Request::Set(sets)))
    }

    /// List, save or load an engine show by stable ID.
    /// # Errors
    /// No full access or invalid command.
    pub fn shows(&self, id: u32, action: &str) -> Result<Vec<u8>, String> {
        if !self.subscribed || !self.access.is_full() {
            return Err("Full access required".into());
        }
        let command = match action {
            "list" => ShowRequest::List,
            "save" => ShowRequest::Save,
            uuid => ShowRequest::Load(ShowId(Uuid::parse_str(uuid).map_err(|e| e.to_string())?)),
        };
        Ok(request(id, Request::Show(command)))
    }

    /// Load a complete, isolated show file, never a wire snapshot.
    /// # Errors
    /// Invalid document or an active live session.
    pub fn open(&mut self, bytes: &[u8]) -> Result<(), String> {
        if self.run.is_some() || bytes.len() as u64 > MAX_SHOW_BYTES {
            return Err("Cannot open this document".into());
        }
        let show = lambda_model::load_show(bytes).map_err(|e| e.to_string())?;
        if show
            .states()
            .any(|state| !state.is_empty() && state.bytes().is_none())
        {
            return Err("This file lacks plug-in state. Open a complete show document.".into());
        }
        self.show = Some(show);
        self.access = Access::Full;
        self.revision = Revision::default();
        self.offline = true;
        self.queued.clear();
        Ok(())
    }

    /// Export only complete offline documents, with scene and plug-in data intact.
    /// # Errors
    /// A live subscription is not a complete show file.
    pub fn document(&self) -> Result<Vec<u8>, String> {
        if !self.offline {
            return Err("Save live shows on the engine".into());
        }
        Ok(cbor::encode(self.current()?))
    }
}

/// Round-trip native protocol test vectors through the WebAssembly codec.
/// # Errors
/// A message in the vector did not decode.
#[cfg(feature = "wire-tests")]
#[wasm_bindgen]
pub fn roundtrip(bytes: &[u8], engine: bool) -> Result<Vec<u8>, String> {
    if engine {
        cbor::decode::<Vec<EngineMessage>>(bytes).map(|messages| cbor::encode(&messages))
    } else {
        cbor::decode::<Vec<ClientMessage>>(bytes).map(|messages| cbor::encode(&messages))
    }
    .map_err(|error| format!("{error:?}"))
}

#[cfg(test)]
mod tests;
