//! What a paired client may change, and the requests that list and change
//! the paired clients. The engine's server checks every request of a remote
//! client against its access ([`Access::allows`]); the UI uses the same
//! rules to show what it cannot change. See `docs/remote-control.md`,
//! "Client access".

use lambda_model::{BusId, BusParam, BusPreset, BusSend, Edit, ParamRef, SendParam, StripRef, Tap};
use minicbor::{Decode, Encode};

use crate::{Failure, HostRequest, PluginRequest, PresetRequest, Request, ShowRequest, Subscribe};

/// The most buses of one [`Access::Mix`].
pub const MAX_MIX_BUSES: usize = 64;

/// What a paired client may change. The local UI, MIDI and OSC have full
/// access. CDDL `access`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Encode, Decode)]
#[cbor(flat)]
pub enum Access {
    /// Every request.
    #[default]
    #[n(0)]
    Full,
    /// The show and strip meters, and the mixes of these buses: the
    /// level, pan and on of each send into them, a new send into them, and
    /// their fader and mute. Not their processing, and no solo.
    #[n(1)]
    Mix(#[n(0)] Vec<BusId>),
    /// Reads what an observer of the mix needs to draw it; changes
    /// nothing.
    #[n(2)]
    View,
}

impl Access {
    /// True if a client with this access may send `request`. Every
    /// request of a remote client goes through this check on the engine.
    /// `docs/remote-control.md`, "Client access", has the rule as a table.
    pub fn allows(&self, request: &Request) -> bool {
        match self {
            Self::Full => true,
            Self::Mix(buses) => allowed(Role::Mix(buses), request),
            Self::View => allowed(Role::View, request),
        }
    }

    /// True if a client with this access may set `target`.
    pub fn allows_param(&self, target: &ParamRef) -> bool {
        match self {
            Self::Full => true,
            Self::Mix(buses) => mix_param(buses, target),
            Self::View => false,
        }
    }

    /// Takes out of `subscribe` what this access may not receive. View:
    /// no key listen (it plays on a shared cue bus) and no MIDI learn (it
    /// binds nothing). Mix: the show, the telemetry and the strip meters
    /// only, which its personal mix view draws. The server has no show, so
    /// it cannot tell the strips that feed the client's buses from the
    /// others: a mix client may meter any strip.
    pub fn limit(&self, subscribe: &mut Subscribe) {
        match self {
            Self::Full => {}
            Self::View => {
                subscribe.listen = None;
                subscribe.midi = false;
            }
            Self::Mix(_) => {
                *subscribe = Subscribe {
                    state: subscribe.state,
                    meters: std::mem::take(&mut subscribe.meters),
                    telemetry: subscribe.telemetry,
                    ..Subscribe::default()
                };
            }
        }
    }

    /// The failure of a request that this access refuses.
    pub const fn refusal(&self) -> Failure {
        match self {
            Self::Mix(_) => Failure::MixOnly,
            Self::Full | Self::View => Failure::ViewOnly,
        }
    }

