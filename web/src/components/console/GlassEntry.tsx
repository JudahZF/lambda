import * as React from "react";
import { Button } from "@/components/ui/button";
import type { ActiveOverlay } from "@/engine/types";
import { formatPan, parseTypedValue } from "@/lib/tokens";

type NumberPadProps = Omit<Extract<ActiveOverlay, { kind: "numpad" }>, "kind"> & {
  onClose: () => void;
};

/**
 * Touch-first Number Pad (ui-design.md §3.3):
 * - 68 px key height (`h-[4.25rem]`)
 * - Strict range validation & unit parsing ("Cannot read" on invalid input)
 */
export function NumberPad({
  title,
  unit,
  min,
  max,
  current,
  allowOff = false,
  step,
  onCommit,
  onClose,
}: NumberPadProps) {
  const pan = unit === "pan";
  const canMute = unit === "dB" && allowOff;
  const [draft, setDraft] = React.useState(
    pan ? formatPan(current) : Number.isFinite(current) ? String(current) : canMute ? "-∞" : ""
  );
  const [error, setError] = React.useState<string | null>(null);
  const replace = React.useRef(true);

  const edit = (value: string) => {
    setError(null);
    replace.current = false;
    setDraft(value);
  };

  const append = (ch: string) => {
    const text = replace.current ? "" : draft;
    if (pan && (ch === "L" || ch === "R")) {
      edit(ch + text.replace(/[LRC]/gi, ""));
    } else if (ch === "C" || ch === "-∞") {
      edit(ch);
      replace.current = true;
    } else {
      edit(text + ch);
    }
  };

  const commit = () => {
    const value = parseTypedValue(draft, unit);
    if (value === null || (!Number.isFinite(value) && !(canMute && value === -Infinity))) {
      setError(pan ? "Choose L or R and enter 0 to 100, or choose C" : "Enter a valid value");
      return;
    }
    if (Number.isFinite(value) && (value < min || value > max)) {
      setError(`Range ${min} to ${max} ${unit}`);
      return;
    }
    if (step && Math.abs((value - min) / step - Math.round((value - min) / step)) > 1e-6) {
      setError(`Use steps of ${step} ${unit}`);
      return;
    }
    onCommit(value);
    onClose();
  };

  const keys = ["7", "8", "9", "4", "5", "6", "1", "2", "3",
    ...(pan ? ["L", "0", "R"] : ["-", "0", "."])];

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/65"
      onClick={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div className="w-[24rem] rounded-[10px] border border-hairline bg-surface p-4 shadow-2xl flex flex-col gap-3">
        <div className="flex items-center justify-between">
          <h2 className="text-[1.0625rem] font-semibold text-ink">{title}</h2>
          <span className="font-mono text-[0.875rem] text-ink-dim">{unit}</span>
        </div>

        <div className="rounded-[6px] console-well px-3 py-2 flex items-center justify-between min-h-[3.5rem]">
          <input
            aria-label={title}
            autoFocus
            inputMode="none"
            autoComplete="off"
            className="min-w-0 flex-1 font-mono text-[1.5rem] text-ink tabular-nums"
            value={draft}
            onFocus={(e) => e.target.select()}
            onChange={(e) => edit(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.repeat) commit();
            }}
          />
          <span className="font-mono text-[0.875rem] text-ink-dim">{unit}</span>
        </div>

        {error && <p role="alert" className="text-[0.875rem] text-fault">{error}</p>}

        <div className="grid grid-cols-3 gap-2">
          {keys.map((k) => (
            <button
              key={k}
              type="button"
              onClick={() => append(k)}
              className="h-[4.25rem] rounded-[6px] border border-hairline bg-hover-fill console-keycap text-[1.375rem] font-medium text-ink cursor-pointer active:bg-segment-off"
            >
              {k}
            </button>
          ))}
        </div>

        <div className="flex gap-2 [&>button]:flex-1">
          <Button size="control" variant="outline" onClick={() => edit(draft.slice(0, -1))}>Back</Button>
          <Button size="control" variant="outline" onClick={() => edit("")}>Clear</Button>
          {canMute && <Button size="control" variant="outline" onClick={() => append("-∞")}>−∞</Button>}
          {pan && <Button size="control" variant="outline" onClick={() => append("C")}>C</Button>}
        </div>
        <div className="grid grid-cols-2 gap-2">
          <Button size="control" variant="outline" onClick={onClose}>Cancel</Button>
          <Button size="control" variant="primary" onClick={commit}>Apply</Button>
        </div>
      </div>
    </div>
  );
}

/** Docked On-Screen QWERTY Keyboard (60 px key height; never dismisses active popovers). */
export function TouchKeyboard({
  label,
  initialValue,
  onCommit,
  onClose,
}: {
  label: string;
  initialValue: string;
  onCommit: (value: string) => void;
  onClose: () => void;
}) {
  const [text, setText] = React.useState(initialValue);
  const rows = [
    ["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"],
    ["Q", "W", "E", "R", "T", "Y", "U", "I", "O", "P"],
    ["A", "S", "D", "F", "G", "H", "J", "K", "L"],
    ["Z", "X", "C", "V", "B", "N", "M", "-"],
  ];

  return (
    <div
      data-touch-keyboard="true"
      className="fixed inset-x-0 bottom-0 z-[60] border-t border-hairline bg-surface p-3 shadow-2xl flex flex-col gap-2"
    >
      <div className="flex items-center gap-3">
        <span className="text-[0.875rem] text-ink-dim">{label}</span>
        <div className="flex-1 h-[3rem] rounded-[6px] console-well px-3 flex items-center font-mono text-[1rem] text-ink">
          {text}
          <span className="ml-0.5 inline-block w-0.5 h-5 bg-accent" />
        </div>
        <Button size="row" variant="outline" onClick={() => setText((t) => t.slice(0, -1))}>
          Backspace
        </Button>
        <Button size="row" variant="outline" onClick={onClose}>
          Cancel
        </Button>
        <Button
          size="row"
          variant="primary"
          onClick={() => {
            onCommit(text);
            onClose();
          }}
        >
          Done
        </Button>
      </div>
      {rows.map((row, ri) => (
        <div key={ri} className="flex justify-center gap-1.5">
          {row.map((ch) => (
            <button
              key={ch}
              type="button"
              onClick={() => setText((t) => t + ch)}
              className="h-[3.75rem] min-w-[4rem] flex-1 max-w-[5.5rem] rounded-[6px] border border-hairline bg-hover-fill console-keycap text-[1.25rem] text-ink cursor-pointer active:bg-segment-off"
            >
              {ch}
            </button>
          ))}
        </div>
      ))}
      <div className="flex justify-center">
        <button
          type="button"
          onClick={() => setText((t) => t + " ")}
          className="h-[3.5rem] w-[26rem] rounded-[6px] border border-hairline bg-hover-fill console-keycap text-[1rem] text-ink cursor-pointer active:bg-segment-off"
        >
          Space
        </button>
      </div>
    </div>
  );
}
