import * as React from "react";
import { meterBus } from "@/engine/meterBus";
import { faderDbToPos, faderPosToDb, formatDb } from "@/lib/tokens";
import { cn } from "@/lib/utils";

const SCALE_MARKS = [
  { label: "+10", db: 10 },
  { label: "0", db: 0, unity: true },
  { label: "-10", db: -10 },
  { label: "-20", db: -20 },
  { label: "-40", db: -40 },
  { label: "-60", db: -60 },
];

export interface FaderProps {
  stripId: string;
  label?: string;
  valueDb: number;
  disabled?: boolean;
  inert?: boolean;
  muted?: boolean;
  accentColor?: string;
  showScale?: boolean;
  /** Called imperatively during drag (non-React hot path / wire coalescer). */
  onDragLive?: (db: number) => void;
  /** Called on drag completion / keyboard / wheel to commit to React store. */
  onCommit: (db: number) => void;
  onReadoutTap?: () => void;
  className?: string;
}

/**
 * Zero-React-commit multi-touch PointerEvent console fader:
 * - Captures pointerId & target at pointerdown (multi-fader safe).
 * - Relative drag + lateral >= 120 px fine-drag (or Shift).
 * - Uses GPU-composited `translate3d` (zero `style.bottom` layout thrashing) during drag & remote sync.
 * - Commits to React state only on pointerup / pointercancel / lostpointercapture / keyboard / wheel.
 */
