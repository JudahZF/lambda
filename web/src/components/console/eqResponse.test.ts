import { describe, expect, it } from "vitest";
import type { EqBand } from "@/engine/types";
import { freqGrid, responseDb, type SampleRateHz } from "./eqResponse";

type Shape = EqBand["shape"];

function band(shape: Shape, freqHz: number, gainDb: number, q: number, enabled = true): EqBand {
  return { enabled, shape, freqHz, gainDb, q };
}

// Reference values from `lambda_dsp::Response::db` for `Eq12` at the same
// settings. The UI curve must agree with the kernel within the 0.05 dB
// response tolerance of `spec/dsp/eq.md`.
const CASES: { name: string; rate: SampleRateHz; bands: EqBand[]; probes: [number, number][] }[] = [
  {
    name: "bell 1 kHz +12 dB Q4",
    rate: 48000,
    bands: [band("bell", 1000, 12, 4)],
    probes: [[1000, 12], [1250, 3.141057], [800, 3.146537], [20, 0.000404], [20000, 0.000312]],
  },
  {
    name: "low shelf 120 Hz +6 dB Q0.707",
    rate: 48000,
    bands: [band("low-shelf", 120, 6, 0.707)],
    probes: [[20, 5.994947], [40, 5.920915], [120, 3], [1000, 0.001364]],
  },
  {
    name: "high shelf 8 kHz -9 dB Q1.2 at 96 kHz",
    rate: 96000,
    bands: [band("high-shelf", 8000, -9, 1.2)],
    probes: [[1000, 0.09128], [4000, 1.177469], [8000, -4.5], [20000, -9.701527]],
  },
  {
    name: "high-pass 95 Hz Q0.7",
    rate: 48000,
    bands: [band("hpf", 95, 0, 0.7)],
    probes: [[20, -27.084314], [30, -20.084738], [95, -3.098039], [1000, -0.001947]],
  },
  {
    name: "low-pass 12 kHz Q2",
    rate: 48000,
    bands: [band("lpf", 12000, 0, 2)],
    probes: [[1000, 0.032692], [6000, 1.371624], [12000, 6.0206], [18000, -13.939403]],
  },
  {
    name: "wide bell 15 kHz +18 dB Q0.1 at 96 kHz",
    rate: 96000,
    bands: [band("bell", 15000, 18, 0.1)],
    probes: [[20, 0.005087], [1000, 5.820958], [15000, 18]],
  },
  {
    name: "disabled band",
    rate: 48000,
    bands: [band("bell", 3000, -18, 10, false)],
    probes: [[3000, 0]],
  },
  {
    name: "four bands in series",
    rate: 48000,
    bands: [
      band("hpf", 80, 0, 0.7),
      band("low-shelf", 200, -4, 0.9),
      band("bell", 2500, 5, 2.5),
      band("high-shelf", 10000, 3, 0.707),
    ],
    probes: [[30, -21.181402], [200, -2.13195], [2500, 5.015996], [15000, 2.813383]],
  },
];

describe("EQ response follows the kernel", () => {
  for (const c of CASES) {
    it(c.name, () => {
      const db = responseDb(c.bands, freqGrid(c.probes.map(([f]) => f), c.rate));
      c.probes.forEach(([, want], i) => expect(Math.abs(db[i] - want)).toBeLessThan(0.005));
    });
  }
});
