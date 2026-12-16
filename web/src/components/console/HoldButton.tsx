import * as React from "react";
import { cn } from "@/lib/utils";

export interface HoldButtonProps {
  label: string;
  active: boolean;
  disabled?: boolean;
  disabledReason?: string;
  title?: string;
  holdMs?: number;
  onTrigger: () => void;
  onShortPress?: () => void;
  className?: string;
}

/**
 * Safety HoldButton (ui-design.md §5 — 48V Phantom Power & Unlock guard):
 * - Requires continuous pointer hold for `holdMs` (default 1000 ms) while pointer stays inside bounds.
 * - Cancels immediately if pointer slides out of bounds OR if `disabled` flips true mid-hold.
 * - Keyboard Space/Enter is explicitly blocked (a key never switches 48V).
 */
export function HoldButton({
  label,
  active,
  disabled = false,
  disabledReason,
  title,
  holdMs = 1000,
  onTrigger,
  onShortPress,
  className,
}: HoldButtonProps) {
  const btnRef = React.useRef<HTMLButtonElement>(null);
  const fillRef = React.useRef<HTMLDivElement>(null);
  const stateRef = React.useRef<{
    pointerId: number;
    startMs: number;
    rafId: number | null;
    triggered: boolean;
  } | null>(null);
  const [hint, setHint] = React.useState(false);

  const resetProgress = React.useCallback(() => {
    const s = stateRef.current;
    if (s?.rafId !== null && s?.rafId !== undefined) {
      cancelAnimationFrame(s.rafId);
    }
    stateRef.current = null;
    if (fillRef.current) {
      fillRef.current.style.transform = "scaleX(0)";
    }
  }, []);

  React.useEffect(() => resetProgress, [resetProgress]);

  // Cancel immediately if control becomes disabled mid-hold
  React.useEffect(() => {
    if (disabled) resetProgress();
  }, [disabled, resetProgress]);

  const handlePointerDown = (e: React.PointerEvent<HTMLButtonElement>) => {
    if (disabled) return;
    if (e.button !== 0 && e.pointerType === "mouse") return;
    e.preventDefault();
    btnRef.current?.setPointerCapture?.(e.pointerId);
    const startMs = performance.now();
    const rec = { pointerId: e.pointerId, startMs, rafId: null as number | null, triggered: false };
    stateRef.current = rec;

    const tick = (now: number) => {
      if (stateRef.current !== rec) return;
      const frac = Math.min(1, (now - rec.startMs) / holdMs);
      if (fillRef.current) {
        fillRef.current.style.transform = `scaleX(${frac.toFixed(4)})`;
      }
      if (frac >= 1) {
        rec.triggered = true;
        resetProgress();
        onTrigger();
        return;
      }
      rec.rafId = requestAnimationFrame(tick);
    };
    rec.rafId = requestAnimationFrame(tick);
  };

  const handlePointerMove = (e: React.PointerEvent<HTMLButtonElement>) => {
    const s = stateRef.current;
    if (!s || s.pointerId !== e.pointerId) return;
    const rect = btnRef.current?.getBoundingClientRect();
    if (!rect) return;
    const inside =
      e.clientX >= rect.left &&
      e.clientX <= rect.right &&
      e.clientY >= rect.top &&
      e.clientY <= rect.bottom;
    if (!inside) {
      resetProgress();
    }
  };

  const handlePointerUp = (e: React.PointerEvent<HTMLButtonElement>) => {
    const s = stateRef.current;
    if (!s || s.pointerId !== e.pointerId) return;
    const wasTriggered = s.triggered;
    resetProgress();
    try {
      btnRef.current?.releasePointerCapture(e.pointerId);
    } catch {
      // ignore
    }
    if (!wasTriggered) {
      setHint(true);
      onShortPress?.();
      window.setTimeout(() => setHint(false), 3000);
    }
  };

  return (
    <div className="inline-flex items-center gap-2">
      <button
        ref={btnRef}
        type="button"
        disabled={disabled}
        title={disabled ? disabledReason : (title ?? `Hold for ${Math.round(holdMs / 100) / 10} s`)}
        aria-pressed={active}
        onPointerDown={handlePointerDown}
        onPointerMove={handlePointerMove}
        onPointerUp={handlePointerUp}
        onPointerCancel={resetProgress}
        onLostPointerCapture={resetProgress}
        onKeyDown={(e) => {
          // Contract: a key never holds or toggles 48V phantom power.
          if (e.key === " " || e.key === "Enter") {
            e.preventDefault();
          }
        }}
        onContextMenu={(e) => e.preventDefault()}
        className={cn(
          "relative overflow-hidden h-[3rem] min-w-[5.5rem] px-3 rounded-[6px] border font-medium text-[0.9375rem] select-none touch-none cursor-pointer console-keycap",
          active
            ? "bg-fault text-background font-semibold border-fault"
            : "bg-hover-fill text-ink border-hairline",
          disabled && "opacity-40 cursor-default",
          className
        )}
      >
        <div
          ref={fillRef}
          style={{ transform: "scaleX(0)", transformOrigin: "left" }}
          className="absolute inset-0 bg-fault/55 pointer-events-none"
        />
        <span className="relative z-10">{label}</span>
      </button>
      {hint && <span className="text-[0.8125rem] text-warn">Hold for 1 s</span>}
    </div>
  );
}
