/**
 * High-performance zero-React-re-render Meter & Telemetry Bus.
 *
 * - Pre-allocated Float32Arrays store live peak/RMS/GR/RTA values outside React.
 * - One global requestAnimationFrame scheduler updates all subscribed DOM/Canvas renderers
 *   with authentic console ballistics (1.5 s peak hold, 20 dB/s release, -0.1 dBFS clip latch).
 * - Automatically pauses while document.hidden is true and skips frames when nothing changed.
 * - Tracks clip latches for EVERY channel including off-bank strips.
 * - Also supports imperative remote fader position callbacks (zero React commits at 60 Hz).
 */

import { LAYOUT } from "@/lib/tokens";

export interface StripMeterSample {
  peakL: number; // dBFS (-90 .. +6)
  peakR: number;
  holdL: number;
  holdR: number;
  grDb: number; // 0 .. 24 dB reduction
  clipped: boolean;
}

type MeterDrawFn = (dtSec: number, nowMs: number) => void;
type RemoteFaderFn = (db: number) => void;

const INITIAL_SLOTS = 128;
const RTA_BINS = 64;
const PEAK_HOLD_MS = 1500;
const FALL_DB_PER_SEC = 20;

class MeterBus {
  private idToSlot = new Map<string, number>();
  private nextSlot = 0;

  // Pre-allocated typed arrays (zero GC churn at 60/120 Hz)
  private targetL = new Float32Array(INITIAL_SLOTS).fill(-90);
  private targetR = new Float32Array(INITIAL_SLOTS).fill(-90);
  private dispL = new Float32Array(INITIAL_SLOTS).fill(-90);
  private dispR = new Float32Array(INITIAL_SLOTS).fill(-90);
  private holdL = new Float32Array(INITIAL_SLOTS).fill(-90);
  private holdR = new Float32Array(INITIAL_SLOTS).fill(-90);
  private holdUntilL = new Float64Array(INITIAL_SLOTS);
  private holdUntilR = new Float64Array(INITIAL_SLOTS);
  private grDb = new Float32Array(INITIAL_SLOTS);
  private clipped = new Uint8Array(INITIAL_SLOTS);

  // Real-time 64-band RTA spectrum (dBFS)
  readonly rtaBins = new Float32Array(RTA_BINS).fill(-72);
  // Rolling GR history ring buffer for Dynamics canvas (120 samples)
  readonly grHistory = new Float32Array(120);
  grHistoryHead = 0;

  // Loudness readouts
  loudness = {
    momentaryLufs: -18.4,
    shortTermLufs: -17.9,
    integratedLufs: -18.2,
    truePeakDb: -1.4,
    correlation: 0.84,
  };

  private listeners = new Set<MeterDrawFn>();
  private remoteFaderListeners = new Map<string, Set<RemoteFaderFn>>();
  private rafId: number | null = null;
  private lastFrameMs = 0;
  private dirty = false;
  private demoTimer: number | null = null;

  constructor() {
    if (typeof document !== "undefined") {
      document.addEventListener("visibilitychange", () => {
        if (document.hidden && this.rafId !== null) {
          cancelAnimationFrame(this.rafId);
          this.rafId = null;
        } else if (!document.hidden && this.listeners.size > 0 && this.rafId === null) {
          this.lastFrameMs = performance.now();
          this.rafId = requestAnimationFrame(this.tick);
        }
      });
    }
  }

  reset(): void {
    this.idToSlot.clear();
    this.nextSlot = 0;
    this.dirty = true;
    this.ensureLoop();
  }

  slotOf(id: string): number {
    let slot = this.idToSlot.get(id);
    if (slot === undefined) {
      slot = this.nextSlot++;
      if (slot === this.targetL.length) {
        const size = slot * 2;
        for (const key of ["targetL", "targetR", "dispL", "dispR", "holdL", "holdR", "grDb"] as const) {
          const data = new Float32Array(size);
          data.set(this[key]);
          this[key] = data;
        }
        for (const key of ["holdUntilL", "holdUntilR"] as const) {
          const data = new Float64Array(size);
          data.set(this[key]);
          this[key] = data;
        }
        const clips = new Uint8Array(size);
        clips.set(this.clipped);
        this.clipped = clips;
      }
      this.targetL[slot] = this.targetR[slot] = -90;
      this.dispL[slot] = this.dispR[slot] = -90;
      this.holdL[slot] = this.holdR[slot] = -90;
      this.holdUntilL[slot] = this.holdUntilR[slot] = 0;
      this.clipped[slot] = this.grDb[slot] = 0;
      this.idToSlot.set(id, slot);
    }
    return slot;
  }

