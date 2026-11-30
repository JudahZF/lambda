//! A small show for the UI tests: three channels, three buses, FX on a
//! channel and on the FX return, and a channel template. Also a fake
//! Tunnel network and a fake connector.

#![allow(dead_code, reason = "each test file uses part of the fixture")]

pub mod harness;

use lambda_model::{
    Bus, BusId, BusPreset, BusProfile, BusSend, Channel, ChannelId, ChannelTemplate, ClockSource,
    FxId, FxInstance, FxKind, ParamValues, SampleRate, Show, ShowId, Tap, TemplateFx, TemplateId,
    Width,
};
use std::cell::RefCell;
use std::num::NonZeroU16;
use std::rc::Rc;

use lambda_ui::network::{
    Direction, EndpointKey, NetChannel, NetDevice, NetEndpoint, NetRoute, NetStatus, RouteOp,
    RouteRequest,
};
use lambda_ui::{
    Connector, EngineLink, FakeLink, FoundEngine, NetworkLink, NetworkState, PairingCode,
    SavedEngine,
};
use uuid::Uuid;

pub const KICK: ChannelId = ChannelId(Uuid::from_u128(0x11));
pub const VOX: ChannelId = ChannelId(Uuid::from_u128(0x12));
pub const KEYS: ChannelId = ChannelId(Uuid::from_u128(0x13));
pub const MAIN: BusId = BusId(Uuid::from_u128(0x21));
pub const MON: BusId = BusId(Uuid::from_u128(0x22));
pub const VERB: BusId = BusId(Uuid::from_u128(0x23));
pub const COMP: FxId = FxId(Uuid::from_u128(0x31));
pub const REVERB: FxId = FxId(Uuid::from_u128(0x32));
pub const VOCAL: TemplateId = TemplateId(Uuid::from_u128(0x41));

/// The fixture show. It validates.
pub fn demo_show() -> Show {
    let mut show = Show::new(
        ShowId(Uuid::from_u128(1)),
        "Demo",
        SampleRate::Hz48000,
        ClockSource::Tunnel,
    );
    let mut kick = Channel::new(KICK, "Kick", Width::Mono);
    kick.inserts[1] = Some(COMP);
    kick.sends = vec![
        BusSend::new(MAIN, Tap::PostFader),
        BusSend::new(MON, Tap::PreFader),
    ];
    let mut vox = Channel::new(VOX, "Vox", Width::Mono);
    vox.sends = vec![
        BusSend::new(MAIN, Tap::PostFader),
        BusSend::new(VERB, Tap::PostFader),
    ];
    let mut keys = Channel::new(KEYS, "Keys", Width::Stereo);
    keys.sends = vec![BusSend::new(MAIN, Tap::PostFader)];
    show.channels = vec![kick, vox, keys];
    let main = Bus::new(MAIN, BusPreset::Main, Width::Stereo, BusProfile::In64);
    let mon = Bus::new(MON, BusPreset::Aux, Width::Mono, BusProfile::In32);
    let mut verb = Bus::new(VERB, BusPreset::FxReturn, Width::Stereo, BusProfile::In32);
    verb.inserts[0] = Some(REVERB);
    verb.sends = vec![BusSend::new(MAIN, Tap::PostFader)];
    show.buses = vec![main, mon, verb];
    show.fx = vec![
        FxInstance::new(COMP, FxKind::Compressor, Width::Mono),
        FxInstance::new(REVERB, FxKind::Reverb, Width::Stereo),
    ];
    show.templates = vec![ChannelTemplate {
        id: VOCAL,
        name: "Vocal".into(),
        inserts: vec![
            Some(TemplateFx {
                kind: FxKind::HpLp,
                params: ParamValues::default(),
                bypass: false,
                disabled: false,
                uncompensated: false,
            }),
            Some(TemplateFx {
                kind: FxKind::Compressor,
                params: ParamValues::default(),
                bypass: false,
                disabled: false,
                uncompensated: false,
            }),
        ],
    }];
    assert_eq!(show.validate(), Ok(()), "the fixture show is valid");
    show
}

/// "Lambda inputs" of the fake network.
pub const LAMBDA_INPUTS: EndpointKey = EndpointKey([1; 16]);
/// "Lambda outputs" of the fake network.
pub const LAMBDA_OUTPUTS: EndpointKey = EndpointKey([2; 16]);
/// A stage box source of the fake network.
pub const STAGE_BOX: EndpointKey = EndpointKey([3; 16]);

/// A Tunnel system with a stage box routed into Lambda inputs 1–8.
pub struct FakeNetwork {
    pub state: NetworkState,
    pub requests: Rc<RefCell<Vec<(RouteOp, RouteRequest, NonZeroU16)>>>,
}

impl FakeNetwork {
    pub fn new() -> Self {
        let endpoint = |id, direction, label: &str| NetEndpoint {
            id,
            direction,
            label: label.to_owned(),
            device: Some("Rack".to_owned()),
            channels: 16,
        };
        let routes = (0..8)
            .map(|channel| NetRoute {
                source: NetChannel {
                    endpoint: STAGE_BOX,
                    channel,
                },
                sink: NetChannel {
                    endpoint: LAMBDA_INPUTS,
                    channel,
                },
            })
            .collect();
        Self {
            state: NetworkState {
                status: Some(NetStatus {
                    adopted: true,
                    registered: true,
                    master: false,
                    locked: true,
                }),
                inputs: LAMBDA_INPUTS,
                outputs: LAMBDA_OUTPUTS,
                devices: vec![NetDevice {
                    name: "Stage rack".to_owned(),
                    model: "Qubit".to_owned(),
                    online: true,
                }],
                endpoints: vec![
                    endpoint(LAMBDA_INPUTS, Direction::Sink, "Lambda inputs"),
                    endpoint(LAMBDA_OUTPUTS, Direction::Source, "Lambda outputs"),
                    endpoint(STAGE_BOX, Direction::Source, "Stage box"),
                ],
                routes,
                busy: false,
                error: None,
            },
            requests: Rc::default(),
        }
    }
}

impl NetworkLink for FakeNetwork {
    fn state(&mut self) -> &NetworkState {
        &self.state
    }

    fn refresh(&mut self) {}

    fn route(&mut self, op: RouteOp, request: RouteRequest, count: NonZeroU16) {
        self.requests.borrow_mut().push((op, request, count));
    }
}

/// A connector that finds one engine, has one saved, and connects every
/// address to the same fake engine. It logs the addresses that it forgets.
pub struct FakeConnector(pub FakeLink, pub Rc<RefCell<Vec<String>>>);

impl Connector for FakeConnector {
    fn found(&mut self) -> Vec<FoundEngine> {
        vec![FoundEngine {
            name: "Stage rack".to_owned(),
            address: "10.0.0.5:5190".to_owned(),
        }]
    }

    fn saved(&self) -> Vec<SavedEngine> {
        vec![SavedEngine {
            name: "FOH".to_owned(),
            address: "10.0.0.9:5190".to_owned(),
        }]
    }

    fn connect(&mut self, _address: &str, _code: Option<PairingCode>) -> Box<dyn EngineLink> {
        Box::new(self.0.clone())
    }

    fn local(&mut self) -> Box<dyn EngineLink> {
        Box::new(self.0.clone())
    }

    fn forget(&mut self, address: &str) {
        self.1.borrow_mut().push(address.to_owned());
    }
}
