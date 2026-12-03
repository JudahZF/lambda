import * as React from "react";
import { ChevronLeft, ChevronRight, SlidersHorizontal } from "lucide-react";
import { Fader } from "@/components/console/Fader";
import { MeterBar } from "@/components/console/MeterBar";
import { MiniEqSvg } from "@/components/console/MiniEqSvg";
import { Button } from "@/components/ui/button";
import { SegmentedControl, SegmentedControlItem } from "@/components/ui/segmented-control";
import { Toggle } from "@/components/ui/toggle";
import { lambdaStore, useShowState, useStrip } from "@/engine/store";
import { computeMixerLayout, formatPan, LAYOUT, STRIP_COLORS } from "@/lib/tokens";
import { cn } from "@/lib/utils";

/** Individual channel or bus column subscribed cleanly to its own strip slice. */
const MixerColumn = React.memo(function MixerColumn({
  stripId,
  pinned = false,
}: {
  stripId: string;
  pinned?: boolean;
}) {
  const strip = useStrip(stripId);
  const selectedStripId = useShowState((s) => s.selectedStripId);
  const cueBus = useShowState((s) => s.cueBus);
  const soloKeyMode = useShowState((s) => s.soloKeyMode);
  const sipCue = useShowState((s) => s.safety.sipCue);
  // Subscribe to whether any channel is soloed on the armed SIP cue so "Muted · SIP" stays live
  useShowState((s) =>
    s.safety.sipCue
      ? s.strips.some(
          (st) => st.kind === "channel" && (s.safety.sipCue === "A" ? st.soloA : st.soloB) !== "off"
        )
      : false
  );
  const mixBus = useShowState((s) =>
    !pinned && s.activeMixBusId
      ? s.strips.find((b) => b.id === s.activeMixBusId) ?? null
      : null
  );
  // Subscribe to mute group / DCA state changes for effective mute badge
  useShowState((s) => s.muteGroups);
  useShowState((s) => s.dcas);

  if (!strip) return null;

  const isSelected = selectedStripId === strip.id;
  const color = STRIP_COLORS[strip.color] ?? STRIP_COLORS.slate;
  const muteInfo = lambdaStore.getEffectiveMute(strip);
  const soloState = cueBus === "A" ? strip.soloA : strip.soloB;
  const soloLit = soloState !== "off";
  const sipActive = sipCue === cueBus && strip.kind === "channel";

  // Mix-on-Faders mode resolution (contract ui-design.md §4.1)
  const mixBusColor = mixBus ? (STRIP_COLORS[mixBus.color] ?? STRIP_COLORS.blue) : null;
  const send = mixBus ? strip.sends.find((snd) => snd.busId === mixBus.id) : null;
  const inMixMode = Boolean(mixBus && strip.id !== mixBus.id);
  const cannotSend = inMixMode && !strip.canSend;
  const noSendYet = inMixMode && strip.canSend && !send;

  // Compact processing summary (EQ curve + up to 2 insert tiles + "+N")
  const eqInsert = strip.inserts.find((fx) => fx && (fx.kind === "peq" || fx.kind === "geq"));
  const otherInserts = strip.inserts.filter((fx) => fx && fx !== eqInsert);
  const shownOthers = otherInserts.slice(0, 2);
  const extraCount = Math.max(0, otherInserts.length - 2);

  const handleSelect = () => {
    if (lambdaStore.applyVerbOnStrip(strip.id)) return;
    lambdaStore.selectStrip(strip.id);
  };

  return (
    <div
      data-testid={`strip-col-${strip.id}`}
      style={{
        width: pinned ? LAYOUT.PINNED_COLUMN : undefined,
        borderColor: inMixMode && send ? mixBusColor?.bar : undefined,
      }}
      onClick={handleSelect}
      className={cn(
        "relative h-full min-h-0 flex flex-col bg-surface border-r border-hairline px-1.5 pt-1.5 pb-1.5 overflow-hidden",
        pinned && "shrink-0",
        isSelected && "ring-2 ring-inset ring-accent bg-info-tint/15",
        inMixMode && send && "border-2 rounded-[6px]"
      )}
    >
      {/* Top scribble colour bar */}
      <div
        style={{ backgroundColor: inMixMode && mixBusColor ? mixBusColor.bar : color.bar }}
        className="absolute inset-x-0 top-0 h-[3px]"
      />

      {/* Column head: index + strip name */}
      <div className="flex items-center justify-between gap-1 pt-0.5 pb-1 min-w-0">
        <span className="font-mono text-[0.75rem] text-ink-dim tabular-nums shrink-0">
          {strip.busKind === "main" ? "MN" : String(strip.index).padStart(2, "0")}
        </span>
        <span className="text-[0.875rem] font-semibold text-ink truncate flex-1">
          {strip.name}
        </span>
      </div>

      {/* Normal mode: Source/Preamp row + Processing block (folded in Mix mode per §2.1!) */}
      {!inMixMode ? (
        <>
          <button
            type="button"
            onClick={(e) => {
              e.stopPropagation();
              lambdaStore.selectStrip(strip.id);
              lambdaStore.setOverlay({ kind: "preamp", stripId: strip.id });
            }}
            className="h-8 w-full px-1.5 mb-1 rounded-[4px] bg-base border border-hairline hover:bg-hover-fill flex items-center justify-between text-left cursor-pointer shrink-0"
            title="Tap to adjust preamp and input"
          >
            <span className="font-mono text-[0.75rem] text-ink-dim truncate">
              {strip.inputLabel}
            </span>
            {strip.preamp && (
              <span className="font-mono text-[0.75rem] text-ink tabular-nums shrink-0">
                +{strip.preamp.deviceGainDb}
              </span>
            )}
          </button>

          {/* Fixed-height processing summary block (mini EQ + insert tiles) */}
          <button
            type="button"
            onClick={(e) => {
              e.stopPropagation();
              lambdaStore.selectStrip(strip.id);
              lambdaStore.setScreen("strip");
            }}
            className="w-full rounded-[6px] console-well p-1 mb-1.5 flex flex-col gap-1 hover:border-ink-faint cursor-pointer shrink-0"
            title="Open strip processing view"
          >
            <MiniEqSvg
              bands={eqInsert?.eqBands}
              bypassed={eqInsert?.bypassed}
              className="w-full h-[30px] block"
            />
            <div className="flex items-center gap-1 overflow-hidden h-[18px]">
              {shownOthers.map((fx) => (
                <span
                  key={fx!.id}
                  className={cn(
                    "px-1 rounded-[3px] text-[0.6875rem] leading-[16px] truncate border",
                    fx!.bypassed
                      ? "bg-base border-hairline text-ink-faint"
                      : "bg-segment-off border-hairline text-ink"
                  )}
                >
                  {fx!.name.split(" ")[0]}
                </span>
              ))}
              {extraCount > 0 && (
                <span className="font-mono text-[0.6875rem] text-ink-dim shrink-0">
                  +{extraCount}
                </span>
              )}
              {shownOthers.length === 0 && (
                <span className="text-[0.6875rem] text-ink-faint">Inserts</span>
              )}
            </div>
          </button>
        </>
      ) : (
        /* Mix-on-Faders compact send header (gives >= 250 px fader travel) */
        <div className="mb-1.5 flex flex-col gap-1 shrink-0">
          {cannotSend ? (
            <div className="h-[3rem] rounded-[6px] border border-hairline bg-base flex items-center justify-center text-[0.8125rem] text-ink-dim">
              No send
            </div>
          ) : noSendYet ? (
            <Button
              size="row"
              variant="outline"
              onClick={(e) => {
                e.stopPropagation();
                if (mixBus) lambdaStore.addSendToBus(strip.id, mixBus.id);
              }}
              data-live-control="true"
            >
              + Send
            </Button>
          ) : send ? (
            <div className="flex items-center gap-1">
              <Toggle
                size="row"
                tone="accent"
                pressed={send.on}
                onPressedChange={() => mixBus && lambdaStore.toggleSendOn(strip.id, mixBus.id)}
                className="flex-1"
                data-live-control="true"
              >
                {send.on ? "Send on" : "Send off"}
              </Toggle>
              <button
                type="button"
                onClick={(e) => {
                  e.stopPropagation();
                  if (mixBus) {
                    lambdaStore.setSendTap(strip.id, mixBus.id, send.tap === "pre" ? "post" : "pre");
                  }
                }}
                className="h-[3rem] px-2 rounded-[6px] border border-hairline bg-info-tint text-info font-mono text-[0.75rem] uppercase cursor-pointer"
              >
                {send.tap}
              </button>
            </div>
          ) : null}
        </div>
      )}

      {/* Single 52 px Solo key (contract ui-design.md §4 — Cue column chooses PFL|AFL) */}
      <Toggle
        size="control"
        tone={sipActive ? "fault" : "info"}
        pressed={soloLit}
        onPressedChange={() => lambdaStore.toggleSolo(strip.id)}
        onClick={(e) => e.stopPropagation()}
        data-live-control="true"
        className="w-full mb-1 shrink-0"
      >
        {sipActive
          ? soloLit
            ? "Solo SIP"
            : "SIP"
          : soloLit
            ? soloState.toUpperCase()
            : soloKeyMode.toUpperCase()}
      </Toggle>

      {/* 52 px Mute key: solid amber for own mute; WarnTint + border for caused mute */}
      <Toggle
        size="control"
        tone="warn"
        pressed={muteInfo.ownMute}
        causedTone={!muteInfo.ownMute && muteInfo.causedBy ? "warn" : null}
        onPressedChange={() => lambdaStore.toggleMute(strip.id)}
        onClick={(e) => e.stopPropagation()}
        data-live-control="true"
        className="w-full mb-1 shrink-0 truncate"
      >
        {muteInfo.ownMute
          ? "Mute"
          : muteInfo.causedBy
            ? `Muted · ${muteInfo.causedBy}`
            : "Mute"}
      </Toggle>

      {/* Compact Pan readout/bar */}
      {!inMixMode && (
        <button
          type="button"
          onClick={(e) => {
            e.stopPropagation();
            lambdaStore.setOverlay({
              kind: "numpad",
              title: `${strip.name} pan`,
              unit: "pan",
              min: -1,
              max: 1,
              current: strip.pan,
              onCommit: (v) => lambdaStore.setPan(strip.id, v),
            });
          }}
          className="h-6 mb-1 w-full rounded-[4px] bg-base border border-hairline flex items-center justify-between px-1.5 font-mono text-[0.75rem] text-ink-dim hover:text-ink cursor-pointer shrink-0"
        >
          <span>Pan</span>
          <span className="text-ink tabular-nums">{formatPan(strip.pan)}</span>
        </button>
      )}

      {/* Fader + Neutral Meter zone (guaranteed >= 40% of column height!) */}
      <div
        data-fader-zone="true"
        className="flex-1 min-h-0 flex items-stretch justify-center gap-1 pt-1"
      >
        <Fader
          stripId={inMixMode && mixBus ? `${strip.id}:send:${mixBus.id}` : strip.id}
          valueDb={inMixMode ? (send ? send.levelDb : -Infinity) : strip.faderDb}
          inert={cannotSend || noSendYet}
          muted={inMixMode ? !send?.on : muteInfo.muted}
          accentColor={inMixMode && mixBusColor ? mixBusColor.bar : undefined}
          showScale={pinned}
          onDragLive={(db) => {
            const key = inMixMode && mixBus ? `${strip.id}:send:${mixBus.id}` : strip.id;
            lambdaStore.setFaderLive(key, db);
          }}
          onCommit={(db) => {
            if (inMixMode && mixBus && send) {
              lambdaStore.setSendLevelDb(strip.id, mixBus.id, db);
            } else if (!inMixMode) {
              lambdaStore.setFaderDb(strip.id, db);
            }
          }}
          onReadoutTap={() =>
            lambdaStore.setOverlay({
              kind: "numpad",
              title: inMixMode && mixBus ? `${strip.name} → ${mixBus.name}` : `${strip.name} fader`,
              unit: "dB",
              min: -90,
              max: 10,
              current: inMixMode && send ? send.levelDb : strip.faderDb,
              onCommit: (v) => {
                if (inMixMode && mixBus && send) {
                  lambdaStore.setSendLevelDb(strip.id, mixBus.id, v);
                } else {
                  lambdaStore.setFaderDb(strip.id, v);
                }
              },
            })
          }
          className="flex-1"
        />
        <MeterBar
          stripId={strip.id}
          stereo={strip.width === "stereo"}
          showScale={false}
          showGr={!inMixMode && isSelected}
          className="shrink-0 py-0.5"
        />
      </div>
    </div>
  );
});

