import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { NameBar, SoftKeyBar } from "@/components/console/BottomBars";
import { NumberPad } from "@/components/console/GlassEntry";
import { ActiveOverlays } from "@/components/console/Overlays";
import { TopBar } from "@/components/console/TopBar";
import { createDemoShow } from "@/engine/demoShow";
import { meterBus } from "@/engine/meterBus";
import { copyProcessing, pasteProcessing, resetProcessing } from "@/engine/processing";
import { canEditPreamp, canSendToBus, lambdaStore } from "@/engine/store";
import { MixerScreen } from "@/screens/MixerScreen";
import PatchScreen from "@/screens/PatchScreen";
import RecorderScreen from "@/screens/RecorderScreen";
import { StripScreen } from "@/screens/StripScreen";

afterEach(() => {
  cleanup();
  lambdaStore.setOverlay({ kind: "none" });
  lambdaStore.setVerb(null);
  lambdaStore.setMixBus(null);
  lambdaStore.setLayer(0);
  lambdaStore.selectStrip("ch-9");
});

it("clears processing without moving the fader, unmuting, rerouting or replacing inserts", () => {
  const strip = createDemoShow().strips[0];
  const before = { ...strip, mute: true, faderDb: -32, trimDb: 6, pan: -0.8 };
  const after = resetProcessing(before);
  expect(after).toMatchObject({ mute: true, faderDb: -32, trimDb: 0, pan: 0, sends: before.sends });
  expect(after.inserts.map((fx) => fx?.id)).toEqual(before.inserts.map((fx) => fx?.id));
  expect(after.inserts[1]?.eqBands?.every((band) => band.gainDb === 0)).toBe(true);
  expect(after.inserts[3]).toEqual(before.inserts[3]);
});

it("copies settings by value, reuses matching processors and allocates plug-ins independently", () => {
  const [source, dest] = createDemoShow().strips;
  const copy = copyProcessing(source);
  expect(copy.inserts[1]).not.toHaveProperty("id");
  const after = pasteProcessing(dest, copy);
  expect(after.inserts[1]?.id).toBe(dest.inserts[1]?.id);
  expect(after.inserts[1]?.eqBands).toEqual(source.inserts[1]?.eqBands);
  expect(after.inserts[1]?.eqBands).not.toBe(copy.inserts[1]?.eqBands);
  expect(after.inserts[3]?.id).toBeTruthy();
  expect(after.inserts[3]?.id).not.toBe(source.inserts[3]?.id);
  expect(after.faderDb).toBe(dest.faderDb);
  expect(after.sends).toEqual(dest.sends);
});

it("uses the same send for keys and typed values in Mixer and Strip, leaving both masters alone", () => {
  const strip = lambdaStore.getStrip("ch-1")!;
  const before = strip.sends[0];
  lambdaStore.selectStrip(strip.id);
  lambdaStore.setMixBus(before.busId);
  const label = `Fader ${strip.id}:send:${before.busId}`;
  const mix = render(<MixerScreen containerWidth={1920} />);
  fireEvent.keyDown(screen.getByRole("slider", { name: label }), { key: "ArrowUp" });
  expect(lambdaStore.getStrip(strip.id)?.sends[0].levelDb).toBe(before.levelDb + 1);
  mix.unmount();
  render(<><StripScreen containerWidth={1920} contentHeight={868} /><ActiveOverlays windowWidth={1920} /></>);
  expect(screen.getByRole("slider", { name: "Fader main" })).toBeTruthy();
  fireEvent.keyDown(screen.getByRole("slider", { name: label }), { key: "Enter" });
  const input = screen.getByRole("textbox");
  fireEvent.change(input, { target: { value: "-16.5" } });
  fireEvent.keyDown(input, { key: "Enter" });
  expect(lambdaStore.getStrip(strip.id)?.sends[0].levelDb).toBe(-16.5);
  expect(lambdaStore.getStrip(strip.id)?.faderDb).toBe(strip.faderDb);
  act(() => lambdaStore.setSendLevelDb(strip.id, before.busId, before.levelDb));
});

it("keeps a missing send inert, adds it off, and blocks feedback through another bus", () => {
  const [a, b, c] = lambdaStore.getState().strips.filter((strip) => strip.kind === "bus");
  lambdaStore.setMixBus(b.id);
  lambdaStore.setLayer(1);
  render(<MixerScreen containerWidth={1920} />);
  const column = within(screen.getByTestId(`strip-col-${a.id}`));
  const fader = column.getByRole("slider");
  expect(fader.getAttribute("aria-disabled")).toBe("true");
  fireEvent.keyDown(fader, { key: "ArrowUp" });
  expect(lambdaStore.getStrip(a.id)?.faderDb).toBe(a.faderDb);
  fireEvent.click(column.getByText("+ Send"));
  expect(lambdaStore.getStrip(a.id)?.sends[0]).toMatchObject({ on: false, levelDb: -Infinity });
  act(() => lambdaStore.addSendToBus(b.id, c.id));
  expect(canSendToBus(lambdaStore.getState().strips, c, a.id)).toBe(false);
  expect(canSendToBus(lambdaStore.getState().strips, c, c.id)).toBe(false);
});

