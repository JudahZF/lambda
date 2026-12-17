import * as React from "react";
import { Button } from "@/components/ui/button";
import { lambdaStore } from "@/engine/store";
import { cn } from "@/lib/utils";

export interface RelativeTrackProps {
  label: string;
  showValue: number;
  deviceValue: number;
  min: number;
  max: number;
  step: number;
  unit: "dB" | "ms" | ":1" | "%";
  disabled?: boolean;
  disabledReason?: string;
  onChange: (value: number) => void;
  readoutTitle?: string;
}

/**
 * Stepped relative drag track for remote preamp Gain & HPF (ui-design.md §5):
 * - − and + step one device value (48x48 targets).
 * - Drag is relative (tap never jumps gain), throttled to at most one send per 100 ms,
 *   and always flushes the final value on release.
 * - Shows a warn tick when deviceValue differs from showValue.
 */
export function RelativeTrack({
  label,
  showValue,
  deviceValue,
  min,
  max,
  step,
  unit,
  disabled = false,
  disabledReason,
  onChange,
  readoutTitle,
}: RelativeTrackProps) {
  const trackRef = React.useRef<HTMLDivElement>(null);
  const dragRef = React.useRef<{
    pointerId: number;
    startX: number;
    startValue: number;
    width: number;
    lastSentMs: number;
    latestValue: number;
    moved: boolean;
  } | null>(null);
  const [draggingVal, setDraggingVal] = React.useState<number | null>(null);

  const openPad = () => lambdaStore.setOverlay({
    kind: "numpad", title: readoutTitle ?? label, min, max, step, unit,
    current: showValue, onCommit: onChange,
  });

  const snap = (v: number) => {
    const clamped = Math.max(min, Math.min(max, v));
    return Math.round((clamped - min) / step) * step + min;
  };

  const handlePointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if (disabled) return;
    const rect = trackRef.current?.getBoundingClientRect();
    if (!rect) return;
    e.preventDefault();
    trackRef.current?.setPointerCapture?.(e.pointerId);
    dragRef.current = {
      pointerId: e.pointerId,
      startX: e.clientX,
      startValue: showValue,
      width: Math.max(80, rect.width),
      lastSentMs: 0,
      latestValue: showValue,
      moved: false,
    };
  };

  const handlePointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    const d = dragRef.current;
    if (!d || d.pointerId !== e.pointerId) return;
    e.preventDefault();
    if (!d.moved && Math.abs(e.clientX - d.startX) < 4) return;
    d.moved = true;
    const scale = e.shiftKey ? 0.1 : 1.0;
    const delta = ((e.clientX - d.startX) / d.width) * (max - min) * scale;
    const next = snap(d.startValue + delta);
    d.latestValue = next;
    setDraggingVal(next);
    const now = performance.now();
    if (now - d.lastSentMs >= 100) {
      d.lastSentMs = now;
      onChange(next);
    }
  };

  const handlePointerUp = (e: React.PointerEvent<HTMLDivElement>) => {
    const d = dragRef.current;
    if (!d || d.pointerId !== e.pointerId) return;
    dragRef.current = null;
    setDraggingVal(null);
    try {
      trackRef.current?.releasePointerCapture?.(e.pointerId);
    } catch {
      // ignore
    }
    // Only commit when actually dragged past deadband (a plain tap never submits)
    if (d.moved) {
      onChange(d.latestValue);
    }
  };

  const handlePointerCancel = (e: React.PointerEvent<HTMLDivElement>) => {
    const d = dragRef.current;
    if (!d || d.pointerId !== e.pointerId) return;
    dragRef.current = null;
    setDraggingVal(null);
    try {
      trackRef.current?.releasePointerCapture?.(e.pointerId);
    } catch {
      // ignore
    }
  };

  const activeVal = draggingVal ?? showValue;
  const showPct = ((activeVal - min) / Math.max(1, max - min)) * 100;
  const devPct = ((deviceValue - min) / Math.max(1, max - min)) * 100;
  const differs = Math.abs(deviceValue - showValue) > step * 0.25;

  return (
    <div className="flex flex-col gap-1.5">
      <div className="flex items-center justify-between">
        <span className="text-[0.875rem] text-ink-dim">{label}</span>
        {draggingVal !== null && (
          <span className="font-mono text-[0.875rem] text-accent tabular-nums">
            Target {draggingVal.toFixed(1)} {unit} · Device {deviceValue.toFixed(1)} {unit}
          </span>
        )}
      </div>
      <div className="flex items-center gap-2">
        <Button
          size="row"
          variant="outline"
          disabled={disabled || showValue <= min}
          disabledReason={disabledReason}
          onClick={() => onChange(snap(showValue - step))}
          aria-label={`Decrease ${label}`}
        >
          −
        </Button>

        <div
          ref={trackRef}
          role="slider"
          tabIndex={disabled ? -1 : 0}
          aria-label={label}
          aria-disabled={disabled}
          aria-valuemin={min}
          aria-valuemax={max}
          aria-valuenow={activeVal}
          onPointerDown={handlePointerDown}
          onPointerMove={handlePointerMove}
          onPointerUp={handlePointerUp}
          onPointerCancel={handlePointerCancel}
          onLostPointerCapture={handlePointerCancel}
          onKeyDown={(e) => {
            if (disabled) return;
            if (e.key === "Enter") {
              e.preventDefault();
              openPad();
            } else if (e.key === "ArrowLeft" || e.key === "ArrowDown") {
              e.preventDefault();
              onChange(snap(showValue - step));
            } else if (e.key === "ArrowRight" || e.key === "ArrowUp") {
              e.preventDefault();
              onChange(snap(showValue + step));
            }
          }}
          className={cn(
            "relative flex-1 h-[3rem] rounded-[6px] console-well touch-none cursor-ew-resize flex items-center px-3",
            disabled && "opacity-40 cursor-default"
          )}
        >
          <div className="relative w-full h-1.5 rounded-full bg-segment-off">
            <div
              style={{ width: `${showPct}%` }}
              className="absolute inset-y-0 left-0 rounded-full bg-accent"
            />
            {differs && (
              <div
                style={{ left: `${devPct}%` }}
                title={`Device value: ${deviceValue.toFixed(1)} ${unit}`}
                className="absolute -top-2 w-[3px] h-5 -translate-x-1/2 bg-warn rounded-full"
              />
            )}
            <div
              style={{ left: `${showPct}%` }}
              className="absolute top-1/2 -translate-x-1/2 -translate-y-1/2 w-4 h-7 rounded-[4px] bg-ink border border-hairline shadow"
            />
          </div>
        </div>

        <Button
          size="row"
          variant="outline"
          disabled={disabled || showValue >= max}
          disabledReason={disabledReason}
          onClick={() => onChange(snap(showValue + step))}
          aria-label={`Increase ${label}`}
        >
          +
        </Button>

        <button
          type="button"
          disabled={disabled}
          onClick={openPad}
          className="h-[3rem] min-w-[5.25rem] px-2 rounded-[6px] border border-hairline bg-base font-mono text-[0.875rem] text-ink tabular-nums hover:bg-hover-fill cursor-pointer"
        >
          {deviceValue.toFixed(1)} {unit}
        </button>
      </div>
    </div>
  );
}
