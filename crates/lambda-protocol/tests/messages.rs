//! Protocol tests: every message round-trips through deterministic CBOR and
//! matches `spec/protocol.cddl`.

#![allow(
    clippy::too_many_lines,
    reason = "the message lists cover every variant"
)]

#[path = "../../lambda-model/tests/support/deterministic.rs"]
mod deterministic;
#[path = "../../lambda-model/tests/support/example.rs"]
#[allow(dead_code, reason = "the model tests use the other items")]
mod example;

use lambda_model::cbor::{self, CborError};
use std::net::Ipv4Addr;
use std::num::NonZeroU16;

use lambda_model::{
    BusProfile, Change, ChannelParam, ClockSource, Colour, CueId, CueParam, DirectTap, Edit,
    FxKind, InsertSlot, IoChannel, LayerSize, MAX_PAYLOAD_BYTES, MAX_STREAM_CHANNELS, MainColumn,
    MidiChannel, MidiMessage, MidiPattern, ModelError, ObjectRef, PacketTime, ParamId, ParamRef,
    ParamSet, ParamValue, PluginParamId, PluginState, PtpDomain, Ramp, RecallScope, ReceiveDelay,
    SampleRate, ShowId, SourceSide, Starter, StateHash, StateRef, StripRef, U7,
};
use lambda_protocol::{
    Accepted, Aes67Report, Aes67Support, Aes67Telemetry, Backend, BackendKind, Budget, BudgetBasis,
    Capabilities, Chunk, ClientHello, ClientMessage, ClientToken, ClockIdentity, ClockReport,
    DEFAULT_CHANNEL_DELAY_MS, Delta, DspLoad, DspTime, EngineHello, EngineId, EngineKind,
    EngineMessage, ExtraDevice, Failure, FoundStream, FxReduction, FxSupport, HostChange,
    HostEffect, HostFault, HostReport, HostRequest, HostSettings, InputReport, Limit, MeterFrame,
    NoRuntime, NotReady, PROTOCOL_VERSION, PeerRequest, PeerStatus, PluginLimits, PluginParam,
    PluginRequest, ProtectSide, ProtocolVersion, PtpState, RackFault, RackFloor, RackPlatform,
    RackReport, RackState, RackTime, Reason, RedundancyReport, RedundancyState, RefClock, Refusal,
    RefusalReason, Rejected, Request, RequestId, Response, Revision, RunId, RuntimeKind,
    SceneRequest, ShowEntry, ShowRequest, StateMode, StreamCounters, StreamEncoding, StreamReport,
    StreamState, StripMeters, Subscribe, Subscribed, Telemetry, Transaction, TunnelCounters,
    VmReport, VmRequest, VmState,
};
use lambda_protocol::{CostKind, PluginCostLine, StoredCost};
use lambda_protocol::{
    EditorButton, EditorInput, EditorMode, MAX_PICTURE_BYTES, Picture, PictureRect, PictureWindow,
    ScreenRequest,
};
use minicbor::{Decode, Encode};
use uuid::Uuid;

use deterministic::assert_deterministic;
use example::{
    COMP, FRONT, KICK, MAIN, MIX, MULTITRACK, PLUGIN, STAGE, VERSE, VOCAL, VOX, change_body,
    example_show,
};

const SCHEMA: &str = include_str!("../../../spec/protocol.cddl");
const RUN: RunId = RunId(Uuid::from_u128(0xf));
const GRANDMASTER: ClockIdentity = ClockIdentity([0x39, 0xa7, 0x94, 0xff, 0xfe, 0x07, 0xcb, 0xd0]);

fn client_messages() -> Vec<ClientMessage> {
    let request = |n, request| ClientMessage::Request(RequestId(n), request);
    let fader = ParamSet {
        target: ParamRef::Channel(VOX, ChannelParam::Fader),
        value: ParamValue::Number(f32::NEG_INFINITY),
        ramp: Ramp::from_ms(250),
    };
    vec![
        ClientMessage::Hello(ClientHello {
            version: PROTOCOL_VERSION,
            token: Some(ClientToken([7; 32])),
        }),
        ClientMessage::Hello(ClientHello {
            version: PROTOCOL_VERSION,
            token: None,
        }),
        request(
            1,
            Request::Subscribe(Subscribe {
                state: StateMode::Since {
                    run: RUN,
                    revision: Revision(41),
                },
                meters: vec![StripRef::Channel(KICK), StripRef::Bus(MAIN)],
                telemetry: true,
                midi: true,
                ..Subscribe::default()
            }),
        ),
        request(
            2,
            Request::Subscribe(Subscribe {
                state: StateMode::Snapshot,
                meters: vec![],
                telemetry: false,
                midi: false,
                ..Subscribe::default()
            }),
        ),
        request(
            3,
            Request::Subscribe(Subscribe {
                state: StateMode::Off,
                meters: vec![],
                telemetry: false,
                midi: false,
                ..Subscribe::default()
            }),
        ),
        request(
            4,
            Request::Transaction(Transaction {
                base: Revision(42),
                edits: vec![
                    Edit::RemoveFx(COMP),
                    Edit::SetBusProfile {
                        bus: MAIN,
                        profile: BusProfile::In128,
                    },
                ],
            }),
        ),
        request(5, Request::Set(vec![fader])),
        request(6, Request::Show(ShowRequest::List)),
        request(
            7,
            Request::Show(ShowRequest::Load(ShowId(Uuid::from_u128(9)))),
        ),
        request(8, Request::Show(ShowRequest::Save)),
        request(
            9,
            Request::Show(ShowRequest::Upload(Chunk {
                offset: 0,
                total: 3,
                data: vec![1, 2, 3],
            })),
        ),
        request(
            10,
            Request::Show(ShowRequest::Download {
                show: ShowId(Uuid::from_u128(9)),
                offset: 65_536,
            }),
        ),
        request(
            10,
            Request::Show(ShowRequest::New {
                name: "Sunday".into(),
                starter: Starter::FrontOfHouse,
            }),
        ),
        request(
            10,
            Request::Show(ShowRequest::SaveAs {
                name: "Sunday 2".into(),
            }),
        ),
        request(
            10,
            Request::Show(ShowRequest::Delete(ShowId(Uuid::from_u128(9)))),
        ),
        request(
            10,
            Request::Show(ShowRequest::Rename {
                show: ShowId(Uuid::from_u128(9)),
                name: "Evening".into(),
            }),
        ),
        request(
            11,
            Request::Scene(SceneRequest::Store {
                id: VERSE,
                number: 2,
                name: "Chorus".into(),
                ramp: Ramp::ZERO,
                scope: RecallScope::everything(),
            }),
        ),
        request(12, Request::Scene(SceneRequest::Update(VERSE))),
        request(13, Request::Scene(SceneRequest::Recall(VERSE))),
        request(
            14,
            Request::Scene(SceneRequest::Scope {
                scene: VERSE,
                scope: RecallScope::default(),
            }),
        ),
        request(
            15,
            Request::Scene(SceneRequest::Safes(RecallScope::everything())),
        ),
        request(16, Request::Plugin(PluginRequest::Catalog)),
        request(17, Request::Plugin(PluginRequest::Params(PLUGIN))),
        request(18, Request::Plugin(PluginRequest::State(PLUGIN))),
        request(
            18,
            Request::Plugin(PluginRequest::PutState(Chunk {
                offset: 0,
                total: 4_194_304,
                data: vec![1; 32],
            })),
        ),
        request(
            18,
            Request::Plugin(PluginRequest::GetState {
                state: StateHash::of(&[1, 2, 3]),
                offset: 65_536,
            }),
        ),
        request(22, Request::Plugin(PluginRequest::OpenEditor(PLUGIN))),
        request(23, Request::Plugin(PluginRequest::CloseEditor(PLUGIN))),
        request(
            19,
            Request::Set(vec![ParamSet {
                target: ParamRef::Plugin(PLUGIN, PluginParamId(7)),
                value: ParamValue::Number(0.25),
                ramp: Ramp::from_ms(100),
            }]),
        ),
        request(20, Request::HandOver),
        request(
            21,
            Request::Peer(PeerRequest::Status(PeerStatus {
                synced: Some((RUN, Revision(48))),
                not_ready: vec![],
            })),
        ),
        request(
            22,
            Request::Peer(PeerRequest::Status(PeerStatus {
                synced: None,
                not_ready: vec![NotReady::Syncing, NotReady::Inputs],
            })),
        ),
        request(23, Request::Peer(PeerRequest::Claim)),
        request(24, Request::Host(HostRequest::Read)),
        request(
            25,
            Request::Host(HostRequest::Change(vec![
                HostChange::Block(128),
                HostChange::MidiInputs(vec!["X-Touch".into(), "Keys".into()]),
                HostChange::TunnelInterfaces(vec!["10.0.0.2/24".into(), "10.1.0.2".into()]),
                HostChange::TunnelInterfaces(vec![]),
                HostChange::Aes67Interface(Some("192.168.10.2/24".into())),
                HostChange::Aes67Interface(None),
                HostChange::Aes67Master(Some(250)),
                HostChange::Aes67Master(None),
                HostChange::Workers(NonZeroU16::new(4).unwrap()),
                HostChange::Budget(60),
                HostChange::Name("FOH rack".into()),
                HostChange::Devices(vec!["BuiltInMicrophoneDevice".into()]),
                HostChange::Devices(vec![]),
                HostChange::RackFloor {
                    platform: RackPlatform::Mixed,
                    block: 256,
                    floor_us: 100_000,
                },
                HostChange::RackFloor {
                    platform: RackPlatform::WindowsVm,
                    block: 32,
                    floor_us: 300,
                },
                HostChange::ResetRackFloors,
                HostChange::PluginWorkers(64),
            ])),
        ),
        request(26, Request::Host(HostRequest::Devices)),
        request(27, Request::Host(HostRequest::ScanPlugins)),
        request(28, Request::Host(HostRequest::Restart)),
        request(29, Request::Host(HostRequest::Vm(VmRequest::Restart))),
        request(30, Request::Host(HostRequest::Vm(VmRequest::Reset))),
    ]
}