it("keeps the name bar aligned on resize and updates group mute without a strip edit", () => {
  lambdaStore.setPage(1);
  const bank = (width: number) => (
    <><MixerScreen containerWidth={width} /><NameBar containerWidth={width} /></>
  );
  const view = render(bank(1600));
  expect(screen.queryByTestId("strip-col-ch-1")).toBeNull();
  expect(screen.queryByTitle("Kick In")).toBeNull();
  view.rerender(bank(1920));
  expect(screen.getByTestId("strip-col-ch-1")).toBeTruthy();
  view.rerender(bank(1600));
  const tile = screen.getByTitle("Kick In");
  act(() => lambdaStore.toggleMuteGroup("mg-1"));
  expect(tile.textContent).toContain("Band");
  act(() => lambdaStore.toggleMuteGroup("mg-1"));
  expect(tile.textContent).not.toContain("Band");
});

it("edits the visible layer position on the second page without duplicating a strip", () => {
  lambdaStore.setPage(1);
  const before = lambdaStore.getState().layers[0].stripIds;
  render(<><MixerScreen containerWidth={1600} /><NameBar containerWidth={1600} /><ActiveOverlays windowWidth={1600} /></>);
  fireEvent.click(screen.getByText("Edit"));
  fireEvent.click(screen.getByTitle("EGtr L"));
  fireEvent.click(within(screen.getByRole("dialog")).getByText("1 · Kick In"));
  const ids = lambdaStore.getState().layers[0].stripIds;
  expect(ids[0]).toBe(before[6]);
  expect(ids[6]).toBe(before[0]);
  fireEvent.click(screen.getByTitle("Kick In"));
  fireEvent.click(within(screen.getByRole("dialog")).getByText("7 · EGtr L"));
  fireEvent.click(screen.getByText("Done"));
  expect(lambdaStore.getState().layers[0].stripIds).toEqual(before);
  expect(lambdaStore.getState().editLayers).toBe(false);
});

it("shows only spill pages with members and restores the layer when Edit starts", () => {
  lambdaStore.setLayer(1);
  lambdaStore.setDcaSpill("dca-3");
  render(<><MixerScreen containerWidth={1600} /><NameBar containerWidth={1600} /></>);
  expect(screen.getByText("Spill 1/1")).toBeTruthy();
  expect(screen.queryByText("+ Assign strip")).toBeNull();
  fireEvent.click(screen.getByText("Edit"));
  expect(lambdaStore.getState()).toMatchObject({ activeLayerIndex: 1, activeDcaSpillId: null, editLayers: true });
});

it("clears solos without erasing clip history", () => {
  meterBus.pushMeter("ch-1", 0, 0);
  lambdaStore.toggleSolo("ch-1");
  render(<SoftKeyBar />);
  fireEvent.click(screen.getByText("Clear Solo"));
  expect(lambdaStore.getStrip("ch-1")?.soloA).toBe("off");
  const sample = { peakL: 0, peakR: 0, holdL: 0, holdR: 0, grDb: 0, clipped: false };
  expect(meterBus.read("ch-1", sample).clipped).toBe(true);
  meterBus.clearAllClips();
});

it("accepts directional pan on glass and rejects silence and off-step gain on a preamp", () => {
  const commit = vi.fn();
  const view = render(<NumberPad title="Pan" unit="pan" current={0.2} min={-1} max={1}
    onCommit={commit} onClose={() => {}} />);
  for (const key of ["L", "3", "0", "Apply"]) fireEvent.click(screen.getByText(key));
  expect(commit).toHaveBeenCalledWith(-0.3);
  view.unmount();
  commit.mockClear();
  render(<NumberPad title="Gain" unit="dB" current={28} min={5} max={60} step={1}
    onCommit={commit} onClose={() => {}} />);
  const gain = screen.getByRole("textbox");
  for (const value of ["-∞", "off", "42.5", "61"]) {
    fireEvent.change(gain, { target: { value } });
    fireEvent.keyDown(gain, { key: "Enter" });
    expect(screen.getByRole("alert")).toBeTruthy();
  }
  expect(commit).not.toHaveBeenCalled();
  const state = createDemoShow();
  const preamp = state.strips[0].preamp!;
  expect(canEditPreamp(state, { ...preamp, readOnly: true })).toBe(false);
  expect(canEditPreamp(state, { ...preamp, online: false })).toBe(false);
  state.engine.mode = "live";
  expect(canEditPreamp(state, preamp)).toBe(false);
});

it("discards a pending patch on Escape or a section change without rerouting audio", () => {
  const original = lambdaStore.getState().patchInputs;
  render(<PatchScreen />);
  const stage = () => {
    fireEvent.click(screen.getByLabelText("Patch In 2 to Kick In"));
    fireEvent.click(screen.getByText("Apply"));
    expect(screen.getByText("Confirm share")).toBeTruthy();
  };
  stage();
  expect(fireEvent.keyDown(document, { key: "Escape" })).toBe(false);
  expect(screen.queryByText("Confirm share")).toBeNull();
  stage();
  fireEvent.click(screen.getByText("Outputs & Alignment"));
  expect(screen.queryByText("Confirm share")).toBeNull();
  expect(lambdaStore.getState().patchInputs).toBe(original);
});

it("requires confirmation to start a take and to stop it from either control", () => {
  render(<><TopBar /><RecorderScreen /><ActiveOverlays windowWidth={1920} /></>);
  fireEvent.click(screen.getByText("Record"));
  expect(lambdaStore.getState().safety.recording).toBe(false);
  fireEvent.click(screen.getByText("Confirm record"));
  fireEvent.click(screen.getByText("Stop recording"));
  fireEvent.click(screen.getByText("Cancel"));
  expect(lambdaStore.getState().safety.recording).toBe(true);
  fireEvent.click(screen.getByText("Stop"));
  expect(lambdaStore.getState().safety.recording).toBe(true);
  fireEvent.click(screen.getByText("Confirm stop"));
  expect(lambdaStore.getState().safety.recording).toBe(false);
});
