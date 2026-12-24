import type { EqBand, FxInstance, ShowState, Strip } from "@/engine/types";

function makeDefaultEq(seed: number): EqBand[] {
  return [
    { enabled: true, shape: "hpf", freqHz: seed % 3 === 0 ? 42 : 95, gainDb: 0, q: 0.7 },
    { enabled: true, shape: "low-shelf", freqHz: 110, gainDb: seed % 2 === 0 ? 2.2 : -1.8, q: 0.8 },
    { enabled: true, shape: "bell", freqHz: 260, gainDb: -2.6, q: 1.8 },
    { enabled: true, shape: "bell", freqHz: 850, gainDb: seed % 3 === 1 ? -1.9 : 1.4, q: 1.4 },
    { enabled: true, shape: "bell", freqHz: 2400, gainDb: 2.1, q: 1.5 },
    { enabled: true, shape: "bell", freqHz: 4800, gainDb: seed % 2 === 0 ? 1.8 : -0.8, q: 2.0 },
    { enabled: true, shape: "high-shelf", freqHz: 9500, gainDb: 1.6, q: 0.7 },
    { enabled: false, shape: "lpf", freqHz: 18000, gainDb: 0, q: 0.7 },
  ];
}

function makeStandardInserts(stripId: string, idx: number): (FxInstance | null)[] {
  const slots: (FxInstance | null)[] = [null, null, null, null, null, null, null, null];
  slots[0] = {
    id: `${stripId}-gate`,
    kind: "gate",
    name: "Gate",
    state: idx % 3 === 2 ? "bypassed" : "ready",
    bypassed: idx % 3 === 2,
    disabled: false,
    uncompensated: false,
    latencySamples: 0,
    dynamics: { thresholdDb: -38, ratio: 4, attackMs: 1.2, releaseMs: 140, makeupDb: 0, kneeDb: 2, mixPct: 100 },
  };
  slots[1] = {
    id: `${stripId}-peq`,
    kind: "peq",
    name: "8-Band PEQ",
    state: "ready",
    bypassed: false,
    disabled: false,
    uncompensated: false,
    latencySamples: 0,
    eqBands: makeDefaultEq(idx),
  };
  slots[2] = {
    id: `${stripId}-comp`,
    kind: "comp",
    name: "Opto Comp",
    state: "ready",
    bypassed: false,
    disabled: false,
    uncompensated: false,
    latencySamples: 0,
    dynamics: { thresholdDb: -18, ratio: 3.5, attackMs: 8, releaseMs: 95, makeupDb: 2.5, kneeDb: 4, mixPct: 100 },
  };
  if (idx === 0 || idx === 4 || idx === 8) {
    slots[3] = {
      id: `${stripId}-vst`,
      kind: "plugin",
      name: idx === 8 ? "Pro-Q 4" : idx === 4 ? "1176 Rev E" : "SSL G-Bus",
      vendor: idx === 8 ? "FabFilter" : "Universal Audio",
      state: "ready",
      bypassed: false,
      disabled: false,
      uncompensated: false,
      latencySamples: 64,
      editorOpen: false,
    };
  }
  return slots;
}