/** Pinned Cue Column (132 px) on the right of the Mixer (contract ui-design.md §4). */
function CueColumn() {
  const cueBus = useShowState((s) => s.cueBus);
  const soloKeyMode = useShowState((s) => s.soloKeyMode);
  const cueA = useShowState((s) => s.cueA);
  const cueB = useShowState((s) => s.cueB);
  const strips = useShowState((s) => s.strips);
  const safety = useShowState((s) => s.safety);

  const cue = cueBus === "A" ? cueA : cueB;
  const soloCount = strips.filter((st) => (cueBus === "A" ? st.soloA !== "off" : st.soloB !== "off")).length;
  const talkTimerRef = React.useRef<number | null>(null);
  const talkHeldRef = React.useRef(false);
  const talkPressRef = React.useRef<{ pointerId: number; startedNew: boolean } | null>(null);

  const soloStatusLabel = cue.sipArmed
    ? soloCount > 0
      ? `SIP · ${soloCount}`
      : "No solo · SIP armed"
    : soloCount > 0
      ? `Solo · ${soloCount}`
      : "No solo";

  const clearTalkTimer = React.useCallback(() => {
    if (talkTimerRef.current !== null) {
      clearTimeout(talkTimerRef.current);
      talkTimerRef.current = null;
    }
  }, []);

  // Ensure momentary Talkback never stays stuck on if Mixer unmounts mid-press
  React.useEffect(() => {
    return () => {
      clearTalkTimer();
      if (talkPressRef.current?.startedNew) {
        talkPressRef.current = null;
        lambdaStore.setTalkback(false, false);
      }
    };
  }, [clearTalkTimer]);

  const handleTalkDown = (e: React.PointerEvent<HTMLButtonElement>) => {
    if (e.button !== 0 && e.pointerType === "mouse") return;
    e.preventDefault();
    e.currentTarget.setPointerCapture?.(e.pointerId);
    clearTalkTimer();
    talkHeldRef.current = false;
    const curSafety = lambdaStore.getState().safety;
    if (curSafety.talkbackOn && curSafety.talkbackLatched) {
      talkPressRef.current = { pointerId: e.pointerId, startedNew: false };
      lambdaStore.setTalkback(false, false);
      return;
    }
    talkPressRef.current = { pointerId: e.pointerId, startedNew: true };
    lambdaStore.setTalkback(true, false);
    talkTimerRef.current = window.setTimeout(() => {
      talkHeldRef.current = true;
    }, 500);
  };

  const handleTalkUp = (e: React.PointerEvent<HTMLButtonElement>) => {
    const press = talkPressRef.current;
    if (!press || press.pointerId !== e.pointerId) return;
    talkPressRef.current = null;
    clearTalkTimer();
    try {
      e.currentTarget.releasePointerCapture?.(e.pointerId);
    } catch {
      // ignore
    }
    if (!press.startedNew) return;
    const isOn = lambdaStore.getState().safety.talkbackOn;
    if (!talkHeldRef.current && isOn) {
      // Short tap (< 500 ms) latches Talkback on
      lambdaStore.setTalkback(true, true);
    } else {
      // Momentary hold (>= 500 ms) releases Talkback
      lambdaStore.setTalkback(false, false);
    }
  };

  const handleTalkCancel = (e: React.PointerEvent<HTMLButtonElement>) => {
    const press = talkPressRef.current;
    if (!press || press.pointerId !== e.pointerId) return;
    talkPressRef.current = null;
    clearTalkTimer();
    talkHeldRef.current = false;
    try {
      e.currentTarget.releasePointerCapture?.(e.pointerId);
    } catch {
      // ignore
    }
    // Never latch on cancel / lost pointer capture: always turn Talkback off cleanly
    if (press.startedNew) {
      lambdaStore.setTalkback(false, false);
    }
  };

  const handleTalkKeyDown = (e: React.KeyboardEvent<HTMLButtonElement>) => {
    if (e.repeat) return;
    if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      const on = lambdaStore.getState().safety.talkbackOn;
      lambdaStore.setTalkback(!on, !on);
    }
  };

  return (
    <div
      style={{ width: LAYOUT.PINNED_COLUMN }}
      className="relative shrink-0 h-full min-h-0 flex flex-col bg-surface px-1.5 pt-1.5 pb-1.5 overflow-hidden"
    >
      <div className="absolute inset-x-0 top-0 h-[3px] bg-info" />

      {/* Cue A | Cue B switcher */}
      <SegmentedControl
        aria-label="Cue bus"
        value={cueBus}
        onValueChange={(v) => lambdaStore.setCueBus(v as "A" | "B")}
        className="w-full mb-1 shrink-0"
      >
        <SegmentedControlItem value="A">Cue A</SegmentedControlItem>
        <SegmentedControlItem value="B">Cue B</SegmentedControlItem>
      </SegmentedControl>

      <div
        className={cn(
          "text-center text-[0.75rem] font-medium truncate mb-1 shrink-0",
          cue.sipArmed
            ? soloCount > 0
              ? "text-fault font-semibold"
              : "text-warn"
            : soloCount > 0
              ? "text-info font-semibold"
              : "text-ink-dim"
        )}
      >
        {soloStatusLabel}
      </div>

      {/* Solo key sends: PFL | AFL */}
      <SegmentedControl
        aria-label="Solo key sends"
        value={soloKeyMode}
        onValueChange={(v) => lambdaStore.setSoloKeyMode(v as "pfl" | "afl")}
        className="w-full mb-1 shrink-0"
      >
        <SegmentedControlItem value="pfl">PFL</SegmentedControlItem>
        <SegmentedControlItem value="afl">AFL</SegmentedControlItem>
      </SegmentedControl>

      <Button
        size="row"
        variant={soloCount > 0 ? "infoTint" : "outline"}
        disabled={soloCount === 0}
        onClick={() => lambdaStore.clearSolos()}
        data-live-control="true"
        className="w-full mb-1 shrink-0"
      >
        Clear solo
      </Button>

      <div className="grid grid-cols-2 gap-1 mb-1 shrink-0">
        <Toggle
          size="row"
          tone="warn"
          pressed={cue.dim}
          onPressedChange={() => lambdaStore.toggleCueDim()}
          data-live-control="true"
          className="px-1"
        >
          Dim
        </Toggle>
        <button
          type="button"
          onPointerDown={handleTalkDown}
          onPointerUp={handleTalkUp}
          onPointerCancel={handleTalkCancel}
          onLostPointerCapture={handleTalkCancel}
          onKeyDown={handleTalkKeyDown}
          aria-pressed={safety.talkbackOn}
          data-live-control="true"
          className={cn(
            "h-[3rem] rounded-[6px] border font-medium text-[0.875rem] cursor-pointer console-keycap touch-none",
            safety.talkbackOn
              ? "bg-warn text-base font-semibold border-warn"
              : "bg-hover-fill text-ink border-hairline"
          )}
        >
          Talk
        </button>
      </div>

      <Button
        size="row"
        variant="outline"
        onClick={() => lambdaStore.setOverlay({ kind: "monitor" })}
        data-live-control="true"
        className="w-full mb-1 shrink-0"
      >
        <SlidersHorizontal className="w-4 h-4 shrink-0" />
        <span>Monitor</span>
      </Button>

      {/* Cue Level Fader + Stereo Cue Meter (>= 40% height) */}
      <div
        data-fader-zone="true"
        className="flex-1 min-h-0 flex items-stretch justify-center gap-1 pt-1"
      >
        <Fader
          stripId="cue"
          valueDb={cue.levelDb}
          accentColor="#3B82F6"
          showScale={false}
          onDragLive={(db) => lambdaStore.setFaderLive("cue", db)}
          onCommit={(db) => lambdaStore.setCueLevelDb(db)}
          onReadoutTap={() =>
            lambdaStore.setOverlay({
              kind: "numpad",
              title: `Cue ${cueBus} level`,
              unit: "dB",
              min: -90,
              max: 10,
              current: cue.levelDb,
              onCommit: (v) => lambdaStore.setCueLevelDb(v),
            })
          }
          className="flex-1"
        />
        <MeterBar stripId="cue" stereo showScale={false} className="shrink-0 py-0.5" />
      </div>
    </div>
  );
}