fn engine_messages() -> Vec<EngineMessage> {
    let response = |n, response| EngineMessage::Response(RequestId(n), Box::new(response));
    let vm_report = |state| {
        EngineMessage::Host(Box::new(HostReport {
            clock: ClockReport::Running,
            fault: None,
            unadmitted: vec![],
            midi: InputReport::Off,
            osc: InputReport::Off,
            aes67: None,
            racks: vec![],
            redundancy: None,
            devices: None,
            vm: Some(VmReport {
                state,
                ports: 1,
                dead_ports: vec![0],
                update_needed: false,
                installing: false,
            }),
            preamps: vec![],
            compensation: None,
            renderers: Vec::new(),
            drivers: Vec::new(),
            recovery: None,
            recall: None,
            surface: vec![
                lambda_protocol::SurfaceState::Connected,
                lambda_protocol::SurfaceState::PortLost("X-Touch Ext".into()),
            ],
            plugins: Some("Plug-ins do not run: the helper programs are missing.".into()),
        }))
    };
    let load = DspLoad {
        used_ns: 412_000,
        budget_ns: 466_666,
    };
    let edits = example_show()
        .templates
        .first()
        .map(|t| Edit::PutTemplate(t.clone()))
        .into_iter()
        .collect();
    vec![
        EngineMessage::Hello(EngineHello {
            version: PROTOCOL_VERSION,
            engine: EngineId(Uuid::from_u128(0xe)),
            run: RUN,
        }),
        EngineMessage::Refused(Refusal {
            version: PROTOCOL_VERSION,
            reason: RefusalReason::UnsupportedVersion,
        }),
        EngineMessage::Capabilities(Box::new(Capabilities {
            kind: EngineKind::Pc,
            rates: SampleRate::ALL.to_vec(),
            block_frames: 64,
            latency: 64,
            backends: vec![
                Backend {
                    kind: BackendKind::Jack,
                    name: "default".into(),
                    inputs: 2,
                    outputs: 2,
                    input_names: vec!["lambda:input_1".into(), "lambda:input_2".into()],
                    output_names: vec!["lambda:output_1".into(), "lambda:output_2".into()],
                },
                Backend {
                    kind: BackendKind::Aes67,
                    name: "AES67".into(),
                    inputs: 128,
                    outputs: 128,
                    input_names: vec![],
                    output_names: vec![],
                },
            ],
            fx: FxKind::ALL
                .into_iter()
                .map(|kind| FxSupport { kind, schema: 1 })
                .collect(),
            bus_profiles: BusProfile::ALL.to_vec(),
            workers: 7,
            budget: Budget {
                basis: BudgetBasis::Measured,
                load,
            },
            direct_taps: DirectTap::ALL.to_vec(),
            aes67: Some(Aes67Support {
                packet_times: PacketTime::ALL.to_vec(),
                max_payload: MAX_PAYLOAD_BYTES,
                max_channels: MAX_STREAM_CHANNELS,
            }),
            meters: None,
            key_lags: Vec::new(),
            plugin_editors: None,
            max_channel_delay_ms: 340.0,
            bus_formats: lambda_model::BusFormat::ALL.to_vec(),
            loudness: Some(lambda_protocol::LoudnessSupport {
                taps: 4,
                goniometer_pairs: 256,
            }),
            groups: vec![lambda_protocol::GroupLatency {
                group: None,
                latency: 160,
                fixed: Some(192),
                over: false,
            }],
            renderers: vec![lambda_model::RendererProtocol::AdmOsc],
            automix: false,
        })),
        EngineMessage::Capabilities(Box::new(Capabilities {
            kind: EngineKind::Qubit,
            rates: vec![SampleRate::Hz96000],
            block_frames: 24,
            latency: 48,
            backends: vec![],
            fx: vec![],
            bus_profiles: vec![BusProfile::In32],
            workers: 1,
            budget: Budget {
                basis: BudgetBasis::Estimate,
                load,
            },
            direct_taps: vec![],
            aes67: None,
            meters: None,
            key_lags: Vec::new(),
            plugin_editors: None,
            max_channel_delay_ms: DEFAULT_CHANNEL_DELAY_MS,
            bus_formats: lambda_protocol::DEFAULT_BUS_FORMATS.to_vec(),
            loudness: None,
            groups: Vec::new(),
            renderers: Vec::new(),
            automix: false,
        })),
        response(1, Response::Done),
        response(2, Response::Committed(Revision(43))),
        response(
            3,
            Response::Accepted(Accepted {
                revision: Revision(44),
                load,
                latency: 70,
            }),
        ),
        response(
            4,
            Response::Rejected(Rejected {
                revision: Revision(44),
                reasons: vec![Reason {
                    limit: Limit::DspBudget,
                    needed: 520_000,
                    available: 466_666,
                    objects: vec![ObjectRef::Fx(COMP), ObjectRef::Channel(KICK)],
                }],
            }),
        ),
        response(
            5,
            Response::Invalid {
                revision: Revision(44),
                error: ModelError::OutOfRange {
                    target: ParamRef::Channel(KICK, ChannelParam::Trim),
                    value: 30.0,
                },
            },
        ),
        response(6, Response::Stale(Revision(44))),
        response(
            7,
            Response::Subscribed(Subscribed {
                revision: Revision(44),
                snapshot: Some(Box::new(wire_show())),
                recall: None,
            }),
        ),
        response(
            8,
            Response::Subscribed(Subscribed {
                revision: Revision(44),
                snapshot: None,
                recall: None,
            }),
        ),
        response(
            9,
            Response::ShowList(vec![ShowEntry {
                id: ShowId(Uuid::from_u128(1)),
                name: "Example".into(),
            }]),
        ),
        response(
            10,
            Response::ShowChunk(Chunk {
                offset: 0,
                total: 0,
                data: vec![],
            }),
        ),
        response(11, Response::Failed(Failure::ShowNotFound)),
        response(
            12,
            Response::Plugins(vec![example_show().fx[4].plugin.clone().unwrap().plugin]),
        ),
        response(
            13,
            Response::PluginParams(vec![
                PluginParam {
                    id: PluginParamId(7),
                    name: "Drive".into(),
                    unit: "dB".into(),
                    default: 0.5,
                    steps: 0,
                    read_only: false,
                    hidden: false,
                    list: false,
                    bypass: false,
                },
                PluginParam {
                    id: PluginParamId(u32::MAX),
                    name: "Bypass".into(),
                    unit: String::new(),
                    default: 0.0,
                    steps: 1,
                    read_only: true,
                    hidden: true,
                    list: true,
                    bypass: true,
                },
            ]),
        ),
        response(
            14,
            Response::PluginState(PluginState::named(StateRef::of(&[1, 2, 3]))),
        ),
        response(14, Response::PluginState(PluginState::default())),
        response(
            14,
            Response::StateChunk(Chunk {
                offset: 65_536,
                total: 4_194_304,
                data: vec![7; 16],
            }),
        ),
        response(14, Response::Failed(Failure::StateNotFound)),
        response(14, Response::Failed(Failure::UploadBusy)),
        response(14, Response::Failed(Failure::UploadExpired)),
        response(15, Response::Plugins(vec![])),
        response(16, Response::Failed(Failure::NotInControl)),
        response(17, Response::Failed(Failure::NotProtected)),
        response(18, Response::Failed(Failure::NotSwitched)),
        response(19, Response::Failed(Failure::NoMaster)),
        response(20, Response::Failed(Failure::NoVm)),
        response(21, Response::Failed(Failure::VmControl)),
        response(20, Response::Released(Revision(48))),
        response(21, Response::PeerNotReady(vec![NotReady::Inputs])),
        response(22, Response::PeerNotReady(vec![])),
        response(
            23,
            Response::HostSettings {
                settings: Box::new(HostSettings {
                    name: "FOH rack".into(),
                    block: 64,
                    blocks: Some((16, 1024)),
                    midi_inputs: vec!["X-Touch".into()],
                    midi_available: Some(vec!["X-Touch".into(), "Keys".into()]),
                    tunnel_interfaces: vec!["10.0.0.2/24".into(), "10.1.0.2/24".into()],
                    aes67_interface: Some("192.168.10.2/24".into()),
                    aes67_master: Some(250),
                    workers: NonZeroU16::new(4),
                    budget: Some(60),
                    midi_outputs: vec!["X-Touch".into()],
                    midi_outputs_available: Some(vec!["X-Touch".into(), "Lamps".into()]),
                    devices: vec![ExtraDevice {
                        uid: "BuiltInMicrophoneDevice".into(),
                        name: "MacBook Pro Microphone".into(),
                        inputs: 1,
                        outputs: 0,
                        present: false,
                    }],
                    plugins: Some(PluginLimits {
                        rows: vec![
                            RackFloor {
                                platform: RackPlatform::Native,
                                block: 64,
                                floor_us: 300,
                                changed: false,
                            },
                            RackFloor {
                                platform: RackPlatform::Windows,
                                block: 32,
                                floor_us: 333,
                                changed: true,
                            },
                        ],
                        max_workers: 16,
                        costs: vec![
                            StoredCost {
                                class_id: "FA4E0000000000000000000000000001".into(),
                                name: "Fake gain".into(),
                                version: "2.0.0".into(),
                                platform: lambda_model::PluginPlatform::Native,
                                block: 64,
                                rate: 48_000,
                                time_ns: 300_000,
                                kind: CostKind::Foreign,
                                vm: false,
                            },
                            StoredCost {
                                class_id: "FA4E0000000000000000000000000001".into(),
                                name: String::new(),
                                version: "2.0.0".into(),
                                platform: lambda_model::PluginPlatform::Windows,
                                block: 64,
                                rate: 48_000,
                                time_ns: 450_000,
                                kind: CostKind::Learned,
                                vm: true,
                            },
                        ],
                    }),
                    preamp_owner: vec![],
                    drivers: Vec::new(),
                    surface: Some(lambda_protocol::SurfaceSettings {
                        units: vec![
                            lambda_protocol::SurfaceUnit {
                                input: "X-Touch".into(),
                                output: "X-Touch".into(),
                                extender: false,
                            },
                            lambda_protocol::SurfaceUnit {
                                input: "X-Touch Ext In".into(),
                                output: "X-Touch Ext Out".into(),
                                extender: true,
                            },
                        ],
                        rec: lambda_protocol::RecButton::Source,
                    }),
                }),
                effects: vec![
                    HostEffect::Now,
                    HostEffect::NewSession,
                    HostEffect::NextStart,
                ],
            },
        ),
        response(
            24,
            Response::HostSettings {
                settings: Box::new(HostSettings {
                    name: "Lambda".into(),
                    block: 64,
                    blocks: None,
                    midi_inputs: vec![],
                    midi_available: None,
                    tunnel_interfaces: vec![],
                    aes67_interface: None,
                    aes67_master: None,
                    workers: None,
                    budget: None,
                    midi_outputs: vec![],
                    midi_outputs_available: None,
                    devices: vec![],
                    plugins: None,
                    preamp_owner: vec![],
                    drivers: Vec::new(),
                    surface: None,
                }),
                effects: vec![],
            },
        ),
        response(
            25,
            Response::HostRefused("the interface prefix must be 0 to 32".into()),
        ),
        EngineMessage::Delta(Delta {
            revision: Revision(45),
            change: Change::Edits(edits),
            recall: None,
        }),
        EngineMessage::Delta(Delta {
            revision: Revision(46),
            change: Change::Sets(vec![ParamSet {
                target: ParamRef::FxBypass(COMP),
                value: ParamValue::Switch(true),
                ramp: None,
            }]),
            recall: None,
        }),
        EngineMessage::Delta(Delta {
            revision: Revision(47),
            change: Change::Show(Box::new(wire_show())),
            recall: None,
        }),
        EngineMessage::Delta(Delta {
            revision: Revision(48),
            change: Change::Combined {
                edits: vec![Edit::RenameShow("Pasted".into())],
                sets: vec![ParamSet {
                    target: ParamRef::FxBypass(COMP),
                    value: ParamValue::Switch(false),
                    ramp: None,
                }],
            },
            recall: Some(lambda_model::StateRef::of(&cbor::encode(&recall_state()))),
        }),
        EngineMessage::Meters(MeterFrame {
            strips: vec![StripMeters {
                strip: StripRef::Channel(KICK),
                input: vec![-12.5],
                pre_fader: vec![-9.0],
                post_fader: vec![f32::NEG_INFINITY],
                reduction: vec![FxReduction { fx: COMP, db: 3.2 }],
                automix: None,
                automix_open: false,
            }],
            ..MeterFrame::default()
        }),
        EngineMessage::Telemetry(Telemetry {
            block: DspTime {
                mean_ns: 200_000,
                max_ns: 390_000,
            },
            workers: vec![DspTime {
                mean_ns: 180_000,
                max_ns: 300_000,
            }],
            deadline_misses: 0,
            underruns: 2,
            tunnel: Some(TunnelCounters { late: 1, lost: 0 }),
            aes67: Some(Aes67Telemetry {
                offset_ns: Some(-1_250),
                receives: vec![StreamCounters {
                    stream: STAGE,
                    received: 120_000,
                    lost: 2,
                    late: 1,
                }],
            }),
        }),
        EngineMessage::Host(Box::new(HostReport {
            clock: ClockReport::Waiting("the device is not present".into()),
            fault: Some(HostFault::Dsp { retry_ms: 2_000 }),
            unadmitted: vec![Reason {
                limit: Limit::Rate,
                needed: 96_000,
                available: 48_000,
                objects: vec![],
            }],
            midi: InputReport::Failed("no input named \"X-Touch\"".into()),
            osc: InputReport::Off,
            racks: vec![],
            aes67: Some(Aes67Report {
                ptp: PtpState::Following,
                grandmaster: Some(GRANDMASTER),
                found: vec![
                    FoundStream {
                        session: "Stage box".into(),
                        source: Ipv4Addr::new(192, 168, 1, 20),
                        group: Ipv4Addr::new(239, 69, 0, 1),
                        port: 5004,
                        channels: 16,
                        rate_hz: 48_000,
                        encoding: StreamEncoding::L24,
                        packet_frames: 48,
                        refclk: RefClock::Ptp {
                            grandmaster: GRANDMASTER,
                            domain: PtpDomain::new(0).unwrap(),
                        },
                    },
                    FoundStream {
                        session: "Recorder".into(),
                        source: Ipv4Addr::new(192, 168, 1, 21),
                        group: Ipv4Addr::new(239, 69, 0, 2),
                        port: 5004,
                        channels: 2,
                        rate_hz: 44_100,
                        encoding: StreamEncoding::Other,
                        packet_frames: 44,
                        refclk: RefClock::Traceable,
                    },
                ],
                streams: vec![
                    StreamReport {
                        stream: STAGE,
                        state: StreamState::Failed("stream runs at 48000 Hz".into()),
                    },
                    StreamReport {
                        stream: MIX,
                        state: StreamState::Running,
                    },
                    StreamReport {
                        stream: MULTITRACK,
                        state: StreamState::Waiting,
                    },
                ],
            }),
            redundancy: Some(RedundancyReport {
                group: NonZeroU16::new(7).unwrap(),
                state: RedundancyState::Following,
                side: ProtectSide::Main,
                peer: None,
                lost: None,
                limits: Vec::new(),
                not_ready: vec![
                    NotReady::Link("the main engine disconnected".into()),
                    NotReady::Syncing,
                    NotReady::Diverged("the DSP budget".into()),
                    NotReady::Inventory,
                    NotReady::Latency {
                        control: 160,
                        own: 172,
                    },
                    NotReady::Inputs,
                ],
            }),
            devices: Some("Core Audio did not take Loopback Audio: its channels are silent".into()),
            vm: Some(VmReport {
                state: VmState::Failed,
                ports: 4,
                dead_ports: vec![],
                update_needed: false,
                installing: false,
            }),
            preamps: vec![],
            compensation: None,
            renderers: vec![lambda_protocol::RendererReport {
                renderer: lambda_model::RendererId(Uuid::from_u128(0xe1)),
                sent: 1200,
                errors: 3,
                last_error: Some("Connection refused (os error 111)".into()),
            }],
            drivers: Vec::new(),
            recovery: None,
            recall: None,
            surface: Vec::new(),
            plugins: None,
        })),
        EngineMessage::Host(Box::new(HostReport {
            clock: ClockReport::Running,
            fault: None,
            unadmitted: vec![],
            midi: InputReport::Running,
            osc: InputReport::Running,
            aes67: Some(Aes67Report {
                ptp: PtpState::Unlocked,
                grandmaster: None,
                found: vec![],
                streams: vec![],
            }),
            racks: vec![
                RackReport {
                    fx: vec![PLUGIN],
                    state: RackState::Running,
                    misses: 0,
                    faults: 0,
                    fallbacks: 0,
                    replacements: 0,
                    latency: 12,
                    runtime: RuntimeKind::Linux,
                    window_ns: 300_000,
                    time: Some(RackTime {
                        p99_ns: 212_000,
                        max_ns: 251_500,
                    }),
                    unmeasured: vec![],
                    costs: vec![],
                    need_ns: 0,
                },
                RackReport {
                    fx: vec![PLUGIN, COMP],
                    state: RackState::Fallback(RackFault::Miss),
                    misses: 1,
                    faults: 2,
                    fallbacks: 3,
                    replacements: 2,
                    latency: 0,
                    runtime: RuntimeKind::Vm,
                    window_ns: 0,
                    time: None,
                    unmeasured: vec![COMP],
                    costs: vec![PluginCostLine {
                        fx: PLUGIN,
                        imported_ns: Some(300_000),
                        foreign: true,
                        learned_ns: Some(450_000),
                    }],
                    need_ns: 662_500,
                },
                RackReport {
                    fx: vec![PLUGIN],
                    state: RackState::Fallback(RackFault::Latency),
                    misses: 0,
                    faults: 0,
                    fallbacks: 1,
                    replacements: 0,
                    latency: 4_096,
                    runtime: RuntimeKind::None(NoRuntime::NotInstalled),
                    window_ns: 666_666,
                    time: None,
                    unmeasured: vec![],
                    costs: vec![],
                    need_ns: 0,
                },
                RackReport {
                    fx: vec![PLUGIN],
                    state: RackState::Recovering,
                    misses: 0,
                    faults: 1,
                    fallbacks: 1,
                    replacements: 1,
                    latency: 0,
                    runtime: RuntimeKind::None(NoRuntime::DeadPort),
                    window_ns: 666_666,
                    time: None,
                    unmeasured: vec![],
                    costs: vec![],
                    need_ns: 0,
                },
                RackReport {
                    fx: vec![PLUGIN],
                    state: RackState::Starting,
                    misses: 0,
                    faults: 0,
                    fallbacks: 0,
                    replacements: 0,
                    latency: 0,
                    runtime: RuntimeKind::None(NoRuntime::VmUpdate),
                    window_ns: 666_666,
                    time: None,
                    unmeasured: vec![],
                    costs: vec![],
                    need_ns: 0,
                },
                RackReport {
                    fx: vec![PLUGIN],
                    state: RackState::Fallback(RackFault::Switch),
                    misses: 0,
                    faults: 0,
                    fallbacks: 1,
                    replacements: 0,
                    latency: 0,
                    runtime: RuntimeKind::None(NoRuntime::NotAdmitted),
                    window_ns: 666_666,
                    time: None,
                    unmeasured: vec![],
                    costs: vec![PluginCostLine {
                        fx: PLUGIN,
                        imported_ns: None,
                        foreign: false,
                        learned_ns: Some(450_000),
                    }],
                    need_ns: 0,
                },
            ],
            redundancy: Some(RedundancyReport {
                group: NonZeroU16::MAX,
                state: RedundancyState::InControl,
                not_ready: vec![],
                side: ProtectSide::Backup,
                peer: Some(vec![NotReady::Syncing]),
                lost: Some(2),
                limits: vec![
                    lambda_protocol::ProtectionLimit::Playback {
                        first: 1,
                        last: 2,
                        feeds: "Walk-in".into(),
                        others: 0,
                    },
                    lambda_protocol::ProtectionLimit::Recording(None),
                ],
            }),
            devices: None,
            vm: Some(VmReport {
                state: VmState::Ready,
                ports: 4,
                dead_ports: vec![1, 3],
                update_needed: true,
                installing: true,
            }),
            preamps: vec![],
            compensation: None,
            renderers: Vec::new(),
            drivers: Vec::new(),
            recovery: None,
            recall: None,
            surface: Vec::new(),
            plugins: None,
        })),
        EngineMessage::Host(Box::new(HostReport {
            clock: ClockReport::Running,
            fault: None,
            unadmitted: [
                (Limit::Aes67, 1, 0),
                (Limit::Racks, 65, 64),
                (Limit::RackPlugins, 9, 8),
                (Limit::RackBlock, 512, 256),
                (Limit::PluginPlatform, 12, 0),
                (Limit::RackWindow, 137_500, 37_500),
                (Limit::PluginWorkers, 17, 16),
                (Limit::PluginCores, 1, 0),
                (Limit::VmPorts, 5, 4),
                (Limit::PluginCost, 452_500, 300_000),
                (Limit::Message, 1_200_000, 1_048_576),
                (Limit::BusFormat, 6, 2),
            ]
            .map(|(limit, needed, available)| Reason {
                limit,
                needed,
                available,
                objects: vec![ObjectRef::Fx(PLUGIN)],
            })
            .to_vec(),
            midi: InputReport::Off,
            osc: InputReport::Off,
            aes67: None,
            racks: vec![],
            redundancy: None,
            devices: None,
            vm: None,
            preamps: vec![],
            compensation: None,
            renderers: Vec::new(),
            drivers: Vec::new(),
            recovery: None,
            recall: None,
            surface: Vec::new(),
            plugins: None,
        })),
        vm_report(VmState::Off),
        vm_report(VmState::Starting),
        EngineMessage::Midi(MidiPattern {
            channel: MidiChannel::new(9).unwrap(),
            message: MidiMessage::ControlChange(U7::new(7).unwrap()),
        }),
    ]
}

fn all_edits() -> Vec<Edit> {
    let show = example_show();
    let strip = StripRef::Channel(KICK);
    let slot = InsertSlot { strip, index: 3 };
    vec![
        Edit::AddChannel {
            channel: show.channels[0].clone(),
            at: 0,
        },
        Edit::RemoveChannel(KICK),
        Edit::MoveChannel {
            channel: KICK,
            to: 2,
        },
        Edit::AddBus {
            bus: show.buses[0].clone(),
            at: 0,
        },
        Edit::RemoveBus(MAIN),
        Edit::MoveBus { bus: MAIN, to: 2 },
        Edit::RenameStrip {
            strip,
            name: "Kick drum".into(),
        },
        Edit::SetColour {
            strip,
            colour: Colour {
                r: 0x12,
                g: 0x34,
                b: 0x56,
            },
        },
        Edit::RenameShow("New name".into()),
        Edit::CreateFx {
            fx: show.fx[0].clone(),
            slot,
        },
        Edit::RemoveFx(COMP),
        Edit::MoveFx { fx: COMP, slot },
        Edit::AddSend {
            from: strip,
            send: show.channels[0].sends[0],
        },
        Edit::RemoveSend {
            from: strip,
            to: MAIN,
        },
        Edit::SetBusProfile {
            bus: MAIN,
            profile: BusProfile::In128,
        },
        Edit::PatchInput(show.patch.inputs[0]),
        Edit::UnpatchInput {
            channel: KICK,
            side: SourceSide::B,
        },
        Edit::PatchOutput(show.patch.outputs[0]),
        Edit::PatchOutput(show.patch.outputs[3]),
        Edit::UnpatchOutput(IoChannel(0)),
        Edit::SetCueSource(show.cue.idle, CueId::A),
        Edit::SetRate(SampleRate::Hz48000),
        Edit::SetClock(show.clock),
        Edit::PutTemplate(show.templates[0].clone()),
        Edit::RemoveTemplate(VOCAL),
        Edit::PutScene(show.scenes[0].clone()),
        Edit::RemoveScene(VERSE),
        Edit::SetSafes(show.safes),
        Edit::SetMidiMap(show.midi),
        Edit::SetOsc(show.osc),
        Edit::SetClock(ClockSource::Aes67 {
            domain: PtpDomain::new(127).unwrap(),
        }),
        Edit::PutReceive(show.aes67.receives[0].clone()),
        Edit::PutSend(show.aes67.sends[0].clone()),
        Edit::PutSend(show.aes67.sends[1].clone()),
        Edit::RemoveStream(MIX),
        Edit::SetReceiveDelay(ReceiveDelay::DEFAULT),
        Edit::SetPluginState {
            fx: PLUGIN,
            state: PluginState::named(StateRef::of(&[0xca, 0xfe])),
        },
        Edit::SetLatencyReserve {
            fx: PLUGIN,
            frames: 64,
        },
        Edit::PutLayer(show.layers.layers[0].clone()),
        Edit::RemoveLayer(FRONT),
        Edit::MoveLayer {
            layer: FRONT,
            to: 1,
        },
        Edit::SetLayerSize(LayerSize::Eight),
        Edit::SetMainColumns(Some(vec![
            MainColumn::Channel(KICK),
            MainColumn::Mix,
            MainColumn::Cue,
        ])),
        Edit::SetMainColumns(None),
    ]
}

