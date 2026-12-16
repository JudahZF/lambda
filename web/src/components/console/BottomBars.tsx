import { useRef } from "react";
import { ChevronLeft, ChevronRight } from "lucide-react";
import { Button } from "@/components/ui/button";
import { useMixerBank } from "./useMixerBank";
import { isDemo, lambdaStore, useShowState } from "@/engine/store";
import { formatDb, LAYOUT, STRIP_COLORS } from "@/lib/tokens";
import { cn } from "@/lib/utils";

/**
 * Soft Key Bar (64 px) — sits ABOVE the Name Bar (contract ui-design.md §3.2).
 * Right end holds the independent Scene Go block (~380 px).
 */
export function SoftKeyBar() {
  const lastTap = useRef<number | null>(null);
  const softKeys = useShowState((s) => s.softKeys);
  const muteGroups = useShowState((s) => s.muteGroups);
  const activeDcaSpillId = useShowState((s) => s.activeDcaSpillId);
  const scenes = useShowState((s) => s.scenes);
  const nextSceneId = useShowState((s) => s.nextSceneId);
  const canUndoRecall = useShowState((s) => s.canUndoRecall);
  const demo = useShowState(isDemo);
  const goPending = useShowState((s) => s.goPending);

  const nextScene = scenes.find((sc) => sc.id === nextSceneId) ?? scenes[0];

  const triggerSoftKey = (sk: (typeof softKeys)[number]) => {
    if (sk.action === "mute-group" && sk.targetId) {
      lambdaStore.toggleMuteGroup(sk.targetId);
    } else if (sk.action === "dca-spill" && sk.targetId) {
      lambdaStore.setDcaSpill(sk.targetId);
    } else if (sk.action === "clear-solo") {
      lambdaStore.clearSolos();
    } else if (sk.action === "tap-tempo") {
      const strip = sk.targetId && lambdaStore.getStrip(sk.targetId);
      const slot = strip ? strip.inserts.findIndex((fx) => fx?.kind === "delay") : -1;
      if (!demo || !strip || slot === -1) {
        lambdaStore.showHint("Delay unavailable");
        return;
      }
      const now = performance.now();
      const ms = lastTap.current === null ? 0 : Math.round(now - lastTap.current);
      lastTap.current = now;
      if (ms < 200 || ms > 2000) {
        lambdaStore.showHint("Tap again to set the delay (30–300 BPM)");
        return;
      }
      lambdaStore.updateTimeEffect(strip.id, slot, { delayMs: ms });
      lambdaStore.showHint(`${strip.name} · ${(60000 / ms).toFixed(1)} BPM (${ms} ms)`);
    } else if (sk.action === "scene-go") {
      lambdaStore.goScene();
    }
  };

  return (
    <div
      data-testid="lambda-softkey-bar"
      className="h-[4rem] shrink-0 border-t border-hairline bg-surface px-2 flex items-center justify-between gap-2"
    >
      {/* Left soft keys */}
      <div className="flex-1 min-w-0 flex items-center gap-1.5 overflow-x-auto">
        <span className="text-[0.8125rem] text-ink-dim px-2 shrink-0">Soft keys</span>
        {softKeys.map((sk) => {
          const isLit =
            (sk.action === "mute-group" &&
              muteGroups.find((m) => m.id === sk.targetId)?.active) ||
            (sk.action === "dca-spill" && activeDcaSpillId === sk.targetId);
          return (
            <Button
              key={sk.id}
              size="control"
              variant={
                isLit
                  ? sk.action === "mute-group"
                    ? "warn"
                    : "primary"
                  : "default"
              }
              onClick={() => triggerSoftKey(sk)}
              data-live-control="true"
              className="shrink-0 px-3"
            >
              {sk.label}
            </Button>
          );
        })}
      </div>

      {/* Right independent Scene Go block (~380 px) */}
      <div className="shrink-0 w-[24rem] pl-2 border-l border-hairline flex items-center gap-1.5">
        <button
          type="button"
          onClick={() => lambdaStore.setScreen("scenes")}
          className="flex-1 min-w-0 h-[3.25rem] px-2.5 rounded-[6px] console-well flex flex-col justify-center text-left hover:bg-hover-fill cursor-pointer"
        >
          <span className="text-[0.75rem] text-ink-dim leading-none">Next scene</span>
          <span className="text-[0.875rem] font-semibold text-ink truncate mt-0.5">
            {nextScene ? `${String(nextScene.number).padStart(2, "0")} ${nextScene.name}` : "None"}
          </span>
        </button>

        <Button
          size="icon"
          variant="outline"
          onClick={() => lambdaStore.stepNextScene(-1)}
          aria-label="Previous scene"
          data-live-control="true"
          className="h-[3.25rem]"
        >
          <ChevronLeft className="w-5 h-5" />
        </Button>
        <Button
          size="icon"
          variant="outline"
          onClick={() => lambdaStore.stepNextScene(1)}
          aria-label="Next scene"
          data-live-control="true"
          className="h-[3.25rem]"
        >
          <ChevronRight className="w-5 h-5" />
        </Button>

        {demo && canUndoRecall && (
          <Button
            size="control"
            variant="outline"
            disabled={goPending}
            onClick={() => lambdaStore.undoRecall()}
            data-live-control="true"
          >
            Undo
          </Button>
        )}

        <Button
          size="control"
          variant="primary"
          disabled={!demo || goPending || !nextScene}
          onClick={() => lambdaStore.goScene()}
          data-live-control="true"
          className="px-5 font-semibold"
        >
          {goPending ? "…" : "Go"}
        </Button>
      </div>
    </div>
  );
}

