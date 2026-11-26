//! Lambda control messages and their CBOR encoding.
//!
//! The same messages travel in-process, over WebSocket to a PC engine, and
//! over WebSocket to a Qubit role. A client sends [`ClientMessage`]s; an
//! engine sends [`EngineMessage`]s. A client starts with a hello; the
//! engine refuses an unknown major version. Every request carries a
//! [`RequestId`] that its [`Response`] echoes.
//!
//! Encode with [`lambda_model::cbor::encode`] and decode with
//! [`lambda_model::cbor::decode`]. `spec/protocol.cddl` is the schema. No
//! transport.

mod access;
mod aes67;
mod capabilities;
mod editor;
mod hello;
mod host;
mod loudness;
mod message;
mod plugin;
mod preamp;
mod preset;
mod recorder;
mod request;
mod response;
mod stream;

pub use access::{Access, ClientsRequest, MAX_MIX_BUSES, PairedClient, PairedId, PairingOffer};
pub use aes67::{
    Aes67Report, Aes67Telemetry, ClockIdentity, FoundStream, PtpState, RefClock, StreamCounters,
    StreamEncoding, StreamReport, StreamState,
};
pub use capabilities::{
    Aes67Support, Backend, BackendKind, Budget, BudgetBasis, Capabilities, DEFAULT_BUS_FORMATS,
    DEFAULT_CHANNEL_DELAY_MS, DspLoad, EngineKind, FxSupport, GroupLatency, KeyLag, MeterSupport,
};
pub use editor::{
    EditorButton, EditorInput, EditorMode, MAX_PICTURE_BYTES, Picture, PictureRect, PictureWindow,
};
pub use hello::{
    ClientHello, ClientToken, EngineHello, EngineId, PRERELEASE_BUILD, PROTOCOL_VERSION,
    ProtocolVersion, Refusal, RefusalReason, RunId,
};
pub use host::{
    ClockReport, ExtraDevice, HostFault, HostReport, HostSettings, InputReport, MAX_EXTENDERS,
    NotReady, PluginLimits, ProtectSide, ProtectionLimit, RackFloor, RecButton, RecallFault,
    RedundancyReport, RedundancyState, RendererReport, ShowRecovery, StoredCost, SurfaceSettings,
    SurfaceState, SurfaceUnit, VmReport, VmState,
};
pub use lambda_model::MeterTap;
pub use loudness::{
    GONIOMETER_PAIRS, Goniometer, LoudnessAction, LoudnessMeter, LoudnessRequest, LoudnessSupport,
};
pub use message::{ClientMessage, EngineMessage, MAX_MESSAGE_BYTES};
pub use plugin::{
    CostKind, EditorState, NoRuntime, ParamText, PluginCostLine, PluginLive, PluginParam,
    PluginRequest, RackFault, RackReport, RackState, RackTime, RuntimeKind, StateRefusal,
};
pub use preamp::{
    BadOffer, CompensationReport, DriverReport, DriverSettings, DriverState, DriverValue, GainSpan,
    HighPassRange, InputOffset, MAX_GAIN_SPANS, MAX_GAIN_VALUES, ManifestSetting, OfferFault,
    PackageHash, PreampOffer, PreampReport,
};
pub use preset::{
    MAX_PRESET_FILE_BYTES, MAX_PRESET_PAGE, PresetEntry, PresetFilter, PresetPage, PresetRequest,
};
pub use recorder::{
    FileKind, Player, RECORDER_RESERVE_BYTES, RecorderRequest, RecorderState, Recording,
    RecordingFile, RecordingGap, SampleFormat,
};
pub use request::{
    Chunk, GoGuard, HostChange, HostEffect, HostRequest, MAX_CHUNK, MAX_INSTALLER_BYTES,
    MAX_SHOW_BYTES, PeerRequest, PeerStatus, RackPlatform, Request, RequestId, SceneCapture,
    SceneRequest, ScreenRequest, ShowRequest, StateMode, Subscribe, Transaction, VmRequest,
    go_scene, guarded_go,
};
pub use response::{
    Accepted, AutosaveEntry, Failure, Limit, Reason, Rejected, Response, Revision, ShowEntry,
    Subscribed,
};
pub use stream::{
    CLIENT_SPECTRA, Delta, DspTime, FxMeter, FxMeters, FxReduction, FxSide, GlideState, MeterFrame,
    PendingEnd, RampState, RecallState, SPECTRUM_BANDS, Spectrum, SpectrumTap, StripMeters,
    TapLimit, Telemetry, TunnelCounters, UndoRecord, spectrum_band_hz,
};