fn all_model_errors() -> Vec<ModelError> {
    let strip = StripRef::Channel(KICK);
    let object = ObjectRef::Channel(KICK);
    let target = ParamRef::Channel(KICK, ChannelParam::Mute);
    let slot = InsertSlot { strip, index: 4 };
    vec![
        ModelError::DuplicateId(object),
        ModelError::NotFound(object),
        ModelError::Dangling {
            from: object,
            to: ObjectRef::Bus(MAIN),
        },
        ModelError::InsertCount { strip, count: 5 },
        ModelError::NoSuchSlot(slot),
        ModelError::SlotOccupied(slot),
        ModelError::FxPlacedTwice(COMP),
        ModelError::FxUnplaced(COMP),
        ModelError::WidthMismatch { fx: COMP, strip },
        ModelError::NoSuchParam(ParamRef::Fx(COMP, ParamId(999))),
        ModelError::WrongValueKind(target),
        ModelError::OutOfRange {
            target: ParamRef::Channel(KICK, ChannelParam::Trim),
            value: 30.0,
        },
        ModelError::RampNotAllowed(target),
        ModelError::NotSceneParam {
            scene: VERSE,
            target: ParamRef::Solo(strip),
        },
        ModelError::TemplateParam {
            template: VOCAL,
            position: 0,
            param: 999,
        },
        ModelError::TemplateTooLong {
            template: VOCAL,
            positions: 9,
        },
        ModelError::BusCycle(vec![MAIN]),
        ModelError::BusFanIn {
            bus: MAIN,
            needed: 33,
            available: 32,
        },
        ModelError::DuplicateSend {
            from: strip,
            to: MAIN,
        },
        ModelError::DuplicateInputPatch {
            channel: KICK,
            side: SourceSide::A,
        },
        ModelError::OutputConflict(IoChannel(1)),
        ModelError::IoChannelRange(IoChannel(u16::MAX)),
        ModelError::DuplicateSceneNumber {
            scene: VERSE,
            number: 1,
        },
        ModelError::MidiTarget(target),
        ModelError::Position { index: 3, len: 2 },
        ModelError::NoSuchSend {
            from: strip,
            to: MAIN,
        },
        ModelError::DuplicateSetting {
            scene: VERSE,
            target,
        },
        ModelError::NotFound(ObjectRef::Stream(STAGE)),
        ModelError::StreamRange(STAGE),
        ModelError::StreamOverlap {
            stream: MULTITRACK,
            other: MIX,
        },
        ModelError::StreamChannels {
            stream: MIX,
            channels: 6,
            max: 5,
        },
        ModelError::SessionName(MIX),
        ModelError::DuplicateGroup(MULTITRACK),
        ModelError::PluginData(COMP),
        ModelError::PluginReference(PLUGIN),
        ModelError::PluginStateSize {
            fx: PLUGIN,
            bytes: 300_000,
        },
        ModelError::LatencyReserve {
            fx: PLUGIN,
            frames: 70_000,
        },
        ModelError::TemplatePlugin {
            template: VOCAL,
            position: 1,
        },
        ModelError::LayerColumns {
            layer: FRONT,
            columns: 17,
        },
        ModelError::TooManyLayers(65),
        ModelError::ShowStateSize(130_000_000),
        ModelError::TextSize(5000),
        ModelError::PhantomNotAlone(lambda_model::PreampId(Uuid::from_u128(0xa1))),
        ModelError::SendFormat {
            from: MAIN,
            to: MAIN,
        },
        ModelError::ObjectTaken {
            renderer: lambda_model::RendererId(Uuid::from_u128(0xe1)),
            number: 3,
        },
        ModelError::Renderers(17),
        ModelError::PreampLink(lambda_model::PreampId(Uuid::from_u128(0xa1))),
        ModelError::LinkTaken(IoChannel(4)),
        ModelError::PreampDriver(lambda_model::PreampId(Uuid::from_u128(0xa1))),
        ModelError::NotFound(ObjectRef::Renderer(lambda_model::RendererId(
            Uuid::from_u128(0xe1),
        ))),
        ModelError::NotFound(ObjectRef::Layer(FRONT)),
        ModelError::MainColumns,
        ModelError::OutOfRange {
            target: ParamRef::Plugin(PLUGIN, PluginParamId(u32::MAX)),
            value: 1.5,
        },
    ]
}

/// Encodes `value`, checks the encoding, and checks that it decodes to an
/// equal value that encodes to the same bytes.
fn round_trip<T>(value: &T)
where
    T: Encode<()> + for<'b> Decode<'b, ()> + PartialEq + std::fmt::Debug,
{
    let bytes = cbor::encode(value);
    assert_deterministic(&bytes);
    let back: T = cbor::decode(&bytes).unwrap();
    assert_eq!(&back, value);
    assert_eq!(cbor::encode(&back), bytes);
}

/// Checks that `bytes` matches `rule` of the schema.
fn assert_matches_schema(rule: &str, bytes: &[u8], what: &str) {
    let schema = format!("root = {rule}\n{SCHEMA}");
    if let Err(error) = cddl::validate_cbor_from_slice(&schema, bytes, None) {
        panic!("{what} does not match `{rule}` of spec/protocol.cddl: {error}");
    }
}

/// The FNV-1a hash of the schema without its comments and white space.
fn schema_hash() -> u64 {
    SCHEMA
        .lines()
        .flat_map(|line| line.split(';').next().unwrap_or_default().bytes())
        .filter(|byte| !byte.is_ascii_whitespace())
        .fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
        })
}

/// A change to the schema is a decision about the build number: if a peer
/// of the build before cannot read the change, raise `PRERELEASE_BUILD`
/// (see its comment). Then set this lock to the new pair.
#[test]
fn a_schema_change_decides_the_build_number() {
    assert_eq!(
        (lambda_protocol::PRERELEASE_BUILD, schema_hash()),
        (7, 0x0b46_c9d4_639b_62f7),
        "spec/protocol.cddl changed"
    );
}

#[test]
fn every_message_round_trips_and_matches_the_schema() {
    // One validation per direction: the schema parse is slow.
    let clients = client_messages();
    for message in &clients {
        round_trip(message);
    }
    assert_matches_schema(
        "[* client-message]",
        &cbor::encode(&clients),
        "client messages",
    );
    let engines = engine_messages();
    for message in &engines {
        round_trip(message);
    }
    assert_matches_schema(
        "[* engine-message]",
        &cbor::encode(&engines),
        "engine messages",
    );
    let edits = all_edits();
    for edit in &edits {
        round_trip(edit);
    }
    assert_matches_schema("[* edit]", &cbor::encode(&edits), "all edit variants");
    let errors = all_model_errors();
    for error in &errors {
        round_trip(error);
    }
    assert_matches_schema(
        "[* model-error]",
        &cbor::encode(&errors),
        "all model error variants",
    );
}

/// The example show in the wire form: its plug-in states by reference, as
/// snapshots and deltas carry it.
fn wire_show() -> lambda_model::Show {
    let mut show = example_show();
    for state in show.states_mut() {
        state.detach();
    }
    show
}

/// Both forms of a show match the schema: the document form (states as
/// bytes, as every older document) and the wire form (states by
/// reference).
#[test]
fn example_show_matches_the_schema() {
    let bytes = cbor::encode(&example_show());
    assert_matches_schema("lambda", &bytes, "the example show");
    assert_matches_schema("show", &bytes, "the example show");
    let wire = cbor::encode(&wire_show());
    assert_ne!(wire, bytes, "the states differ");
    assert_matches_schema("show", &wire, "the example show in the wire form");
}

/// The schema is not a catch-all: it rejects a message that breaks it.
#[test]
fn schema_rejects_a_bad_message() {
    // A Committed response whose revision is a text string.
    let bad = [0x83, 0x03, 0x01, 0x82, 0x01, 0x61, 0x78];
    assert!(cddl::validate_cbor_from_slice(SCHEMA, &bad, None).is_err());
}

#[test]
fn minor_extensions_preserve_known_messages() {
    // A future optional map key does not change a known hello.
    let hello = ClientHello {
        version: PROTOCOL_VERSION,
        token: None,
    };
    let mut encoded = minicbor::Encoder::new(Vec::new());
    encoded
        .map(2)
        .unwrap()
        .u8(0)
        .unwrap()
        .encode(hello.version)
        .unwrap()
        .u8(99)
        .unwrap()
        .str("future key")
        .unwrap();
    assert_eq!(
        cbor::decode::<ClientHello>(encoded.writer()).unwrap(),
        hello
    );
    // A new top-level message variant can be dropped as UnknownValue.
    let unknown = [0x81, 0x18, 0x63];
    assert_eq!(
        cbor::decode::<EngineMessage>(&unknown),
        Err(CborError::UnknownValue)
    );
}

#[test]
fn major_version_and_build_decide_compatibility() {
    let next_minor = ProtocolVersion {
        minor: PROTOCOL_VERSION.minor + 1,
        ..PROTOCOL_VERSION
    };
    let next_major = ProtocolVersion {
        major: PROTOCOL_VERSION.major + 1,
        ..PROTOCOL_VERSION
    };
    assert!(PROTOCOL_VERSION.is_compatible(next_minor));
    assert!(!PROTOCOL_VERSION.is_compatible(next_major));
    // A peer from before pre-release builds sends `[1, 0]`: build 0.
    let old: ProtocolVersion = cbor::decode(&[0x82, 0x01, 0x00]).unwrap();
    assert_eq!(old.build, 0);
    assert!(!PROTOCOL_VERSION.is_compatible(old));
    // Build 1 had the soundcheck request without its channel list (and
    // the other messages that changed since): it must not pass the hello.
    let build_1 = ProtocolVersion {
        build: 1,
        ..PROTOCOL_VERSION
    };
    assert!(!PROTOCOL_VERSION.is_compatible(build_1));
}

#[test]
fn decoding_rejects_schema_breaks() {
    // A rejection must have a reason.
    let empty = cbor::encode(&Rejected {
        revision: Revision(1),
        reasons: vec![],
    });
    assert_eq!(cbor::decode::<Rejected>(&empty), Err(CborError::Malformed));
    // A run ID is exactly 16 bytes.
    let mut short_run = cbor::encode(&RUN);
    assert_eq!(short_run[0], 0x50);
    short_run[0] = 0x4f;
    short_run.pop();
    assert_eq!(cbor::decode::<RunId>(&short_run), Err(CborError::Malformed));
    // An unknown limit code is an unknown value, not a schema fault.
    let mut reason = cbor::encode(&Reason {
        limit: Limit::Rate,
        needed: 1,
        available: 0,
        objects: vec![],
    });
    // {0: 4, ...}: the limit follows the map head and key 0.
    assert_eq!(reason[..3], [0xa4, 0x00, 0x04]);
    reason[2] = 0x17;
    assert_eq!(
        cbor::decode::<Reason>(&reason),
        Err(CborError::UnknownValue)
    );
}

// ------------------------------------------------------------ meter views
//
// FX detail meters, cue and output meters, and the spectrum (P5, effect
// views).

/// Every new subscription key, meter frame key and capability round-trips
/// and matches the schema.
#[test]
fn meter_views_round_trip_and_match_the_schema() {
    use lambda_protocol::{
        FxMeter, FxMeters, FxSide, MeterSupport, MeterTap, SPECTRUM_BANDS, Spectrum, SpectrumTap,
        TapLimit,
    };
    let clients = vec![
        ClientMessage::Request(
            RequestId(40),
            Request::Subscribe(Subscribe {
                meters: vec![StripRef::Channel(KICK)],
                fx: vec![COMP],
                cue: true,
                outputs: true,
                spectra: vec![
                    SpectrumTap::Strip(StripRef::Bus(MAIN), MeterTap::PostFader),
                    SpectrumTap::Fx(COMP, FxSide::Output),
                ],
                ..Subscribe::default()
            }),
        ),
        ClientMessage::Request(
            RequestId(41),
            Request::Subscribe(Subscribe {
                spectra: vec![SpectrumTap::Cue],
                ..Subscribe::default()
            }),
        ),
    ];
    let bands: Vec<f32> = (0..SPECTRUM_BANDS)
        .map(|band| if band == 34 { -6.0 } else { f32::NEG_INFINITY })
        .collect();
    let engines = vec![
        EngineMessage::Meters(MeterFrame {
            strips: vec![],
            cue: vec![-3.5, f32::NEG_INFINITY],
            outputs: vec![-1.0, -120.25, f32::NEG_INFINITY],
            fx: vec![FxMeters {
                fx: COMP,
                input: vec![-10.0, -11.0],
                output: vec![-14.5, -15.5],
                values: vec![FxMeter {
                    id: 1,
                    value: -10.03,
                }],
                plugin: None,
            }],
            spectra: vec![
                Spectrum {
                    tap: SpectrumTap::Strip(StripRef::Channel(KICK), MeterTap::Input),
                    bands: bands.clone(),
                    refused: None,
                },
                Spectrum {
                    tap: SpectrumTap::Fx(COMP, FxSide::Input),
                    bands,
                    refused: None,
                },
            ],
            ..MeterFrame::default()
        }),
        EngineMessage::Meters(MeterFrame {
            spectra: vec![Spectrum {
                tap: SpectrumTap::Cue,
                bands: vec![],
                refused: Some(TapLimit {
                    needed: 5,
                    available: 4,
                }),
            }],
            ..MeterFrame::default()
        }),
        EngineMessage::Capabilities(Box::new(Capabilities {
            kind: EngineKind::Pc,
            rates: vec![SampleRate::Hz48000],
            block_frames: 64,
            latency: 64,
            backends: vec![],
            fx: vec![],
            bus_profiles: vec![BusProfile::In32],
            workers: 2,
            budget: Budget {
                basis: BudgetBasis::Estimate,
                load: DspLoad {
                    used_ns: 1,
                    budget_ns: 2,
                },
            },
            direct_taps: vec![],
            aes67: None,
            meters: Some(MeterSupport {
                fx: true,
                cue_and_outputs: true,
                spectrum_taps: 4,
            }),
            key_lags: Vec::new(),
            plugin_editors: None,
            max_channel_delay_ms: 340.0,
            bus_formats: lambda_model::BusFormat::ALL.to_vec(),
            loudness: None,
            groups: Vec::new(),
            renderers: Vec::new(),
            automix: false,
        })),
    ];
    for message in &clients {
        round_trip(message);
    }
    for message in &engines {
        round_trip(message);
    }
    assert_matches_schema(
        "[* client-message]",
        &cbor::encode(&clients),
        "meter view subscriptions",
    );
    assert_matches_schema(
        "[* engine-message]",
        &cbor::encode(&engines),
        "meter view frames",
    );
}

/// The largest channel delay is key 15 of the capabilities. An engine at
/// the default leaves the key out, and a missing key reads as 10 ms, so an
/// engine that does not know the key (the Qubit role) keeps its memory size.
/// `every_message_round_trips_and_matches_the_schema` checks both forms
/// against the schema.
#[test]
#[allow(clippy::float_cmp, reason = "the values are exact")]
fn a_missing_channel_delay_key_reads_as_10_ms() {
    let keys = |capabilities: &Capabilities| {
        let bytes = cbor::encode(capabilities);
        let mut decoder = minicbor::Decoder::new(&bytes);
        let count = decoder.map().unwrap().unwrap();
        (0..count)
            .map(|_| {
                let key = decoder.u64().unwrap();
                decoder.skip().unwrap();
                key
            })
            .collect::<Vec<_>>()
    };
    let mut capabilities = engine_messages()
        .into_iter()
        .find_map(|message| match message {
            EngineMessage::Capabilities(capabilities) => Some(*capabilities),
            _ => None,
        })
        .expect("capabilities");
    assert_eq!(capabilities.max_channel_delay_ms, 340.0);
    assert!(keys(&capabilities).contains(&15));
    capabilities.max_channel_delay_ms = DEFAULT_CHANNEL_DELAY_MS;
    assert!(!keys(&capabilities).contains(&15));
    let back: Capabilities = cbor::decode(&cbor::encode(&capabilities)).unwrap();
    assert_eq!(back.max_channel_delay_ms, 10.0);
}

/// The plug-in editor capability and the live state of a plug-in in the
/// detail meters round-trip and match the schema, in every editor state.
#[test]
fn plugin_live_state_round_trips_and_matches_the_schema() {
    use lambda_protocol::{EditorState, FxMeters, ParamText, PluginLive};
    let states = [
        EditorState::None,
        EditorState::Closed,
        EditorState::Opening,
        EditorState::Open,
        EditorState::Failed("the plug-in did not open its window in 30 s".into()),
    ];
    let mut engines: Vec<EngineMessage> = states
        .into_iter()
        .map(|editor| {
            EngineMessage::Meters(MeterFrame {
                fx: vec![FxMeters {
                    fx: PLUGIN,
                    input: vec![-6.0],
                    output: vec![-7.5],
                    values: vec![],
                    plugin: Some(PluginLive {
                        editor,
                        texts: vec![
                            ParamText {
                                id: PluginParamId(7),
                                value: 0.25,
                                text: "3.5".into(),
                            },
                            ParamText {
                                id: PluginParamId(u32::MAX),
                                value: 1.0,
                                text: "On".into(),
                            },
                        ],
                        params: true,
                        touched: Some(PluginParamId(7)),
                        unread: vec![PluginParamId(9)],
                        refused: None,
                    }),
                }],
                ..MeterFrame::default()
            })
        })
        .collect();
    engines.push(EngineMessage::Meters(MeterFrame {
        fx: vec![FxMeters {
            fx: PLUGIN,
            input: vec![],
            output: vec![],
            values: vec![],
            plugin: Some(PluginLive {
                editor: EditorState::Closed,
                texts: vec![],
                params: false,
                touched: None,
                unread: Vec::new(),
                refused: None,
            }),
        }],
        ..MeterFrame::default()
    }));
    let refusals = [
        lambda_protocol::StateRefusal::Invalid(ModelError::PluginStateSize {
            fx: PLUGIN,
            bytes: 16_777_217,
        }),
        lambda_protocol::StateRefusal::Rejected(vec![Reason {
            limit: Limit::Message,
            needed: 1_200_000,
            available: 1_048_576,
            objects: vec![ObjectRef::Fx(PLUGIN)],
        }]),
    ];
    for refused in refusals {
        engines.push(EngineMessage::Meters(MeterFrame {
            fx: vec![FxMeters {
                fx: PLUGIN,
                input: vec![],
                output: vec![],
                values: vec![],
                plugin: Some(PluginLive {
                    editor: EditorState::Open,
                    texts: vec![],
                    params: true,
                    touched: None,
                    unread: Vec::new(),
                    refused: Some(refused),
                }),
            }],
            ..MeterFrame::default()
        }));
    }
    let EngineMessage::Capabilities(mut capabilities) = engine_messages()
        .into_iter()
        .find(|message| matches!(message, EngineMessage::Capabilities(_)))
        .expect("capabilities")
    else {
        unreachable!()
    };
    for mode in [EditorMode::Screen, EditorMode::Stream] {
        capabilities.plugin_editors = Some(mode);
        engines.push(EngineMessage::Capabilities(capabilities.clone()));
    }
    for message in &engines {
        round_trip(message);
    }
    assert_matches_schema(
        "[* engine-message]",
        &cbor::encode(&engines),
        "plug-in live state",
    );
}