export const Fader = React.memo(function Fader({
  stripId,
  label,
  valueDb,
  disabled = false,
  inert = false,
  muted = false,
  accentColor,
  showScale = true,
  onDragLive,
  onCommit,
  onReadoutTap,
  className,
}: FaderProps) {
  const trackRef = React.useRef<HTMLDivElement>(null);
  const capRef = React.useRef<HTMLDivElement>(null);
  const fillRef = React.useRef<HTMLDivElement>(null);
  const readoutRef = React.useRef<HTMLButtonElement>(null);
  const travelRef = React.useRef(240);
  const valueDbRef = React.useRef(valueDb);
  valueDbRef.current = valueDb;
  const onCommitRef = React.useRef(onCommit);
  onCommitRef.current = onCommit;
  const disabledRef = React.useRef(disabled || inert);
  disabledRef.current = disabled || inert;

  const dragRef = React.useRef<{
    pointerId: number;
    startY: number;
    startX: number;
    startPos: number;
    fineFactor: number;
    lastDb: number;
    trackHeight: number;
    onDragLive?: (db: number) => void;
    onCommit: (db: number) => void;
  } | null>(null);

  const [dragging, setDragging] = React.useState(false);

  const applyVisual = React.useCallback((db: number) => {
    const pos = faderDbToPos(db);
    const travel = travelRef.current;
    const yPx = (1 - pos) * travel;
    if (capRef.current) {
      capRef.current.style.transform = `translate3d(-50%, ${yPx.toFixed(2)}px, 0)`;
    }
    if (fillRef.current) {
      fillRef.current.style.transform = `scaleY(${pos.toFixed(4)})`;
    }
    if (readoutRef.current && !inert) {
      readoutRef.current.textContent = formatDb(db);
    }
  }, [inert]);

  React.useEffect(() => {
    const el = trackRef.current;
    if (!el) return;
    const measure = () => {
      travelRef.current = Math.max(40, el.clientHeight - 22);
      if (!dragRef.current) applyVisual(valueDbRef.current);
    };
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, [applyVisual]);

  React.useLayoutEffect(() => {
    if (!dragRef.current) applyVisual(valueDb);
  }, [valueDb, applyVisual]);

  // Native non-passive wheel listener so preventDefault() never warns
  React.useEffect(() => {
    const el = trackRef.current;
    if (!el) return;
    const onWheel = (e: WheelEvent) => {
      if (disabledRef.current) return;
      e.preventDefault();
      const step = e.shiftKey ? 0.2 : 1.0;
      const cur = valueDbRef.current;
      const base = Number.isFinite(cur) ? cur : -60;
      const next = e.deltaY < 0 ? Math.min(10, base + step) : base - step < -89 ? -Infinity : base - step;
      onCommitRef.current(next);
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  }, []);

  // Subscribe to imperative remote/MIDI fader moves (zero React re-renders)
  React.useEffect(() => {
    return meterBus.subscribeRemoteFader(stripId, (remoteDb) => {
      if (!dragRef.current) applyVisual(remoteDb);
    });
  }, [stripId, applyVisual]);

  const handlePointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (disabled || inert || dragRef.current) return;
    if (e.button !== 0 && e.pointerType === "mouse") return;
    const track = trackRef.current;
    if (!track) return;
    e.preventDefault();
    track.setPointerCapture?.(e.pointerId);
    const travel = Math.max(40, track.clientHeight - 22);
    travelRef.current = travel;
    dragRef.current = {
      pointerId: e.pointerId,
      startY: e.clientY,
      startX: e.clientX,
      startPos: faderDbToPos(valueDb),
      fineFactor: e.shiftKey ? 0.2 : 1.0,
      lastDb: valueDb,
      trackHeight: travel,
      onDragLive,
      onCommit,
    };
    setDragging(true);
  };

  const handlePointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    const d = dragRef.current;
    if (!d || d.pointerId !== e.pointerId) return;
    e.preventDefault();
    const lateral = Math.abs(e.clientX - d.startX);
    const fineFactor = e.shiftKey || lateral >= 120 ? 0.2 : 1.0;
    if (fineFactor !== d.fineFactor) {
      // Re-anchor on fine-mode entry/exit so the cap never jumps
      d.startPos = faderDbToPos(d.lastDb);
      d.startY = e.clientY;
      d.fineFactor = fineFactor;
    }
    const deltaPos = ((d.startY - e.clientY) / d.trackHeight) * fineFactor;
    const nextPos = Math.max(0, Math.min(1, d.startPos + deltaPos));
    const nextDb = faderPosToDb(nextPos);
    d.lastDb = nextDb;
    // Imperative DOM + wire coalescer ONLY — zero React commits during drag!
    applyVisual(nextDb);
    d.onDragLive?.(nextDb);
  };

  const finishDrag = (e: React.PointerEvent<HTMLDivElement>) => {
    const d = dragRef.current;
    if (!d || d.pointerId !== e.pointerId) return;
    dragRef.current = null;
    setDragging(false);
    try {
      trackRef.current?.releasePointerCapture?.(e.pointerId);
    } catch {
      // ignore
    }
    d.onCommit(d.lastDb);
  };

  const handleKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (disabled || inert) return;
    const step = e.shiftKey ? 0.1 : 1.0;
    const base = Number.isFinite(valueDb) ? valueDb : -60;
    if (e.key === "Enter" && onReadoutTap) {
      e.preventDefault();
      onReadoutTap();
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      onCommit(Math.min(10, base + step));
    } else if (e.key === "ArrowDown") {
      e.preventDefault();
      onCommit(base - step < -89 ? -Infinity : base - step);
    } else if (e.key === "0") {
      e.preventDefault();
      onCommit(0);
    }
  };

  const initialPos = faderDbToPos(valueDb);

  return (
    <div className={cn("flex flex-col items-center h-full min-h-0 select-none", className)}>
      <div className="relative flex-1 w-full min-h-0 flex items-stretch justify-center gap-1">
        {showScale && (
          <div className="relative w-6 shrink-0 pointer-events-none my-[11px]">
            {SCALE_MARKS.map((m) => {
              const p = faderDbToPos(m.db) * 100;
              return (
                <span
                  key={m.label}
                  style={{ bottom: `${p}%` }}
                  className={cn(
                    "absolute right-0.5 translate-y-1/2 font-mono text-[11px] leading-none tabular-nums",
                    m.unity ? "text-ink font-semibold" : "text-ink-dim"
                  )}
                >
                  {m.label}
                </span>
              );
            })}
          </div>
        )}

        <div
          ref={trackRef}
          role="slider"
          tabIndex={disabled || inert ? -1 : 0}
          aria-label={`Fader ${label ?? stripId}`}
          aria-valuemin={-90}
          aria-valuemax={10}
          aria-valuenow={Number.isFinite(valueDb) ? Math.round(valueDb * 10) / 10 : -90}
          aria-valuetext={`${formatDb(valueDb)} dB`}
          aria-disabled={disabled || inert}
          data-fader-track="true"
          onPointerDown={handlePointerDown}
          onPointerMove={handlePointerMove}
          onPointerUp={finishDrag}
          onPointerCancel={finishDrag}
          onLostPointerCapture={finishDrag}
          onKeyDown={handleKeyDown}
          onContextMenu={(e) => e.preventDefault()}
          className={cn(
            "relative w-12 min-w-[48px] h-full flex items-center justify-center touch-none cursor-ns-resize",
            (disabled || inert) && "cursor-default opacity-45"
          )}
        >
          <div className="relative w-2 h-[calc(100%-22px)] rounded-full console-well overflow-hidden">
            <div
              style={{ bottom: `${faderDbToPos(0) * 100}%` }}
              className="absolute -left-2 -right-2 h-px bg-ink-dim/80 pointer-events-none"
            />
            {!inert && (
              <div
                ref={fillRef}
                style={{
                  transform: `scaleY(${initialPos.toFixed(4)})`,
                  transformOrigin: "bottom",
                  backgroundColor: muted ? "#4D4D4D" : accentColor ?? "#346BF1",
                }}
                className="absolute inset-0 opacity-75 pointer-events-none will-change-transform"
              />
            )}
          </div>

          <div
            style={{ bottom: `calc(11px + (100% - 22px) * ${faderDbToPos(0)})` }}
            className="absolute left-0.5 right-0.5 h-px bg-hairline pointer-events-none"
          />

          {/* Contoured 38×22 fader cap moved via GPU translate3d */}
          <div
            ref={capRef}
            style={{ top: 0, transform: `translate3d(-50%, ${((1 - initialPos) * 240).toFixed(2)}px, 0)` }}
            className={cn(
              "absolute left-1/2 w-[38px] h-[22px] rounded-[4px] flex items-center justify-center pointer-events-none will-change-transform",
              inert
                ? "border border-dashed border-ink-faint bg-transparent"
                : dragging
                  ? "fader-cap fader-cap-active"
                  : "fader-cap"
            )}
          >
            {!inert && (
              <span
                className={cn(
                  "block w-[28px] h-[2px] rounded-full",
                  muted ? "bg-ink-dim" : "bg-ink"
                )}
              />
            )}
          </div>
        </div>
      </div>

      <button
        ref={readoutRef}
        type="button"
        disabled={disabled || inert || !onReadoutTap}
        onClick={onReadoutTap}
        className={cn(
          "mt-1 h-12 min-h-12 min-w-12 px-1.5 rounded-[4px] font-mono text-[13px] leading-none tabular-nums text-center cursor-pointer",
          "hover:bg-hover-fill hover:text-ink",
          muted ? "text-ink-dim" : "text-ink",
          (disabled || inert) && "text-ink-faint cursor-default"
        )}
        title={onReadoutTap ? "Tap to enter level" : undefined}
      >
        {inert ? "—" : formatDb(valueDb)}
      </button>
    </div>
  );
});