export function MixerScreen({ containerWidth }: { containerWidth: number }) {
  const layers = useShowState((s) => s.layers);
  const activeLayerIndex = useShowState((s) => s.activeLayerIndex);
  const layerSize = useShowState((s) => s.layerSize);
  const page = useShowState((s) => s.page);
  const editLayers = useShowState((s) => s.editLayers);
  const strips = useShowState((s) => s.strips);
  const dcas = useShowState((s) => s.dcas);
  const activeDcaSpillId = useShowState((s) => s.activeDcaSpillId);

  const layout = computeMixerLayout({
    availableWidth: containerWidth,
    layerSize,
    pinnedCount: 2,
  });

  let allIds: (string | null)[];
  if (activeDcaSpillId) {
    const dca = dcas.find((d) => d.id === activeDcaSpillId);
    const members = dca?.memberIds ?? [];
    allIds = Array.from({ length: Math.max(layerSize, members.length) }, (_, i) => members[i] ?? null);
  } else {
    const layer = layers[activeLayerIndex];
    allIds = Array.from({ length: layerSize }, (_, i) => layer?.stripIds[i] ?? null);
  }

  const totalPages = Math.max(1, Math.ceil(allIds.length / layout.columnsPerPage));
  const clampedPage = Math.min(page, totalPages - 1);
  const start = clampedPage * layout.columnsPerPage;
  const visibleIds = allIds.slice(start, start + layout.columnsPerPage);
  const mainStrip = strips.find((st) => st.busKind === "main") ?? strips[0];

  return (
    <div data-testid="mixer-screen" className="flex-1 min-h-0 flex items-stretch overflow-hidden">
      {/* Left Layer Rail (96 px) */}
      <aside
        style={{ width: LAYOUT.LAYER_RAIL }}
        className="shrink-0 border-r border-hairline bg-surface p-1.5 flex flex-col justify-between gap-2"
      >
        <div className="flex flex-col gap-1.5">
          {layers.map((layer, idx) => {
            const active = !activeDcaSpillId && activeLayerIndex === idx;
            return (
              <Button
                key={layer.id}
                size="control"
                variant={active ? "primary" : "default"}
                onClick={() => lambdaStore.setLayer(idx)}
                data-live-control="true"
                className="w-full font-semibold text-[1.0625rem]"
              >
                {layer.letter}
              </Button>
            );
          })}
        </div>

        <div className="flex flex-col gap-1.5">
          {totalPages > 1 && (
            <div className="flex flex-col gap-1">
              <span className="font-mono text-[0.75rem] text-ink-dim text-center tabular-nums">
                {start + 1}–{Math.min(allIds.length, start + layout.columnsPerPage)} of {allIds.length}
              </span>
              <div className="grid grid-cols-2 gap-1">
                <Button
                  size="row"
                  variant="outline"
                  disabled={clampedPage === 0}
                  onClick={() => lambdaStore.setPage(clampedPage - 1)}
                  aria-label="Previous page"
                  className="px-0 min-w-0"
                >
                  <ChevronLeft className="w-4 h-4" />
                </Button>
                <Button
                  size="row"
                  variant="outline"
                  disabled={clampedPage >= totalPages - 1}
                  onClick={() => lambdaStore.setPage(clampedPage + 1)}
                  aria-label="Next page"
                  className="px-0 min-w-0"
                >
                  <ChevronRight className="w-4 h-4" />
                </Button>
              </div>
            </div>
          )}

          <Button
            size="row"
            variant={editLayers ? "primary" : "outline"}
            onClick={() => lambdaStore.toggleEditLayers()}
            data-live-control="true"
            className="w-full px-1 text-[0.8125rem]"
          >
            {editLayers ? "Done" : "Edit"}
          </Button>
          <Button
            size="row"
            variant="outline"
            onClick={() => lambdaStore.cycleLayerSize()}
            data-live-control="true"
            className="w-full px-1 font-mono text-[0.8125rem]"
          >
            {layerSize} cols
          </Button>
        </div>
      </aside>

      {/* Channel / Bus Strip Bank */}
      <div
        className="flex-1 min-w-0 grid h-full overflow-hidden"
        style={{ gridTemplateColumns: `repeat(${visibleIds.length}, minmax(0, 1fr))` }}
      >
        {visibleIds.map((id, idx) =>
          id ? (
            <MixerColumn key={id} stripId={id} />
          ) : (
            <div
              key={`empty-col-${idx}`}
              className="h-full border-r border-dashed border-hairline bg-base/40 flex flex-col items-center justify-center p-2 text-center"
            >
              <span className="text-[0.8125rem] text-ink-faint">Empty column</span>
            </div>
          )
        )}
      </div>

      {/* Divider + Pinned Main Section (Main L/R + Cue) */}
      <div className="w-[2px] bg-hairline shrink-0" />
      <div className="flex items-stretch shrink-0">
        {mainStrip && <MixerColumn stripId={mainStrip.id} pinned />}
        <CueColumn />
      </div>
    </div>
  );
}
