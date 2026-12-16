import { lambdaStore, useShowState } from "@/engine/store";
import type { Strip } from "@/engine/types";
import { STRIP_COLORS } from "@/lib/tokens";
import { Fader } from "./Fader";

/** The selected bus and the pinned main keep their own masters. */
export function useMixDestination(strip: Strip | undefined) {
  return useShowState((s) =>
    strip && strip.busKind !== "main" && s.activeMixBusId && s.activeMixBusId !== strip.id
      ? s.strips.find((st) => st.id === s.activeMixBusId)
      : undefined
  );
}

/** Drag, keys, wheel and typed input must all address the displayed destination. */
export function StripFader({ strip, bus, muted, showScale }: {
  strip: Strip;
  bus?: Strip;
  muted: boolean;
  showScale: boolean;
}) {
  const send = bus && strip.sends.find((s) => s.busId === bus.id);
  const target = bus ? `${strip.id}:send:${bus.id}` : strip.id;
  const level = bus ? send?.levelDb ?? -Infinity : strip.faderDb;
  const commit = (db: number) => {
    if (!bus) lambdaStore.setFaderDb(strip.id, db);
    else if (send) lambdaStore.setSendLevelDb(strip.id, bus.id, db);
  };
  return (
    <Fader
      key={target}
      stripId={target}
      valueDb={level}
      inert={!!bus && !send}
      muted={bus ? !send?.on : muted}
      accentColor={bus ? STRIP_COLORS[bus.color]?.bar : undefined}
      showScale={showScale}
      onDragLive={(db) => lambdaStore.setFaderLive(target, db)}
      onCommit={commit}
      onReadoutTap={() => lambdaStore.setOverlay({
        kind: "numpad",
        title: bus ? `${strip.name} → ${bus.name}` : `${strip.name} fader`,
        unit: "dB",
        allowOff: true,
        min: -90,
        max: 10,
        current: level,
        onCommit: commit,
      })}
      className="flex-1"
    />
  );
}
