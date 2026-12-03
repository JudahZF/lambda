import * as React from "react";
import { ChevronLeft, ChevronRight, Plus, Trash2 } from "lucide-react";
import { DynamicsCanvas } from "@/components/console/DynamicsCanvas";
import { EqCanvas } from "@/components/console/EqCanvas";
import { Fader } from "@/components/console/Fader";
import { HoldButton } from "@/components/console/HoldButton";
import { MeterBar } from "@/components/console/MeterBar";
import { MiniEqSvg } from "@/components/console/MiniEqSvg";
import { PluginStreamCanvas } from "@/components/console/PluginStreamCanvas";
import { RelativeTrack } from "@/components/console/RelativeTrack";
import { Button } from "@/components/ui/button";
import { Card, StatusPill } from "@/components/ui/primitives";
import { SegmentedControl, SegmentedControlItem } from "@/components/ui/segmented-control";
import { Toggle } from "@/components/ui/toggle";
import { lambdaStore, useShowState, useStrip } from "@/engine/store";
import { EQ_BAND_COLORS, LAYOUT, STRIP_COLORS } from "@/lib/tokens";
import { cn } from "@/lib/utils";

/**
 * Strip Processing Screen (contract ui-design.md §5):
 * - Responsive signal-flow layout: SQ left column (112 px) when content height < 900 px (default 1080p);
 *   Avantis top ribbon (80 px) when content height >= 900 px.
 * - Mix Column (150 px) + Pinned Main Column (132 px, visible at >= 1440 px).
 * - Displays Input/Preamp (48V HoldButton + RelativeTrack), 8-Band PEQ + RTA Canvas + all-band grid,
 *   Dynamics Transfer/GR Canvas, or whole-pixel Streamed Plug-in Editor.
 */
