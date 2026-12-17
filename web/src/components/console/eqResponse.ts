/**
 * Settled magnitude response of the parametric EQ, as `spec/dsp/eq.md` defines
 * it: each band is the RBJ Cookbook section with the spec's Q convention (the
 * settled TPT SVF of the kernel), and the bands are in series. It matches
 * `lambda_dsp::Response::db` for `Eq12` (Bell, shelves, 12 dB/oct cuts with the
 * band's Q) within the 0.05 dB response tolerance.
 */
import type { EngineStatus, EqBand } from "@/engine/types";

export type SampleRateHz = EngineStatus["sampleRateHz"];

/** The drawn frequency axis, as the kernel's frequency range. */
export const EQ_MIN_HZ = 20;
export const EQ_MAX_HZ = 20000;
/** The drawn gain axis: the band gain range. */
export const EQ_RANGE_DB = 18;
/** The band Q range of the descriptors. */
export const EQ_MIN_Q = 0.1;
export const EQ_MAX_Q = 10;

const DECADES = Math.log10(EQ_MAX_HZ / EQ_MIN_HZ);

/** Position 0..1 of `freqHz` on the log frequency axis. */
export function freqToNorm(freqHz: number): number {
  return Math.log10(clamp(freqHz, EQ_MIN_HZ, EQ_MAX_HZ) / EQ_MIN_HZ) / DECADES;
}

/** Frequency in Hz at position `t` (0..1) on the log frequency axis. */
export function normToFreq(t: number): number {
  return EQ_MIN_HZ * Math.pow(10, clamp(t, 0, 1) * DECADES);
}

/** `count` frequencies, evenly spaced on the log axis from 20 Hz to 20 kHz. */
export function logFreqs(count: number): Float64Array {
  const freqs = new Float64Array(count);
  for (let i = 0; i < count; i++) freqs[i] = normToFreq(count > 1 ? i / (count - 1) : 0);
  return freqs;
}

/** `z^-1` and `z^-2` on the unit circle at each probe frequency, for one rate. */
export interface FreqGrid {
  readonly rateHz: SampleRateHz;
  readonly length: number;
  readonly cos1: Float64Array;
  readonly sin1: Float64Array;
  readonly cos2: Float64Array;
  readonly sin2: Float64Array;
}

export function freqGrid(freqsHz: ArrayLike<number>, rateHz: SampleRateHz): FreqGrid {
  const n = freqsHz.length;
  const grid = {
    rateHz,
    length: n,
    cos1: new Float64Array(n),
    sin1: new Float64Array(n),
    cos2: new Float64Array(n),
    sin2: new Float64Array(n),
  };
  for (let i = 0; i < n; i++) {
    const w = (2 * Math.PI * freqsHz[i]) / rateHz;
    grid.cos1[i] = Math.cos(w);
    grid.sin1[i] = Math.sin(w);
    grid.cos2[i] = Math.cos(2 * w);
    grid.sin2[i] = Math.sin(2 * w);
  }
  return grid;
}

/** One band's transfer `B(z)/A(z)`: unnormalised coefficients of z^0, z^-1, z^-2. */
interface Section {
  b0: number;
  b1: number;
  b2: number;
  a0: number;
  a1: number;
  a2: number;
}

function clamp(v: number, lo: number, hi: number): number {
  return Math.max(lo, Math.min(hi, v));
}

/** A parameter clamped to its descriptor range; NaN takes the default, as in the kernel. */
function param(v: number, lo: number, hi: number, fallback: number): number {
  return Number.isFinite(v) ? clamp(v, lo, hi) : fallback;
}

/** The settled section of `band`, or `null` when the band passes audio unchanged. */
function bandSection(band: EqBand, rateHz: SampleRateHz): Section | null {
  if (!band.enabled) return null;
  const isCut = band.shape === "hpf" || band.shape === "lpf";
  const gainDb = param(band.gainDb, -EQ_RANGE_DB, EQ_RANGE_DB, 0);
  if (!isCut && gainDb === 0) return null;

  const f = Math.min(param(band.freqHz, EQ_MIN_HZ, EQ_MAX_HZ, 1000), 0.49 * rateHz);
  const q = param(band.q, EQ_MIN_Q, EQ_MAX_Q, 0.707);
  const w0 = (2 * Math.PI * f) / rateHz;
  const c = Math.cos(w0);
  const alpha = Math.sin(w0) / (2 * q);
  const A = Math.pow(10, gainDb / 40);
  const beta = 2 * Math.sqrt(A) * alpha;

  switch (band.shape) {
    case "bell":
      return {
        b0: 1 + alpha * A,
        b1: -2 * c,
        b2: 1 - alpha * A,
        a0: 1 + alpha / A,
        a1: -2 * c,
        a2: 1 - alpha / A,
      };
    case "low-shelf":
      return {
        b0: A * (A + 1 - (A - 1) * c + beta),
        b1: 2 * A * (A - 1 - (A + 1) * c),
        b2: A * (A + 1 - (A - 1) * c - beta),
        a0: A + 1 + (A - 1) * c + beta,
        a1: -2 * (A - 1 + (A + 1) * c),
        a2: A + 1 + (A - 1) * c - beta,
      };
    case "high-shelf":
      return {
        b0: A * (A + 1 + (A - 1) * c + beta),
        b1: -2 * A * (A - 1 + (A + 1) * c),
        b2: A * (A + 1 + (A - 1) * c - beta),
        a0: A + 1 - (A - 1) * c + beta,
        a1: 2 * (A - 1 - (A + 1) * c),
        a2: A + 1 - (A - 1) * c - beta,
      };
    case "hpf":
      return {
        b0: (1 + c) / 2,
        b1: -(1 + c),
        b2: (1 + c) / 2,
        a0: 1 + alpha,
        a1: -2 * c,
        a2: 1 - alpha,
      };
    case "lpf":
      return {
        b0: (1 - c) / 2,
        b1: 1 - c,
        b2: (1 - c) / 2,
        a0: 1 + alpha,
        a1: -2 * c,
        a2: 1 - alpha,
      };
  }
}

/**
 * The response of `bands` in series at every frequency of `grid`, in dB,
 * written into `out`. It is `-Infinity` at a zero of the response.
 */
export function responseDb(
  bands: readonly EqBand[],
  grid: FreqGrid,
  out: Float64Array = new Float64Array(grid.length),
): Float64Array {
  const sections: Section[] = [];
  for (const band of bands) {
    const s = bandSection(band, grid.rateHz);
    if (s) sections.push(s);
  }
  const { cos1, sin1, cos2, sin2 } = grid;
  for (let i = 0; i < grid.length; i++) {
    let power = 1;
    for (const s of sections) {
      const bRe = s.b0 + s.b1 * cos1[i] + s.b2 * cos2[i];
      const bIm = s.b1 * sin1[i] + s.b2 * sin2[i];
      const aRe = s.a0 + s.a1 * cos1[i] + s.a2 * cos2[i];
      const aIm = s.a1 * sin1[i] + s.a2 * sin2[i];
      power *= (bRe * bRe + bIm * bIm) / (aRe * aRe + aIm * aIm);
    }
    out[i] = 10 * Math.log10(power);
  }
  return out;
}