  pushMeter(id: string, peakL: number, peakR: number, grDb = 0): void {
    const slot = this.slotOf(id);
    const now = performance.now();
    this.targetL[slot] = peakL;
    this.targetR[slot] = peakR;
    this.grDb[slot] = Math.max(0, grDb);

    if (peakL >= LAYOUT.CLIP_THRESHOLD_DB || peakR >= LAYOUT.CLIP_THRESHOLD_DB) {
      this.clipped[slot] = 1;
    }
    if (peakL >= this.holdL[slot]) {
      this.holdL[slot] = peakL;
      this.holdUntilL[slot] = now + PEAK_HOLD_MS;
    }
    if (peakR >= this.holdR[slot]) {
      this.holdR[slot] = peakR;
      this.holdUntilR[slot] = now + PEAK_HOLD_MS;
    }
    this.dirty = true;
    this.ensureLoop();
  }

  read(id: string, out: StripMeterSample): StripMeterSample {
    const slot = this.idToSlot.get(id);
    if (slot === undefined) {
      out.peakL = -90;
      out.peakR = -90;
      out.holdL = -90;
      out.holdR = -90;
      out.grDb = 0;
      out.clipped = false;
      return out;
    }
    out.peakL = this.dispL[slot];
    out.peakR = this.dispR[slot];
    out.holdL = this.holdL[slot];
    out.holdR = this.holdR[slot];
    out.grDb = this.grDb[slot];
    out.clipped = this.clipped[slot] === 1;
    return out;
  }

  hasAnyClip(): boolean {
    for (let i = 0; i < this.nextSlot; i++) {
      if (this.clipped[i] === 1) return true;
    }
    return false;
  }

  clearAllClips(): void {
    this.clipped.fill(0);
    this.dirty = true;
    this.ensureLoop();
  }

  clearClip(id: string): void {
    const slot = this.idToSlot.get(id);
    if (slot !== undefined) {
      this.clipped[slot] = 0;
      this.dirty = true;
      this.ensureLoop();
    }
  }

  subscribe(fn: MeterDrawFn): () => void {
    this.listeners.add(fn);
    this.ensureLoop();
    return () => {
      this.listeners.delete(fn);
      if (this.listeners.size === 0 && this.rafId !== null) {
        cancelAnimationFrame(this.rafId);
        this.rafId = null;
      }
    };
  }

  subscribeRemoteFader(stripId: string, fn: RemoteFaderFn): () => void {
    let set = this.remoteFaderListeners.get(stripId);
    if (!set) {
      set = new Set();
      this.remoteFaderListeners.set(stripId, set);
    }
    set.add(fn);
    return () => {
      set?.delete(fn);
    };
  }

  emitRemoteFader(stripId: string, db: number): void {
    const set = this.remoteFaderListeners.get(stripId);
    if (!set) return;
    for (const fn of set) fn(db);
  }

  /** Starts a realistic 30 Hz concert-show meter & RTA simulator for demo/standalone mode. */
  startDemoSimulation(stripIds: string[], isMuted: (id: string) => boolean, getFaderDb: (id: string) => number): void {
    if (this.demoTimer !== null) return;
    let phase = 0;
    const step = () => {
      if (typeof document !== "undefined" && document.hidden) return;
      phase += 0.14;
      let sumEnergy = 0;
      for (let i = 0; i < stripIds.length; i++) {
        const id = stripIds[i];
        const muted = isMuted(id);
        const fader = getFaderDb(id);
        if (muted || !Number.isFinite(fader) || fader <= -85) {
          this.pushMeter(id, -88, -88, 0);
          continue;
        }
        // Musical rhythm patterns per strip (kick pulse, snare backbeat, vocals, guitars, synth, main)
        const base =
          id === "main"
            ? -9.5
            : id === "cue"
              ? -14.0
              : i % 4 === 0
                ? -11 + Math.max(0, Math.sin(phase * 2.1 + i) * 9.5)
                : i % 4 === 1
                  ? -15 + Math.max(0, Math.sin(phase * 1.45 + i * 1.3) * 11.2)
                  : -17 + Math.sin(phase * 0.9 + i * 0.7) * 7.5 + Math.sin(phase * 3.1 + i) * 3.2;
        const offset = Math.max(-36, Math.min(10, fader));
        const lvlL = Math.min(-0.4, base + offset * 0.45);
        const lvlR = Math.min(-0.5, lvlL + Math.sin(phase * 1.7 + i) * 1.6);
        const gr = lvlL > -16 ? Math.min(11.5, (lvlL + 16) * 0.52) : 0;
        this.pushMeter(id, lvlL, lvlR, gr);
        sumEnergy += Math.pow(10, lvlL / 20);
      }

      // Update 64-band RTA spectrum (pink-weighted musical curve)
      for (let b = 0; b < RTA_BINS; b++) {
        const x = b / (RTA_BINS - 1);
        const vocalBump = Math.exp(-Math.pow((x - 0.42) / 0.16, 2)) * 16;
        const bassBump = Math.exp(-Math.pow((x - 0.1) / 0.09, 2)) * 18;
        const airRoll = x * -18;
        const jitter = Math.sin(phase * 1.9 + b * 0.55) * 4.5 + Math.cos(phase * 0.8 + b * 0.25) * 3.0;
        const target = Math.max(-72, Math.min(-4, -36 + bassBump + vocalBump + airRoll + jitter));
        this.rtaBins[b] = this.rtaBins[b] * 0.72 + target * 0.28;
      }

      this.grHistory[this.grHistoryHead] = Math.min(12, Math.max(0, 3.2 + Math.sin(phase * 1.8) * 2.8));
      this.grHistoryHead = (this.grHistoryHead + 1) % this.grHistory.length;

      const avgDb = sumEnergy > 0 ? 20 * Math.log10(sumEnergy / Math.max(1, stripIds.length)) : -40;
      this.loudness.momentaryLufs = Math.max(-42, Math.min(-8, avgDb - 3.2));
      this.loudness.shortTermLufs = this.loudness.shortTermLufs * 0.92 + this.loudness.momentaryLufs * 0.08;
      this.loudness.integratedLufs = this.loudness.integratedLufs * 0.985 + this.loudness.shortTermLufs * 0.015;
      this.loudness.truePeakDb = Math.min(-0.3, Math.max(-18, this.loudness.momentaryLufs + 13.5));
      this.loudness.correlation = 0.78 + Math.sin(phase * 0.4) * 0.12;
    };

    step();
    this.demoTimer = window.setInterval(step, 33); // 30 Hz matching Lambda engine subscription rate
  }

