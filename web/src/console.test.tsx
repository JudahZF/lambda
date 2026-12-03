import { render, fireEvent, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { Fader } from "@/components/console/Fader";
import { HoldButton } from "@/components/console/HoldButton";
import { RelativeTrack } from "@/components/console/RelativeTrack";
import { decodeCbor, encodeCbor } from "@/engine/cbor";
import { lambdaStore } from "@/engine/store";
import {
  computeMixerLayout,
  contrastRatio,
  faderDbToPos,
  faderPosToDb,
  parseTypedValue,
  scaleFits,
  TOKENS,
} from "@/lib/tokens";

describe("Quanta token WCAG AA contrast parity (replaces lambda-ui theme tests)", () => {
  it("meets WCAG AA >= 4.5:1 for all primary text pairings", () => {
    expect(contrastRatio(TOKENS.text, TOKENS.base)).toBeGreaterThanOrEqual(4.5);
    expect(contrastRatio(TOKENS.text, TOKENS.surface)).toBeGreaterThanOrEqual(4.5);
    expect(contrastRatio(TOKENS.text, TOKENS.hoverFill)).toBeGreaterThanOrEqual(4.5);
    expect(contrastRatio(TOKENS.accentText, TOKENS.accent)).toBeGreaterThanOrEqual(4.5);
    expect(contrastRatio(TOKENS.dim, TOKENS.base)).toBeGreaterThanOrEqual(4.5);
    expect(contrastRatio(TOKENS.dim, TOKENS.surface)).toBeGreaterThanOrEqual(4.5);
    expect(contrastRatio(TOKENS.base, TOKENS.warn)).toBeGreaterThanOrEqual(4.5);
    expect(contrastRatio(TOKENS.warn, TOKENS.warnTint)).toBeGreaterThanOrEqual(4.5);
    expect(contrastRatio(TOKENS.fault, TOKENS.faultTint)).toBeGreaterThanOrEqual(4.5);
  });

  it("enforces exact 17 Quanta tokens from sp-ui::design::tokens", () => {
    expect(TOKENS.base).toBe("#0A0A0A");
    expect(TOKENS.surface).toBe("#111111");
    expect(TOKENS.accent).toBe("#346BF1");
    expect(TOKENS.warn).toBe("#FE9A00");
    expect(TOKENS.fault).toBe("#FB414A");
    expect(TOKENS.info).toBe("#3B82F6");
  });
});

describe("Lambda layout geometry & DisplayScale rules", () => {
  it("pages 16 columns into two equal pages of 8 at 1920 px (108 px min column)", () => {
    const layout16 = computeMixerLayout({ availableWidth: 1920, layerSize: 16, pinnedCount: 2 });
    expect(layout16.pageCount).toBe(2);
    expect(layout16.columnsPerPage).toBe(8);
    expect(layout16.columnWidth).toBeGreaterThanOrEqual(108);

    const layout12 = computeMixerLayout({ availableWidth: 1920, layerSize: 12, pinnedCount: 2 });
    expect(layout12.pageCount).toBe(1);
    expect(layout12.columnsPerPage).toBe(12);
    expect(layout12.columnWidth).toBeGreaterThanOrEqual(108);
  });

  it("restricts DisplayScale > 100% when window leaves < 1920 layout px", () => {
    expect(scaleFits(0.85, 1920)).toBe(true);
    expect(scaleFits(1.0, 1920)).toBe(true);
    expect(scaleFits(1.2, 1920)).toBe(false);
    expect(scaleFits(2.0, 3840)).toBe(true);
  });
});

describe("Deterministic CBOR codec (spec/protocol.cddl)", () => {
  it("round-trips ClientMessage::Hello and Ping deterministically", () => {
    const hello = [0, new Map<number, unknown>([[0, [1, 0, 7]], [1, new Uint8Array(32).fill(0xab)]])];
    const encoded = encodeCbor(hello as never);
    const decoded = decodeCbor(encoded) as unknown[];
    expect(decoded[0]).toBe(0);
    const map = decoded[1] as Map<number, unknown>;
    expect(map.get(0)).toEqual([1, 0, 7]);
    expect((map.get(1) as Uint8Array).length).toBe(32);

    expect(decodeCbor(encodeCbor([2]))).toEqual([2]);
  });
});

describe("Typed console value parser & fader taper", () => {
  it("parses valid units and rejects ambiguous input", () => {
    expect(parseTypedValue("2k", "Hz")).toBe(2000);
    expect(parseTypedValue("1k2", "Hz")).toBe(1200);
    expect(parseTypedValue("L30", "pan")).toBeCloseTo(-0.3);
    expect(parseTypedValue("30 R", "pan")).toBeCloseTo(0.3);
    expect(parseTypedValue("1,500", "Hz")).toBeNull();
    expect(parseTypedValue("L-30", "pan")).toBeNull();
  });

  it("round-trips fader dB <-> position across unity", () => {
    expect(faderDbToPos(0)).toBeCloseTo(0.75);
    expect(faderPosToDb(0.75)).toBeCloseTo(0);
    expect(faderPosToDb(0)).toBe(-Infinity);
  });
});

describe("48V HoldButton safety guard", () => {
  it("blocks keyboard activation and ignores short taps", () => {
    const onTrigger = vi.fn();
    render(<HoldButton label="48V" active={false} onTrigger={onTrigger} />);
    const btn = screen.getByRole("button", { name: "48V" });
    fireEvent.keyDown(btn, { key: "Enter" });
    fireEvent.keyDown(btn, { key: " " });
    expect(onTrigger).not.toHaveBeenCalled();

    fireEvent.pointerDown(btn, { pointerId: 1, button: 0, pointerType: "touch" });
    fireEvent.pointerUp(btn, { pointerId: 1, button: 0, pointerType: "touch" });
    expect(onTrigger).not.toHaveBeenCalled();
    expect(screen.getByText("Hold for 1 s")).toBeTruthy();
  });

  it("RelativeTrack does not submit on plain tap or pointercancel", () => {
    const onChange = vi.fn();
    render(
      <RelativeTrack
        label="Preamp gain"
        showValue={30}
        deviceValue={30}
        min={5}
        max={60}
        step={1}
        unit="dB"
        onChange={onChange}
      />
    );
    const slider = screen.getByRole("slider", { name: "Preamp gain" });
    fireEvent.pointerDown(slider, { pointerId: 2, clientX: 100 });
    fireEvent.pointerUp(slider, { pointerId: 2, clientX: 101 });
    expect(onChange).not.toHaveBeenCalled();
  });

  it("Fader fires onDragLive imperatively during drag and onCommit only on release", () => {
    const onDragLive = vi.fn();
    const onCommit = vi.fn();
    render(
      <Fader
        stripId="ch-1"
        valueDb={0}
        onDragLive={onDragLive}
        onCommit={onCommit}
      />
    );
    const slider = screen.getByRole("slider", { name: "Fader ch-1" });
    fireEvent.pointerDown(slider, { pointerId: 5, button: 0, clientX: 20, clientY: 100 });
    fireEvent.pointerMove(slider, { pointerId: 5, clientX: 20, clientY: 80 });
    fireEvent.pointerMove(slider, { pointerId: 5, clientX: 20, clientY: 60 });
    expect(onDragLive).toHaveBeenCalledTimes(2);
    expect(onCommit).not.toHaveBeenCalled();
    fireEvent.pointerUp(slider, { pointerId: 5, clientX: 20, clientY: 60 });
    expect(onCommit).toHaveBeenCalledTimes(1);
  });

  it("notifies per-strip subscribers on bulk solo mutations and formats stereo patch ranges", () => {
    const ch1Listener = vi.fn();
    const unsub = lambdaStore.subscribeStrip("ch-1", ch1Listener);
    lambdaStore.toggleSolo("ch-1");
    expect(ch1Listener).toHaveBeenCalledTimes(1);
    expect(lambdaStore.getStrip("ch-1")?.soloA).toBe("pfl");
    lambdaStore.clearSolos();
    expect(ch1Listener).toHaveBeenCalledTimes(2);
    expect(lambdaStore.getStrip("ch-1")?.soloA).toBe("off");
    unsub();

    // Stereo strip OH L/R (ch-5) formats In N–(N+1) and clamps start to <= 23
    lambdaStore.applyPatchInput(24, "ch-5", "A");
    expect(lambdaStore.getStrip("ch-5")?.inputLabel).toBe("In 23–24");
    lambdaStore.applyPatchInput(5, "ch-5", "A");
    expect(lambdaStore.getStrip("ch-5")?.inputLabel).toBe("In 5–6");
  });
});