/// The requests of the streamed editor and of the VM screen, every input
/// event and the picture answer round-trip and match the schema, at the
/// limits of their fields.
#[test]
fn streamed_editor_messages_round_trip_and_match_the_schema() {
    let inputs = [
        EditorInput::Move { x: -40, y: 12 },
        EditorInput::Button {
            x: 300,
            y: 1,
            button: EditorButton::Left,
            pressed: true,
        },
        EditorInput::Button {
            x: i16::MIN,
            y: i16::MAX,
            button: EditorButton::Right,
            pressed: false,
        },
        EditorInput::Scroll {
            x: 5,
            y: 6,
            dx: 0,
            dy: -3,
        },
        EditorInput::Key {
            keysym: 0xffe1,
            pressed: true,
        },
        EditorInput::Text("Kick ±".into()),
    ];
    let mut requests: Vec<ClientMessage> = inputs
        .into_iter()
        .map(|input| {
            ClientMessage::Request(
                RequestId(70),
                Request::Plugin(PluginRequest::Input(PLUGIN, input)),
            )
        })
        .collect();
    requests.extend([
        ClientMessage::Request(
            RequestId(71),
            Request::Plugin(PluginRequest::Picture {
                fx: PLUGIN,
                full: true,
            }),
        ),
        ClientMessage::Request(RequestId(72), Request::Plugin(PluginRequest::StopPicture)),
    ]);
    // The screen of the Windows plug-in VM takes the same input and gives the
    // same picture, without a plug-in instance.
    let screen = [
        ScreenRequest::Open,
        ScreenRequest::Picture { full: true },
        ScreenRequest::StopPicture,
        ScreenRequest::Input(EditorInput::Move { x: 1, y: 2 }),
    ];
    requests.extend(screen.into_iter().map(|request| {
        ClientMessage::Request(RequestId(73), Request::Host(HostRequest::VmScreen(request)))
    }));
    // An installer for the VM goes up in chunks, as a show does.
    requests.push(ClientMessage::Request(
        RequestId(74),
        Request::Host(HostRequest::VmInstall {
            name: "Setup.msi".into(),
            chunk: Chunk {
                offset: 65_536,
                total: lambda_protocol::MAX_INSTALLER_BYTES,
                data: vec![7; 16],
            },
        }),
    ));
    let editor = PictureWindow {
        id: 0x0040_0003,
        x: 0,
        y: 0,
        width: 640,
        height: 400,
    };
    let menu = PictureWindow {
        id: 0x0040_0011,
        x: -20,
        y: 380,
        width: 120,
        height: 200,
    };
    let answers = vec![
        EngineMessage::Response(
            RequestId(71),
            Box::new(Response::Picture(Box::new(Picture {
                fx: Some(PLUGIN),
                windows: vec![editor, menu],
                rects: vec![PictureRect {
                    window: menu.id,
                    x: 0,
                    y: 0,
                    width: 120,
                    height: 200,
                    pixels: [0x63, 0x60].repeat(100),
                }],
                control: true,
            }))),
        ),
        EngineMessage::Response(
            RequestId(71),
            Box::new(Response::Picture(Box::new(Picture {
                fx: None,
                windows: vec![editor],
                rects: vec![],
                control: false,
            }))),
        ),
    ];
    for message in &requests {
        round_trip(message);
    }
    for message in &answers {
        round_trip(message);
    }
    assert_matches_schema(
        "[* client-message]",
        &cbor::encode(&requests),
        "editor requests",
    );
    assert_matches_schema(
        "[* engine-message]",
        &cbor::encode(&answers),
        "editor pictures",
    );
    let large = Picture {
        fx: Some(PLUGIN),
        windows: vec![editor],
        rects: vec![PictureRect {
            window: editor.id,
            x: 0,
            y: 0,
            width: 1,
            height: 1,
            pixels: vec![0; MAX_PICTURE_BYTES + 1],
        }],
        control: false,
    };
    assert!(
        cbor::decode::<Picture>(&cbor::encode(&large)).is_err(),
        "pixel data above the limit"
    );
}

/// Older clients keep working: a subscription without the new keys decodes
/// with nothing new asked for, and a subscription that asks for nothing new
/// encodes without them. A frame of strips alone encodes as before.
#[test]
fn meter_views_leave_the_old_encodings_unchanged() {
    let old = Subscribe {
        state: StateMode::Snapshot,
        meters: vec![StripRef::Channel(KICK)],
        telemetry: true,
        midi: false,
        ..Subscribe::default()
    };
    let mut encoded = minicbor::Encoder::new(Vec::new());
    encoded
        .map(4)
        .and_then(|e| e.u8(0)?.encode(old.state))
        .and_then(|e| e.u8(1)?.encode(&old.meters))
        .and_then(|e| e.u8(2)?.bool(true))
        .and_then(|e| e.u8(3)?.bool(false))
        .unwrap();
    assert_eq!(encoded.writer(), &cbor::encode(&old));
    assert_eq!(cbor::decode::<Subscribe>(encoded.writer()).unwrap(), old);
    let frame = MeterFrame::default();
    assert_eq!(cbor::encode(&frame), [0xa1, 0x00, 0x80]);
}

/// The band centres follow the stated formula: 1/6 octave base-10 steps
/// from 19.95 Hz to 19 953 Hz, with 1 kHz at band 34.
#[test]
fn spectrum_band_centres_follow_the_formula() {
    use lambda_protocol::{SPECTRUM_BANDS, spectrum_band_hz};
    assert_eq!(spectrum_band_hz(34).to_bits(), 1_000.0_f32.to_bits());
    assert!((spectrum_band_hz(0) - 19.953).abs() < 0.001);
    let last = u8::try_from(SPECTRUM_BANDS - 1).unwrap();
    assert!((spectrum_band_hz(last) - 19_952.62).abs() < 0.01);
    for band in 1..=last {
        let ratio = spectrum_band_hz(band) / spectrum_band_hz(band - 1);
        assert!((ratio - 10.0_f32.powf(0.05)).abs() < 1e-5, "band {band}");
    }
}

/// `SetWidth` (edit 39) round-trips for a channel and a bus at both widths
/// and matches the schema; a width other than 1 or 2 does not decode.
#[test]
fn set_width_round_trips_and_matches_the_schema() {
    use lambda_model::Width;
    let edits: Vec<Edit> = [StripRef::Channel(KICK), StripRef::Bus(MAIN)]
        .into_iter()
        .flat_map(|strip| [Width::Mono, Width::Stereo].map(|width| Edit::SetWidth { strip, width }))
        .collect();
    for edit in &edits {
        round_trip(edit);
    }
    assert_matches_schema("[* edit]", &cbor::encode(&edits), "SetWidth edits");
    let mut bytes = cbor::encode(&edits[1]);
    // array(3), then the index 39 as a one-byte uint.
    assert_eq!(bytes[..3], [0x83, 0x18, 39]);
    assert_eq!(bytes.last(), Some(&2), "stereo is 2");
    if let Some(width) = bytes.last_mut() {
        *width = 3;
    }
    assert!(cbor::decode::<Edit>(&bytes).is_err());
}

// ------------------------------------------- strip inputs and send rules

/// Every edit, parameter and document key of the strip input and send
/// rules round-trips and matches the schema.
#[test]
fn strip_input_and_send_rules_round_trip_and_match_the_schema() {
    use lambda_model::{BusParam, PreFaderPoint, StereoMode};

    let show = example_show();
    let mut channel = show.channels[0].clone();
    channel.width = lambda_model::Width::Stereo;
    channel.stereo_mode = StereoMode::MidSide;
    channel.stereo_width = 37.5;
    let mut bus = show.buses[0].clone();
    bus.pre_point = PreFaderPoint::BeforeInserts;
    bus.follow_pan = false;
    bus.trim_db = -12.5;
    bus.invert = [true, true];
    bus.delay_ms = 680.0;
    let edits = vec![
        Edit::SetPreFaderPoint {
            bus: MAIN,
            point: PreFaderPoint::BeforeInserts,
        },
        Edit::SetPreFaderPoint {
            bus: MAIN,
            point: PreFaderPoint::AfterInserts,
        },
        Edit::AddBus { bus, at: 0 },
        Edit::AddChannel { channel, at: 0 },
    ];
    let set = |param, value, ramp| ParamSet {
        target: ParamRef::Bus(MAIN, param),
        value,
        ramp,
    };
    let sets = vec![
        set(BusParam::FollowPan, ParamValue::Switch(false), None),
        set(BusParam::Trim, ParamValue::Number(6.0), Ramp::from_ms(50)),
        set(BusParam::InvertLeft, ParamValue::Switch(true), None),
        set(BusParam::InvertRight, ParamValue::Switch(true), None),
        set(BusParam::Delay, ParamValue::Number(340.5), None),
        ParamSet {
            target: ParamRef::Channel(KICK, ChannelParam::StereoMode),
            value: ParamValue::Number(f32::from(StereoMode::RightRight.code())),
            ramp: None,
        },
        ParamSet {
            target: ParamRef::Channel(KICK, ChannelParam::StereoWidth),
            value: ParamValue::Number(50.0),
            ramp: Ramp::from_ms(200),
        },
    ];
    for edit in &edits {
        round_trip(edit);
    }
    let changes = vec![Change::Edits(edits), Change::Sets(sets)];
    for change in &changes {
        round_trip(change);
    }
    assert_matches_schema("[* change]", &cbor::encode(&changes), "strip changes");
}

/// A strip that holds the defaults of the new keys encodes as before, so
/// a document written before them loads with the defaults.
#[test]
fn strip_defaults_leave_the_new_keys_out() {
    let show = example_show();
    let map_len = |bytes: &[u8]| bytes[0] - 0xa0;
    for bus in &show.buses {
        let bytes = cbor::encode(bus);
        assert_eq!(map_len(&bytes), 12, "bus keys 0 to 11 only");
        round_trip(bus);
    }
    for channel in &show.channels {
        let bytes = cbor::encode(channel);
        assert_eq!(map_len(&bytes), 14, "channel keys 0 to 13 only");
        round_trip(channel);
    }
}

// ---------------------------------------------------------------- presets

mod presets {
    use lambda_model::cbor;
    use lambda_model::{
        Colour, FxKind, MAX_PLUGIN_STATE_BYTES, MAX_PRESET_BYTES, ParamId, ParamValues, Preset,
        PresetBody, PresetFx, PresetId, PresetInput, PresetKind, PresetLabel, StripPreset,
        factory_presets,
    };
    use lambda_protocol::{
        ClientMessage, EngineMessage, Failure, MAX_PRESET_PAGE, PresetEntry, PresetFilter,
        PresetPage, PresetRequest, Request, RequestId, Response,
    };
    use uuid::Uuid;

    use super::{assert_matches_schema, example, round_trip};

    const MINE: PresetId = PresetId(Uuid::from_u128(0x91));

    /// The 1 MiB message limit of the WebSocket transport
    /// (`lambda_client::wire::MAX_FRAME_BYTES`).
    const MAX_MESSAGE: usize = 1024 * 1024;

    fn compressor() -> PresetFx {
        let mut params = ParamValues::defaults(FxKind::Compressor);
        params.0.insert(ParamId(1), -20.0);
        PresetFx {
            kind: FxKind::Compressor,
            params,
            bypass: true,
            plugin: None,
            disabled: false,
            uncompensated: false,
        }
    }

    fn plugin(state: usize) -> PresetFx {
        let mut fx = PresetFx::of(&example::example_plugin());
        if let Some(data) = &mut fx.plugin {
            data.state = vec![0x5a; state].into();
        }
        fx
    }

    fn presets() -> Vec<Preset> {
        let preset = |name: &str, body| Preset {
            id: MINE,
            name: name.into(),
            factory: false,
            body,
        };
        vec![
            preset("Vocal comp", PresetBody::Fx(compressor())),
            preset("Tone", PresetBody::Fx(plugin(4))),
            preset(
                "Empty strip",
                PresetBody::Strip(StripPreset {
                    inserts: vec![None; 4],
                    input: None,
                    label: None,
                }),
            ),
            preset(
                "Lead vocal",
                PresetBody::Strip(StripPreset {
                    inserts: vec![Some(compressor()), None, Some(plugin(4)), None],
                    input: Some(PresetInput {
                        trim_db: 12.0,
                        invert: [false, true],
                        align_ms: 0.5,
                        pan: 25.0,
                        stereo_mode: lambda_model::StereoMode::MidSide,
                        stereo_width: 50.0,
                        // A dual-stage valve at 18 dB of drive.
                        preamp: lambda_model::ParamValues(
                            [(1, 1.0), (3, 18.0)]
                                .map(|(id, value)| (lambda_model::ParamId(id), value))
                                .into(),
                        ),
                    }),
                    label: Some(PresetLabel {
                        name: "Vox".into(),
                        colour: Colour {
                            r: 0x20,
                            g: 0x40,
                            b: 0x80,
                        },
                    }),
                }),
            ),
            factory_presets().next().expect("a factory preset"),
        ]
    }

    /// Every preset request and answer round-trips and matches the schema,
    /// and a preset document is a top-level `lambda` document (the export).
    #[test]
    fn preset_messages_round_trip_and_match_the_schema() {
        let presets = presets();
        for preset in &presets {
            assert_eq!(preset.validate(), Ok(()), "{}", preset.name);
            round_trip(preset);
            assert_matches_schema("lambda", &cbor::encode(preset), &preset.name);
        }
        let file = lambda_model::PresetFile::new(presets.clone());
        round_trip(&file);
        assert_matches_schema("lambda", &cbor::encode(&file), "preset file");
        let filters = [
            PresetFilter::All,
            PresetFilter::Fx,
            PresetFilter::Kind(FxKind::Reverb),
            PresetFilter::Strip,
        ];
        let mut requests: Vec<PresetRequest> = filters
            .into_iter()
            .map(|filter| PresetRequest::List {
                filter,
                offset: 512,
            })
            .collect();
        requests.extend([
            PresetRequest::Get(MINE),
            PresetRequest::Rename {
                preset: MINE,
                name: "Lead comp".into(),
            },
            PresetRequest::Delete(MINE),
            PresetRequest::Export {
                preset: Some(MINE),
                offset: 0,
            },
            PresetRequest::Export {
                preset: None,
                offset: 65_536,
            },
            PresetRequest::Import(lambda_protocol::Chunk {
                offset: 0,
                total: 3,
                data: vec![1, 2, 3],
            }),
        ]);
        requests.extend(
            presets
                .iter()
                .map(|preset| PresetRequest::Save(Box::new(preset.clone()))),
        );
        let clients: Vec<ClientMessage> = (0..)
            .zip(requests)
            .map(|(n, request)| ClientMessage::Request(RequestId(n), Request::Preset(request)))
            .collect();
        for message in &clients {
            round_trip(message);
        }
        assert_matches_schema(
            "[* client-message]",
            &cbor::encode(&clients),
            "preset requests",
        );
        let page = PresetPage {
            offset: 0,
            total: 2,
            entries: presets.iter().map(PresetEntry::of).collect(),
        };
        let mut responses = vec![
            Response::PresetList(page),
            Response::PresetList(PresetPage::default()),
            Response::Failed(Failure::PresetNotFound),
            Response::Failed(Failure::ReadOnly),
            Response::PresetChunk(lambda_protocol::Chunk {
                offset: 0,
                total: 3,
                data: vec![1, 2, 3],
            }),
        ];
        responses.extend(
            presets
                .iter()
                .map(|preset| Response::Preset(Box::new(preset.clone()))),
        );
        let engines: Vec<EngineMessage> = responses
            .into_iter()
            .map(|response| EngineMessage::Response(RequestId(3), Box::new(response)))
            .collect();
        for message in &engines {
            round_trip(message);
        }
        assert_matches_schema(
            "[* engine-message]",
            &cbor::encode(&engines),
            "preset answers",
        );
    }

    /// The filters select by preset kind.
    #[test]
    fn preset_filters_select_by_kind() {
        let reverb = PresetKind::Fx(FxKind::Reverb);
        assert!(PresetFilter::All.matches(PresetKind::Strip));
        assert!(PresetFilter::Fx.matches(reverb));
        assert!(!PresetFilter::Fx.matches(PresetKind::Strip));
        assert!(PresetFilter::Kind(FxKind::Reverb).matches(reverb));
        assert!(!PresetFilter::Kind(FxKind::Delay).matches(reverb));
        assert!(!PresetFilter::Kind(FxKind::Delay).matches(PresetKind::Strip));
        assert!(PresetFilter::Strip.matches(PresetKind::Strip));
        assert!(!PresetFilter::Strip.matches(reverb));
    }

    /// Every valid preset travels in one message, in the wire form (its
    /// states by reference): a strip of plug-ins with the largest states,
    /// and a preset at the size limit, in a get answer and in a save
    /// request. A full page of entries with the longest names fits too.
    #[test]
    fn the_largest_presets_and_pages_fit_one_message() {
        let wire = |mut preset: Preset| {
            for state in preset.states_mut() {
                state.detach();
            }
            preset
        };
        let mut largest = presets().remove(0);
        largest.body = PresetBody::Strip(StripPreset {
            inserts: vec![Some(plugin(MAX_PLUGIN_STATE_BYTES)); 8],
            input: None,
            label: None,
        });
        assert_eq!(largest.validate(), Ok(()));
        let largest = wire(largest);
        // Plug-in values fill the wire form to the limit, 10 bytes each.
        let with_values = |count: u32| {
            let mut preset = presets().remove(0);
            let mut fx = plugin(0);
            if let Some(data) = &mut fx.plugin {
                data.values.0 = (0..count)
                    .map(|n| (lambda_model::PluginParamId(65_536 + n), 0.1))
                    .collect();
            }
            preset.body = PresetBody::Fx(fx);
            preset
        };
        let base = cbor::encode(&with_values(65_536)).len();
        let count = 65_536 + u32::try_from((MAX_PRESET_BYTES - base) / 10).unwrap();
        let at_limit = with_values(count);
        let size = cbor::encode(&at_limit).len();
        assert!(
            size <= MAX_PRESET_BYTES && size + 10 > MAX_PRESET_BYTES,
            "{size}"
        );
        assert_eq!(at_limit.validate(), Ok(()));
        assert!(matches!(
            with_values(count + 1).validate(),
            Err(lambda_model::PresetError::Size(_))
        ));
        for preset in [largest, at_limit] {
            let answer = EngineMessage::Response(
                RequestId(u32::MAX),
                Box::new(Response::Preset(Box::new(preset.clone()))),
            );
            let save = ClientMessage::Request(
                RequestId(u32::MAX),
                Request::Preset(PresetRequest::Save(Box::new(preset))),
            );
            assert!(cbor::encode(&answer).len() < MAX_MESSAGE);
            assert!(cbor::encode(&save).len() < MAX_MESSAGE);
        }
        let entry = PresetEntry {
            id: MINE,
            name: "x".repeat(lambda_model::MAX_PRESET_NAME_BYTES),
            kind: PresetKind::Fx(FxKind::CharacterCompressor),
            factory: true,
        };
        let page = Response::PresetList(PresetPage {
            offset: u32::MAX,
            total: u32::MAX,
            entries: vec![entry; MAX_PRESET_PAGE],
        });
        let message = EngineMessage::Response(RequestId(u32::MAX), Box::new(page));
        assert!(cbor::encode(&message).len() < MAX_MESSAGE / 4);
    }
}

