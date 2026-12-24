import type { DisplayScale } from "@/lib/tokens";

export type ScreenId =
  | "mixer"
  | "strip"
  | "meters"
  | "patch"
  | "scenes"
  | "recorder"
  | "setup"
  | "network"
  | "connect";

export type StripKind = "channel" | "bus";
export type BusKind = "main" | "aux" | "group" | "fx" | "matrix";
export type Width = "mono" | "stereo";
export type CueId = "A" | "B";
export type SoloKeyMode = "pfl" | "afl";
export type FxKind =
  | "peq"
  | "geq"
  | "gate"
  | "comp"
  | "multiband"
  | "deesser"
  | "reverb"
  | "delay"
  | "chorus"
  | "limiter"
  | "plugin";

export type FxState = "ready" | "bypassed" | "disabled" | "placeholder" | "missing";

export interface EqBand {
  enabled: boolean;
  shape: "hpf" | "low-shelf" | "bell" | "high-shelf" | "lpf";
  freqHz: number;
  gainDb: number;
  q: number;
}

export interface DynamicsParams {
  thresholdDb: number;
  ratio: number;
  attackMs: number;
  releaseMs: number;
  makeupDb: number;
  kneeDb: number;
  mixPct: number;
}

export interface FxInstance {
  id: string;
  kind: FxKind;
  name: string;
  vendor?: string;
  state: FxState;
  bypassed: boolean;
  disabled: boolean;
  uncompensated: boolean;
  latencySamples: number;
  eqBands?: EqBand[];
  dynamics?: DynamicsParams;
  mixPct?: number;
  decaySec?: number;
  delayMs?: number;
  editorOpen?: boolean;
}

export interface PreampState {
  targetName: string;
  driverTitle: string;
  online: boolean;
  readOnly: boolean;
  sharedChannels: number;
  showGainDb: number;
  deviceGainDb: number;
  minGainDb: number;
  maxGainDb: number;
  stepDb: number;
  pad: boolean;
  showPhantom48v: boolean;
  devicePhantom48v: boolean;
  hpfOn: boolean;
  hpfHz: number;
}

export interface BusSend {
  busId: string;
  levelDb: number;
  pan: number;
  on: boolean;
  tap: "pre" | "post";
}

export interface Strip {
  id: string;
  index: number;
  kind: StripKind;
  busKind?: BusKind;
  name: string;
  color: string;
  width: Width;
  inputLabel: string;
  outputLabel?: string;
  sourceSide: "A" | "B";
  trimDb: number;
  polarity: boolean;
  delayMs: number;
  faderDb: number;
  pan: number;
  mute: boolean;
  soloA: "off" | "pfl" | "afl";
  soloB: "off" | "pfl" | "afl";
  soloSafe: boolean;
  preamp?: PreampState;
  /** 8 insert positions (`STRIP_INSERTS = 8`). */
  inserts: (FxInstance | null)[];
  sends: BusSend[];
  dcaIds: string[];
  muteGroupIds: string[];
  automixGroupId?: string;
  canSend?: boolean;
  rejectedReason?: string;
}

export type StripPreset = Pick<Strip, "kind" | "trimDb" | "polarity" | "delayMs" | "pan"> & {
  inserts: (Omit<FxInstance, "id" | "editorOpen"> | null)[];
};

export interface DcaGroup {
  id: string;
  name: string;
  color: string;
  faderDb: number;
  mute: boolean;
  memberIds: string[];
}

export interface MuteGroup {
  id: string;
  name: string;
  active: boolean;
  memberIds: string[];
}

export interface MixerLayer {
  id: string;
  letter: string;
  stripIds: (string | null)[];
}

export interface SceneItem {
  id: string;
  number: number;
  name: string;
  notes: string;
  rampMs: number;
  locked: boolean;
  storedGroups: ("Input" | "Inserts" | "Fader" | "Mute" | "Sends" | "Groups")[];
  recalledGroups: ("Input" | "Inserts" | "Fader" | "Mute" | "Sends" | "Groups")[];
}

export interface SoftKey {
  id: string;
  label: string;
  action: "mute-group" | "dca-spill" | "tap-tempo" | "talkback" | "clear-solo" | "scene-go";
  targetId?: string;
  active?: boolean;
}

export interface PatchRoute {
  id: string;
  inputCh: number;
  inputLabel: string;
  stripId: string;
  side: "A" | "B";
}

