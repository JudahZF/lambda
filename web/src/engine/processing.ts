import type { FxInstance, FxKind, Strip, StripPreset } from "./types";

// Only parameters represented by the demo console have local defaults.
export function defaultProcessing(kind: FxKind) {
  switch (kind) {
    case "peq":
      return {
        eqBands: [60, 120, 250, 500, 1000, 2000, 4000, 8000].map((freqHz) => ({
          enabled: true, shape: "bell" as const, freqHz, gainDb: 0, q: 0.707,
        })),
      };
    case "comp":
      return { dynamics: { thresholdDb: -18, ratio: 4, attackMs: 10, releaseMs: 140, makeupDb: 0, kneeDb: 3, mixPct: 100 } };
    case "gate":
      return { dynamics: { thresholdDb: -36, ratio: 4, attackMs: 4, releaseMs: 120, makeupDb: 0, kneeDb: 0, mixPct: 100 } };
    case "limiter":
      return { dynamics: { thresholdDb: -1, ratio: 20, attackMs: 0.5, releaseMs: 100, makeupDb: 0, kneeDb: 0, mixPct: 100 } };
    case "reverb":
      return { mixPct: 100, decaySec: 1.8 };
    case "delay":
      return { mixPct: 100, delayMs: 350 };
    default:
      return {};
  }
}

export function copyProcessing(strip: Strip): StripPreset {
  const { kind, trimDb, polarity, delayMs, pan } = strip;
  const inserts = strip.inserts.map((fx) => {
    if (!fx) return null;
    const { id: _id, editorOpen: _editor, ...settings } = fx;
    return structuredClone(settings);
  });
  return { kind, trimDb, polarity, delayMs, pan, inserts };
}

export function pasteProcessing(strip: Strip, preset: StripPreset): Strip {
  const { trimDb, polarity, delayMs, pan } = preset;
  const inserts = preset.inserts.map((settings, index) => {
    if (!settings) return null;
    const current = strip.inserts[index];
    // A plug-in always needs a separate allocation, even for the same kind.
    const reuse = settings.kind !== "plugin" && settings.kind === current?.kind;
    const id = reuse ? current.id : crypto.randomUUID();
    return { ...structuredClone(settings), id };
  });
  const input = preset.kind === "channel" && strip.kind === "channel"
    ? { trimDb, polarity, delayMs, pan } : {};
  return { ...strip, ...input, inserts };
}

export function resetProcessing(strip: Strip): Strip {
  const inserts = strip.inserts.map((fx): FxInstance | null => {
    if (!fx) return null;
    const state = fx.state === "bypassed" ? "ready" : fx.state;
    if (fx.kind === "plugin" || state === "placeholder" || state === "missing") {
      return { ...fx, bypassed: false, state };
    }
    return { ...fx, ...defaultProcessing(fx.kind), bypassed: false, state };
  });
  return { ...strip, trimDb: 0, polarity: false, delayMs: 0, pan: 0, inserts };
}