export function StripScreen({
  containerWidth,
  contentHeight,
}: {
  containerWidth: number;
  contentHeight: number;
}) {
  const selectedStripId = useShowState((s) => s.selectedStripId);
  const selectedInsertIndex = useShowState((s) => s.selectedInsertIndex);
  const strips = useShowState((s) => s.strips);
  const cueBus = useShowState((s) => s.cueBus);
  const soloKeyMode = useShowState((s) => s.soloKeyMode);
  const sipCue = useShowState((s) => s.safety.sipCue);
  useShowState((s) => s.muteGroups);
  useShowState((s) => s.dcas);

  const strip = useStrip(selectedStripId) ?? strips[0];
  const mainStrip = strips.find((st) => st.busKind === "main");
  const [activeBlock, setActiveBlock] = React.useState<"input" | number>(selectedInsertIndex);
  const [selectedEqBand, setSelectedEqBand] = React.useState(2);
  const [pluginOpen, setPluginOpen] = React.useState(false);

  React.useEffect(() => {
    setActiveBlock(selectedInsertIndex);
  }, [selectedInsertIndex, selectedStripId]);

  if (!strip) return null;

  const stripIdx = strips.findIndex((s) => s.id === strip.id);
  const color = STRIP_COLORS[strip.color] ?? STRIP_COLORS.slate;
  const isRibbonTop = contentHeight >= 900;
  const showPinnedMain = containerWidth >= 1440 && mainStrip && mainStrip.id !== strip.id;
  const muteInfo = lambdaStore.getEffectiveMute(strip);
  const soloState = cueBus === "A" ? strip.soloA : strip.soloB;
  const soloLit = soloState !== "off";
  const sipActive = sipCue === cueBus && strip.kind === "channel";

  const activeFx = typeof activeBlock === "number" ? strip.inserts[activeBlock] : null;

  const renderBlockList = () => (
    <div
      className={cn(
        "shrink-0 bg-surface border-hairline flex gap-1.5 p-1.5 overflow-auto",
        isRibbonTop
          ? "flex-row h-[5.5rem] border-b items-stretch"
          : "flex-col w-[7.5rem] border-r"
      )}
    >
      {/* Input / Preamp Block */}
      <button
        type="button"
        onClick={() => setActiveBlock("input")}
        className={cn(
          "rounded-[6px] border p-2 text-left flex flex-col justify-between cursor-pointer shrink-0",
          isRibbonTop ? "w-[8.5rem]" : "w-full min-h-[4.25rem]",
          activeBlock === "input"
            ? "border-2 border-accent bg-info-tint/30"
            : "border-hairline bg-base hover:bg-hover-fill"
        )}
      >
        <span className="text-[0.75rem] text-ink-dim">Input</span>
        <span className="font-mono text-[0.8125rem] text-ink font-semibold truncate">
          {strip.preamp ? `Gain +${strip.preamp.deviceGainDb} dB` : strip.inputLabel}
        </span>
        <span className="font-mono text-[0.75rem] text-ink-dim">
          Trim {strip.trimDb >= 0 ? "+" : ""}{strip.trimDb.toFixed(1)}
        </span>
      </button>

      {/* 8 Insert Slots */}
      {strip.inserts.map((fx, i) => {
        const isSel = activeBlock === i;
        const firstEmpty = !fx && strip.inserts.slice(0, i).every(Boolean);
        return (
          <div
            key={i}
            onClick={() => {
              if (fx) {
                setActiveBlock(i);
                lambdaStore.selectInsert(i);
              } else {
                lambdaStore.setOverlay({ kind: "fx-picker", stripId: strip.id, slotIndex: i });
              }
            }}
            role="button"
            tabIndex={0}
            className={cn(
              "rounded-[6px] border p-1.5 text-left flex flex-col justify-between cursor-pointer shrink-0",
              isRibbonTop ? "w-[8.5rem]" : fx ? "w-full min-h-[4.75rem]" : "w-full h-[3rem]",
              isSel
                ? "border-2 border-accent bg-info-tint/30"
                : fx
                  ? "border-hairline bg-base hover:bg-hover-fill"
                  : "border-dashed border-hairline bg-base/40 hover:bg-hover-fill"
            )}
          >
            <div className="flex items-center justify-between gap-1">
              <span className="font-mono text-[0.6875rem] text-ink-dim">Ins {i + 1}</span>
              {fx && (
                <button
                  type="button"
                  onClick={(e) => {
                    e.stopPropagation();
                    lambdaStore.toggleInsertBypass(strip.id, i);
                  }}
                  className={cn(
                    "px-1.5 py-0.5 rounded-[4px] text-[0.6875rem] font-semibold cursor-pointer",
                    fx.bypassed ? "bg-segment-off text-ink-dim" : "bg-success/20 text-success"
                  )}
                >
                  {fx.bypassed ? "BYP" : "IN"}
                </button>
              )}
            </div>

            {fx ? (
              <>
                {fx.eqBands && (
                  <MiniEqSvg bands={fx.eqBands} bypassed={fx.bypassed} className="w-full h-[22px]" />
                )}
                <span className="text-[0.8125rem] font-semibold text-ink truncate">{fx.name}</span>
              </>
            ) : (
              <span className="text-[0.75rem] text-ink-faint flex items-center gap-1">
                {firstEmpty && <Plus className="w-3.5 h-3.5" />}
                {firstEmpty ? "Add FX" : "Empty"}
              </span>
            )}
          </div>
        );
      })}
    </div>
  );

  return (
    <div data-testid="strip-screen" className="flex-1 min-h-0 flex flex-col overflow-hidden">
      {/* Strip Header (52 px) */}
      <div className="h-[3.25rem] shrink-0 border-b border-hairline bg-surface px-3 flex items-center justify-between gap-3">
        <div className="flex items-center gap-2.5 min-w-0">
          <span
            style={{ backgroundColor: color.bar }}
            className="w-3.5 h-7 rounded-[3px] shrink-0"
          />
          <span className="font-mono text-[0.9375rem] text-ink-dim tabular-nums">
            {String(strip.index).padStart(2, "0")}
          </span>
          <h1 className="text-[1.125rem] font-semibold text-ink truncate">{strip.name}</h1>
          <span className="px-2 py-0.5 rounded-[4px] bg-segment-off font-mono text-[0.75rem] text-ink">
            {strip.width === "stereo" ? "Stereo" : "Mono"}
          </span>
          <span className="px-2 py-0.5 rounded-[4px] bg-base border border-hairline font-mono text-[0.75rem] text-ink-dim">
            {strip.inputLabel}
          </span>
        </div>

        <div className="flex items-center gap-1.5 shrink-0">
          <Button
            size="row"
            variant="outline"
            disabled={stripIdx <= 0}
            onClick={() => stripIdx > 0 && lambdaStore.selectStrip(strips[stripIdx - 1].id)}
            aria-label="Previous strip"
          >
            <ChevronLeft className="w-4 h-4" />
            <span>Prev</span>
          </Button>
          <Button
            size="row"
            variant="outline"
            disabled={stripIdx >= strips.length - 1}
            onClick={() =>
              stripIdx < strips.length - 1 && lambdaStore.selectStrip(strips[stripIdx + 1].id)
            }
            aria-label="Next strip"
          >
            <span>Next</span>
            <ChevronRight className="w-4 h-4" />
          </Button>
          <Button
            size="row"
            variant="outline"
            onClick={() => lambdaStore.setOverlay({ kind: "preamp", stripId: strip.id })}
          >
            Preamp…
          </Button>
        </div>
      </div>

      {/* Main Strip Workspace */}
      <div className="flex-1 min-h-0 flex items-stretch overflow-hidden">
        <div
          className={cn(
            "flex-1 min-w-0 min-h-0 flex overflow-hidden",
            isRibbonTop ? "flex-col" : "flex-row"
          )}
        >
          {renderBlockList()}

          {/* Active Processor Stage */}
          <div className="flex-1 min-w-0 min-h-0 p-3 flex flex-col gap-3 overflow-hidden">
            {activeBlock === "input" ? (
              <div className="flex-1 min-h-0 grid grid-cols-2 gap-3 overflow-auto">
                <Card className="flex flex-col gap-4">
                  <div className="flex items-center justify-between">
                    <h2 className="text-[1.0625rem] font-semibold text-ink">Preamp & Source</h2>
                    <SegmentedControl
                      aria-label="Source side"
                      value={strip.sourceSide}
                      onValueChange={(v) =>
                        lambdaStore.updateStripInput(strip.id, { sourceSide: v as "A" | "B" })
                      }
                    >
                      <SegmentedControlItem value="A">Source A</SegmentedControlItem>
                      <SegmentedControlItem value="B">Source B</SegmentedControlItem>
                    </SegmentedControl>
                  </div>

                  {strip.preamp ? (
                    <>
                      <div className="flex items-center justify-between">
                        <StatusPill
                          tone={strip.preamp.online ? "success" : "warn"}
                          label={`${strip.preamp.driverTitle} · ${strip.preamp.targetName}`}
                        />
                      </div>
                      {strip.preamp.showPhantom48v !== strip.preamp.devicePhantom48v && (
                        <div className="rounded-[6px] border border-warn bg-warn-tint p-2.5 flex items-center justify-between gap-2">
                          <span className="text-[0.8125rem] text-warn">
                            48 V differs from device. Hold 48V to apply.
                          </span>
                          <Button
                            size="compact"
                            variant="outline"
                            onClick={() => lambdaStore.keepDevicePhantom48v(strip.id)}
                          >
                            Keep device
                          </Button>
                        </div>
                      )}
                      <RelativeTrack
                        label="Preamp gain"
                        showValue={strip.preamp.showGainDb}
                        deviceValue={strip.preamp.deviceGainDb}
                        min={strip.preamp.minGainDb}
                        max={strip.preamp.maxGainDb}
                        step={strip.preamp.stepDb}
                        unit="dB"
                        onChange={(v) => lambdaStore.updatePreamp(strip.id, { showGainDb: v })}
                      />
                      <div className="flex items-center gap-2">
                        <Toggle
                          size="row"
                          tone="warn"
                          pressed={strip.preamp.pad}
                          onPressedChange={(pad) => lambdaStore.updatePreamp(strip.id, { pad })}
                        >
                          {strip.preamp.pad ? "Pad in" : "Pad"}
                        </Toggle>
                        <HoldButton
                          label={strip.preamp.devicePhantom48v ? "48V on" : "48V"}
                          active={strip.preamp.devicePhantom48v}
                          onTrigger={() => lambdaStore.applyPhantom48v(strip.id)}
                        />
                        <Toggle
                          size="row"
                          tone="info"
                          pressed={strip.preamp.hpfOn}
                          onPressedChange={(hpfOn) => lambdaStore.updatePreamp(strip.id, { hpfOn })}
                        >
                          HPF {strip.preamp.hpfHz} Hz
                        </Toggle>
                      </div>
                    </>
                  ) : (
                    <p className="text-[0.9375rem] text-ink-dim">
                      Direct digital input ({strip.inputLabel}).
                    </p>
                  )}
                </Card>

                <Card className="flex flex-col gap-4">
                  <h2 className="text-[1.0625rem] font-semibold text-ink">Trim, Polarity & Delay</h2>
                  <RelativeTrack
                    label="Digital trim"
                    showValue={strip.trimDb}
                    deviceValue={strip.trimDb}
                    min={-24}
                    max={24}
                    step={0.5}
                    unit="dB"
                    onChange={(v) => lambdaStore.updateStripInput(strip.id, { trimDb: v })}
                  />
                  <RelativeTrack
                    label="Alignment delay"
                    showValue={strip.delayMs}
                    deviceValue={strip.delayMs}
                    min={0}
                    max={340}
                    step={0.5}
                    unit="ms"
                    onChange={(v) => lambdaStore.updateStripInput(strip.id, { delayMs: v })}
                  />
                  <div className="flex items-center gap-2">
                    <Toggle
                      size="row"
                      tone="warn"
                      pressed={strip.polarity}
                      onPressedChange={(polarity) =>
                        lambdaStore.updateStripInput(strip.id, { polarity })
                      }
                    >
                      Polarity Ø {strip.polarity ? "inverted" : "normal"}
                    </Toggle>
                    <Toggle
                      size="row"
                      tone="info"
                      pressed={strip.soloSafe}
                      onPressedChange={(soloSafe) =>
                        lambdaStore.updateStripInput(strip.id, { soloSafe })
                      }
                    >
                      Solo safe
                    </Toggle>
                  </div>
                </Card>
              </div>
            ) : activeFx ? (
              <div className="flex-1 min-h-0 flex flex-col gap-2.5 overflow-hidden">
                {/* Active FX Toolbar */}
                <div className="flex items-center justify-between gap-2 shrink-0">
                  <div className="flex items-center gap-2.5">
                    <h2 className="text-[1.0625rem] font-semibold text-ink">{activeFx.name}</h2>
                    <StatusPill
                      tone={activeFx.bypassed ? "dim" : "success"}
                      label={activeFx.bypassed ? "Bypassed" : "Ready"}
                    />
                    {activeFx.latencySamples > 0 && (
                      <span className="font-mono text-[0.75rem] text-ink-dim">
                        {activeFx.latencySamples} smp
                      </span>
                    )}
                  </div>
                  <div className="flex items-center gap-1.5">
                    <Toggle
                      size="row"
                      tone="info"
                      pressed={activeFx.bypassed}
                      onPressedChange={() =>
                        lambdaStore.toggleInsertBypass(strip.id, activeBlock as number)
                      }
                    >
                      {activeFx.bypassed ? "Bypassed" : "Bypass"}
                    </Toggle>
                    <Button
                      size="row"
                      variant="outline"
                      onClick={() => lambdaStore.removeInsert(strip.id, activeBlock as number)}
                    >
                      <Trash2 className="w-4 h-4" />
                      <span>Remove</span>
                    </Button>
                  </div>
                </div>

                {/* EQ View: Display on top + all-8-band controls underneath */}
                {activeFx.eqBands && (
                  <div className="flex-1 min-h-0 flex flex-col gap-2.5 overflow-hidden">
                    <div className="flex-1 min-h-[200px]">
                      <EqCanvas
                        bands={activeFx.eqBands}
                        selectedBand={selectedEqBand}
                        bypassed={activeFx.bypassed}
                        onSelectBand={setSelectedEqBand}
                        onChangeBand={(idx, patch) =>
                          lambdaStore.updateEqBand(strip.id, activeBlock as number, idx, patch)
                        }
                      />
                    </div>
                    {/* Consistent touch-accessible − / number-pad / + controls for Freq, Gain, and Q */}
                    {(() => {
                      const sb = activeFx.eqBands[selectedEqBand];
                      if (!sb) return null;
                      const gainDisabled = sb.shape === "hpf" || sb.shape === "lpf";
                      const stepFreq = (dir: -1 | 1) => {
                        const factor = dir > 0 ? 1.06 : 1 / 1.06;
                        const next = Math.max(20, Math.min(20000, Math.round(sb.freqHz * factor)));
                        lambdaStore.updateEqBand(strip.id, activeBlock as number, selectedEqBand, { freqHz: next });
                      };
                      const stepGain = (delta: number) => {
                        const next = Math.max(-18, Math.min(18, Math.round((sb.gainDb + delta) * 10) / 10));
                        lambdaStore.updateEqBand(strip.id, activeBlock as number, selectedEqBand, { gainDb: next });
                      };
                      return (
                        <div className="grid grid-cols-3 gap-2 shrink-0 rounded-[8px] border border-hairline bg-surface p-2">
                          <div className="flex items-center justify-between gap-1 px-2 py-1 rounded-[6px] bg-base border border-hairline">
                            <span className="text-[0.8125rem] text-ink-dim">B{selectedEqBand + 1} Freq</span>
                            <div className="flex items-center gap-1">
                              <Button
                                size="row"
                                variant="outline"
                                onClick={() => stepFreq(-1)}
                                aria-label="Decrease frequency"
                                className="h-[2.75rem] min-w-[2.75rem] px-0"
                              >
                                −
                              </Button>
                              <button
                                type="button"
                                onClick={() =>
                                  lambdaStore.setOverlay({
                                    kind: "numpad",
                                    title: `Band ${selectedEqBand + 1} frequency`,
                                    unit: "Hz",
                                    min: 20,
                                    max: 20000,
                                    current: sb.freqHz,
                                    onCommit: (v) =>
                                      lambdaStore.updateEqBand(strip.id, activeBlock as number, selectedEqBand, { freqHz: v }),
                                  })
                                }
                                className="h-[2.75rem] px-2 rounded-[4px] bg-hover-fill font-mono text-[0.875rem] text-ink tabular-nums cursor-pointer"
                              >
                                {sb.freqHz >= 1000 ? `${(sb.freqHz / 1000).toFixed(2)} kHz` : `${sb.freqHz} Hz`}
                              </button>
                              <Button
                                size="row"
                                variant="outline"
                                onClick={() => stepFreq(1)}
                                aria-label="Increase frequency"
                                className="h-[2.75rem] min-w-[2.75rem] px-0"
                              >
                                +
                              </Button>
                            </div>
                          </div>

                          <div className="flex items-center justify-between gap-1 px-2 py-1 rounded-[6px] bg-base border border-hairline">
                            <span className="text-[0.8125rem] text-ink-dim">Gain</span>
                            <div className="flex items-center gap-1">
                              <Button
                                size="row"
                                variant="outline"
                                disabled={gainDisabled}
                                onClick={() => stepGain(-0.5)}
                                aria-label="Decrease gain"
                                className="h-[2.75rem] min-w-[2.75rem] px-0"
                              >
                                −
                              </Button>
                              <button
                                type="button"
                                disabled={gainDisabled}
                                onClick={() =>
                                  lambdaStore.setOverlay({
                                    kind: "numpad",
                                    title: `Band ${selectedEqBand + 1} gain`,
                                    unit: "dB",
                                    min: -18,
                                    max: 18,
                                    current: sb.gainDb,
                                    onCommit: (v) =>
                                      lambdaStore.updateEqBand(strip.id, activeBlock as number, selectedEqBand, { gainDb: v }),
                                  })
                                }
                                className="h-[2.75rem] px-2 rounded-[4px] bg-hover-fill font-mono text-[0.875rem] text-ink tabular-nums cursor-pointer disabled:opacity-40"
                              >
                                {sb.gainDb >= 0 ? "+" : ""}{sb.gainDb.toFixed(1)} dB
                              </button>
                              <Button
                                size="row"
                                variant="outline"
                                disabled={gainDisabled}
                                onClick={() => stepGain(0.5)}
                                aria-label="Increase gain"
                                className="h-[2.75rem] min-w-[2.75rem] px-0"
                              >
                                +
                              </Button>
                            </div>
                          </div>

                          <div className="flex items-center justify-between gap-1 px-2 py-1 rounded-[6px] bg-base border border-hairline">
                            <span className="text-[0.8125rem] text-ink-dim">Q</span>
                            <div className="flex items-center gap-1">
                              <Button
                                size="row"
                                variant="outline"
                                onClick={() =>
                                  lambdaStore.updateEqBand(strip.id, activeBlock as number, selectedEqBand, {
                                    q: Math.max(0.3, Math.round((sb.q - 0.2) * 10) / 10),
                                  })
                                }
                                aria-label="Decrease Q"
                                className="h-[2.75rem] min-w-[2.75rem] px-0"
                              >
                                −
                              </Button>
                              <button
                                type="button"
                                onClick={() =>
                                  lambdaStore.setOverlay({
                                    kind: "numpad",
                                    title: `Band ${selectedEqBand + 1} Q`,
                                    unit: "Q",
                                    min: 0.3,
                                    max: 12,
                                    current: sb.q,
                                    onCommit: (v) =>
                                      lambdaStore.updateEqBand(strip.id, activeBlock as number, selectedEqBand, {
                                        q: Math.round(v * 10) / 10,
                                      }),
                                  })
                                }
                                className="h-[2.75rem] px-2 rounded-[4px] bg-hover-fill font-mono text-[0.875rem] text-ink tabular-nums cursor-pointer"
                              >
                                {sb.q.toFixed(1)}
                              </button>
                              <Button
                                size="row"
                                variant="outline"
                                onClick={() =>
                                  lambdaStore.updateEqBand(strip.id, activeBlock as number, selectedEqBand, {
                                    q: Math.min(12, Math.round((sb.q + 0.2) * 10) / 10),
                                  })
                                }
                                aria-label="Increase Q"
                                className="h-[2.75rem] min-w-[2.75rem] px-0"
                              >
                                +
                              </Button>
                            </div>
                          </div>
                        </div>
                      );
                    })()}
                    <div className="grid grid-cols-8 gap-1.5 shrink-0">
                      {activeFx.eqBands.map((b, idx) => {
                        const isSel = idx === selectedEqBand;
                        const bc = EQ_BAND_COLORS[idx % EQ_BAND_COLORS.length];
                        return (
                          <div
                            key={idx}
                            onClick={() => setSelectedEqBand(idx)}
                            className={cn(
                              "rounded-[6px] border p-2 flex flex-col gap-1 cursor-pointer bg-surface",
                              isSel ? "border-2 border-accent bg-info-tint/20" : "border-hairline"
                            )}
                          >
                            <div className="flex items-center justify-between">
                              <span
                                style={{ color: bc }}
                                className="font-mono text-[0.75rem] font-semibold"
                              >
                                B{idx + 1}
                              </span>
                              <button
                                type="button"
                                onClick={(e) => {
                                  e.stopPropagation();
                                  lambdaStore.updateEqBand(strip.id, activeBlock as number, idx, {
                                    enabled: !b.enabled,
                                  });
                                }}
                                className={cn(
                                  "px-1.5 py-0.5 rounded-[3px] text-[0.6875rem] cursor-pointer",
                                  b.enabled ? "bg-accent text-accent-ink" : "bg-segment-off text-ink-dim"
                                )}
                              >
                                {b.enabled ? "On" : "Off"}
                              </button>
                            </div>
                            <span className="font-mono text-[0.8125rem] text-ink tabular-nums">
                              {b.freqHz >= 1000
                                ? `${(b.freqHz / 1000).toFixed(2)}k`
                                : `${b.freqHz} Hz`}
                            </span>
                            <span className="font-mono text-[0.8125rem] text-ink-dim tabular-nums">
                              {b.shape === "hpf" || b.shape === "lpf"
                                ? b.shape.toUpperCase()
                                : `${b.gainDb >= 0 ? "+" : ""}${b.gainDb.toFixed(1)} dB · Q${b.q.toFixed(1)}`}
                            </span>
                          </div>
                        );
                      })}
                    </div>
                  </div>
                )}

                {/* Dynamics View */}
                {activeFx.dynamics && (
                  <div className="flex-1 min-h-0 flex flex-col gap-3 overflow-hidden">
                    <div className="flex-1 min-h-[180px]">
                      <DynamicsCanvas
                        kind={
                          activeFx.kind === "gate"
                            ? "gate"
                            : activeFx.kind === "limiter"
                              ? "limiter"
                              : "comp"
                        }
                        params={activeFx.dynamics}
                        bypassed={activeFx.bypassed}
                      />
                    </div>
                    <div className="grid grid-cols-2 gap-3 shrink-0">
                      <RelativeTrack
                        label="Threshold"
                        showValue={activeFx.dynamics.thresholdDb}
                        deviceValue={activeFx.dynamics.thresholdDb}
                        min={-60}
                        max={0}
                        step={0.5}
                        unit="dB"
                        onChange={(v) =>
                          lambdaStore.updateDynamics(strip.id, activeBlock as number, {
                            thresholdDb: v,
                          })
                        }
                      />
                      <RelativeTrack
                        label="Ratio"
                        showValue={activeFx.dynamics.ratio}
                        deviceValue={activeFx.dynamics.ratio}
                        min={1}
                        max={20}
                        step={0.5}
                        unit=":1"
                        onChange={(v) =>
                          lambdaStore.updateDynamics(strip.id, activeBlock as number, { ratio: v })
                        }
                      />
                      <RelativeTrack
                        label="Attack"
                        showValue={activeFx.dynamics.attackMs}
                        deviceValue={activeFx.dynamics.attackMs}
                        min={0.5}
                        max={100}
                        step={0.5}
                        unit="ms"
                        onChange={(v) =>
                          lambdaStore.updateDynamics(strip.id, activeBlock as number, {
                            attackMs: v,
                          })
                        }
                      />
                      <RelativeTrack
                        label="Release"
                        showValue={activeFx.dynamics.releaseMs}
                        deviceValue={activeFx.dynamics.releaseMs}
                        min={10}
                        max={1000}
                        step={5}
                        unit="ms"
                        onChange={(v) =>
                          lambdaStore.updateDynamics(strip.id, activeBlock as number, {
                            releaseMs: v,
                          })
                        }
                      />
                    </div>
                  </div>
                )}

                {/* Streamed VST3 Plug-in View */}
                {activeFx.kind === "plugin" && (
                  <PluginStreamCanvas
                    pluginName={activeFx.name}
                    vendor={activeFx.vendor ?? "VST3"}
                    editorOpen={pluginOpen}
                    onToggleEditor={() => setPluginOpen((o) => !o)}
                  />
                )}
              </div>
            ) : (
              <div className="flex-1 flex flex-col items-center justify-center gap-3">
                <p className="text-[0.9375rem] text-ink-dim">Empty insert position.</p>
                <Button
                  size="control"
                  variant="primary"
                  onClick={() =>
                    lambdaStore.setOverlay({
                      kind: "fx-picker",
                      stripId: strip.id,
                      slotIndex: typeof activeBlock === "number" ? activeBlock : 0,
                    })
                  }
                >
                  Add FX…
                </Button>
              </div>
            )}
          </div>
        </div>

        {/* Right Mix Column (150 px) */}
        <aside className="w-[9.375rem] shrink-0 border-l border-hairline bg-surface p-2 flex flex-col gap-1.5 overflow-hidden">
          <span className="text-[0.8125rem] font-semibold text-ink-dim">Strip mix</span>
          <Toggle
            size="control"
            tone={sipActive ? "fault" : "info"}
            pressed={soloLit}
            onPressedChange={() => lambdaStore.toggleSolo(strip.id)}
            className="w-full"
          >
            {sipActive
              ? soloLit
                ? "Solo SIP"
                : "SIP"
              : soloLit
                ? soloState.toUpperCase()
                : soloKeyMode.toUpperCase()}
          </Toggle>
          <Toggle
            size="control"
            tone="warn"
            pressed={muteInfo.ownMute}
            causedTone={!muteInfo.ownMute && muteInfo.causedBy ? "warn" : null}
            onPressedChange={() => lambdaStore.toggleMute(strip.id)}
            className="w-full"
          >
            {muteInfo.ownMute ? "Mute" : muteInfo.causedBy ? `Muted · ${muteInfo.causedBy}` : "Mute"}
          </Toggle>
          <div className="flex-1 min-h-0 flex items-stretch justify-center gap-1 pt-1">
            <Fader
              stripId={strip.id}
              valueDb={strip.faderDb}
              muted={muteInfo.muted}
              showScale
              onDragLive={(db) => lambdaStore.setFaderLive(strip.id, db)}
              onCommit={(db) => lambdaStore.setFaderDb(strip.id, db)}
              className="flex-1"
            />
            <MeterBar stripId={strip.id} stereo={strip.width === "stereo"} showGr />
          </div>
        </aside>

        {/* Pinned Main Column (>= 1440 px, contract ui-design.md §5) */}
        {showPinnedMain && mainStrip && (
          <aside
            style={{ width: LAYOUT.PINNED_COLUMN + 12 }}
            className="shrink-0 border-l border-hairline bg-surface px-2.5 py-2 flex flex-col gap-1.5 overflow-hidden"
          >
            <span className="text-[0.8125rem] font-semibold text-ink truncate">
              {mainStrip.name}
            </span>
            <Toggle
              size="control"
              tone="info"
              pressed={(cueBus === "A" ? mainStrip.soloA : mainStrip.soloB) !== "off"}
              onPressedChange={() => lambdaStore.toggleSolo(mainStrip.id)}
              className="w-full"
            >
              {(cueBus === "A" ? mainStrip.soloA : mainStrip.soloB) !== "off"
                ? (cueBus === "A" ? mainStrip.soloA : mainStrip.soloB).toUpperCase()
                : soloKeyMode.toUpperCase()}
            </Toggle>
            <Toggle
              size="control"
              tone="warn"
              pressed={mainStrip.mute}
              onPressedChange={() => lambdaStore.toggleMute(mainStrip.id)}
              className="w-full"
            >
              Mute
            </Toggle>
            <div className="flex-1 min-h-0 flex items-stretch justify-center gap-1.5 pt-1">
              <Fader
                stripId={mainStrip.id}
                valueDb={mainStrip.faderDb}
                muted={mainStrip.mute}
                showScale={false}
                onDragLive={(db) => lambdaStore.setFaderLive(mainStrip.id, db)}
                onCommit={(db) => lambdaStore.setFaderDb(mainStrip.id, db)}
                className="flex-1"
              />
              <MeterBar stripId={mainStrip.id} stereo showScale={false} className="pr-0.5" />
            </div>
          </aside>
        )}
      </div>
    </div>
  );
}