/**
 * Persistent Scribble Name Bar (84 px) — sits at the bottom of EVERY screen.
 * Aligned 1:1 with the Layer Rail (96 px), visible layer columns, and pinned Main + Cue.
 */
export function NameBar({ containerWidth }: { containerWidth: number }) {
  const strips = useShowState((s) => s.strips);
  const editLayers = useShowState((s) => s.editLayers);
  const { layers, activeLayerIndex, activeDcaSpillId, page, totalPages, visibleIds, start } =
    useMixerBank(containerWidth);
  const selectedStripId = useShowState((s) => s.selectedStripId);
  const activeMixBusId = useShowState((s) => s.activeMixBusId);
  const cueBus = useShowState((s) => s.cueBus);
  useShowState((s) => s.muteGroups);
  useShowState((s) => s.safety.sipCue);
  const mainStrip = strips.find((s) => s.busKind === "main") ?? strips[0];

  const handleTileTap = (stripId: string) => {
    if (lambdaStore.applyVerbOnStrip(stripId)) return;
    lambdaStore.selectStrip(stripId);
  };

  return (
    <footer
      data-testid="lambda-name-bar"
      className="h-[5.25rem] shrink-0 border-t border-hairline bg-base py-1 flex items-stretch"
    >
      {/* Layer stepper cell aligned with 96 px Layer Rail (both buttons >= 48 px wide) */}
      <div
        style={{ width: `${LAYOUT.LAYER_RAIL / 16}rem` }}
        className="shrink-0 flex flex-col justify-between pb-1"
      >
        <div className="flex items-center justify-between h-[3rem]">
          <button
            type="button"
            onClick={() => activeDcaSpillId ? lambdaStore.setPage(page - 1) : lambdaStore.setLayer(activeLayerIndex - 1)}
            disabled={activeDcaSpillId ? page === 0 : activeLayerIndex === 0}
            aria-label={activeDcaSpillId ? "Previous spill page" : "Previous layer"}
            data-live-control="true"
            className="w-12 h-12 rounded-[6px] border border-hairline bg-surface text-ink hover:bg-hover-fill disabled:opacity-35 cursor-pointer flex items-center justify-center"
          >
            <ChevronLeft className="w-4 h-4" />
          </button>
          <button
            type="button"
            onClick={() => activeDcaSpillId ? lambdaStore.setPage(page + 1) : lambdaStore.setLayer(activeLayerIndex + 1)}
            disabled={activeDcaSpillId ? page >= totalPages - 1 : activeLayerIndex >= layers.length - 1}
            aria-label={activeDcaSpillId ? "Next spill page" : "Next layer"}
            data-live-control="true"
            className="w-12 h-12 rounded-[6px] border border-hairline bg-surface text-ink hover:bg-hover-fill disabled:opacity-35 cursor-pointer flex items-center justify-center"
          >
            <ChevronRight className="w-4 h-4" />
          </button>
        </div>
        <span className="font-mono text-[0.75rem] text-ink-dim text-center leading-none pt-1">
          {activeDcaSpillId
            ? `Spill ${page + 1}/${totalPages}`
            : `Layer ${layers[activeLayerIndex]?.letter ?? "A"}`}
        </span>
      </div>

      {/* Aligned column scribble tiles */}
      <div className="flex-1 min-w-0 grid" style={{ gridTemplateColumns: `repeat(${visibleIds.length}, minmax(0, 1fr))` }}>
        {visibleIds.map((id, idx) => {
          const strip = id ? strips.find((st) => st.id === id) : null;
          if (!strip) {
            return (
              <div
                key={`empty-${idx}`}
                className="rounded-[8px] border border-dashed border-hairline bg-base/40 flex items-center justify-center text-[0.75rem] text-ink-faint"
              >
                Empty
              </div>
            );
          }
          const isSelected = selectedStripId === strip.id;
          const send = strip.sends.find((s) => s.busId === activeMixBusId);
          const color = STRIP_COLORS[strip.color] ?? STRIP_COLORS.slate;
          const muteInfo = lambdaStore.getEffectiveMute(strip);
          const soloState = cueBus === "A" ? strip.soloA : strip.soloB;
          const isBus = strip.kind === "bus" && strip.busKind !== "main";

          return (
            <div
              key={strip.id}
              className={cn(
                "relative mx-0.5 rounded-[8px] border bg-surface flex items-center overflow-hidden min-w-0",
                isSelected ? "border-accent ring-1 ring-inset ring-accent bg-info-tint/35" : "border-hairline hover:bg-hover-fill"
              )}
            >
              <div style={{ backgroundColor: color.bar }} className="absolute inset-x-0 top-0 h-[3px]" />
              <button
                type="button"
                onClick={() => editLayers
                  ? lambdaStore.setOverlay({ kind: "layer-slot", layerId: layers[activeLayerIndex].id, column: start + idx })
                  : handleTileTap(strip.id)}
                onDoubleClick={() => {
                  if (editLayers) return;
                  lambdaStore.selectStrip(strip.id);
                  lambdaStore.setScreen("strip");
                }}
                title={strip.name}
                className={cn(
                  "flex-1 min-w-0 h-full px-1.5 py-1.5 text-left flex flex-col justify-between cursor-pointer",
                  isBus && "pt-1"
                )}
              >
                <span className="flex items-center justify-between gap-1 pt-0.5 w-full font-mono text-[0.75rem] text-ink-dim tabular-nums">
                  {String(strip.index).padStart(2, "0")}
                  {!isBus && <span>{strip.width === "stereo" ? "ST" : "M"}</span>}
                </span>
                <span className={cn("text-[0.875rem] w-full font-semibold text-ink truncate leading-tight", isBus && "order-last")}>
                  {strip.name}
                </span>
                <span className={cn("flex items-center gap-1 min-h-[1rem] max-w-full overflow-hidden", isBus && "max-w-[calc(100%-2.75rem)]")}>
                  {muteInfo.ownMute && (
                    <span className="px-1.5 py-0.5 rounded-[3px] bg-warn text-background text-[0.6875rem] font-semibold leading-none">
                      Mute
                    </span>
                  )}
                  {!muteInfo.ownMute && muteInfo.causedBy && (
                    <span className="px-1.5 py-0.5 rounded-[3px] bg-warn-tint border border-warn text-warn text-[0.6875rem] font-medium leading-none truncate">
                      {muteInfo.causedBy}
                    </span>
                  )}
                  {soloState !== "off" && (
                    <span className="px-1.5 py-0.5 rounded-[3px] bg-info text-background text-[0.6875rem] font-semibold leading-none">
                      {soloState.toUpperCase()}
                    </span>
                  )}
                  {activeMixBusId && activeMixBusId !== strip.id && !muteInfo.muted && soloState === "off" && (
                    <span className="text-[0.75rem] tabular-nums text-ink-dim truncate">
                      {!send ? "No send" : send.on ? `${send.tap} · ${formatDb(send.levelDb)}` : "Send off"}
                    </span>
                  )}
                </span>
              </button>
              {isBus && (
                <button
                  type="button"
                  aria-label={`Mix ${strip.name}`}
                  aria-pressed={activeMixBusId === strip.id}
                  onClick={() => lambdaStore.setMixBus(strip.id)}
                  className="absolute right-0.5 top-1 h-12 w-12 rounded-[5px] text-[0.8125rem] font-semibold cursor-pointer bg-segment-off text-ink hover:bg-hover-fill aria-pressed:bg-accent aria-pressed:text-accent-ink"
                >
                  Mix
                </button>
              )}
            </div>
          );
        })}
      </div>

      {/* Divider + Pinned Main & Cue tiles */}
      <div className="w-[2px] bg-hairline shrink-0" />
      <div className="flex items-stretch shrink-0">
        {mainStrip && (
          <button
            type="button"
            style={{ width: `${LAYOUT.PINNED_COLUMN / 16}rem` }}
            onClick={() => handleTileTap(mainStrip.id)}
            className={cn(
              "relative text-left rounded-[8px] border bg-surface px-2.5 py-1.5 flex flex-col justify-between cursor-pointer overflow-hidden",
              selectedStripId === mainStrip.id ? "border-2 border-accent bg-info-tint/35" : "border-hairline hover:bg-hover-fill"
            )}
          >
            <div className="absolute inset-x-0 top-0 h-[3px] bg-ink-dim" />
            <span className="font-mono text-[0.75rem] text-ink-dim pt-0.5">MAIN</span>
            <span className="text-[0.875rem] font-semibold text-ink truncate">{mainStrip.name}</span>
            <span className="font-mono text-[0.75rem] text-ink-dim">{mainStrip.outputLabel}</span>
          </button>
        )}
        <button
          type="button"
          style={{ width: `${LAYOUT.PINNED_COLUMN / 16}rem` }}
          onClick={() => lambdaStore.setOverlay({ kind: "monitor" })}
          className="relative text-left rounded-[8px] border border-hairline bg-surface px-2.5 py-1.5 flex flex-col justify-between cursor-pointer hover:bg-hover-fill overflow-hidden"
        >
          <div className="absolute inset-x-0 top-0 h-[3px] bg-info" />
          <span className="font-mono text-[0.75rem] text-info pt-0.5">CUE {cueBus}</span>
          <span className="text-[0.875rem] font-semibold text-ink">Monitor</span>
          <span className="font-mono text-[0.75rem] text-ink-dim">Out 9–10</span>
        </button>
      </div>
    </footer>
  );
}