    /// True for full access.
    pub const fn is_full(&self) -> bool {
        matches!(self, Self::Full)
    }
}

/// An access that is not full, as [`allowed`] classifies it.
#[derive(Clone, Copy)]
enum Role<'a> {
    /// An observer: it reads what it needs to draw the show.
    View,
    /// A personal mix of these buses: it reads the show and meters, and
    /// changes only those mixes.
    Mix(&'a [BusId]),
}

/// True if `role` may send `request`. The one place that classifies
/// requests: each enum is matched in full, so a new request or edit is
/// refused until it is classified here. The rule, as a table, is in
/// `docs/remote-control.md`, "Client access"; keep the two equal.
fn allowed(role: Role<'_>, request: &Request) -> bool {
    let view = matches!(role, Role::View);
    let mix = match role {
        Role::Mix(buses) => Some(buses),
        Role::View => None,
    };
    let edits_ok =
        |edits: &[Edit]| mix.is_some_and(|buses| edits.iter().all(|e| mix_edit(buses, e)));
    let sets_ok = |sets: &[lambda_model::ParamSet]| {
        mix.is_some_and(|buses| sets.iter().all(|set| mix_param(buses, &set.target)))
    };
    match request {
        // The server takes out what the role may not receive (`Access::limit`).
        Request::Subscribe(_) => true,
        Request::Transaction(transaction) => edits_ok(&transaction.edits),
        Request::Set(sets) => sets_ok(sets),
        Request::Changes { transaction, sets } => edits_ok(&transaction.edits) && sets_ok(sets),
        Request::Show(request) => match request {
            // The library's names, for the observer's display.
            ShowRequest::List | ShowRequest::Autosaves => view,
            // A show file leaves the engine: full access only.
            ShowRequest::Download { .. }
            | ShowRequest::Load(_)
            | ShowRequest::Save
            | ShowRequest::Upload(_)
            | ShowRequest::New { .. }
            | ShowRequest::SaveAs { .. }
            | ShowRequest::Delete(_)
            | ShowRequest::Rename { .. }
            | ShowRequest::LoadAutosave(_) => false,
        },
        Request::Plugin(request) => match request {
            // What the observer draws: the catalogue, a parameter list, an
            // editor's picture, and states (plug-in and scene bodies) by
            // reference.
            PluginRequest::Catalog
            | PluginRequest::Params(_)
            | PluginRequest::Picture { .. }
            | PluginRequest::StopPicture
            | PluginRequest::GetState { .. } => view,
            PluginRequest::State(_)
            | PluginRequest::OpenEditor(_)
            | PluginRequest::CloseEditor(_)
            | PluginRequest::Input(..)
            | PluginRequest::PutState(_) => false,
        },
        Request::Host(request) => match request {
            // The host settings and the recorder's file list, for display.
            HostRequest::Read | HostRequest::Recorder(crate::RecorderRequest::Refresh) => view,
            // The paired clients, the plug-in VM's desktop and recordings
            // are for full access only; so is every change.
            HostRequest::Clients(_)
            | HostRequest::VmScreen(_)
            | HostRequest::Change(_)
            | HostRequest::Devices
            | HostRequest::ScanPlugins
            | HostRequest::Restart
            | HostRequest::MeasureCosts
            | HostRequest::Vm(_)
            | HostRequest::VmInstall { .. }
            | HostRequest::ClearCompensation(_)
            | HostRequest::SendNow(_)
            | HostRequest::ClearPluginCosts(_)
            | HostRequest::StartDriver(_)
            | HostRequest::Recorder(_)
            | HostRequest::DismissRecovery => false,
        },
        Request::Preset(request) => match request {
            // The library's names; a preset's content (Get, Export) is a
            // file that leaves the engine.
            PresetRequest::List { .. } => view,
            PresetRequest::Get(_)
            | PresetRequest::Export { .. }
            | PresetRequest::Save(_)
            | PresetRequest::Rename { .. }
            | PresetRequest::Delete(_)
            | PresetRequest::Import(_) => false,
        },
        // Solo and the cue buses are the full-access operators' monitoring:
        // a mix client does not solo, also not on Cue B.
        Request::Scene(_)
        | Request::HandOver
        | Request::Peer(_)
        | Request::ClearSolo
        | Request::Loudness(_)
        | Request::Soundcheck(..)
        | Request::AllSources(_) => false,
    }
}

/// True if a mix client of `buses` may set `target`: a send into one of
/// them (level, pan, on), or one's fader or mute.
fn mix_param(buses: &[BusId], target: &ParamRef) -> bool {
    match target {
        ParamRef::Send { to, param, .. } => {
            buses.contains(to)
                && match param {
                    SendParam::Level | SendParam::Pan | SendParam::On => true,
                    SendParam::Tap
                    | SendParam::Azimuth
                    | SendParam::Elevation
                    | SendParam::Divergence
                    | SendParam::CentreShare
                    | SendParam::Spread
                    | SendParam::Lfe => false,
                }
        }
        ParamRef::Bus(bus, param) => {
            buses.contains(bus)
                && match param {
                    BusParam::Fader | BusParam::Mute => true,
                    BusParam::Pan
                    | BusParam::Trim
                    | BusParam::InvertLeft
                    | BusParam::InvertRight
                    | BusParam::Delay
                    | BusParam::FollowPan => false,
                }
        }
        ParamRef::Channel(..)
        | ParamRef::Fx(..)
        | ParamRef::FxBypass(_)
        | ParamRef::Solo(_)
        | ParamRef::CueLevel
        | ParamRef::SoloB(_)
        | ParamRef::CueLevelB
        | ParamRef::CueB(_)
        | ParamRef::Plugin(..)
        | ParamRef::DcaFader(_)
        | ParamRef::DcaMute(_)
        | ParamRef::MuteGroup(_)
        | ParamRef::Cue(_)
        | ParamRef::Generator(_)
        | ParamRef::Talkback(_)
        | ParamRef::AutomixGroup(..)
        | ParamRef::AutomixMember(..)
        | ParamRef::Preamp(..) => false,
    }
}

/// The tap of a send that a mix client adds. Its buses are monitor mixes,
/// whose new sends take the aux default: the server has no show, so it
/// cannot read a bus's preset, and a fixed rule cannot be widened by a
/// client.
pub const MIX_SEND_TAP: Tap = BusPreset::Aux.default_tap();

/// True if a mix client of `buses` may make `edit`: only a new send from a
/// channel into one of them, at [`MIX_SEND_TAP`] and at every default but
/// its level (the client may set that level anyway).
fn mix_edit(buses: &[BusId], edit: &Edit) -> bool {
    match edit {
        Edit::AddSend { from, send } => {
            let default = BusSend {
                level_db: send.level_db,
                ..BusSend::new(send.bus, MIX_SEND_TAP)
            };
            matches!(from, StripRef::Channel(_)) && buses.contains(&send.bus) && *send == default
        }
        Edit::AddChannel { .. }
        | Edit::RemoveChannel(..)
        | Edit::MoveChannel { .. }
        | Edit::AddBus { .. }
        | Edit::RemoveBus(..)
        | Edit::MoveBus { .. }
        | Edit::RenameStrip { .. }
        | Edit::SetColour { .. }
        | Edit::RenameShow(..)
        | Edit::CreateFx { .. }
        | Edit::RemoveFx(..)
        | Edit::MoveFx { .. }
        | Edit::RemoveSend { .. }
        | Edit::SetBusProfile { .. }
        | Edit::PatchInput(..)
        | Edit::UnpatchInput { .. }
        | Edit::PatchOutput(..)
        | Edit::UnpatchOutput(..)
        | Edit::SetCueSource(..)
        | Edit::SetRate(..)
        | Edit::SetClock(..)
        | Edit::PutTemplate(..)
        | Edit::RemoveTemplate(..)
        | Edit::PutScene(..)
        | Edit::RemoveScene(..)
        | Edit::SetSafes(..)
        | Edit::SetMidiMap(..)
        | Edit::SetOsc(..)
        | Edit::PutReceive(..)
        | Edit::PutSend(..)
        | Edit::RemoveStream(..)
        | Edit::SetReceiveDelay(..)
        | Edit::SetPluginState { .. }
        | Edit::SetLatencyReserve { .. }
        | Edit::PutLayer(..)
        | Edit::RemoveLayer(..)
        | Edit::MoveLayer { .. }
        | Edit::SetLayerSize(..)
        | Edit::SetMainColumns(..)
        | Edit::SetWidth { .. }
        | Edit::SetBusFormat { .. }
        | Edit::SetPreFaderPoint { .. }
        | Edit::SetScenePointers(..)
        | Edit::AddDca { .. }
        | Edit::AddMuteGroup { .. }
        | Edit::RemoveGroup(..)
        | Edit::MoveGroup { .. }
        | Edit::SetMember { .. }
        | Edit::RenameGroup { .. }
        | Edit::SetDcaColour { .. }
        | Edit::SetSoloMode(..)
        | Edit::SetKey { .. }
        | Edit::PutSoftKey { .. }
        | Edit::RemoveSoftKey(..)
        | Edit::MoveSoftKey { .. }
        | Edit::SetSignalBus { .. }
        | Edit::SetTalkbackInput(..)
        | Edit::SetTalkbackDim(..)
        | Edit::SetFxDisabled { .. }
        | Edit::UpdateFxInScenes { .. }
        | Edit::SetLoudnessTap { .. }
        | Edit::SetLoudnessMarks(..)
        | Edit::AddPreamp(..)
        | Edit::SetPreamp { .. }
        | Edit::RemovePreamp(..)
        | Edit::AddAlignmentGroup(..)
        | Edit::RenameAlignmentGroup { .. }
        | Edit::RemoveAlignmentGroup(..)
        | Edit::SetOutputGroup { .. }
        | Edit::SetGroupLatency { .. }
        | Edit::SetFxUncompensated { .. }
        | Edit::AddRenderer(..)
        | Edit::SetRenderer(..)
        | Edit::RemoveRenderer(..)
        | Edit::SetChannelObject { .. }
        | Edit::AddAutomixGroup(..)
        | Edit::RemoveAutomixGroup(..)
        | Edit::RenameAutomixGroup { .. }
        | Edit::SetAutomixMember { .. }
        | Edit::SetAutomixSetup { .. }
        | Edit::SetPreampLink { .. }
        | Edit::MovePreamp { .. }
        | Edit::SetCueExternal { .. }
        | Edit::SetSoloSafe { .. }
        | Edit::PutGang(_)
        | Edit::RemoveGang(_)
        | Edit::SetStaysLive { .. }
        | Edit::SetSoundcheck(_)
        | Edit::PutCueList(_)
        | Edit::RemoveCueList(_)
        | Edit::SetOscTargets(_) => false,
    }
}

/// The ID of a paired client: the first 8 bytes of its stored token
/// digest. CDDL `paired-id`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Encode, Decode)]
#[cbor(transparent)]
pub struct PairedId(#[n(0)] pub u64);

/// One paired client, as the engine stores it. CDDL `paired-client`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct PairedClient {
    /// Key 0: the ID.
    #[n(0)]
    pub id: PairedId,
    /// Key 1: the name that the client gave at pairing. Untrusted plain
    /// text. Empty for a client paired before access existed.
    #[n(1)]
    pub name: String,
    /// Key 2: what it may change.
    #[n(2)]
    pub access: Access,
    /// Key 3: the number of its sessions that are open now.
    #[n(3)]
    pub sessions: u16,
    /// Key 4: the seconds since its last session opened or closed. Absent:
    /// not seen since the engine began to record it.
    #[n(4)]
    pub seen: Option<u64>,
}

/// A new pairing code. CDDL `pairing-offer`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(map)]
pub struct PairingOffer {
    /// Key 0: the six digits. Show them to the operator only.
    #[n(0)]
    pub code: String,
    /// Key 1: the seconds left to enter the code on the new client.
    #[n(1)]
    pub seconds: u32,
    /// Key 2: the access that the new client gets.
    #[n(2)]
    pub access: Access,
}

/// A request about the paired clients. The engine's server answers it.
/// CDDL `clients-request`.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
#[cbor(flat)]
pub enum ClientsRequest {
    /// Lists the paired clients. Answer: `Clients`.
    #[n(0)]
    List,
    /// Opens pairing with a code for a new client with this access, as
    /// `lambda-engine pair` does. Answer: `PairingCode`.
    #[n(1)]
    Pair(#[n(0)] Access),
    /// Changes the access of a paired client. Its open sessions close, and
    /// it connects again with the new access. Answer: `Clients`.
    #[n(2)]
    SetAccess {
        /// The client.
        #[n(0)]
        client: PairedId,
        /// The new access.
        #[n(1)]
        access: Access,
    },
    /// Removes a paired client: its token no longer works, and its open
    /// sessions close. Answer: `Clients`.
    #[n(3)]
    Revoke(#[n(0)] PairedId),
}

#[cfg(test)]
mod tests {
    use lambda_model::{
        ChannelId, ChannelParam, FxId, ParamSet, ParamValue, PresetId, ShowId, StateHash,
    };

    use super::*;
    use crate::{
        PresetFilter, RecorderRequest, Revision, SceneRequest, ScreenRequest, Transaction,
    };

    /// Each access against every read request and a sample of each change
    /// class, as the table in `docs/remote-control.md` has them: a view
    /// client reads what it draws, but no file that leaves the engine, no
    /// paired client and no VM screen; a mix client reads only the show
    /// and meters and changes only its buses' sends and fader and mute; a
    /// change that mixes an allowed part with another is refused whole.
    #[test]
    #[allow(clippy::too_many_lines, reason = "one row for each request class")]
    fn each_access_allows_only_its_requests() {
        let (mine, other) = (BusId::generate(), BusId::generate());
        let channel = ChannelId::generate();
        let from = StripRef::Channel(channel);
        let sets = |targets: &[ParamRef]| {
            (targets.iter())
                .map(|target| ParamSet {
                    target: *target,
                    value: ParamValue::Number(0.0),
                    ramp: None,
                })
                .collect::<Vec<_>>()
        };
        let set = |target| Request::Set(sets(&[target]));
        let send = |to, param| ParamRef::Send { from, to, param };
        let edits = |edits| Transaction {
            base: Revision(0),
            edits,
        };
        let add_send = |to| Edit::AddSend {
            from,
            send: BusSend::new(to, Tap::PreFader),
        };
        // Review finding R11: a mix client may add only a channel's send at
        // the default tap and values; its level is its own to set.
        let add = |from, send| Request::Transaction(edits(vec![Edit::AddSend { from, send }]));
        let at_level = BusSend {
            level_db: -10.0,
            ..BusSend::new(mine, Tap::PreFader)
        };
        let post_fader = BusSend::new(mine, Tap::PostFader);
        let off = BusSend {
            on: false,
            ..BusSend::new(mine, Tap::PreFader)
        };
        let from_bus = StripRef::Bus(other);
        let fader = ParamRef::Channel(channel, ChannelParam::Fader);
        // (request, view allows it, mix allows it)
        let fx = FxId::generate();
        let preset = PresetId::generate();
        let state = StateHash([0; 32]);
        let recorder = |request| Request::Host(HostRequest::Recorder(request));
        let screen = |request| Request::Host(HostRequest::VmScreen(request));
        let cases = [
            // Reads.
            (Request::Subscribe(Subscribe::default()), true, true),
            (Request::Show(ShowRequest::List), true, false),
            (Request::Show(ShowRequest::Autosaves), true, false),
            (
                Request::Show(ShowRequest::Download {
                    show: ShowId::generate(),
                    offset: 0,
                }),
                false,
                false,
            ),
            (Request::Plugin(PluginRequest::Catalog), true, false),
            (Request::Plugin(PluginRequest::Params(fx)), true, false),
            (
                Request::Plugin(PluginRequest::Picture { fx, full: true }),
                true,
                false,
            ),
            (Request::Plugin(PluginRequest::StopPicture), true, false),
            (
                Request::Plugin(PluginRequest::GetState { state, offset: 0 }),
                true,
                false,
            ),
            (Request::Host(HostRequest::Read), true, false),
            (recorder(RecorderRequest::Refresh), true, false),
            (
                recorder(RecorderRequest::Download {
                    name: "take.wav".into(),
                    offset: 0,
                }),
                false,
                false,
            ),
            (
                Request::Host(HostRequest::Clients(ClientsRequest::List)),
                false,
                false,
            ),
            (screen(ScreenRequest::Picture { full: true }), false, false),
            (screen(ScreenRequest::StopPicture), false, false),
            (
                Request::Preset(PresetRequest::List {
                    filter: PresetFilter::All,
                    offset: 0,
                }),
                true,
                false,
            ),
            (Request::Preset(PresetRequest::Get(preset)), false, false),
            (
                Request::Preset(PresetRequest::Export {
                    preset: Some(preset),
                    offset: 0,
                }),
                false,
                false,
            ),
            // Changes.
            (set(send(mine, SendParam::Level)), false, true),
            (set(send(mine, SendParam::On)), false, true),
            (set(ParamRef::Bus(mine, BusParam::Fader)), false, true),
            (set(ParamRef::Bus(mine, BusParam::Mute)), false, true),
            (
                Request::Transaction(edits(vec![add_send(mine)])),
                false,
                true,
            ),
            (add(from, at_level), false, true),
            (add(from, post_fader), false, false),
            (add(from, off), false, false),
            (
                add(from_bus, BusSend::new(mine, Tap::PreFader)),
                false,
                false,
            ),
            (set(send(mine, SendParam::Tap)), false, false),
            (set(send(other, SendParam::Level)), false, false),
            (set(ParamRef::Bus(mine, BusParam::Pan)), false, false),
            (set(ParamRef::Bus(other, BusParam::Fader)), false, false),
            (set(fader), false, false),
            (set(ParamRef::Solo(from)), false, false),
            (set(ParamRef::CueLevel), false, false),
            (set(ParamRef::SoloB(from)), false, false),
            (
                Request::Transaction(edits(vec![add_send(other)])),
                false,
                false,
            ),
            (
                Request::Set(sets(&[send(mine, SendParam::Level), fader])),
                false,
                false,
            ),
            (
                Request::Changes {
                    transaction: edits(vec![add_send(mine), Edit::RenameShow("x".into())]),
                    sets: Vec::new(),
                },
                false,
                false,
            ),
            (Request::ClearSolo, false, false),
            (Request::Show(ShowRequest::Save), false, false),
            (Request::Scene(SceneRequest::Next), false, false),
            (Request::Host(HostRequest::Restart), false, false),
            (Request::Host(HostRequest::MeasureCosts), false, false),
            (
                Request::Host(HostRequest::Clients(ClientsRequest::Revoke(PairedId(1)))),
                false,
                false,
            ),
            (Request::HandOver, false, false),
        ];
        for (request, view, mix) in cases {
            assert!(Access::Full.allows(&request), "{request:?}");
            assert_eq!(Access::View.allows(&request), view, "view: {request:?}");
            let mixer = Access::Mix(vec![mine]);
            assert_eq!(mixer.allows(&request), mix, "mix: {request:?}");
        }
    }

    /// A subscription keeps what each access may receive: a mix client the
    /// show, the telemetry and the strip meters only.
    #[test]
    fn a_subscription_keeps_what_the_access_may_receive() {
        let strip = StripRef::Channel(ChannelId::generate());
        let wanted = Subscribe {
            state: crate::StateMode::Snapshot,
            meters: vec![strip],
            telemetry: true,
            midi: true,
            fx: vec![FxId::generate()],
            cue: true,
            outputs: true,
            loudness: true,
            listen: Some(FxId::generate()),
            ..Subscribe::default()
        };
        let mut full = wanted.clone();
        Access::Full.limit(&mut full);
        assert_eq!(full, wanted);
        let mut view = wanted.clone();
        Access::View.limit(&mut view);
        assert_eq!((view.listen, view.midi, view.fx.len()), (None, false, 1));
        let mut mix = wanted;
        Access::Mix(vec![BusId::generate()]).limit(&mut mix);
        assert_eq!(
            mix,
            Subscribe {
                state: crate::StateMode::Snapshot,
                meters: vec![strip],
                telemetry: true,
                ..Subscribe::default()
            }
        );
    }
}