// ------------------------------------------------- scene pointers and undo

/// The scene requests Go (with and without the expected scene), Next,
/// Previous, `SetNext` and Undo (indices 5 to 9), the failures
/// `nothing-to-recall` (11) and `not-next` (16), the edit `SetScenePointers`
/// (45), the error `SceneLocked` (45), scene notes and lock (keys 6 and 7)
/// and the show's pointers (key 19) round-trip and match the schema.
#[test]
fn scene_pointers_and_undo_round_trip_and_match_the_schema() {
    use lambda_model::{SceneId, ScenePointers};
    let next = SceneId(Uuid::from_u128(0x42));
    let requests: Vec<ClientMessage> = [
        SceneRequest::Go(None),
        SceneRequest::Go(Some(next)),
        SceneRequest::Next,
        SceneRequest::Previous,
        SceneRequest::SetNext(Some(next)),
        SceneRequest::SetNext(None),
        SceneRequest::Undo,
    ]
    .into_iter()
    .zip(1..)
    .map(|(scene, n)| ClientMessage::Request(RequestId(n), Request::Scene(scene)))
    .collect();
    for message in &requests {
        round_trip(message);
    }
    assert_matches_schema(
        "[* client-message]",
        &cbor::encode(&requests),
        "scene requests",
    );
    // array(1), then the index.
    assert_eq!(cbor::encode(&SceneRequest::Go(None)), [0x81, 5]);
    assert_eq!(cbor::encode(&SceneRequest::Undo), [0x81, 9]);

    let failed = EngineMessage::Response(
        RequestId(7),
        Box::new(Response::Failed(Failure::NothingToRecall)),
    );
    round_trip(&failed);
    assert_matches_schema(
        "engine-message",
        &cbor::encode(&failed),
        "nothing-to-recall",
    );
    assert_eq!(cbor::encode(&Failure::NothingToRecall), [11]);
    let not_next =
        EngineMessage::Response(RequestId(9), Box::new(Response::Failed(Failure::NotNext)));
    round_trip(&not_next);
    assert_matches_schema("engine-message", &cbor::encode(&not_next), "not-next");
    let too_large =
        EngineMessage::Response(RequestId(8), Box::new(Response::Failed(Failure::TooLarge)));
    round_trip(&too_large);
    assert_matches_schema("engine-message", &cbor::encode(&too_large), "too-large");

    let pointers = ScenePointers {
        last: Some(VERSE),
        next: Some(next),
        undo: true,
        ..ScenePointers::default()
    };
    let edits = vec![
        Edit::SetScenePointers(pointers),
        Edit::SetScenePointers(ScenePointers::default()),
    ];
    for edit in &edits {
        round_trip(edit);
    }
    assert_matches_schema("[* edit]", &cbor::encode(&edits), "SetScenePointers");
    // array(2), index 45, then an empty map for the default.
    assert_eq!(cbor::encode(&edits[1]), [0x82, 0x18, 45, 0xa0]);

    let locked = ModelError::SceneLocked(VERSE);
    round_trip(&locked);
    assert_matches_schema("model-error", &cbor::encode(&locked), "SceneLocked");

    let mut show = example_show();
    show.scenes[0].notes = "House to half.".into();
    show.scenes[0].locked = true;
    show.pointers = ScenePointers {
        last: Some(VERSE),
        next: None,
        undo: false,
        ..ScenePointers::default()
    };
    round_trip(&show);
    assert_matches_schema("show", &cbor::encode(&show), "a show with scene pointers");
}

/// The scene tools (`CopyScope`, `Capture`, `ActivateList`, `SetNextCue`,
/// `GoCue`, indices 10 to 14), the failure `not-in-list` (20), the edits
/// `PutCueList`, `RemoveCueList` and `SetOscTargets` (160 to 162), the cue
/// list and OSC target errors (157 to 161), a scene head with what it
/// stores, its actions and its MIDI and OSC sends (keys 13 to 15), cue
/// pointers (keys 3 to 5), the show's cue lists and OSC targets (keys 29
/// and 30), `SendNow` (host request 10) and a recall fault with unsent
/// messages (key 2) round-trip and match the schema.
#[test]
fn scene_tools_and_cue_lists_round_trip_and_match_the_schema() {
    use lambda_model::{
        CueList, CueListId, GroupSet, ListCue, ListCueId, ParamGroup, SceneSet, ScopeRule,
        SoftKeyAction, Stored, StripSet,
    };
    use lambda_protocol::SceneCapture;
    let list = CueListId(Uuid::from_u128(0x91));
    let cue = ListCueId(Uuid::from_u128(0x92));
    let part = RecallScope(vec![ScopeRule {
        strips: StripSet::Only(vec![StripRef::Channel(KICK)]),
        groups: GroupSet::EMPTY.with(ParamGroup::Names),
    }]);
    let requests: Vec<ClientMessage> = [
        SceneRequest::CopyScope {
            from: VERSE,
            to: SceneSet::Numbers { first: 2, last: 9 },
        },
        SceneRequest::Capture(SceneCapture {
            part: part.clone(),
            scenes: SceneSet::Only(vec![VERSE]),
            reference: None,
        }),
        SceneRequest::Capture(SceneCapture {
            part: part.clone(),
            scenes: SceneSet::All,
            reference: Some(VERSE),
        }),
        SceneRequest::ActivateList(Some(list)),
        SceneRequest::ActivateList(None),
        SceneRequest::SetNextCue(cue),
        SceneRequest::GoCue {
            list,
            cue,
            scene: VERSE,
        },
    ]
    .into_iter()
    .zip(1..)
    .map(|(scene, n)| ClientMessage::Request(RequestId(n), Request::Scene(scene)))
    .collect();
    for message in &requests {
        round_trip(message);
    }
    assert_matches_schema(
        "[* client-message]",
        &cbor::encode(&requests),
        "scene tools",
    );
    let failed =
        EngineMessage::Response(RequestId(3), Box::new(Response::Failed(Failure::NotInList)));
    round_trip(&failed);
    assert_matches_schema("engine-message", &cbor::encode(&failed), "not-in-list");

    let mut show = example_show();
    let cue_list = CueList {
        id: list,
        name: "Act 1".into(),
        cues: vec![ListCue {
            id: cue,
            scene: VERSE,
            number: "12.5".into(),
            name: "Band in".into(),
        }],
    };
    show.cue_lists.push(cue_list.clone());
    show.pointers = show.activate_pointers(Some(list)).unwrap();
    show.scenes[0].stored = Some(Stored {
        scope: part,
        added: vec![StripRef::Channel(VOX)],
    });
    show.scenes[0].actions = vec![SoftKeyAction::ClearSolo];
    let target = lambda_model::OscTarget {
        name: "Video".into(),
        address: Ipv4Addr::new(10, 0, 0, 9).into(),
        port: NonZeroU16::new(53000).unwrap(),
    };
    show.osc_targets.push(target.clone());
    let sends = vec![
        lambda_model::SceneSend::Midi {
            port: "Lights".into(),
            channel: MidiChannel::new(0).unwrap(),
            message: lambda_model::MidiSend::ControlChange(
                U7::new(7).unwrap(),
                U7::new(100).unwrap(),
            ),
        },
        lambda_model::SceneSend::Osc {
            target: "Video".into(),
            address: "/cue/12/go".into(),
            args: vec![
                lambda_model::OscArg::Int(-3),
                lambda_model::OscArg::Float(0.5),
                lambda_model::OscArg::Text("go".into()),
            ],
        },
    ];
    show.scenes[0].sends.clone_from(&sends);
    show.validate().unwrap();
    round_trip(&show);
    assert_matches_schema("show", &cbor::encode(&show), "a show with a cue list");
    let send_now = ClientMessage::Request(
        RequestId(9),
        Request::Host(lambda_protocol::HostRequest::SendNow(sends[1].clone())),
    );
    round_trip(&send_now);
    assert_matches_schema("client-message", &cbor::encode(&send_now), "SendNow");
    let fault = lambda_protocol::RecallFault {
        scene: Some(VERSE),
        sets: Vec::new(),
        unsent: vec!["MIDI to Lights: the port is not open".into()],
    };
    round_trip(&fault);
    assert_matches_schema("recall-fault", &cbor::encode(&fault), "unsent");
    let edits = vec![
        Edit::PutCueList(cue_list),
        Edit::RemoveCueList(list),
        Edit::SetOscTargets(vec![target]),
    ];
    round_trip(&edits);
    assert_matches_schema("[* edit]", &cbor::encode(&edits), "cue list edits");
    for error in [
        ModelError::TooManyCueLists(17),
        ModelError::CueList(list),
        ModelError::CuePointers,
        ModelError::SceneAction(VERSE),
        ModelError::NotFound(ObjectRef::CueList(list)),
        ModelError::OscTargets,
    ] {
        round_trip(&error);
        assert_matches_schema("model-error", &cbor::encode(&error), "cue list errors");
    }
}

/// The MIDI actions of feedback work (`Toggle`, `SetTo`) and a pitch bend
/// fader in a show document, and the MIDI outputs and surface host changes,
/// round-trip and match the schema.
#[test]
fn midi_actions_and_outputs_round_trip_and_match_the_schema() {
    use lambda_model::{MidiAction, MidiBinding, Solo};
    let mut show = example_show();
    let pattern = |n| MidiPattern {
        channel: MidiChannel::new(3).unwrap(),
        message: MidiMessage::Note(U7::new(n).unwrap()),
    };
    show.midi.0.extend([
        MidiBinding {
            pattern: pattern(1),
            action: MidiAction::Toggle(ParamRef::FxBypass(COMP)),
        },
        MidiBinding {
            pattern: pattern(2),
            action: MidiAction::SetTo {
                target: ParamRef::Channel(VOX, ChannelParam::Source),
                value: ParamValue::Source(SourceSide::B),
            },
        },
        MidiBinding {
            pattern: pattern(3),
            action: MidiAction::SetTo {
                target: ParamRef::Solo(StripRef::Channel(KICK)),
                value: ParamValue::Solo(Solo::Pfl),
            },
        },
        MidiBinding {
            pattern: MidiPattern {
                channel: MidiChannel::new(4).unwrap(),
                message: MidiMessage::PitchBend,
            },
            action: MidiAction::SetParam {
                target: ParamRef::Channel(VOX, ChannelParam::Fader),
                min: -80.0,
                max: 10.0,
            },
        },
    ]);
    show.validate().unwrap();
    round_trip(&show);
    assert_matches_schema(
        "show",
        &cbor::encode(&show),
        "a show with every MIDI action",
    );

    let change = HostChange::MidiOutputs(vec!["X-Touch".into()]);
    assert_eq!(change.effect(&ClockSource::Tunnel), HostEffect::Now);
    let request = ClientMessage::Request(
        RequestId(1),
        Request::Host(HostRequest::Change(vec![
            change,
            HostChange::MidiOutputs(vec![]),
            HostChange::Surface(Some(lambda_protocol::SurfaceSettings {
                units: vec![lambda_protocol::SurfaceUnit {
                    input: "X-Touch In".into(),
                    output: "X-Touch Out".into(),
                    extender: false,
                }],
                rec: lambda_protocol::RecButton::Off,
            })),
            HostChange::Surface(None),
        ])),
    );
    round_trip(&request);
    assert_matches_schema("client-message", &cbor::encode(&request), "MidiOutputs");
}

/// Each scene step (MIDI action 5) is valid in a show, round-trips and
/// matches the schema with its CBOR codes.
#[test]
fn scene_step_actions_round_trip_and_match_the_schema() {
    use lambda_model::{MidiAction, MidiBinding, SceneStep};
    let mut show = example_show();
    for (n, step) in (40..).zip(SceneStep::ALL) {
        show.midi.0.push(MidiBinding {
            pattern: MidiPattern {
                channel: MidiChannel::new(0).unwrap(),
                message: MidiMessage::Note(U7::new(n).unwrap()),
            },
            action: MidiAction::Scene(step),
        });
    }
    show.validate().unwrap();
    round_trip(&show);
    assert_matches_schema("show", &cbor::encode(&show), "a show with scene steps");
    // [5, 3]: the Undo step.
    assert_eq!(
        cbor::encode(&MidiAction::Scene(SceneStep::Undo)),
        [0x82, 0x05, 0x03]
    );
}

// ------------------------------------------- DCA and mute groups, monitor

/// Every edit, parameter, error, document key and request of the DCA and
/// mute groups, of the gangs, of names and membership in scenes and of the
/// cue bus monitor round-trips and matches the schema. `ClearSolo` is
/// request 10.
#[test]
fn groups_and_monitor_round_trip_and_match_the_schema() {
    use lambda_model::{
        CueParam, Dca, DcaId, GroupRef, LayerItem, MuteGroup, MuteGroupId, Setting, SoloMode,
    };

    let drums = DcaId(Uuid::from_u128(0x91));
    let band = MuteGroupId(Uuid::from_u128(0x93));
    let mut dca = Dca::new(drums, "Drums");
    dca.members = vec![StripRef::Channel(KICK), StripRef::Bus(MAIN)];
    dca.fader_db = -10.0;
    dca.mute = true;
    dca.colour = Colour { r: 9, g: 8, b: 7 };
    let mut mute = MuteGroup::new(band, "Band");
    mute.members = vec![StripRef::Channel(VOX)];
    mute.on = true;
    let (dca_ref, mute_ref) = (GroupRef::Dca(drums), GroupRef::Mute(band));
    let gang = lambda_model::Gang {
        id: lambda_model::GangId(Uuid::from_u128(0x95)),
        name: "Kit".into(),
        colour: Colour { r: 4, g: 5, b: 6 },
        members: vec![KICK, VOX],
        links: lambda_model::LinkSet::FADER_MUTE.with(lambda_model::Link::Processing),
        suspended: true,
    };
    let edits = vec![
        Edit::PutGang(gang.clone()),
        Edit::RemoveGang(gang.id),
        Edit::AddDca {
            dca: dca.clone(),
            at: 0,
        },
        Edit::AddMuteGroup {
            group: mute.clone(),
            at: 0,
        },
        Edit::RemoveGroup(dca_ref),
        Edit::RemoveGroup(mute_ref),
        Edit::MoveGroup {
            group: dca_ref,
            to: 3,
        },
        Edit::SetMember {
            group: mute_ref,
            strip: StripRef::Bus(MAIN),
            member: true,
        },
        Edit::SetMember {
            group: dca_ref,
            strip: StripRef::Channel(KICK),
            member: false,
        },
        Edit::RenameGroup {
            group: mute_ref,
            name: "Stage".into(),
        },
        Edit::SetDcaColour {
            dca: drums,
            colour: Colour { r: 1, g: 2, b: 3 },
        },
        Edit::SetSoloMode(SoloMode::Exclusive, CueId::A),
        Edit::SetSoloMode(SoloMode::Additive, CueId::A),
    ];
    let set = |target, value, ramp| ParamSet {
        target,
        value,
        ramp,
    };
    let sets = vec![
        set(
            ParamRef::DcaFader(drums),
            ParamValue::Number(-10.0),
            Ramp::from_ms(500),
        ),
        set(ParamRef::DcaMute(drums), ParamValue::Switch(true), None),
        set(ParamRef::MuteGroup(band), ParamValue::Switch(true), None),
        set(ParamRef::Cue(CueParam::Dim), ParamValue::Switch(true), None),
        set(
            ParamRef::Cue(CueParam::DimLevel),
            ParamValue::Number(-40.0),
            None,
        ),
        set(
            ParamRef::Cue(CueParam::Mono),
            ParamValue::Switch(true),
            None,
        ),
        set(
            ParamRef::Cue(CueParam::PflTrim),
            ParamValue::Number(-24.0),
            Ramp::from_ms(20),
        ),
    ];
    for edit in &edits {
        round_trip(edit);
    }
    let changes = vec![Change::Edits(edits), Change::Sets(sets)];
    for change in &changes {
        round_trip(change);
    }
    assert_matches_schema("[* change]", &cbor::encode(&changes), "group changes");

    let errors = vec![
        ModelError::TooManyDcas(25),
        ModelError::TooManyMuteGroups(17),
        ModelError::DuplicateMember {
            group: mute_ref,
            strip: StripRef::Channel(VOX),
        },
        ModelError::NotFound(ObjectRef::Dca(drums)),
        ModelError::Dangling {
            from: ObjectRef::Layer(FRONT),
            to: ObjectRef::MuteGroup(band),
        },
        ModelError::TooManyGangs(17),
        ModelError::GangMember(KICK),
        ModelError::NotFound(ObjectRef::Gang(gang.id)),
        ModelError::DuplicateStripSetting {
            scene: lambda_model::SceneId(Uuid::from_u128(0x96)),
            strip: StripRef::Channel(KICK),
        },
    ];
    for error in &errors {
        round_trip(error);
    }
    assert_matches_schema("[* model-error]", &cbor::encode(&errors), "group errors");

    let clear = ClientMessage::Request(RequestId(7), Request::ClearSolo);
    round_trip(&clear);
    // array(3), 1 (Request), the ID 7, then array(1) with the index 10.
    assert_eq!(cbor::encode(&clear), [0x83, 0x01, 0x07, 0x81, 0x0a]);
    assert_matches_schema("client-message", &cbor::encode(&clear), "ClearSolo");
    let changes = ClientMessage::Request(
        RequestId(8),
        Request::Changes {
            transaction: Transaction {
                base: Revision(3),
                edits: vec![Edit::RemoveGroup(dca_ref)],
            },
            sets: vec![ParamSet {
                target: ParamRef::Talkback(lambda_model::TalkbackParam::On),
                value: ParamValue::Switch(false),
                ramp: None,
            }],
        },
    );
    round_trip(&changes);
    assert_matches_schema("client-message", &cbor::encode(&changes), "Changes");

    let mut show = example_show();
    show.dcas.push(dca);
    show.mute_groups.push(mute);
    show.cue.solo_mode = SoloMode::Exclusive;
    show.cue.dim = true;
    show.cue.dim_db = -30.0;
    show.cue.mono = true;
    show.cue.pfl_trim_db = -6.0;
    let columns = &mut show.layers.layers[0].columns;
    columns.push(Some(LayerItem::Dca(drums)));
    columns.push(Some(LayerItem::MuteGroup(band)));
    show.gangs.push(gang);
    // Names and membership: group-set bits 7 and 8, body keys 3 and 4.
    show.scenes[0].scope = RecallScope::whole();
    change_body(&mut show, 0, |body| {
        body.values.push(Setting {
            target: ParamRef::DcaFader(drums),
            value: ParamValue::Number(-10.0),
        });
        body.names.push(lambda_model::NameSetting {
            strip: StripRef::Channel(KICK),
            name: "Kick in".into(),
            colour: Colour { r: 1, g: 2, b: 3 },
        });
        body.members.push(lambda_model::MemberSetting {
            strip: StripRef::Channel(VOX),
            dcas: vec![drums],
            mute_groups: vec![band],
        });
    });
    show.check_scene_data().expect("the scene data is valid");
    show.validate().expect("the show with groups is valid");
    let body = (show.scene_data.iter())
        .find(|(reference, _)| **reference == show.scenes[0].body)
        .map(|(_, bytes)| bytes.to_vec())
        .unwrap();
    assert_matches_schema("scene-body", &body, "a body with names and groups");
    let bytes = cbor::encode(&show);
    assert_deterministic(&bytes);
    assert_eq!(lambda_model::load_show(&bytes), Ok(show));
    assert_matches_schema("show", &bytes, "the show with groups");
}

