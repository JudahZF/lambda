import * as React from "react";
import { meterBus, meterDbToNorm, type StripMeterSample } from "@/engine/meterBus";
import { LAYOUT } from "@/lib/tokens";
import { cn } from "@/lib/utils";

const METER_MARKS = [
  { label: "0", db: 0 },
  { label: "-6", db: -6 },
  { label: "-12", db: -12 },
  { label: "-20", db: -20 },
  { label: "-40", db: -40 },
];

export interface MeterBarProps {
  stripId: string;
  stereo?: boolean;
  showScale?: boolean;
  showClipLatch?: boolean;
  showGr?: boolean;
  className?: string;
}

/**
 * 100% GPU-composited neutral console meter bar (zero layout thrash, zero React commits):
 * - Nominal fill: Instrument White (#F5F5F5) via `scaleY`
 * - Over -3 dBFS: Fault Crimson (#FB414A) via `scaleY`
 * - Peak hold lamp: Console Amber (#FE9A00) via `translate3d` (cached height via ResizeObserver)
 * - Optional GR bar: muted amber tint with clear 3 px separation and "GR" label
 */
export const MeterBar = React.memo(function MeterBar({
  stripId,
  stereo = false,
  showScale = false,
  showClipLatch = true,
  showGr = false,
  className,
}: MeterBarProps) {
  const trackWrapRef = React.useRef<HTMLDivElement>(null);
  const trackHRef = React.useRef(200);
  const barLRef = React.useRef<HTMLDivElement>(null);
  const barRRef = React.useRef<HTMLDivElement>(null);
  const hotLRef = React.useRef<HTMLDivElement>(null);
  const hotRRef = React.useRef<HTMLDivElement>(null);
  const holdLRef = React.useRef<HTMLDivElement>(null);
  const holdRRef = React.useRef<HTMLDivElement>(null);
  const grRef = React.useRef<HTMLDivElement>(null);
  const clipRef = React.useRef<HTMLButtonElement>(null);

  React.useEffect(() => {
    const el = trackWrapRef.current;
    if (!el) return;
    const measure = () => {
      trackHRef.current = Math.max(40, el.clientHeight);
    };
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  React.useEffect(() => {
    const sample: StripMeterSample = {
      peakL: -90,
      peakR: -90,
      holdL: -90,
      holdR: -90,
      grDb: 0,
      clipped: false,
    };
    const faultNorm = meterDbToNorm(LAYOUT.METER_FAULT_DB);

    return meterBus.subscribe(() => {
      meterBus.read(stripId, sample);
      const h = trackHRef.current;
      const normL = meterDbToNorm(sample.peakL);
      const normR = stereo ? meterDbToNorm(sample.peakR) : normL;

      if (barLRef.current) {
        barLRef.current.style.transform = `scaleY(${Math.min(normL, faultNorm).toFixed(4)})`;
      }
      if (hotLRef.current) {
        const hot = Math.max(0, normL - faultNorm);
        hotLRef.current.style.transform = `scaleY(${(hot / (1 - faultNorm)).toFixed(4)})`;
      }
      if (holdLRef.current) {
        const hNorm = meterDbToNorm(sample.holdL);
        holdLRef.current.style.opacity = hNorm > 0.02 ? "1" : "0";
        holdLRef.current.style.transform = `translate3d(0, ${((1 - hNorm) * (h - 2)).toFixed(2)}px, 0)`;
      }

      if (stereo) {
        if (barRRef.current) {
          barRRef.current.style.transform = `scaleY(${Math.min(normR, faultNorm).toFixed(4)})`;
        }
        if (hotRRef.current) {
          const hot = Math.max(0, normR - faultNorm);
          hotRRef.current.style.transform = `scaleY(${(hot / (1 - faultNorm)).toFixed(4)})`;
        }
        if (holdRRef.current) {
          const hNorm = meterDbToNorm(sample.holdR);
          holdRRef.current.style.opacity = hNorm > 0.02 ? "1" : "0";
          holdRRef.current.style.transform = `translate3d(0, ${((1 - hNorm) * (h - 2)).toFixed(2)}px, 0)`;
        }
      }

      if (showGr && grRef.current) {
        const grNorm = Math.min(1, sample.grDb / 24);
        grRef.current.style.transform = `scaleY(${grNorm.toFixed(4)})`;
      }

      if (clipRef.current) {
        clipRef.current.dataset.clipped = sample.clipped ? "true" : "false";
      }
    });
  }, [stripId, stereo, showGr]);

  const faultBottomPct = meterDbToNorm(LAYOUT.METER_FAULT_DB) * 100;

  return (
    <div className={cn("flex flex-col items-center h-full min-h-0 select-none", className)}>
      {showClipLatch && (
        <div className="mb-1 flex items-center justify-center gap-[3px] w-full h-6 shrink-0">
          <button
            ref={clipRef}
            type="button"
            data-clipped="false"
            onClick={(e) => {
              e.stopPropagation();
              meterBus.clearClip(stripId);
            }}
            onKeyDown={(e) => {
              if (e.key === "Enter" || e.key === " ") {
                e.stopPropagation();
              }
            }}
            title="Clip latch (-0.1 dBFS). Click to clear."
            className="group h-6 flex-1 min-w-[24px] flex items-center cursor-pointer bg-transparent border-0 p-0"
            aria-label={`Clear clip latch for ${stripId}`}
          >
            <span className="block w-full h-2 rounded-[2px] bg-segment-off group-data-[clipped=true]:bg-fault" />
          </button>
          {showGr && (
            <span className="font-mono text-[9.5px] leading-none text-ink-dim shrink-0">GR</span>
          )}
        </div>
      )}

      <div ref={trackWrapRef} className="flex-1 min-h-0 flex items-stretch gap-[2px]">
        <div
          className={cn(
            "relative h-full rounded-[2px] bg-segment-off overflow-hidden",
            stereo ? "w-[7px]" : "w-[10px]"
          )}
        >
          <div
            ref={barLRef}
            style={{ transform: "scaleY(0)", transformOrigin: "bottom" }}
            className="absolute inset-0 bg-ink/90 will-change-transform"
          />
          <div
            ref={hotLRef}
            style={{
              bottom: `${faultBottomPct}%`,
              height: `${100 - faultBottomPct}%`,
              transform: "scaleY(0)",
              transformOrigin: "bottom",
            }}
            className="absolute inset-x-0 bg-fault will-change-transform"
          />
          <div
            ref={holdLRef}
            style={{ top: 0, opacity: 0, transform: "translate3d(0, 0, 0)" }}
            className="absolute inset-x-0 h-[2px] bg-warn pointer-events-none will-change-transform"
          />
        </div>

        {stereo && (
          <div className="relative w-[7px] h-full rounded-[2px] bg-segment-off overflow-hidden">
            <div
              ref={barRRef}
              style={{ transform: "scaleY(0)", transformOrigin: "bottom" }}
              className="absolute inset-0 bg-ink/90 will-change-transform"
            />
            <div
              ref={hotRRef}
              style={{
                bottom: `${faultBottomPct}%`,
                height: `${100 - faultBottomPct}%`,
                transform: "scaleY(0)",
                transformOrigin: "bottom",
              }}
              className="absolute inset-x-0 bg-fault will-change-transform"
            />
            <div
              ref={holdRRef}
              style={{ top: 0, opacity: 0, transform: "translate3d(0, 0, 0)" }}
              className="absolute inset-x-0 h-[2px] bg-warn pointer-events-none will-change-transform"
            />
          </div>
        )}

        {showGr && (
          <div className="ml-[2px] relative w-[4px] h-full rounded-[2px] bg-base border border-hairline overflow-hidden">
            <div
              ref={grRef}
              style={{ transform: "scaleY(0)", transformOrigin: "top" }}
              className="absolute inset-0 bg-warn/65 will-change-transform"
            />
          </div>
        )}

        {showScale && (
          <div className="relative w-6 ml-0.5 pointer-events-none">
            {METER_MARKS.map((m) => (
              <span
                key={m.label}
                style={{ bottom: `${meterDbToNorm(m.db) * 100}%` }}
                className="absolute left-0 translate-y-1/2 font-mono text-[10px] leading-none text-ink-dim tabular-nums"
              >
                {m.label}
              </span>
            ))}
          </div>
        )}
      </div>
    </div>
  );
});

/**
 * Dedicated vertical dB scale rail for the Meters screen.
 * Mirrors the exact top/bottom chrome of the adjacent meter cards so 0 / -6 / -12 / -20 / -40
 * align pixel-for-pixel with the meter track boxes.
 */
export function MeterScaleRail({
  rows = 2,
  className,
}: {
  rows?: 1 | 2;
  className?: string;
}) {
  return (
    <div
      className={cn(
        "w-7 h-full min-h-0 shrink-0 pointer-events-none flex flex-col p-1 border border-transparent",
        className
      )}
    >
      {/* Top spacer: 2px color bar + 4px margin + 24px clip latch + 4px margin */}
      <div className="h-[2px] mb-1 shrink-0" />
      <div className="h-6 mb-1 shrink-0" />

      {/* Tick rail matches the exact flex-1 meter track height */}
      <div className="relative flex-1 min-h-0">
        {METER_MARKS.map((m) => (
          <span
            key={m.label}
            style={{ bottom: `${meterDbToNorm(m.db) * 100}%` }}
            className="absolute right-1 translate-y-1/2 font-mono text-[10px] leading-none text-ink-dim tabular-nums"
          >
            {m.label}
          </span>
        ))}
      </div>

      {/* Bottom spacer matching the index + name text lines */}
      <div className="mt-1 shrink-0 flex flex-col">
        {rows === 2 && (
          <span className="font-mono text-[0.6875rem] leading-[1rem] invisible" aria-hidden="true">
            00
          </span>
        )}
        <span className="text-[0.6875rem] leading-[1rem] invisible" aria-hidden="true">
          X
        </span>
      </div>
    </div>
  );
}