const CHANNEL_DEFS: Array<{
  name: string;
  color: string;
  width: "mono" | "stereo";
  faderDb: number;
  pan: number;
  dcaIds: string[];
  muteGroupIds: string[];
  preampGain?: number;
  phantom?: boolean;
  phantomDiffers?: boolean;
}> = [
  { name: "Kick In", color: "amber", width: "mono", faderDb: -1.5, pan: 0, dcaIds: ["dca-1"], muteGroupIds: ["mg-1"], preampGain: 28, phantom: false },
  { name: "Kick Out", color: "amber", width: "mono", faderDb: -4.2, pan: 0, dcaIds: ["dca-1"], muteGroupIds: ["mg-1"], preampGain: 24, phantom: true },
  { name: "Snare Top", color: "amber", width: "mono", faderDb: -2.0, pan: -0.06, dcaIds: ["dca-1"], muteGroupIds: ["mg-1"], preampGain: 32, phantom: false },
  { name: "Hi-Hat", color: "amber", width: "mono", faderDb: -8.5, pan: -0.25, dcaIds: ["dca-1"], muteGroupIds: ["mg-1"], preampGain: 36, phantom: true },
  { name: "OH L/R", color: "amber", width: "stereo", faderDb: -5.4, pan: 0, dcaIds: ["dca-1"], muteGroupIds: ["mg-1"], preampGain: 34, phantom: true, phantomDiffers: true },
  { name: "Bass DI", color: "blue", width: "mono", faderDb: -2.8, pan: 0, dcaIds: ["dca-2"], muteGroupIds: ["mg-1"], preampGain: 18, phantom: true },
  { name: "EGtr L", color: "cyan", width: "mono", faderDb: -6.0, pan: -0.6, dcaIds: ["dca-2"], muteGroupIds: ["mg-1"], preampGain: 26, phantom: false },
  { name: "EGtr R", color: "cyan", width: "mono", faderDb: -6.2, pan: 0.6, dcaIds: ["dca-2"], muteGroupIds: ["mg-1"], preampGain: 26, phantom: false },
  { name: "Lead Vox", color: "rose", width: "mono", faderDb: 0.0, pan: 0, dcaIds: ["dca-3"], muteGroupIds: ["mg-2"], preampGain: 40, phantom: true },
  { name: "BGV 1", color: "pink", width: "mono", faderDb: -5.5, pan: -0.22, dcaIds: ["dca-3"], muteGroupIds: ["mg-2"], preampGain: 38, phantom: true },
  { name: "BGV 2", color: "pink", width: "mono", faderDb: -5.8, pan: 0.22, dcaIds: ["dca-3"], muteGroupIds: ["mg-2"], preampGain: 38, phantom: true },
  { name: "Keys L/R", color: "emerald", width: "stereo", faderDb: -4.5, pan: 0, dcaIds: ["dca-2"], muteGroupIds: ["mg-1"], preampGain: 14, phantom: false },
  { name: "Synth Pad", color: "violet", width: "stereo", faderDb: -7.0, pan: 0, dcaIds: ["dca-2"], muteGroupIds: ["mg-1"] },
  { name: "Acoustic", color: "emerald", width: "mono", faderDb: -5.0, pan: 0.18, dcaIds: ["dca-2"], muteGroupIds: ["mg-1"], preampGain: 29, phantom: true },
  { name: "Perc L/R", color: "amber", width: "stereo", faderDb: -9.0, pan: 0, dcaIds: ["dca-1"], muteGroupIds: ["mg-1"] },
  { name: "Tracks L/R", color: "slate", width: "stereo", faderDb: -6.5, pan: 0, dcaIds: ["dca-4"], muteGroupIds: [] },
];