/// The soft key edits (58 to 60), errors (51, 52) and object (9) round
/// trip and match the schema, with every action kind; a show with soft
/// keys matches `show`.
#[test]
fn soft_key_messages_round_trip_and_match_the_schema() {
    use lambda_model::{
        DcaId, LayerItem, MidiAction, SceneStep, SoftKey, SoftKeyAction, SoftKeyId,
    };

    let key = |n: u128, action| SoftKey {
        id: SoftKeyId(Uuid::from_u128(0xa0 + n)),
        label: String::new(),
        colour: None,
        action,
    };
    let actions = [
        SoftKeyAction::Control(MidiAction::Toggle(ParamRef::Channel(
            KICK,
            ChannelParam::Mute,
        ))),
        SoftKeyAction::Control(MidiAction::SetTo {
            target: ParamRef::Channel(VOX, ChannelParam::Source),
            value: ParamValue::Source(SourceSide::B),
        }),
        SoftKeyAction::Control(MidiAction::RecallScene(VERSE)),
        SoftKeyAction::Control(MidiAction::Scene(SceneStep::Go)),
        SoftKeyAction::ClearSolo,
        SoftKeyAction::Mix(LayerItem::Bus(MAIN)),
        SoftKeyAction::Spill(DcaId(Uuid::from_u128(0x91))),
        SoftKeyAction::AllSources(SourceSide::A),
        SoftKeyAction::Lock,
        SoftKeyAction::Soundcheck,
        SoftKeyAction::TapTempo,
    ];
    let keys: Vec<SoftKey> = (0..)
        .zip(actions)
        .map(|(n, action)| key(n, action))
        .collect();
    let labelled = SoftKey {
        label: "Band".into(),
        colour: Some(Colour { r: 1, g: 2, b: 3 }),
        ..keys[0].clone()
    };
    let edits = vec![
        Edit::PutSoftKey {
            key: labelled,
            at: 0,
        },
        Edit::PutSoftKey {
            key: keys[4].clone(),
            at: 1,
        },
        Edit::RemoveSoftKey(keys[4].id),
        Edit::MoveSoftKey {
            key: keys[0].id,
            to: 2,
        },
    ];
    for edit in &edits {
        round_trip(edit);
    }
    let changes = vec![Change::Edits(edits)];
    assert_matches_schema("[* change]", &cbor::encode(&changes), "soft key changes");
    let errors = vec![
        ModelError::TooManySoftKeys(25),
        ModelError::SoftKeyAction(keys[0].id),
        ModelError::NotFound(ObjectRef::SoftKey(keys[1].id)),
    ];
    for error in &errors {
        round_trip(error);
    }
    assert_matches_schema("[* model-error]", &cbor::encode(&errors), "soft key errors");

    let mut show = example_show();
    show.dcas.push(lambda_model::Dca::new(
        DcaId(Uuid::from_u128(0x91)),
        "Drums",
    ));
    show.soft_keys = keys;
    show.validate().expect("the show with soft keys is valid");
    let bytes = cbor::encode(&show);
    assert_deterministic(&bytes);
    assert_eq!(lambda_model::load_show(&bytes), Ok(show));
    assert_matches_schema("show", &bytes, "the show with soft keys");
}

/// Side-chain keys: the edit that sets and clears a key, its two errors,
/// key listen in a subscription and the key lags of the capabilities. The
/// example show holds a key, so `example_show_matches_the_schema` covers
/// the instance's key 6.
#[test]
fn side_chain_key_messages_match_the_schema() {
    let key = lambda_model::KeySource {
        strip: StripRef::Channel(VOX),
        tap: DirectTap::PostFader,
    };
    let edits = vec![
        Edit::SetKey {
            fx: COMP,
            key: Some(key),
        },
        Edit::SetKey {
            fx: COMP,
            key: None,
        },
    ];
    for edit in &edits {
        round_trip(edit);
    }
    assert_matches_schema("[* edit]", &cbor::encode(&edits), "key edits");

    let errors = vec![ModelError::KeyKind(COMP), ModelError::KeyCycle(COMP)];
    for error in &errors {
        round_trip(error);
    }
    assert_matches_schema("[* model-error]", &cbor::encode(&errors), "key errors");

    let listen = ClientMessage::Request(
        RequestId(8),
        Request::Subscribe(Subscribe {
            fx: vec![COMP],
            listen: Some(COMP),
            ..Subscribe::default()
        }),
    );
    round_trip(&listen);
    assert_matches_schema("client-message", &cbor::encode(&listen), "key listen");

    let Some(mut capabilities) = engine_messages().into_iter().find_map(|m| match m {
        EngineMessage::Capabilities(capabilities) => Some(capabilities),
        _ => None,
    }) else {
        panic!("the engine messages hold capabilities");
    };
    capabilities.key_lags = vec![lambda_protocol::KeyLag {
        fx: COMP,
        frames: 72,
    }];
    let message = EngineMessage::Capabilities(capabilities);
    round_trip(&message);
    assert_matches_schema("engine-message", &cbor::encode(&message), "key lags");
}

// ------------------------------------------------- MIDI clear solo action

/// The `ClearSolo` MIDI action (index 6) is valid in a show, round-trips and
/// matches the schema as `[6]`.
#[test]
fn the_clear_solo_midi_action_round_trips_and_matches_the_schema() {
    use lambda_model::{MidiAction, MidiBinding};
    let mut show = example_show();
    show.midi.0.push(MidiBinding {
        pattern: MidiPattern {
            channel: MidiChannel::new(0).unwrap(),
            message: MidiMessage::Note(U7::new(70).unwrap()),
        },
        action: MidiAction::ClearSolo,
    });
    show.validate().unwrap();
    round_trip(&show);
    assert_matches_schema("show", &cbor::encode(&show), "a show with ClearSolo");
    assert_eq!(cbor::encode(&MidiAction::ClearSolo), [0x81, 0x06]);
}

/// The signal generator and talkback: show keys 21 and 22, the parameters
/// (param-ref 12 and 13), the edits 61 to 63 and the errors 53 and 54
/// round trip and match the schema. A show at their defaults leaves both
/// keys out; a show without them loads with the defaults.
#[test]
fn generator_and_talkback_round_trip_and_match_the_schema() {
    use example::MON;
    use lambda_model::{Generator, GeneratorKind, GeneratorParam, Signal, Talkback, TalkbackParam};

    let edits = vec![
        Edit::SetSignalBus {
            signal: Signal::Generator,
            bus: MON,
            on: true,
        },
        Edit::SetSignalBus {
            signal: Signal::Talkback,
            bus: MAIN,
            on: false,
        },
        Edit::SetTalkbackInput(Some(IoChannel(3))),
        Edit::SetTalkbackInput(None),
        Edit::SetTalkbackDim(false),
    ];
    for edit in &edits {
        round_trip(edit);
    }
    let set = |target, value, ramp| ParamSet {
        target,
        value,
        ramp,
    };
    let sets = vec![
        set(
            ParamRef::Generator(GeneratorParam::On),
            ParamValue::Switch(true),
            None,
        ),
        set(
            ParamRef::Generator(GeneratorParam::Kind),
            ParamValue::Number(2.0),
            None,
        ),
        set(
            ParamRef::Generator(GeneratorParam::Frequency),
            ParamValue::Number(440.0),
            Ramp::from_ms(100),
        ),
        set(
            ParamRef::Generator(GeneratorParam::Level),
            ParamValue::Number(-30.0),
            None,
        ),
        set(
            ParamRef::Talkback(TalkbackParam::On),
            ParamValue::Switch(true),
            None,
        ),
        set(
            ParamRef::Talkback(TalkbackParam::Level),
            ParamValue::Number(f32::NEG_INFINITY),
            None,
        ),
    ];
    let changes = vec![Change::Edits(edits), Change::Sets(sets)];
    for change in &changes {
        round_trip(change);
    }
    assert_matches_schema("[* change]", &cbor::encode(&changes), "signal changes");

    let errors = vec![
        ModelError::SignalBus {
            signal: Signal::Talkback,
            bus: MON,
        },
        ModelError::DuplicateSignalBus {
            signal: Signal::Generator,
            bus: MAIN,
        },
    ];
    for error in &errors {
        round_trip(error);
    }
    assert_matches_schema("[* model-error]", &cbor::encode(&errors), "signal errors");

    // At the defaults neither key is in the document.
    let plain = example_show();
    let bytes = cbor::encode(&plain);
    let keys = |bytes: &[u8]| {
        let mut decoder = minicbor::Decoder::new(bytes);
        let len = decoder.map().expect("a map").expect("a definite map");
        (0..len)
            .map(|_| {
                let key = decoder.u32().expect("an integer key");
                decoder.skip().expect("a value");
                key
            })
            .collect::<Vec<_>>()
    };
    assert!(!keys(&bytes).contains(&21) && !keys(&bytes).contains(&22));
    assert_eq!(lambda_model::load_show(&bytes), Ok(plain.clone()));

    let mut show = plain;
    show.generator = Generator {
        kind: GeneratorKind::Pink,
        freq_hz: 100.0,
        level_db: -18.0,
        on: true,
        buses: vec![MON, MAIN],
    };
    show.talkback = Talkback {
        input: Some(IoChannel(7)),
        level_db: 6.0,
        on: true,
        buses: vec![MON],
        dim_cue: false,
    };
    show.validate().expect("the show with signals is valid");
    let bytes = cbor::encode(&show);
    assert!(keys(&bytes).contains(&21) && keys(&bytes).contains(&22));
    assert_deterministic(&bytes);
    assert_eq!(lambda_model::load_show(&bytes), Ok(show.clone()));
    assert_matches_schema("show", &bytes, "the show with signals");

    show.talkback.input = None;
    let bytes = cbor::encode(&show);
    assert_eq!(lambda_model::load_show(&bytes), Ok(show));
    assert_matches_schema("show", &bytes, "talkback without an input");
}

// --------------------------------- disabled FX, FX scope rules, FX update

/// The disabled flag of an instance, a template position and a preset, an
/// FX rule in a scene scope and in the recall safes, the two edits and the
/// FX rule error round-trip and match the schema.
#[test]
fn disabled_fx_and_fx_scope_rules_round_trip_and_match_the_schema() {
    use lambda_model::{
        GroupSet, PresetBody, PresetFx, ScopeRule, StripPreset, StripSet, TemplateFx,
    };

    let fx_rule = |groups| ScopeRule {
        strips: StripSet::Fx(COMP),
        groups,
    };
    let mut show = example_show();
    show.apply(&[Edit::SetFxDisabled {
        fx: COMP,
        disabled: true,
    }])
    .unwrap();
    show.safes.0.push(fx_rule(GroupSet::INSERTS));
    show.scenes[0].scope.0.push(fx_rule(GroupSet::EMPTY));
    show.templates[0].inserts[0] = Some(TemplateFx {
        disabled: true,
        ..show.templates[0].inserts[0].clone().unwrap()
    });
    show.validate().unwrap();
    round_trip(&show);
    assert_matches_schema("show", &cbor::encode(&show), "a show with a disabled FX");

    let strip = PresetBody::Strip(StripPreset {
        inserts: vec![Some(PresetFx::of(show.fx(COMP).unwrap())), None],
        input: None,
        label: None,
    });
    round_trip(&strip);
    assert_matches_schema("preset-body", &cbor::encode(&strip), "a disabled preset FX");

    let edits = vec![
        Edit::SetFxDisabled {
            fx: COMP,
            disabled: false,
        },
        Edit::UpdateFxInScenes {
            fx: COMP,
            scenes: Vec::new(),
        },
        Edit::UpdateFxInScenes {
            fx: COMP,
            scenes: vec![VERSE],
        },
    ];
    for edit in &edits {
        round_trip(edit);
    }
    assert_matches_schema("[* edit]", &cbor::encode(&edits), "FX state edits");
    let error = ModelError::FxRule(COMP);
    round_trip(&error);
    assert_matches_schema("model-error", &cbor::encode(&error), "the FX rule error");
}

// ------------------------------------------------------------ metered taps

/// The metered taps: the show key, its edits and errors, the subscription
/// keys, the request, the meter frame keys and the capability round-trip
/// and match the schema. An old show without the key loads unchanged.
#[test]
fn metered_taps_round_trip_and_match_the_schema() {
    use lambda_model::{LoudnessMarks, LoudnessTap};
    use lambda_protocol::{
        Goniometer, LoudnessAction, LoudnessMeter, LoudnessRequest, LoudnessSupport, MeterTap,
    };

    let main = LoudnessTap {
        strip: StripRef::Bus(MAIN),
        tap: MeterTap::PostFader,
    };
    let kick = LoudnessTap {
        strip: StripRef::Channel(KICK),
        tap: MeterTap::Input,
    };
    let marks = LoudnessMarks {
        target_lufs: Some(-23.0),
        true_peak_db: Some(-1.0),
    };
    let edits = vec![
        Edit::SetLoudnessTap {
            tap: main,
            on: true,
        },
        Edit::SetLoudnessTap {
            tap: kick,
            on: false,
        },
        Edit::SetLoudnessMarks(marks),
        Edit::SetLoudnessMarks(LoudnessMarks::default()),
    ];
    let change = Change::Edits(edits);
    round_trip(&change);
    assert_matches_schema("change", &cbor::encode(&change), "loudness edits");

    let errors = vec![ModelError::LoudnessTaps(5), ModelError::LoudnessMark];
    round_trip(&errors);
    assert_matches_schema("[* model-error]", &cbor::encode(&errors), "loudness errors");

    let plain = example_show();
    let mut show = plain.clone();
    show.apply(&[
        Edit::SetLoudnessTap {
            tap: main,
            on: true,
        },
        Edit::SetLoudnessMarks(marks),
    ])
    .unwrap();
    round_trip(&show);
    assert_matches_schema("show", &cbor::encode(&show), "a show with metered taps");
    assert_eq!(
        cbor::encode(&plain),
        cbor::encode(&{
            let mut back = show.clone();
            back.apply(&[
                Edit::SetLoudnessTap {
                    tap: main,
                    on: false,
                },
                Edit::SetLoudnessMarks(LoudnessMarks::default()),
            ])
            .unwrap();
            back
        }),
        "an empty key is left out, so an old show's bytes do not change"
    );

    let requests = vec![
        ClientMessage::Request(
            RequestId(70),
            Request::Subscribe(Subscribe {
                loudness: true,
                goniometer: Some(main),
                ..Subscribe::default()
            }),
        ),
        ClientMessage::Request(
            RequestId(71),
            Request::Loudness(LoudnessRequest {
                tap: main,
                action: LoudnessAction::Reset,
            }),
        ),
    ];
    for message in &requests {
        round_trip(message);
        assert_matches_schema("client-message", &cbor::encode(message), "loudness request");
    }

    let frame = EngineMessage::Meters(MeterFrame {
        loudness: vec![
            LoudnessMeter {
                tap: main,
                momentary: -22.5,
                short_term: -23.25,
                integrated: -23.0,
                range: 6.5,
                true_peak: vec![-1.5, -2.0],
                true_peak_max: vec![-0.5, -0.75],
                correlation: Some(0.75),
                running: true,
                dropped: 0,
            },
            LoudnessMeter {
                tap: kick,
                momentary: f32::NEG_INFINITY,
                short_term: f32::NEG_INFINITY,
                integrated: f32::NEG_INFINITY,
                range: 0.0,
                true_peak: vec![f32::NEG_INFINITY],
                true_peak_max: vec![-6.0],
                correlation: None,
                running: false,
                dropped: 480,
            },
        ],
        goniometer: Some(Goniometer {
            tap: main,
            pairs: vec![0, 0, 127, 129, 255, 1],
        }),
        ..MeterFrame::default()
    });
    round_trip(&frame);
    assert_matches_schema("engine-message", &cbor::encode(&frame), "loudness meters");

    let support = LoudnessSupport {
        taps: 4,
        goniometer_pairs: 256,
    };
    round_trip(&support);
    assert_matches_schema(
        "loudness-support",
        &cbor::encode(&support),
        "loudness support",
    );
}

