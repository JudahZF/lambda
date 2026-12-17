import * as React from "react";
import { X } from "lucide-react";
import { NumberPad, TouchKeyboard } from "@/components/console/GlassEntry";
import { HoldButton } from "@/components/console/HoldButton";
import { RelativeTrack } from "@/components/console/RelativeTrack";
import { Button } from "@/components/ui/button";
import { Card, StatusPill, Switch } from "@/components/ui/primitives";
import { Toggle } from "@/components/ui/toggle";
import { meterBus } from "@/engine/meterBus";
import { canEditPreamp, isDemo, lambdaStore, useShowState } from "@/engine/store";
import type { FxKind } from "@/engine/types";
import { DISPLAY_SCALES, scaleFits } from "@/lib/tokens";

const FX_CATALOG: Array<{ kind: FxKind; name: string; group: string }> = [
  { kind: "peq", name: "8-Band PEQ", group: "EQ" },
  { kind: "gate", name: "Gate / Expander", group: "Dynamics" },
  { kind: "comp", name: "Opto Comp", group: "Dynamics" },
  { kind: "limiter", name: "Master Limiter", group: "Dynamics" },
  { kind: "reverb", name: "Plate Reverb", group: "Time & Space" },
  { kind: "delay", name: "Tape Delay", group: "Time & Space" },
];

