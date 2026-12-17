import * as React from "react";
import { EQ_RANGE_DB, freqGrid, logFreqs, responseDb } from "@/components/console/eqResponse";
import { useShowState } from "@/engine/store";
import type { EqBand } from "@/engine/types";
import { TOKENS } from "@/lib/tokens";

const W = 96;
const H = 34;
const STEPS = 96;
const FREQS = logFreqs(STEPS + 1);
const GRIDS = { 48000: freqGrid(FREQS, 48000), 96000: freqGrid(FREQS, 96000) };

/**
 * Static SVG miniature of the settled EQ curve for mixer columns and insert
 * blocks. It recomputes only when the bands or the sample rate change.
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
  const rateHz = useShowState((s) => s.engine.sampleRateHz);
  const grid = GRIDS[rateHz];
  const path = React.useMemo(() => {
    if (!bands || bands.length === 0) return `M 0 ${H / 2} L ${W} ${H / 2}`;
    const db = responseDb(bands, grid);
    const pts: string[] = [];
    for (let i = 0; i <= STEPS; i++) {
      const clamped = Math.max(-EQ_RANGE_DB * 1.1, Math.min(EQ_RANGE_DB * 1.1, db[i]));
      const y = H / 2 - (clamped / EQ_RANGE_DB) * (H * 0.44);
      pts.push(`${i === 0 ? "M" : "L"} ${((i / STEPS) * W).toFixed(1)} ${y.toFixed(1)}`);
    }
    return pts.join(" ");
  }, [bands, grid]);

  return (
    <svg viewBox={`0 0 ${W} ${H}`} preserveAspectRatio="none" className={className} aria-hidden="true">
      <line x1="0" y1={H / 2} x2={W} y2={H / 2} stroke={TOKENS.hairline} strokeWidth="1" />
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