export function createDemoShow(): ShowState {
  const busDefs: Array<{ id: string; name: string; busKind: "main" | "aux" | "fx" | "group"; color: string; faderDb: number; out: string }> = [
    { id: "bus-mon1", name: "Mon 1 Vox", busKind: "aux", color: "rose", faderDb: -2.0, out: "Out 3–4" },
    { id: "bus-mon2", name: "Mon 2 Drums", busKind: "aux", color: "amber", faderDb: -3.5, out: "Out 5–6" },
    { id: "bus-mon3", name: "Mon 3 Band", busKind: "aux", color: "cyan", faderDb: -4.0, out: "Out 7–8" },
    { id: "bus-fx1", name: "Plate Verb", busKind: "fx", color: "violet", faderDb: -6.5, out: "Main" },
    { id: "bus-fx2", name: "Tape Delay", busKind: "fx", color: "blue", faderDb: -9.0, out: "Main" },
    { id: "main", name: "Main L/R", busKind: "main", color: "slate", faderDb: 0.0, out: "Out 1–2" },
  ];

  let nextIo = 1;
  const channels: Strip[] = CHANNEL_DEFS.map((def, i) => {
    const id = `ch-${i + 1}`;
    const startCh = nextIo;
    nextIo += def.width === "stereo" ? 2 : 1;
    const inputLabel = def.width === "stereo" ? `In ${startCh}–${startCh + 1}` : `In ${startCh}`;

    return {
      id,
      index: i + 1,
      kind: "channel",
      name: def.name,
      color: def.color,
      width: def.width,
      inputLabel,
      sourceSide: "A",
      trimDb: 0,
      polarity: false,
      delayMs: 0,
      faderDb: def.faderDb,
      pan: def.pan,
      mute: i === 14,
      soloA: "off",
      soloB: "off",
      soloSafe: i === 8,
      preamp:
        def.preampGain !== undefined
          ? {
              targetName: `DT168 · In ${startCh}`,
              driverTitle: "Allen & Heath DT",
              online: true,
              readOnly: false,
              sharedChannels: i === 0 ? 2 : 1,
              showGainDb: def.preampGain,
              deviceGainDb: i === 2 ? def.preampGain - 1 : def.preampGain,
              minGainDb: 5,
              maxGainDb: 60,
              stepDb: 1,
              pad: false,
              showPhantom48v: Boolean(def.phantom),
              devicePhantom48v: def.phantomDiffers ? !def.phantom : Boolean(def.phantom),
              hpfOn: i >= 2,
              hpfHz: i === 8 ? 100 : 80,
            }
          : undefined,
      inserts: makeStandardInserts(id, i),
      sends: [
        { busId: "bus-mon1", levelDb: i === 8 ? 0.0 : i === 0 ? -8.0 : -14.0, pan: 0, on: i <= 11, tap: "pre" },
        { busId: "bus-mon2", levelDb: i <= 5 ? -1.5 : -16.0, pan: 0, on: i <= 9, tap: "pre" },
        { busId: "bus-mon3", levelDb: -6.0, pan: 0, on: i % 2 === 0, tap: "pre" },
        { busId: "bus-fx1", levelDb: i === 8 ? -6.0 : i === 2 ? -10.5 : -Infinity, pan: 0, on: i === 8 || i === 2 || i === 9, tap: "post" },
        { busId: "bus-fx2", levelDb: i === 8 ? -11.0 : -Infinity, pan: 0, on: i === 8, tap: "post" },
      ],
      dcaIds: def.dcaIds,
      muteGroupIds: def.muteGroupIds,
      automixGroupId: i >= 8 && i <= 10 ? "amx-1" : undefined,
      canSend: true,
    };
  });

  const buses: Strip[] = busDefs.map((b, i) => ({
    id: b.id,
    index: i + 1,
    kind: "bus",
    busKind: b.busKind,
    name: b.name,
    color: b.color,
    width: "stereo",
    inputLabel: b.busKind === "main" ? "16 ch" : b.busKind === "fx" ? "FX Return" : "Mix Bus",
    outputLabel: b.out,
    sourceSide: "A",
    trimDb: 0,
    polarity: false,
    delayMs: 0,
    faderDb: b.faderDb,
    pan: 0,
    mute: false,
    soloA: "off",
    soloB: "off",
    soloSafe: b.busKind === "main",
    inserts:
      b.busKind === "fx"
        ? [
            {
              id: `${b.id}-fx`,
              kind: b.id === "bus-fx1" ? "reverb" : "delay",
              name: b.id === "bus-fx1" ? "Plate Reverb" : "Tape Delay",
              state: "ready",
              bypassed: false,
              disabled: false,
              uncompensated: false,
              latencySamples: 0,
              mixPct: 100,
              ...(b.id === "bus-fx1" ? { decaySec: 2.4 } : { delayMs: 375 }),
            },
            null,
            null,
            null,
            null,
            null,
            null,
            null,
          ]
        : [
            {
              id: `${b.id}-peq`,
              kind: "peq",
              name: "8-Band PEQ",
              state: "ready",
              bypassed: false,
              disabled: false,
              uncompensated: false,
              latencySamples: 0,
              eqBands: makeDefaultEq(i + 20),
            },
            b.busKind === "main"
              ? {
                  id: `${b.id}-lim`,
                  kind: "limiter",
                  name: "Master Limiter",
                  state: "ready",
                  bypassed: false,
                  disabled: false,
                  uncompensated: false,
                  latencySamples: 64,
                  dynamics: { thresholdDb: -1.5, ratio: 20, attackMs: 0.5, releaseMs: 65, makeupDb: 0, kneeDb: 0, mixPct: 100 },
                }
              : null,
            null,
            null,
            null,
            null,
            null,
            null,
          ],
    sends: [],
    dcaIds: [],
    muteGroupIds: b.busKind === "fx" ? ["mg-3"] : [],
    canSend: b.busKind !== "main",
  }));

  const allStrips = [...channels, ...buses];

  return {
    name: "Quanta Live — Main Hall",
    revision: 42,
    strips: allStrips,
    dcas: [
      { id: "dca-1", name: "Drums", color: "amber", faderDb: 0.0, mute: false, memberIds: ["ch-1", "ch-2", "ch-3", "ch-4", "ch-5", "ch-15"] },
      { id: "dca-2", name: "Band", color: "cyan", faderDb: -1.0, mute: false, memberIds: ["ch-6", "ch-7", "ch-8", "ch-12", "ch-13", "ch-14"] },
      { id: "dca-3", name: "Vocals", color: "rose", faderDb: 0.5, mute: false, memberIds: ["ch-9", "ch-10", "ch-11"] },
      { id: "dca-4", name: "Tracks", color: "slate", faderDb: 0.0, mute: false, memberIds: ["ch-16"] },
    ],
    muteGroups: [
      { id: "mg-1", name: "Band", active: false, memberIds: ["ch-1", "ch-2", "ch-3", "ch-4", "ch-5", "ch-6", "ch-7", "ch-8", "ch-12", "ch-13", "ch-14", "ch-15"] },
      { id: "mg-2", name: "Vocals", active: false, memberIds: ["ch-9", "ch-10", "ch-11"] },
      { id: "mg-3", name: "FX", active: false, memberIds: ["bus-fx1", "bus-fx2"] },
      { id: "mg-4", name: "Stage", active: false, memberIds: [] },
    ],
    layers: [
      {
        id: "layer-a",
        letter: "A",
        stripIds: channels.slice(0, 12).map((c) => c.id),
      },
      {
        id: "layer-b",
        letter: "B",
        stripIds: [...channels.slice(12, 16).map((c) => c.id), "bus-mon1", "bus-mon2", "bus-mon3", "bus-fx1", "bus-fx2", null, null, null],
      },
      {
        id: "layer-c",
        letter: "C",
        stripIds: ["ch-9", "ch-10", "ch-11", "ch-1", "ch-3", "ch-6", "ch-7", "ch-8", "ch-12", "bus-fx1", "bus-fx2", null],
      },
    ],
    layerSize: 12,
    activeLayerIndex: 0,
    page: 0,
    editLayers: false,
    selectedStripId: "ch-9",
    selectedStripIds: ["ch-9"],
    selectedInsertIndex: 1,
    activeMixBusId: null,
    activeDcaSpillId: null,
    preSpillLayerIndex: 0,
    cueBus: "A",
    soloKeyMode: "pfl",
    cueA: {
      levelDb: -6.0,
      dim: false,
      dimDb: -20,
      pflTrimDb: 0,
      mono: false,
      exclusiveSolo: true,
      sipArmed: false,
      inputPriority: true,
      outputDelayMs: 0,
      idleSource: "Main L/R",
    },
    cueB: {
      levelDb: -8.0,
      dim: false,
      dimDb: -20,
      pflTrimDb: 0,
      mono: false,
      exclusiveSolo: true,
      sipArmed: false,
      inputPriority: false,
      outputDelayMs: 0,
      idleSource: "None",
    },
    scenes: [
      {
        id: "sc-1",
        number: 1,
        name: "Walk-in & House",
        notes: "Stage muted, house music active on Tracks L/R",
        rampMs: 500,
        locked: true,
        storedGroups: ["Input", "Inserts", "Fader", "Mute", "Sends", "Groups"],
        recalledGroups: ["Fader", "Mute", "Sends"],
      },
      {
        id: "sc-2",
        number: 2,
        name: "Opening — Full Band",
        notes: "Unmute Band + Drums; Lead Vox dry for verse 1",
        rampMs: 250,
        locked: false,
        storedGroups: ["Input", "Inserts", "Fader", "Mute", "Sends", "Groups"],
        recalledGroups: ["Inserts", "Fader", "Mute", "Sends"],
      },
      {
        id: "sc-3",
        number: 3,
        name: "Acoustic Ballad",
        notes: "Plate Verb +3 dB on Lead Vox; Acoustic up; Drums pull back",
        rampMs: 1200,
        locked: false,
        storedGroups: ["Fader", "Mute", "Sends"],
        recalledGroups: ["Fader", "Mute", "Sends"],
      },
      {
        id: "sc-4",
        number: 4,
        name: "Chorus Anthems",
        notes: "Tape Delay throw on Lead Vox; BGV wide stereo",
        rampMs: 400,
        locked: false,
        storedGroups: ["Inserts", "Fader", "Mute", "Sends"],
        recalledGroups: ["Inserts", "Fader", "Sends"],
      },
      {
        id: "sc-5",
        number: 5,
        name: "Encore Finale",
        notes: "All DCAs nominal; Master Limiter active",
        rampMs: 300,
        locked: false,
        storedGroups: ["Input", "Inserts", "Fader", "Mute", "Sends", "Groups"],
        recalledGroups: ["Fader", "Mute", "Sends", "Groups"],
      },
    ],
    currentSceneId: "sc-2",
    nextSceneId: "sc-3",
    canUndoRecall: false,
    goPending: false,
    softKeys: [
      { id: "sk-1", label: "Mute Band", action: "mute-group", targetId: "mg-1" },
      { id: "sk-2", label: "Mute FX", action: "mute-group", targetId: "mg-3" },
      { id: "sk-3", label: "Spill Drums", action: "dca-spill", targetId: "dca-1" },
      { id: "sk-4", label: "Spill Vocals", action: "dca-spill", targetId: "dca-3" },
      { id: "sk-5", label: "Tap Delay", action: "tap-tempo", targetId: "bus-fx2" },
      { id: "sk-6", label: "Clear Solo", action: "clear-solo" },
    ],
    patchInputs: (() => {
      let io = 1;
      return channels.map((c, idx) => {
        const start = io;
        io += c.width === "stereo" ? 2 : 1;
        return {
          id: `pi-${idx}`,
          inputCh: start,
          inputLabel: c.width === "stereo" ? `DT168 In ${start}–${start + 1}` : `DT168 In ${start}`,
          stripId: c.id,
          side: "A" as const,
        };
      });
    })(),
    patchOutputs: [
      { id: "po-1", outputCh: 1, outputLabel: "Out 1–2 (PA L/R)", sourceName: "Main L/R", sourceKind: "bus", groupName: "PA Main", fixedLatencyUs: 2000 },
      { id: "po-2", outputCh: 3, outputLabel: "Out 3–4 (Wedge 1)", sourceName: "Mon 1 Vox", sourceKind: "bus", groupName: "Monitors", fixedLatencyUs: 1500 },
      { id: "po-3", outputCh: 5, outputLabel: "Out 5–6 (Drum Fill)", sourceName: "Mon 2 Drums", sourceKind: "bus", groupName: "Monitors", fixedLatencyUs: 1500 },
      { id: "po-4", outputCh: 7, outputLabel: "Out 7–8 (IEM Band)", sourceName: "Mon 3 Band", sourceKind: "bus", groupName: "Monitors", fixedLatencyUs: 1500 },
      { id: "po-5", outputCh: 9, outputLabel: "Out 9–10 (FOH Phones)", sourceName: "Cue A", sourceKind: "cue", groupName: "Default", fixedLatencyUs: null },
      { id: "po-6", outputCh: 11, outputLabel: "Out 11 (Rec Split)", sourceName: "In 1 (Tie)", sourceKind: "tie", groupName: "Unaligned", fixedLatencyUs: null },
    ],
    recorderTracks: channels.slice(0, 12).map((c, idx) => ({
      id: idx + 1,
      name: `${String(idx + 1).padStart(2, "0")} ${c.name}`,
      armed: true,
      sourceLabel: c.inputLabel,
    })),
    safety: {
      sipCue: null,
      generatorOn: false,
      generatorKind: "pink",
      generatorDb: -24,
      talkbackOn: false,
      talkbackLatched: false,
      soundcheckOn: false,
      recording: false,
      recordingSeconds: 0,
    },
    engine: {
      mode: "demo",
      connection: "connected",
      engineName: "Lambda PC Engine",
      address: typeof window !== "undefined" ? window.location.host || "127.0.0.1:5190" : "127.0.0.1:5190",
      sampleRateHz: 48000,
      blockFrames: 64,
      latencyMs: 1.8,
      dspLoadPct: 18,
      runningLoad: null,
      refusedLoad: null,
      budgetBasis: "measured",
      access: "full",
      faultBanner: null,
    },
    displayScale: 1.0,
    pendingScaleRevert: null,
    screenLocked: false,
    touchKeyboardEnabled: typeof window !== "undefined" && "__TAURI_INTERNALS__" in window,
    touchKeyboardTarget: null,
    clipboard: null,
    activeVerb: null,
    hintToast: null,
    overlay: { kind: "none" },
  };
}