export function ActiveOverlays({ windowWidth }: { windowWidth: number }) {
  const overlay = useShowState((s) => s.overlay);
  const layers = useShowState((s) => s.layers);
  const strips = useShowState((s) => s.strips);
  const cueBus = useShowState((s) => s.cueBus);
  const cueA = useShowState((s) => s.cueA);
  const cueB = useShowState((s) => s.cueB);
  const safety = useShowState((s) => s.safety);
  const demo = useShowState(isDemo);
  const displayScale = useShowState((s) => s.displayScale);
  const screenLocked = useShowState((s) => s.screenLocked);
  const touchKb = useShowState((s) => s.touchKeyboardTarget);

  const preampEnabled = useShowState((s) => overlay.kind === "preamp" &&
    canEditPreamp(s, s.strips.find((strip) => strip.id === overlay.stripId)?.preamp));
  const cue = cueBus === "A" ? cueA : cueB;
  const otherCue = cueBus === "A" ? cueB : cueA;
  const close = () => lambdaStore.setOverlay({ kind: "none" });
  const dialog = React.useRef<HTMLDialogElement>(null);
  const open = screenLocked || overlay.kind !== "none" || !!touchKb;

  // A modal dialog keeps focus and pointer input out of the mixer below.
  React.useLayoutEffect(() => {
    const el = dialog.current;
    if (!open || !el) return;
    el.showModal();
    return () => el.close();
  }, [open, overlay.kind, screenLocked]);

  if (!open) return null;

  return (
    <dialog
      ref={dialog}
      aria-label={screenLocked ? "Surface locked" : overlay.kind === "numpad" ? overlay.title : "Console controls"}
      className="bg-transparent text-ink p-0 border-none backdrop:bg-transparent"
      onCancel={(e) => e.preventDefault()}
    >
      {/* Full-UI Lock Screen Guard */}
      {screenLocked && (
        <div className="fixed inset-0 z-[70] bg-base/95 flex items-center justify-center">
          <Card className="w-[24rem] flex flex-col items-center gap-4 text-center">
            <h2 className="text-[1.25rem] font-semibold text-ink">Surface locked</h2>
            <p className="text-[0.9375rem] text-ink-dim">
              Audio continues normally. Hold Unlock for 1 s to regain control.
            </p>
            <HoldButton
              label="Hold to unlock"
              title="Hold for 1 s to unlock surface"
              active={false}
              holdMs={1000}
              onTrigger={() => lambdaStore.setScreenLocked(false)}
            />
          </Card>
        </div>
      )}

      {(overlay.kind === "recording" || overlay.kind === "remove-insert") && (
        <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/60">
          <Card className="w-[28rem] flex flex-col gap-4 shadow-2xl">
            {overlay.kind === "recording" ? (
              <>
                <h2 className="text-[1.125rem] font-semibold">
                  {overlay.action === "start" ? "Start demo recording?" : "Stop demo recording?"}
                </h2>
                <p className="text-ink-dim">The demo simulates a take. It saves no audio.</p>
              </>
            ) : (
              <h2 className="text-[1.125rem] font-semibold">
                Remove insert {overlay.slotIndex + 1} from {strips.find((s) => s.id === overlay.stripId)?.name}?
              </h2>
            )}
            <div className="flex justify-end gap-2">
              <Button size="control" variant="outline" onClick={close}>Cancel</Button>
              {overlay.kind === "recording" ? (
                <Button size="control" variant="fault" disabled={!demo} onClick={() => lambdaStore.confirmRecording()}>
                  {overlay.action === "start" ? "Confirm record" : "Confirm stop"}
                </Button>
              ) : (
                <Button size="control" variant="fault" onClick={() => lambdaStore.confirmRemoveInsert()}>
                  Confirm remove
                </Button>
              )}
            </div>
          </Card>
        </div>
      )}

      {/* Number Pad overlay */}
      {overlay.kind === "numpad" && (
        <NumberPad {...overlay} onClose={close} />
      )}

      {/* Preamp Popover (tapped from mixer source row) */}
      {overlay.kind === "preamp" && (() => {
        const strip = strips.find((st) => st.id === overlay.stripId);
        if (!strip) return null;
        const p = strip.preamp;
        const phantomDiffers = p ? p.showPhantom48v !== p.devicePhantom48v : false;
        return (
          <div
            className="fixed inset-0 z-50 flex items-center justify-center bg-black/60"
            onClick={(e) => e.target === e.currentTarget && close()}
          >
            <Card className="w-[34rem] max-h-[calc(100vh-24px)] overflow-y-auto flex flex-col gap-4 shadow-2xl">
              <div className="flex items-center justify-between">
                <div>
                  <h2 className="text-[1.125rem] font-semibold text-ink">
                    Preamp · {strip.name}
                  </h2>
                  {p && (
                    <span className="text-[0.875rem] text-ink-dim">
                      {p.driverTitle} · {p.targetName}
                      {p.sharedChannels > 1 ? ` · Shared (${p.sharedChannels} ch)` : ""}
                    </span>
                  )}
                </div>
                <Button size="icon" variant="ghost" onClick={close} aria-label="Close">
                  <X className="w-5 h-5" />
                </Button>
              </div>

              {p ? (
                <>
                  <div className="flex items-center justify-between">
                    <StatusPill
                      tone={preampEnabled ? "success" : "warn"}
                      label={!demo ? "Control unavailable" : !p.online ? "Offline" : p.readOnly ? "Read-only" : "Demo preamp"}
                    />
                    <span className="font-mono text-[0.8125rem] text-ink-dim">
                      Show {p.showGainDb.toFixed(1)} dB · Device {p.deviceGainDb.toFixed(1)} dB
                    </span>
                  </div>

                  {phantomDiffers && (
                    <div className="rounded-[8px] border border-warn bg-warn-tint p-3 flex flex-col gap-2">
                      <span className="text-[0.875rem] text-warn">
                        48 V differs: show {p.showPhantom48v ? "on" : "off"}, device{" "}
                        {p.devicePhantom48v ? "on" : "off"}. Hold 48V to apply the show&apos;s value.
                      </span>
                      <div>
                        <Button
                          size="row"
                          variant="outline"
                          disabled={!preampEnabled}
                          onClick={() => lambdaStore.keepDevicePhantom48v(strip.id)}
                        >
                          Keep the device&apos;s 48 V
                        </Button>
                      </div>
                    </div>
                  )}

                  <RelativeTrack
                    label="Preamp gain"
                    showValue={p.showGainDb}
                    deviceValue={p.deviceGainDb}
                    min={p.minGainDb}
                    max={p.maxGainDb}
                    step={p.stepDb}
                    unit="dB"
                    disabled={!preampEnabled}
                    disabledReason={!demo ? "Preamp control is unavailable" : p.readOnly ? "Another controller sets this preamp" : "The device does not answer"}
                    onChange={(val) => lambdaStore.updatePreamp(strip.id, { showGainDb: val })}
                    readoutTitle={`${strip.name} preamp gain`}
                  />

                  <div className="flex items-center justify-between gap-3 pt-1">
                    <div className="flex items-center gap-2">
                      <Toggle
                        size="row"
                        tone="warn"
                        pressed={p.pad}
                        disabled={!preampEnabled}
                        onPressedChange={(pad) => lambdaStore.updatePreamp(strip.id, { pad })}
                      >
                        {p.pad ? "Pad in" : "Pad"}
                      </Toggle>
                      <HoldButton
                        label={p.devicePhantom48v ? "48V on" : "48V"}
                        active={p.devicePhantom48v}
                        disabled={!preampEnabled}
                        onTrigger={() => lambdaStore.applyPhantom48v(strip.id)}
                      />
                    </div>
                    <Toggle
                      size="row"
                      tone="info"
                      pressed={p.hpfOn}
                      disabled={!preampEnabled}
                      onPressedChange={(hpfOn) => lambdaStore.updatePreamp(strip.id, { hpfOn })}
                    >
                      HPF {p.hpfOn ? `${p.hpfHz} Hz` : "off"}
                    </Toggle>
                  </div>
                </>
              ) : (
                <p className="text-[0.9375rem] text-ink-dim">
                  No remote preamp linked to {strip.inputLabel}. Use digital trim below.
                </p>
              )}

              <RelativeTrack
                label="Digital trim"
                showValue={strip.trimDb}
                deviceValue={strip.trimDb}
                min={-24}
                max={24}
                step={0.5}
                unit="dB"
                onChange={(val) => lambdaStore.updateStripInput(strip.id, { trimDb: val })}
              />
            </Card>
          </div>
        );
      })()}

      {/* Monitor / Cue Popover (ui-design.md §4) */}
      {overlay.kind === "monitor" && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/60"
          onClick={(e) => e.target === e.currentTarget && close()}
        >
          <Card className="w-[32rem] max-h-[calc(100vh-24px)] overflow-y-auto flex flex-col gap-4 shadow-2xl">
            <div className="flex items-center justify-between">
              <h2 className="text-[1.125rem] font-semibold text-ink">Monitor · Cue {cueBus}</h2>
              <Button size="icon" variant="ghost" onClick={close} aria-label="Close">
                <X className="w-5 h-5" />
              </Button>
            </div>

            <div className="grid grid-cols-2 gap-2">
              <Toggle
                size="row"
                tone="accent"
                pressed={cue.exclusiveSolo}
                onPressedChange={(v) => lambdaStore.updateCueSetting({ exclusiveSolo: v })}
              >
                One solo (exclusive)
              </Toggle>
              <Toggle
                size="row"
                tone="info"
                pressed={cue.mono}
                onPressedChange={(v) => lambdaStore.updateCueSetting({ mono: v })}
              >
                Cue Mono
              </Toggle>
              <Button size="row" variant="outline" onClick={() => meterBus.clearAllClips()}>
                Clear all clips
              </Button>
              <Toggle
                size="row"
                tone="warn"
                pressed={safety.generatorOn}
                onPressedChange={() => lambdaStore.toggleGenerator()}
              >
                Generator ({safety.generatorKind})
              </Toggle>
            </div>

            <div className="border-t border-hairline pt-3 flex flex-col gap-3">
              <h3 className="text-[0.9375rem] font-semibold text-ink">Levels</h3>
              <RelativeTrack
                label="Dim level"
                showValue={cue.dimDb}
                deviceValue={cue.dimDb}
                min={-40}
                max={0}
                step={1}
                unit="dB"
                onChange={(v) => lambdaStore.updateCueSetting({ dimDb: v })}
              />
              <RelativeTrack
                label="PFL trim"
                showValue={cue.pflTrimDb}
                deviceValue={cue.pflTrimDb}
                min={-24}
                max={0}
                step={1}
                unit="dB"
                onChange={(v) => lambdaStore.updateCueSetting({ pflTrimDb: v })}
              />
            </div>

            <div className="border-t border-hairline pt-3 flex flex-col gap-2">
              <h3 className="text-[0.9375rem] font-semibold text-ink">Solo in place</h3>
              <div className="flex items-center justify-between gap-3">
                <div className="flex flex-col">
                  <span className="text-[0.9375rem] text-ink">Arm solo in place</span>
                  <span className="text-[0.8125rem] text-ink-dim">
                    {otherCue.sipArmed
                      ? `Cue ${cueBus === "A" ? "B" : "A"} holds solo in place. Disarm it there first.`
                      : "Soloing a channel mutes all other non-solo-safe channels in the mix."}
                  </span>
                </div>
                <Switch
                  checked={cue.sipArmed}
                  disabled={otherCue.sipArmed}
                  onCheckedChange={(v) => lambdaStore.updateCueSetting({ sipArmed: v })}
                />
              </div>
              <div className="flex items-center justify-between gap-3 pt-1">
                <span className="text-[0.9375rem] text-ink">Input solo overrides bus solo</span>
                <Switch
                  checked={cue.inputPriority}
                  onCheckedChange={(v) => lambdaStore.updateCueSetting({ inputPriority: v })}
                />
              </div>
            </div>
          </Card>
        </div>
      )}

      {/* Screen Panel (Display Scale + Lock, ui-design.md §2.1 & §3) */}
      {overlay.kind === "screen" && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/60"
          onClick={(e) => e.target === e.currentTarget && close()}
        >
          <Card className="w-[30rem] flex flex-col gap-4 shadow-2xl">
            <div className="flex items-center justify-between">
              <h2 className="text-[1.125rem] font-semibold text-ink">Screen</h2>
              <Button size="icon" variant="ghost" onClick={close} aria-label="Close">
                <X className="w-5 h-5" />
              </Button>
            </div>
            <div className="flex flex-col gap-2">
              <span className="text-[0.9375rem] text-ink-dim">Display scale</span>
              <div className="grid grid-cols-5 gap-1.5">
                {DISPLAY_SCALES.map((sc) => {
                  const fits = scaleFits(sc, windowWidth);
                  return (
                    <Button
                      key={sc}
                      size="row"
                      variant={displayScale === sc ? "primary" : "outline"}
                      disabled={!fits}
                      disabledReason="Needs a wider window (>= 1920 layout px)"
                      onDisabledPress={(r) => lambdaStore.showHint(r)}
                      onClick={() => { lambdaStore.setDisplayScale(sc); close(); }}
                    >
                      {Math.round(sc * 100)}%
                    </Button>
                  );
                })}
              </div>
              {!scaleFits(1.2, windowWidth) && (
                <span className="text-[0.8125rem] text-ink-dim">
                  120%, 150% and 200% need a wider window.
                </span>
              )}
            </div>
            <div className="border-t border-hairline pt-3 flex items-center justify-between">
              <span className="text-[0.9375rem] text-ink">Surface lock</span>
              <Button size="row" variant="warnTint" onClick={() => lambdaStore.setScreenLocked(true)}>
                Lock surface
              </Button>
            </div>
          </Card>
        </div>
      )}

      {overlay.kind === "layer-slot" && (() => {
        const layer = layers.find((item) => item.id === overlay.layerId);
        const current = layer?.stripIds[overlay.column];
        return (
          <div className="fixed inset-0 flex items-center justify-center bg-black/60">
            <Card className="w-[38rem] max-h-[85vh] flex flex-col gap-3">
              <h2 className="text-[1.125rem] font-semibold">
                Layer {layer?.letter} · Column {overlay.column + 1}
              </h2>
              <p className="text-ink-dim">Choosing a strip already on this layer swaps the two columns.</p>
              <div className="grid grid-cols-3 gap-2 overflow-y-auto">
                {strips.filter((st) => st.busKind !== "main").map((st) => (
                  <Button
                    key={st.id}
                    variant={current === st.id ? "primary" : "outline"}
                    onClick={() => lambdaStore.setLayerSlot(st.id)}
                  >
                    {st.index} · {st.name}
                  </Button>
                ))}
              </div>
              <div className="flex justify-between">
                <Button variant="outline" disabled={!current} onClick={() => lambdaStore.setLayerSlot(null)}>
                  Clear column
                </Button>
                <Button variant="outline" onClick={close}>Cancel</Button>
              </div>
            </Card>
          </div>
        );
      })()}

      {/* FX Picker */}
      {overlay.kind === "fx-picker" && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/60"
          onClick={(e) => e.target === e.currentTarget && close()}
        >
          <Card className="w-[30rem] max-h-[75vh] overflow-y-auto flex flex-col gap-3 shadow-2xl">
            <div className="flex items-center justify-between">
              <h2 className="text-[1.125rem] font-semibold text-ink">
                Add FX · Insert {overlay.slotIndex + 1}
              </h2>
              <Button size="icon" variant="ghost" onClick={close} aria-label="Close">
                <X className="w-5 h-5" />
              </Button>
            </div>
            <div className="flex flex-col gap-1.5">
              {FX_CATALOG.map((item) => (
                <button
                  key={item.name}
                  type="button"
                  onClick={() =>
                    lambdaStore.addInsert(overlay.stripId, overlay.slotIndex, item.kind, item.name)
                  }
                  className="h-[3rem] px-3 rounded-[6px] border border-hairline bg-base hover:bg-hover-fill flex items-center justify-between cursor-pointer text-left"
                >
                  <span className="text-[0.9375rem] font-medium text-ink">{item.name}</span>
                  <span className="text-[0.8125rem] text-ink-dim">{item.group}</span>
                </button>
              ))}
            </div>
          </Card>
        </div>
      )}

      {/* Docked On-Screen Keyboard (never dismisses active popovers) */}
      {touchKb && (
        <TouchKeyboard
          label={touchKb.label}
          initialValue={touchKb.value}
          onCommit={touchKb.onCommit}
          onClose={() => lambdaStore.closeTouchKeyboard()}
        />
      )}
    </dialog>
  );
}