  stopDemoSimulation(): void {
    if (this.demoTimer !== null) {
      clearInterval(this.demoTimer);
      this.demoTimer = null;
    }
  }

  private ensureLoop(): void {
    if (this.rafId !== null || this.listeners.size === 0) return;
    if (typeof window === "undefined" || (typeof document !== "undefined" && document.hidden)) return;
    this.lastFrameMs = performance.now();
    this.rafId = requestAnimationFrame(this.tick);
  }

  private tick = (nowMs: number): void => {
    this.rafId = null;
    const dtSec = Math.min(0.1, Math.max(0.001, (nowMs - this.lastFrameMs) / 1000));
    this.lastFrameMs = nowMs;
    const fall = FALL_DB_PER_SEC * dtSec;

    let anyMoving = this.dirty;
    this.dirty = false;

    for (let i = 0; i < this.nextSlot; i++) {
      // Smooth ballistic release on bar meters
      const tl = this.targetL[i];
      if (tl >= this.dispL[i]) {
        this.dispL[i] = tl;
      } else {
        this.dispL[i] = Math.max(tl, this.dispL[i] - fall);
        if (this.dispL[i] > tl + 0.05) anyMoving = true;
      }
      const tr = this.targetR[i];
      if (tr >= this.dispR[i]) {
        this.dispR[i] = tr;
      } else {
        this.dispR[i] = Math.max(tr, this.dispR[i] - fall);
        if (this.dispR[i] > tr + 0.05) anyMoving = true;
      }

      // 1.5 s peak hold decay (keep loop alive while holding OR decaying so peaks never freeze)
      if (this.holdL[i] > this.dispL[i] + 0.05) {
        if (nowMs > this.holdUntilL[i]) {
          this.holdL[i] = Math.max(this.dispL[i], this.holdL[i] - fall * 0.75);
        }
        anyMoving = true;
      }
      if (this.holdR[i] > this.dispR[i] + 0.05) {
        if (nowMs > this.holdUntilR[i]) {
          this.holdR[i] = Math.max(this.dispR[i], this.holdR[i] - fall * 0.75);
        }
        anyMoving = true;
      }
    }

    for (const fn of this.listeners) {
      fn(dtSec, nowMs);
    }

    if (anyMoving && this.listeners.size > 0 && !document.hidden) {
      this.rafId = requestAnimationFrame(this.tick);
    }
  };
}

export const meterBus = new MeterBus();

/** Convert dBFS (-60..0) to normalized 0..1 bar height using console meter scale. */
export function meterDbToNorm(db: number): number {
  if (!Number.isFinite(db) || db <= -60) return 0;
  if (db >= 0) return 1;
  if (db >= -12) return 0.68 + ((db + 12) / 12) * 0.32;
  if (db >= -20) return 0.48 + ((db + 20) / 8) * 0.2;
  if (db >= -40) return 0.18 + ((db + 40) / 20) * 0.3;
  return ((db + 60) / 20) * 0.18;
}
