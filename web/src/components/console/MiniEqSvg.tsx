import * as React from "react";
import type { EqBand } from "@/engine/types";
import { TOKENS } from "@/lib/tokens";

/** Compute combined EQ magnitude response in dB at frequency `f` Hz. */
export function evalEqResponseDb(bands: EqBand[], freqHz: number): number {
  let db = 0;
  for (const b of bands) {
    if (!b.enabled) continue;
    const ratio = freqHz / Math.max(10, b.freqHz);
    const logDist = Math.log2(ratio);
    if (b.shape === "hpf") {
      if (ratio < 1) {
        db += Math.max(-24, 18 * logDist);
      }
    } else if (b.shape === "lpf") {
      if (ratio > 1) {
        db += Math.max(-24, -18 * logDist);
      }
    } else if (b.shape === "low-shelf") {
      const s = 1 / (1 + Math.pow(ratio, 2));
      db += b.gainDb * s;
    } else if (b.shape === "high-shelf") {
      const s = 1 / (1 + Math.pow(1 / ratio, 2));
      db += b.gainDb * s;
    } else {
      const bw = 1 / Math.max(0.3, b.q);
      db += b.gainDb * Math.exp(-Math.pow(logDist / bw, 2) * 1.4);
    }
  }
  return Math.max(-18, Math.min(18, db));
}

/**
 * Lightweight static SVG miniature EQ curve for mixer columns & insert blocks.
 * Recomputes strictly when `bands` change — zero rAF / Canvas overhead.
 */
export const MiniEqSvg = React.memo(function MiniEqSvg({
  bands,
  bypassed = false,
  className,
}: {
  bands?: EqBand[];
  bypassed?: boolean;
  className?: string;
}) {
  const path = React.useMemo(() => {
    const w = 96;
    const h = 34;
    if (!bands || bands.length === 0) {
      return `M 0 ${h / 2} L ${w} ${h / 2}`;
    }
    const pts: string[] = [];
    const steps = 32;
    for (let i = 0; i <= steps; i++) {
      const t = i / steps;
      const f = 20 * Math.pow(1000, t);
      const db = evalEqResponseDb(bands, f);
      const x = (t * w).toFixed(1);
      const y = (h / 2 - (db / 18) * (h * 0.44)).toFixed(1);
      pts.push(`${i === 0 ? "M" : "L"} ${x} ${y}`);
    }
    return pts.join(" ");
  }, [bands]);

  return (
    <svg
      viewBox="0 0 96 34"
      preserveAspectRatio="none"
      className={className}
      aria-hidden="true"
    >
      <line x1="0" y1="17" x2="96" y2="17" stroke={TOKENS.hairline} strokeWidth="1" />
      <path
        d={path}
        fill="none"
        stroke={bypassed ? TOKENS.faint : TOKENS.text}
        strokeWidth="1.5"
        strokeLinejoin="round"
      />
    </svg>
  );
});