/// Preamps (architecture 8.10): the show and scene keys, the edits and
/// errors, the owner setting and its change, and the host report part;
/// with a driver target, its link, the move, and the driver packages in
/// the host report and the host settings.
#[test]
fn preamp_messages_round_trip_and_match_the_schema() {
    use lambda_model::{
        Preamp, PreampId, PreampSetting, PreampTarget, PreampValue, PreampValues, Scene,
    };
    use lambda_protocol::{
        BadOffer, CompensationReport, DriverReport, DriverSettings, DriverState, DriverValue,
        GainSpan, HighPassRange, InputOffset, ManifestSetting, OfferFault, PackageHash,
        PreampOffer, PreampReport,
    };

    let id = PreampId(Uuid::from_u128(0xa1));
    let stage = PreampTarget::Tunnel {
        endpoint: [7; 16],
        input: 2,
    };
    let local = PreampTarget::Local {
        device: "AppleUSBAudioEngine:Focusrite".into(),
        input: 0,
    };
    let driver = PreampTarget::Driver {
        driver: "ah-dt".into(),
        device: "DT168-0012".into(),
        input: 5,
    };
    let values = PreampValues {
        gain_db: 39.6,
        pad: false,
        phantom: true,
        high_pass_hz: Some(80.0),
    };
    let mut show = example_show();
    show.apply(&[Edit::AddPreamp(Preamp {
        id,
        target: stage.clone(),
        values,
        link: Vec::new(),
    })])
    .unwrap();
    show.apply(&[Edit::AddPreamp(Preamp {
        id: PreampId(Uuid::from_u128(0xa2)),
        target: driver.clone(),
        values,
        link: vec![IoChannel(4), IoChannel(5)],
    })])
    .unwrap();
    change_body(&mut show, 0, |body| {
        body.preamps.push(PreampSetting {
            preamp: id,
            gain_db: 39.6,
            pad: false,
        });
    });
    show.check_scene_data().unwrap();
    show.validate().unwrap();
    round_trip(&show);
    assert_matches_schema("show", &cbor::encode(&show), "a show with a preamp");
    let scene: &Scene = &show.scenes[0];
    assert_matches_schema("scene", &cbor::encode(scene), "a scene head");
    let body = (show.scene_data.iter())
        .find(|(reference, _)| **reference == scene.body)
        .map(|(_, bytes)| bytes.to_vec())
        .unwrap();
    assert_matches_schema("scene-body", &body, "a body with preamps");

    let edits = vec![
        Edit::AddPreamp(Preamp {
            id,
            target: local.clone(),
            values: PreampValues::default(),
            link: Vec::new(),
        }),
        Edit::SetPreamp {
            preamp: id,
            value: PreampValue::Gain(75.5),
        },
        Edit::SetPreamp {
            preamp: id,
            value: PreampValue::Pad(true),
        },
        Edit::SetPreamp {
            preamp: id,
            value: PreampValue::Phantom(false),
        },
        Edit::SetPreamp {
            preamp: id,
            value: PreampValue::HighPass(None),
        },
        Edit::SetPreamp {
            preamp: id,
            value: PreampValue::HighPass(Some(120.0)),
        },
        Edit::SetPreampLink {
            preamp: id,
            link: vec![IoChannel(4)],
        },
        Edit::SetPreampLink {
            preamp: id,
            link: vec![],
        },
        Edit::MovePreamp {
            preamp: id,
            target: driver.clone(),
        },
        Edit::RemovePreamp(id),
    ];
    for edit in &edits {
        round_trip(edit);
    }
    assert_matches_schema("[* edit]", &cbor::encode(&edits), "preamp edits");
    let errors = vec![
        ModelError::PreampTarget(id),
        ModelError::PreampRange(id),
        ModelError::PhantomNotAlone(id),
        ModelError::NotFound(ObjectRef::Preamp(id)),
        ModelError::PreampLink(id),
        ModelError::LinkTaken(IoChannel(4)),
        ModelError::PreampDriver(id),
    ];
    for error in &errors {
        round_trip(error);
    }
    assert_matches_schema("[* model-error]", &cbor::encode(&errors), "preamp errors");

    let change = ClientMessage::Request(
        RequestId(1),
        Request::Host(HostRequest::Change(vec![
            HostChange::PreampOwner(vec![stage.clone(), local.clone(), driver.clone()]),
            HostChange::DriverOn {
                name: "ah-dt".into(),
                on: true,
            },
            HostChange::DriverSetting {
                name: "ah-dt".into(),
                key: "interface".into(),
                value: "eth1".into(),
            },
        ])),
    );
    round_trip(&change);
    assert_matches_schema(
        "client-message",
        &cbor::encode(&change),
        "PreampOwner and the driver changes",
    );
    let start = ClientMessage::Request(
        RequestId(4),
        Request::Host(HostRequest::StartDriver("ah-dt".into())),
    );
    round_trip(&start);
    assert_matches_schema("client-message", &cbor::encode(&start), "StartDriver");
    let clear = ClientMessage::Request(
        RequestId(2),
        Request::Host(HostRequest::ClearCompensation(IoChannel(2))),
    );
    round_trip(&clear);
    assert_matches_schema("client-message", &cbor::encode(&clear), "ClearCompensation");
    for class in [None, Some("FA4E0000000000000000000000000001".to_owned())] {
        let clear = ClientMessage::Request(
            RequestId(3),
            Request::Host(HostRequest::ClearPluginCosts(class)),
        );
        round_trip(&clear);
        assert_matches_schema("client-message", &cbor::encode(&clear), "ClearPluginCosts");
    }

    let settings = Response::HostSettings {
        settings: Box::new(HostSettings {
            name: "Lambda".into(),
            block: 64,
            blocks: None,
            midi_inputs: vec![],
            midi_available: None,
            tunnel_interfaces: vec![],
            aes67_interface: None,
            aes67_master: None,
            workers: None,
            budget: None,
            midi_outputs: vec![],
            midi_outputs_available: None,
            devices: vec![],
            plugins: None,
            preamp_owner: vec![stage.clone(), driver.clone()],
            drivers: vec![
                DriverSettings {
                    name: "ah-dt".into(),
                    on: Some(PackageHash([9; 32])),
                    values: vec![DriverValue {
                        key: "interface".into(),
                        value: "eth1".into(),
                    }],
                },
                DriverSettings {
                    name: "example".into(),
                    on: None,
                    values: vec![],
                },
            ],
            surface: None,
        }),
        effects: vec![HostEffect::Now],
    };
    let settings = EngineMessage::Response(RequestId(1), Box::new(settings));
    round_trip(&settings);
    assert_matches_schema(
        "engine-message",
        &cbor::encode(&settings),
        "the owner setting",
    );

    let offer = PreampOffer {
        gain: vec![
            GainSpan {
                min: 5.6,
                max: 5.6,
                step: 0.0,
            },
            GainSpan {
                min: 13.6,
                max: 68.6,
                step: 1.0,
            },
        ],
        pad: true,
        phantom: true,
        high_pass: Some(HighPassRange {
            min_hz: 20.0,
            max_hz: 400.0,
        }),
        pad_settle_ms: 100,
    };
    let report = EngineMessage::Host(Box::new(HostReport {
        clock: ClockReport::Running,
        fault: None,
        unadmitted: vec![],
        midi: InputReport::Off,
        osc: InputReport::Off,
        aes67: None,
        racks: vec![],
        redundancy: None,
        devices: None,
        vm: None,
        preamps: vec![
            PreampReport {
                target: stage,
                name: "Stage box 1 · In 3".into(),
                inputs: vec![IoChannel(2), IoChannel(9)],
                offer: offer.clone(),
                state: Some(values),
                owner: true,
                unconfirmed: vec![PreampValue::Pad(false), PreampValue::Gain(45.6)],
                phantom_differs: Some(true),
            },
            PreampReport {
                target: local,
                name: "Interface · In 1".into(),
                inputs: vec![],
                offer: PreampOffer {
                    gain: vec![],
                    pad: false,
                    phantom: true,
                    high_pass: None,
                    pad_settle_ms: 0,
                },
                state: None,
                owner: false,
                unconfirmed: vec![],
                phantom_differs: None,
            },
        ],
        compensation: Some(CompensationReport {
            offsets: vec![InputOffset {
                input: IoChannel(2),
                db: -6.0,
            }],
            late: 1,
            late_frames: 150,
            rejected: 3,
        }),
        renderers: Vec::new(),
        drivers: [
            DriverState::Off,
            DriverState::Changed,
            DriverState::Unusable("for macos-aarch64".into()),
            DriverState::Starting,
            DriverState::Running,
            DriverState::Stopped("a message of 70000 bytes".into()),
        ]
        .into_iter()
        .map(|state| DriverReport {
            name: "ah-dt".into(),
            title: "Allen & Heath DT".into(),
            version: "0.1.0".into(),
            bad_offers: match state {
                DriverState::Running => vec![BadOffer {
                    device: "DT168-0012".into(),
                    input: 3,
                    fault: OfferFault::Values,
                }],
                _ => vec![],
            },
            state,
            dropped: 2,
            off_offer: 1,
            starts: 3,
            settings: vec![ManifestSetting {
                key: "interface".into(),
                title: "Dante interface".into(),
            }],
        })
        .collect(),
        recovery: None,
        recall: None,
        surface: Vec::new(),
        plugins: None,
    }));
    round_trip(&report);
    assert_matches_schema(
        "engine-message",
        &cbor::encode(&report),
        "the preamp report",
    );
    assert_eq!(offer.gain_steps().len(), 57);
    assert_eq!(offer.nearest_gain(75.0).to_bits(), 68.6_f32.to_bits());
    assert_eq!(offer.nearest_gain(9.0).to_bits(), 5.6_f32.to_bits());
}

/// Plan section 04, "Offers": the host checks each offer before use. A
/// tiny step, an inverted range and a number that is not finite are
/// refused, and `gain_steps` ends for each of them with at most 512
/// values.
#[test]
fn a_bad_offer_is_refused_and_gain_steps_ends() {
    use lambda_protocol::{
        GainSpan, HighPassRange, MAX_GAIN_SPANS, MAX_GAIN_VALUES, OfferFault, PreampOffer,
    };

    let span = |min, max, step| GainSpan { min, max, step };
    let offer = |gain: Vec<GainSpan>| PreampOffer {
        gain,
        pad: true,
        phantom: true,
        high_pass: None,
        pad_settle_ms: 100,
    };
    let dt = offer(vec![span(5.0, 60.0, 1.0)]);
    assert_eq!(dt.check(), Ok(()));
    assert_eq!(offer(vec![span(0.0, 511.0, 1.0)]).check(), Ok(()));
    for (bad, fault) in [
        (offer(vec![span(0.0, 60.0, 1e-30)]), OfferFault::Values),
        (offer(vec![span(0.0, 512.0, 1.0)]), OfferFault::Values),
        (offer(vec![span(60.0, 5.0, 1.0)]), OfferFault::Order),
        (
            offer(vec![span(20.0, 60.0, 1.0), span(5.0, 10.0, 1.0)]),
            OfferFault::Order,
        ),
        (
            offer(vec![span(f32::NAN, 60.0, 1.0)]),
            OfferFault::NotFinite,
        ),
        (
            offer(vec![span(5.0, f32::INFINITY, 1.0)]),
            OfferFault::NotFinite,
        ),
        (
            offer(vec![span(f32::NEG_INFINITY, 5.0, 1.0)]),
            OfferFault::NotFinite,
        ),
        (offer(vec![span(5.0, 60.0, 0.0)]), OfferFault::Step),
        (offer(vec![span(5.0, 60.0, -1.0)]), OfferFault::Step),
        (
            offer(vec![span(0.0, 0.0, 0.0); MAX_GAIN_SPANS + 1]),
            OfferFault::Spans,
        ),
    ] {
        assert_eq!(bad.check(), Err(fault), "{:?}", bad.gain);
        assert!(bad.gain_steps().len() <= MAX_GAIN_VALUES, "{:?}", bad.gain);
    }
    let inverted_filter = PreampOffer {
        high_pass: Some(HighPassRange {
            min_hz: 400.0,
            max_hz: 20.0,
        }),
        ..dt.clone()
    };
    assert_eq!(inverted_filter.check(), Err(OfferFault::Order));
    let open_filter = PreampOffer {
        high_pass: Some(HighPassRange {
            min_hz: 20.0,
            max_hz: f32::NAN,
        }),
        ..dt
    };
    assert_eq!(open_filter.check(), Err(OfferFault::NotFinite));
}

// ------------------------------- alignment groups and compensation off

/// A show with alignment groups, an output in one, fixed latencies and an
/// uncompensated FX (also in a template and a preset); the group and
/// compensation edits and errors; a capabilities message with group
/// latencies; and the redundancy reason for a group latency: each
/// round-trips and matches the schema.
#[test]
fn alignment_groups_round_trip_and_match_the_schema() {
    use lambda_model::{AlignmentGroup, AlignmentGroupId, PresetBody, PresetFx, StripPreset};
    use lambda_protocol::GroupLatency;

    const HOUSE: AlignmentGroupId = AlignmentGroupId(Uuid::from_u128(0x91));
    let mut show = example_show();
    show.apply(&[
        Edit::AddAlignmentGroup(AlignmentGroup {
            id: HOUSE,
            name: "House".into(),
            fixed_us: Some(3_000),
        }),
        Edit::SetOutputGroup {
            output: IoChannel(0),
            group: Some(HOUSE),
        },
        Edit::SetGroupLatency {
            group: None,
            fixed_us: Some(1_500),
        },
        Edit::SetFxUncompensated {
            fx: COMP,
            uncompensated: true,
        },
    ])
    .unwrap();
    if let Some(Some(template)) = show.templates[0].inserts.first_mut() {
        template.uncompensated = true;
    }
    show.validate().unwrap();
    round_trip(&show);
    assert_matches_schema("show", &cbor::encode(&show), "a show with alignment groups");
    let strip = PresetBody::Strip(StripPreset {
        inserts: vec![Some(PresetFx::of(show.fx(COMP).unwrap()))],
        input: None,
        label: None,
    });
    round_trip(&strip);
    assert_matches_schema(
        "preset-body",
        &cbor::encode(&strip),
        "an uncompensated preset FX",
    );

    let edits = vec![
        Edit::AddAlignmentGroup(AlignmentGroup {
            id: HOUSE,
            name: "House".into(),
            fixed_us: None,
        }),
        Edit::RenameAlignmentGroup {
            group: HOUSE,
            name: "Monitors".into(),
        },
        Edit::RemoveAlignmentGroup(HOUSE),
        Edit::SetOutputGroup {
            output: IoChannel(2),
            group: Some(HOUSE),
        },
        Edit::SetOutputGroup {
            output: IoChannel(2),
            group: None,
        },
        Edit::SetGroupLatency {
            group: Some(HOUSE),
            fixed_us: Some(2_000),
        },
        Edit::SetGroupLatency {
            group: Some(HOUSE),
            fixed_us: None,
        },
        Edit::SetGroupLatency {
            group: None,
            fixed_us: Some(2_000),
        },
        Edit::SetGroupLatency {
            group: None,
            fixed_us: None,
        },
        Edit::SetFxUncompensated {
            fx: COMP,
            uncompensated: false,
        },
    ];
    for edit in &edits {
        round_trip(edit);
    }
    assert_matches_schema("[* edit]", &cbor::encode(&edits), "alignment edits");
    let errors = vec![
        ModelError::TooManyAlignmentGroups(17),
        ModelError::FixedLatency(100_001),
        ModelError::NotPatched(IoChannel(9)),
        ModelError::NotFound(ObjectRef::AlignmentGroup(HOUSE)),
    ];
    for error in &errors {
        round_trip(error);
    }
    assert_matches_schema(
        "[* model-error]",
        &cbor::encode(&errors),
        "alignment errors",
    );

    let groups = vec![
        GroupLatency {
            group: None,
            latency: 136,
            fixed: None,
            over: false,
        },
        GroupLatency {
            group: Some(HOUSE),
            latency: 136,
            fixed: Some(96),
            over: true,
        },
    ];
    for group in &groups {
        round_trip(group);
    }
    assert_matches_schema(
        "[* group-latency]",
        &cbor::encode(&groups),
        "group latencies",
    );
    let reasons = vec![
        NotReady::GroupLatency {
            group: Some(HOUSE),
            control: 136,
            own: 64,
        },
        NotReady::GroupLatency {
            group: None,
            control: 136,
            own: 0,
        },
    ];
    for reason in &reasons {
        round_trip(reason);
    }
    assert_matches_schema(
        "[* not-ready]",
        &cbor::encode(&reasons),
        "group latency reasons",
    );
}

/// A show with a bus in each surround format, a channel position and a
/// send's own position and LFE level, and `SetBusFormat` (edit 113),
/// round-trip and match the schema; a format code that no format has does
/// not decode.
#[test]
fn bus_formats_round_trip_and_match_the_schema() {
    use lambda_model::{BusFormat, Position};
    let mut show = example_show();
    show.patch.outputs.clear();
    show.channels[0].position = Position {
        azimuth: -110.0,
        elevation: 30.0,
        divergence: 25.0,
        centre: 0.0,
        spread: 45.0,
    };
    show.apply(&[Edit::SetBusFormat {
        bus: MAIN,
        format: BusFormat::Surround714,
    }])
    .unwrap();
    show.channels[0].sends[0].position.azimuth = 135.0;
    show.channels[0].sends[0].lfe_db = -6.0;
    show.validate().unwrap();
    round_trip(&show);
    assert_matches_schema("show", &cbor::encode(&show), "a 7.1.4 show");
    let edits: Vec<Edit> = BusFormat::ALL
        .map(|format| Edit::SetBusFormat { bus: MAIN, format })
        .to_vec();
    for edit in &edits {
        round_trip(edit);
    }
    assert_matches_schema("[* edit]", &cbor::encode(&edits), "SetBusFormat edits");
    let mut bytes = cbor::encode(&edits[3]);
    assert_eq!(bytes.last(), Some(&6), "5.1 is 6");
    if let Some(code) = bytes.last_mut() {
        *code = 4;
    }
    assert!(cbor::decode::<Edit>(&bytes).is_err());
}