export interface OutputRoute {
  id: string;
  outputCh: number;
  outputLabel: string;
  sourceName: string;
  sourceKind: "bus" | "cue" | "direct" | "tie";
  groupName: string;
  fixedLatencyUs: number | null;
}

export interface RecorderTrack {
  id: number;
  name: string;
  armed: boolean;
  sourceLabel: string;
}

export interface CueBusState {
  levelDb: number;
  dim: boolean;
  dimDb: number;
  pflTrimDb: number;
  mono: boolean;
  exclusiveSolo: boolean;
  sipArmed: boolean;
  inputPriority: boolean;
  outputDelayMs: number;
  idleSource: string;
}

export interface SafetyStates {
  sipCue: CueId | null;
  generatorOn: boolean;
  generatorKind: "sine" | "pink" | "white";
  generatorDb: number;
  talkbackOn: boolean;
  talkbackLatched: boolean;
  soundcheckOn: boolean;
  recording: boolean;
  recordingSeconds: number;
}

/** DSP time per block against the admission budget, in nanoseconds. */
export interface DspUse {
  usedNs: number;
  budgetNs: number;
}

export interface EngineStatus {
  mode: "demo" | "live";
  connection: "connected" | "connecting" | "disconnected";
  engineName: string;
  address: string;
  sampleRateHz: 48000 | 96000;
  blockFrames: number;
  latencyMs: number;
  /** Simulated, for the demo only. */
  dspLoadPct: number;
  /** The schedule bound of the running plan; null: not known. */
  runningLoad: DspUse | null;
  /** What the show needs when the DSP budget keeps it from running; null: it does not. */
  refusedLoad: DspUse | null;
  budgetBasis: "measured" | "estimate";
  access: "full" | "mix" | "view";
  faultBanner: string | null;
}

export type ActiveOverlay =
  | { kind: "none" }
  | { kind: "preamp"; stripId: string }
  | { kind: "monitor" }
  | { kind: "layer-slot"; layerId: string; column: number }
  | { kind: "recording"; action: "start" | "stop" }
  | { kind: "remove-insert"; stripId: string; slotIndex: number; fxId: string }
  | { kind: "screen" }
  | { kind: "fx-picker"; stripId: string; slotIndex: number }
  | { kind: "strip-settings"; stripId: string }
  | { kind: "add-channels" }
  | { kind: "add-bus" }
  | { kind: "generator" }
  | { kind: "talkback" }
  | { kind: "lock-pin" }
  | {
      kind: "numpad";
      allowOff?: boolean;
      step?: number;
      title: string;
      unit: "dB" | "Hz" | "ms" | "pan" | "%" | "Q" | ":1";
      min: number;
      max: number;
      current: number;
      onCommit: (value: number) => void;
    };

export interface ShowState {
  name: string;
  revision: number;
  strips: Strip[];
  dcas: DcaGroup[];
  muteGroups: MuteGroup[];
  layers: MixerLayer[];
  layerSize: 8 | 12 | 16;
  activeLayerIndex: number;
  page: number;
  editLayers: boolean;
  selectedStripId: string;
  selectedStripIds: string[];
  selectedInsertIndex: number;
  activeMixBusId: string | null;
  activeDcaSpillId: string | null;
  preSpillLayerIndex: number;
  cueBus: CueId;
  soloKeyMode: SoloKeyMode;
  cueA: CueBusState;
  cueB: CueBusState;
  scenes: SceneItem[];
  currentSceneId: string;
  nextSceneId: string;
  canUndoRecall: boolean;
  goPending: boolean;
  softKeys: SoftKey[];
  patchInputs: PatchRoute[];
  patchOutputs: OutputRoute[];
  recorderTracks: RecorderTrack[];
  safety: SafetyStates;
  engine: EngineStatus;
  displayScale: DisplayScale;
  pendingScaleRevert: { previous: DisplayScale; secondsLeft: number } | null;
  screenLocked: boolean;
  touchKeyboardEnabled: boolean;
  touchKeyboardTarget: { label: string; value: string; onCommit: (v: string) => void } | null;
  clipboard: { sourceName: string; data: StripPreset } | null;
  activeVerb: "copy" | "paste" | "reset" | null;
  hintToast: string | null;
  overlay: ActiveOverlay;
}