/// Object renderers (plan E2): a show with renderers (IPv4 and IPv6) and
/// channel objects, the four edits, a channel param of the distance and
/// the capability and host report keys match the schema. A show without
/// renderers has neither new key.
#[test]
fn renderer_messages_round_trip_and_match_the_schema() {
    use lambda_model::{ChannelObject, Renderer, RendererId, RendererProtocol};
    use std::net::{IpAddr, Ipv6Addr};
    let plain = cbor::encode(&example_show());
    let room = RendererId(Uuid::from_u128(0xe1));
    let renderer = |id, address| Renderer {
        id,
        name: "Room".into(),
        protocol: RendererProtocol::AdmOsc,
        address,
        port: NonZeroU16::new(4001).unwrap(),
    };
    let mut show = example_show();
    let near = ChannelObject {
        distance: 0.25,
        ..ChannelObject::new(room, NonZeroU16::new(2).unwrap())
    };
    let edits = vec![
        Edit::AddRenderer(renderer(room, IpAddr::V4(Ipv4Addr::new(192, 0, 2, 10)))),
        Edit::AddRenderer(renderer(
            RendererId(Uuid::from_u128(0xe2)),
            IpAddr::V6(Ipv6Addr::LOCALHOST),
        )),
        Edit::SetChannelObject {
            channel: KICK,
            object: Some(ChannelObject::new(room, NonZeroU16::new(1).unwrap())),
        },
        Edit::SetChannelObject {
            channel: VOX,
            object: Some(near),
        },
    ];
    show.apply(&edits).unwrap();
    round_trip(&show);
    let bytes = cbor::encode(&show);
    assert_matches_schema("show", &bytes, "a show with renderers");
    assert!(bytes.len() > plain.len());

    let more = vec![
        Edit::SetRenderer(renderer(room, IpAddr::V4(Ipv4Addr::LOCALHOST))),
        Edit::SetChannelObject {
            channel: KICK,
            object: None,
        },
        Edit::RemoveRenderer(room),
    ];
    let all: Vec<Edit> = edits.into_iter().chain(more).collect();
    for edit in &all {
        round_trip(edit);
    }
    assert_matches_schema("[* edit]", &cbor::encode(&all), "renderer edits");
    let distance = ParamSet {
        target: ParamRef::Channel(VOX, ChannelParam::Distance),
        value: ParamValue::Number(0.5),
        ramp: Ramp::from_ms(500),
    };
    round_trip(&distance);
    assert_matches_schema("param-set", &cbor::encode(&distance), "a distance set");
}

/// The link ping, the autosave requests and answer, the show recovery of
/// the host report with its dismissal, and the plug-in reasons of a
/// follower round-trip and match the schema.
#[test]
fn recovery_autosaves_ping_and_plugin_reasons_match_the_schema() {
    use lambda_protocol::{AutosaveEntry, ShowRecovery};
    round_trip(&ClientMessage::Ping);
    assert_matches_schema(
        "client-message",
        &cbor::encode(&ClientMessage::Ping),
        "Ping",
    );
    round_trip(&EngineMessage::Pong);
    assert_matches_schema(
        "engine-message",
        &cbor::encode(&EngineMessage::Pong),
        "Pong",
    );
    for request in [
        Request::Show(ShowRequest::Autosaves),
        Request::Show(ShowRequest::LoadAutosave(StateHash([7; 32]))),
        Request::Host(HostRequest::DismissRecovery),
    ] {
        let message = ClientMessage::Request(RequestId(5), request);
        round_trip(&message);
        assert_matches_schema(
            "client-message",
            &cbor::encode(&message),
            "autosave request",
        );
    }
    let autosaves = EngineMessage::Response(
        RequestId(5),
        Box::new(Response::Autosaves(vec![AutosaveEntry {
            generation: 1,
            name: "Main".into(),
            saved: 1_764_000_000,
            hash: StateHash([7; 32]),
        }])),
    );
    round_trip(&autosaves);
    assert_matches_schema("engine-message", &cbor::encode(&autosaves), "Autosaves");
    let gone = EngineMessage::Response(
        RequestId(6),
        Box::new(Response::Failed(Failure::AutosaveGone)),
    );
    assert_matches_schema("engine-message", &cbor::encode(&gone), "AutosaveGone");
    for (generation, lost_scenes) in [
        (Some(1), Vec::new()),
        (None, vec![lambda_model::SceneId(Uuid::from_u128(5))]),
    ] {
        let recovery = ShowRecovery {
            reason: "not a show document: unknown value".into(),
            moved: vec!["/data/shows/damaged/running-1764000000.show".into()],
            generation,
            lost_scenes,
        };
        round_trip(&recovery);
        assert_matches_schema("show-recovery", &cbor::encode(&recovery), "show recovery");
    }
    let reasons = vec![
        NotReady::PluginMissing("Verb".into()),
        NotReady::PluginFallback("Eq".into()),
        NotReady::PluginVersion {
            name: "Comp".into(),
            control: "2.0".into(),
            own: "2.1".into(),
        },
        NotReady::PluginOnlyHere("Gate".into()),
    ];
    for reason in &reasons {
        round_trip(reason);
    }
    assert_matches_schema("[* not-ready]", &cbor::encode(&reasons), "plug-in reasons");
}

/// Client access, the paired-client requests and their answers round-trip
/// and match the schema.
#[test]
fn client_access_messages_match_the_schema() {
    use lambda_protocol::{Access, ClientsRequest, PairedClient, PairedId, PairingOffer};
    let mix = Access::Mix(vec![MAIN]);
    let mut messages = vec![EngineMessage::Access(mix.clone())];
    for access in [Access::Full, Access::View] {
        messages.push(EngineMessage::Access(access));
    }
    let answers = [
        Response::Clients(vec![PairedClient {
            id: PairedId(7),
            name: "Drum IEM".into(),
            access: mix.clone(),
            sessions: 1,
            seen: Some(30),
        }]),
        Response::PairingCode(PairingOffer {
            code: "123456".into(),
            seconds: 300,
            access: Access::View,
        }),
        Response::Failed(Failure::ViewOnly),
        Response::Failed(Failure::MixOnly),
    ];
    messages.extend(
        answers
            .into_iter()
            .map(|answer| EngineMessage::Response(RequestId(3), Box::new(answer))),
    );
    for message in &messages {
        round_trip(message);
    }
    assert_matches_schema(
        "[* engine-message]",
        &cbor::encode(&messages),
        "access answers",
    );
    let requests: Vec<ClientMessage> = [
        ClientsRequest::List,
        ClientsRequest::Pair(mix.clone()),
        ClientsRequest::SetAccess {
            client: PairedId(7),
            access: Access::View,
        },
        ClientsRequest::Revoke(PairedId(7)),
    ]
    .into_iter()
    .map(|request| {
        ClientMessage::Request(RequestId(3), Request::Host(HostRequest::Clients(request)))
    })
    .collect();
    for request in &requests {
        round_trip(request);
    }
    assert_matches_schema(
        "[* client-message]",
        &cbor::encode(&requests),
        "clients requests",
    );
}

/// Every recorder request and a full recorder state round-trip and match
/// the schema.
#[test]
fn recorder_requests_and_state_match_the_schema() {
    use lambda_protocol::{
        Player, RecorderRequest, RecorderState, Recording, RecordingFile, SampleFormat,
    };
    for request in [
        RecorderRequest::Record {
            tracks: 2,
            format: SampleFormat::Int24,
        },
        RecorderRequest::Stop,
        RecorderRequest::Load(Some("take-001.wav".into())),
        RecorderRequest::Load(None),
        RecorderRequest::Play,
        RecorderRequest::Pause,
        RecorderRequest::Locate(48_000),
        RecorderRequest::Loop(true),
        RecorderRequest::Refresh,
        RecorderRequest::Download {
            name: "take-001.wav".into(),
            offset: 65_536,
        },
        RecorderRequest::Upload {
            name: "walk-in.wav".into(),
            chunk: lambda_protocol::Chunk {
                offset: 0,
                total: 4,
                data: vec![1, 2, 3, 4],
            },
        },
        RecorderRequest::Delete("take-001.wav".into()),
        RecorderRequest::Rename {
            from: "take-001.wav".into(),
            to: "soundcheck.wav".into(),
        },
    ] {
        let message =
            ClientMessage::Request(RequestId(6), Request::Host(HostRequest::Recorder(request)));
        round_trip(&message);
        assert_matches_schema(
            "client-message",
            &cbor::encode(&message),
            "recorder request",
        );
    }
    let file = RecordingFile {
        name: "take-001.wav".into(),
        tracks: 2,
        rate: 48_000,
        format: SampleFormat::Float32,
        frames: 96_000,
        bytes: 768_080,
        lost: 480,
        kind: lambda_protocol::FileKind::Flac,
    };
    let full = RecorderState {
        tracks: 64,
        players: 64,
        recording: Some(Recording {
            file: Some("take-002.wav".into()),
            tracks: 2,
            format: SampleFormat::Int24,
            frames: 4800,
            dropped: 0,
            levels: vec![0.5, 0.25],
        }),
        player: Some(Player {
            file: file.name.clone(),
            tracks: 2,
            frames: file.frames,
            position: 1200,
            playing: true,
            looping: false,
            underruns: 0,
            levels: vec![0.1, 0.0],
        }),
        files: vec![file],
        free_bytes: Some(1 << 40),
        notice: Some("The disk has less than 1 GiB free".into()),
        gaps: vec![lambda_protocol::RecordingGap {
            stopped: "take-002.wav".into(),
            resumed: Some("take-002-2.wav".into()),
            millis: 2_400,
        }],
    };
    let chunk = EngineMessage::Response(
        RequestId(6),
        Box::new(Response::RecordingChunk(lambda_protocol::Chunk {
            offset: 0,
            total: 768_080,
            data: vec![0; 16],
        })),
    );
    round_trip(&chunk);
    assert_matches_schema("engine-message", &cbor::encode(&chunk), "recording chunk");
    for state in [full, RecorderState::default()] {
        let message = EngineMessage::Recorder(Box::new(state));
        round_trip(&message);
        assert_matches_schema("engine-message", &cbor::encode(&message), "recorder state");
    }
}

/// Cue B, solo in place, the cue output delay, the external input and
/// input priority match the schema, and Cue A keeps the encoding of a
/// show before Cue B: `[1]` for its output and `[19, source]` for its idle
/// source, with no new key.
#[test]
fn the_second_cue_bus_matches_the_schema_and_cue_a_keeps_its_encoding() {
    let mut show = example_show();
    let before = cbor::encode(&show);
    assert_eq!(
        cbor::encode(&lambda_model::OutputSource::Cue(CueId::A)),
        [0x81, 0x01]
    );
    let idle = Edit::SetCueSource(lambda_model::CueSource::Silent, CueId::A);
    assert_eq!(cbor::encode(&idle), [0x82, 0x13, 0x81, 0x00]);
    assert_eq!(
        cbor::decode::<lambda_model::Show>(&before),
        Ok(show.clone())
    );
    show.cue_b = lambda_model::CueBus {
        idle: lambda_model::CueSource::Bus(MAIN),
        delay_ms: 120.0,
        external: Some(IoChannel(4)),
        external_db: -6.0,
        external_on: true,
        solo_in_place: true,
        input_priority: true,
        ..lambda_model::CueBus::default()
    };
    show.channels[0].solo_b = lambda_model::Solo::Pfl;
    show.channels[0].solo_safe = true;
    show.buses[0].solo_b = lambda_model::Solo::Afl;
    show.patch.outputs.push(lambda_model::OutputPatch::new(
        lambda_model::OutputSource::Cue(CueId::B),
        IoChannel(30),
    ));
    show.validate().expect("a valid show with Cue B");
    round_trip(&show);
    assert_matches_schema("show", &cbor::encode(&show), "a show with Cue B");

    let strip = StripRef::Channel(KICK);
    let sets: Vec<ParamSet> = [
        (
            ParamRef::SoloB(strip),
            ParamValue::Solo(lambda_model::Solo::Pfl),
        ),
        (ParamRef::CueLevelB, ParamValue::Number(-3.0)),
        (ParamRef::CueB(CueParam::Delay), ParamValue::Number(500.0)),
        (
            ParamRef::Cue(CueParam::ExternalLevel),
            ParamValue::Number(-10.0),
        ),
        (
            ParamRef::CueB(CueParam::ExternalOn),
            ParamValue::Switch(true),
        ),
        (
            ParamRef::CueB(CueParam::SoloInPlace),
            ParamValue::Switch(true),
        ),
        (
            ParamRef::Cue(CueParam::InputPriority),
            ParamValue::Switch(true),
        ),
    ]
    .map(|(target, value)| ParamSet {
        target,
        value,
        ramp: None,
    })
    .into();
    let edits = vec![
        Edit::SetCueSource(lambda_model::CueSource::Bus(MAIN), CueId::B),
        Edit::SetSoloMode(lambda_model::SoloMode::Exclusive, CueId::B),
        Edit::SetCueExternal {
            cue: CueId::B,
            input: Some(IoChannel(2)),
        },
        Edit::SetCueExternal {
            cue: CueId::A,
            input: None,
        },
        Edit::SetSoloSafe {
            channel: KICK,
            safe: true,
        },
    ];
    let changes = vec![Change::Edits(edits), Change::Sets(sets)];
    round_trip(&changes);
    assert_matches_schema("[* change]", &cbor::encode(&changes), "cue changes");
    let subscribe = ClientMessage::Request(
        RequestId(9),
        Request::Subscribe(Subscribe {
            cue: true,
            cue_bus: CueId::B,
            ..Subscribe::default()
        }),
    );
    round_trip(&subscribe);
    assert_matches_schema(
        "client-message",
        &cbor::encode(&subscribe),
        "Subscribe Cue B",
    );
    let held = ModelError::SoloInPlaceHeld(CueId::B);
    round_trip(&held);
    assert_matches_schema("model-error", &cbor::encode(&held), "SoloInPlaceHeld");
}

/// A recall state with one of each part, as an engine stores it.
fn recall_state() -> lambda_protocol::RecallState {
    lambda_protocol::RecallState {
        ends: vec![lambda_protocol::PendingEnd {
            scene: Some(lambda_model::SceneId(uuid::Uuid::from_u128(0x5c))),
            left_ms: 4_000,
            sets: vec![ParamSet {
                target: ParamRef::FxBypass(COMP),
                value: ParamValue::Switch(true),
                ramp: None,
            }],
        }],
        glides: vec![lambda_protocol::GlideState {
            strip: StripRef::Channel(KICK),
            from_db: Some(-10.0),
            hold: Some(false),
            elapsed_ms: 6_000,
            length_ms: 10_000,
        }],
        undo: Some(lambda_protocol::UndoRecord {
            values: vec![lambda_model::Setting {
                target: ParamRef::FxBypass(COMP),
                value: ParamValue::Switch(true),
            }],
            preamps: vec![],
            names: vec![],
            members: vec![],
            pointers: lambda_model::ScenePointers::default(),
            ramp: lambda_model::Ramp::from_ms(10_000).unwrap(),
        }),
        ramps: vec![lambda_protocol::RampState {
            target: ParamRef::Channel(KICK, ChannelParam::Fader),
            from: f32::NEG_INFINITY,
            to: -10.0,
            elapsed_ms: 6_000,
            length_ms: 10_000,
        }],
    }
}

/// The bytes of a recall state, which a delta names by reference, match
/// `recall-state`.
#[test]
fn a_recall_state_matches_the_schema() {
    assert_matches_schema(
        "recall-state",
        &cbor::encode(&recall_state()),
        "recall state",
    );
}

#[test]
fn chunk_limits_agree_with_the_schema() {
    let words = SCHEMA
        .replace(';', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    for (name, bytes) in [
        ("MAX_SHOW_BYTES", lambda_protocol::MAX_SHOW_BYTES),
        ("MAX_INSTALLER_BYTES", lambda_protocol::MAX_INSTALLER_BYTES),
        (
            "MAX_PLUGIN_STATE_BYTES",
            lambda_model::MAX_PLUGIN_STATE_BYTES as u64,
        ),
    ] {
        assert!(
            words.contains(&format!("{name} = {bytes},"))
                || words.contains(&format!("{name} = {bytes} ")),
            "{name}"
        );
    }
    assert!(words.contains(&format!("bstr .size (0..{})", lambda_protocol::MAX_CHUNK)));
}

/// Feed the same fixtures to the WebAssembly build in the web test suite.
#[test]
#[ignore = "run by tools/console-wasm.sh --test"]
fn export_console_fixtures() {
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../web/src/wasm");
    let save = |name: &str, bytes: &[u8]| std::fs::write(dir.join(name), bytes).unwrap();
    save("clients.cbor", &cbor::encode(&client_messages()));
    save("engines.cbor", &cbor::encode(&engine_messages()));
    save("show.cbor", &cbor::encode(&example_show()));
    let mut large = example_show();
    for n in large.channels.len() + 1..=64 {
        large.channels.push(lambda_model::Channel::new(
            lambda_model::ChannelId(Uuid::from_u128(0xf000 + n as u128)),
            format!("Input {n}"),
            lambda_model::Width::Mono,
        ));
    }
    large.validate().unwrap();
    save("bank.cbor", &cbor::encode(&large));
    for message in engine_messages() {
        match &message {
            EngineMessage::Hello(_) => save("hello.cbor", &cbor::encode(&message)),
            EngineMessage::Host(report) if report.fault.is_some() => {
                save("fault.cbor", &cbor::encode(&message));
            }
            _ => {}
        }
    }
    let mut show = wire_show();
    show.channels[0].fader_db = -6.;
    let changed = EngineMessage::Delta(Delta {
        revision: Revision(45),
        change: Change::Show(Box::new(show)),
        recall: None,
    });
    save("replace.cbor", &cbor::encode(&changed));
    let snapshot = Response::Subscribed(Subscribed {
        revision: Revision(44),
        snapshot: Some(Box::new(wire_show())),
        recall: None,
    });
    save(
        "snapshot.cbor",
        &cbor::encode(&EngineMessage::Response(RequestId(1), Box::new(snapshot))),
    );
    save(
        "view.cbor",
        &cbor::encode(&EngineMessage::Access(lambda_protocol::Access::View)),
    );
    save(
        "stale.cbor",
        &cbor::encode(&EngineMessage::Response(
            RequestId(3),
            Box::new(Response::Stale(Revision(44))),
        )),
    );
}
