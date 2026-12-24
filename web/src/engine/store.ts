import { useCallback, useSyncExternalStore } from "react";
import { createDemoShow } from "@/engine/demoShow";
import { applyDspMessage } from "@/engine/dspLoad";
import { WebEngineLink } from "@/engine/link";
import { meterBus } from "@/engine/meterBus";
import type {
  ActiveOverlay,
  CueId,
  EqBand,
  FxKind,
  FxInstance,
  ScreenId,
  ShowState,
  PreampState,
  SoloKeyMode,
  Strip,
} from "@/engine/types";
import { DISPLAY_SCALES, scaleFits, type DisplayScale } from "@/lib/tokens";
import { copyProcessing, defaultProcessing, pasteProcessing, resetProcessing } from "./processing";

/** A return path to the source would close a bus feedback loop. */
export function canSendToBus(strips: Strip[], source: Strip, busId: string): boolean {
  const bus = strips.find((strip) => strip.id === busId);
  if (!source.canSend || source.id === busId || bus?.kind !== "bus") return false;
  if (source.kind === "channel") return true;
  const visited = new Set<string>();
  const pending = [bus];
  while (pending.length) {
    const current = pending.pop();
    if (!current || visited.has(current.id)) continue;
    visited.add(current.id);
    for (const send of current.sends) {
      if (send.busId === source.id) return false;
      const next = strips.find((strip) => strip.id === send.busId);
      if (next) pending.push(next);
    }
  }
  return true;
}

export function isDemo(s: ShowState): boolean {
  return s.engine.mode === "demo" && s.engine.connection === "connected";
}

export function canEditPreamp(s: ShowState, preamp?: PreampState): boolean {
  return isDemo(s) && !!preamp?.online && !preamp.readOnly;
}

type Listener = () => void;

class LambdaStore {
  private state: ShowState;
  private screen: ScreenId = "mixer";
  private listeners = new Set<Listener>();
  private stripListeners = new Map<string, Set<Listener>>();
  private liveFaders = new Map<string, number>();
  private liveLink: WebEngineLink | null = null;
  private hintTimer: number | null = null;
  private scaleRevertTimer: number | null = null;
  private recordingTimer: number | null = null;
  private lastUndoSceneId: string | null = null;

  constructor() {
    this.state = createDemoShow();
    this.startMeters();
  }

  private startMeters(): void {
    if (typeof window === "undefined") return;
    const ids = [...this.state.strips.map((s) => s.id), "cue"];
    meterBus.startDemoSimulation(
      ids,
      (id) => {
        if (id === "cue") return false;
        const s = this.getStrip(id);
        return s ? this.getEffectiveMute(s).muted : false;
      },
      (id) => {
        if (id === "cue") return this.liveFaders.get("cue") ?? this.getActiveCue().levelDb;
        const live = this.liveFaders.get(id);
        if (live !== undefined) return live;
        const s = this.getStrip(id);
        return s ? s.faderDb : -Infinity;
      }
    );
  }

  getState = (): ShowState => this.state;
  getScreen = (): ScreenId => this.screen;

  getStrip(id: string): Strip | undefined {
    return this.state.strips.find((s) => s.id === id);
  }

  getActiveCue() {
    return this.state.cueBus === "A" ? this.state.cueA : this.state.cueB;
  }

  /**
   * Authoritative mute reason model (matches Show::mutes in lambda-model).
   * Distinguishes a strip's own Mute (solid amber) from a caused mute (WarnTint + label).
   */
  getEffectiveMute(strip: Strip): {
    muted: boolean;
    ownMute: boolean;
    causedBy: string | null;
  } {
    const reasons: string[] = [];
    for (const dcaId of strip.dcaIds) {
      const dca = this.state.dcas.find((d) => d.id === dcaId);
      if (dca?.mute) reasons.push(dca.name);
    }
    for (const mgId of strip.muteGroupIds) {
      const mg = this.state.muteGroups.find((m) => m.id === mgId);
      if (mg?.active) reasons.push(mg.name);
    }
    // Solo in place check
    const sipCue = this.state.safety.sipCue;
    if (sipCue && strip.kind === "channel" && !strip.soloSafe) {
      const anySolo = this.state.strips.some(
        (s) => s.kind === "channel" && (sipCue === "A" ? s.soloA !== "off" : s.soloB !== "off")
      );
      const selfSolo = sipCue === "A" ? strip.soloA !== "off" : strip.soloB !== "off";
      if (anySolo && !selfSolo) reasons.push("SIP");
    }
    const causedBy = reasons.length > 0 ? reasons.join(", ") : null;
    return {
      muted: strip.mute || causedBy !== null,
      ownMute: strip.mute,
      causedBy,
    };
  }

  subscribe = (listener: Listener): (() => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };

  subscribeStrip(stripId: string, listener: Listener): () => void {
    let set = this.stripListeners.get(stripId);
    if (!set) {
      set = new Set();
      this.stripListeners.set(stripId, set);
    }
    set.add(listener);
    return () => {
      set?.delete(listener);
    };
  }

  private emitStripOnly(stripId: string): void {
    const set = this.stripListeners.get(stripId);
    if (set) {
      for (const l of set) l();
    }
  }

  private emitAll(): void {
    for (const l of this.listeners) l();
  }

  private update(mutator: (prev: ShowState) => ShowState, touchedStripId?: string): void {
    const prevStrips = this.state.strips;
    const next = mutator(this.state);
    this.state = next;
    if (touchedStripId) {
      this.emitStripOnly(touchedStripId);
    } else if (next.strips !== prevStrips) {
      // Notify every per-strip subscriber whose Strip object changed (e.g. exclusive solo, clearSolos, patch)
      for (let i = 0; i < next.strips.length; i++) {
        const s = next.strips[i];
        if (prevStrips[i] !== s) {
          this.emitStripOnly(s.id);
        }
      }
      if (prevStrips.length !== next.strips.length) {
        for (const id of this.stripListeners.keys()) {
          this.emitStripOnly(id);
        }
      }
    }
    this.emitAll();
  }

  setScreen(screen: ScreenId): void {
    this.screen = screen;
    if (this.state.editLayers) this.toggleEditLayers();
    else this.emitAll();
  }

  selectStrip(stripId: string, multi = false): void {
    this.update((s) => {
      if (multi) {
        const has = s.selectedStripIds.includes(stripId);
        const nextIds = has
          ? s.selectedStripIds.length > 1
            ? s.selectedStripIds.filter((id) => id !== stripId)
            : s.selectedStripIds
          : [...s.selectedStripIds, stripId];
        return { ...s, selectedStripId: stripId, selectedStripIds: nextIds };
      }
      return { ...s, selectedStripId: stripId, selectedStripIds: [stripId] };
    });
  }

  selectInsert(slotIndex: number): void {
    this.update((s) => ({ ...s, selectedInsertIndex: Math.max(0, Math.min(7, slotIndex)) }));
  }

  setLayer(index: number): void {
    this.update((s) => ({
      ...s,
      activeLayerIndex: Math.max(0, Math.min(s.layers.length - 1, index)),
      activeDcaSpillId: null,
      page: 0,
    }));
  }

  setPage(page: number): void {
    this.update((s) => ({ ...s, page: Math.max(0, page) }));
  }

  cycleLayerSize(): void {
    this.update((s) => ({
      ...s,
      layerSize: s.layerSize === 8 ? 12 : s.layerSize === 12 ? 16 : 8,
      page: 0,
    }));
  }

  setLayerSlot(stripId: string | null): void {
    const { overlay } = this.state;
    if (overlay.kind !== "layer-slot") return;
    const { layerId, column } = overlay;
    this.update((s) => ({
      ...s,
      overlay: { kind: "none" },
      layers: s.layers.map((layer) => {
        if (layer.id !== layerId) return layer;
        const stripIds = layer.stripIds.slice();
        while (stripIds.length <= column) stripIds.push(null);
        // When this strip is already on the layer, swap its two positions.
        const old = stripId ? stripIds.indexOf(stripId) : -1;
        if (old !== -1) stripIds[old] = stripIds[column];
        stripIds[column] = stripId;
        return { ...layer, stripIds };
      }),
    }));
  }

  toggleEditLayers(): void {
    if (this.state.activeDcaSpillId) this.setDcaSpill(null);
    this.update((s) => ({ ...s, activeVerb: null, editLayers: !s.editLayers }));
  }

  /** Zero-React-commit live fader drag preview + wire coalescer. */
  setFaderLive(key: string, db: number): void {
    const clamped = !Number.isFinite(db) || db <= -90 ? -Infinity : Math.max(-90, Math.min(10, db));
    this.liveFaders.set(key, clamped);
    this.liveLink?.queueCoalescedParam(key, [key, clamped]);
  }

  /** Connect to a live Lambda engine over wss:// WebSocket + deterministic CBOR. */
  connectLiveEngine(address: string): void {
    this.liveLink?.disconnect();
    const clean = address.trim();
    if (!clean) return;
    this.update((s) => ({
      ...s,
      engine: { ...s.engine, address: clean, connection: "connecting" },
    }));
    const link = new WebEngineLink(clean, {
      onStatus: (status, err) => {
        this.update((s) => ({
          ...s,
          engine: {
            ...s.engine,
            mode: status === "connected" ? "live" : s.engine.mode,
            connection: status,
            faultBanner: err ?? null,
            // Not known until this connection's greeting.
            runningLoad: null,
            refusedLoad: null,
          },
        }));
      },
      onMessage: (message) => {
        const engine = applyDspMessage(this.state.engine, message);
        if (engine !== this.state.engine) this.update((s) => ({ ...s, engine }));
      },
    });
    this.liveLink = link;
    link.connect();
  }

  setFaderDb(stripId: string, db: number): void {
    const clamped = !Number.isFinite(db) || db <= -90 ? -Infinity : Math.max(-90, Math.min(10, db));
    this.liveFaders.delete(stripId);
    this.liveLink?.flushCoalescedParams();
    this.update(
      (s) => ({
        ...s,
        revision: s.revision + 1,
        strips: s.strips.map((st) => (st.id === stripId ? { ...st, faderDb: clamped } : st)),
      }),
      stripId
    );
  }

  setSendLevelDb(stripId: string, busId: string, db: number): void {
    this.liveFaders.delete(`${stripId}:send:${busId}`);
    const clamped = !Number.isFinite(db) || db <= -90 ? -Infinity : Math.max(-90, Math.min(10, db));
    this.update(
      (s) => ({
        ...s,
        revision: s.revision + 1,
        strips: s.strips.map((st) => {
          if (st.id !== stripId) return st;
          return {
            ...st,
            sends: st.sends.map((snd) => (snd.busId === busId ? { ...snd, levelDb: clamped } : snd)),
          };
        }),
      }),
      stripId
    );
  }

  addSendToBus(stripId: string, busId: string): void {
    const source = this.getStrip(stripId);
    const bus = this.getStrip(busId);
    if (!source || !bus || !canSendToBus(this.state.strips, source, busId)) return;
    if (source.sends.some((send) => send.busId === busId)) return;
    this.update(
      (s) => ({
        ...s,
        revision: s.revision + 1,
        strips: s.strips.map((st) => {
          if (st.id !== stripId) return st;
          return {
            ...st,
            sends: [
              ...st.sends,
              {
                busId,
                levelDb: -Infinity,
                pan: 0,
                on: false,
                tap: bus.busKind === "aux" ? "pre" : "post",
              },
            ],
          };
        }),
      }),
      stripId
    );
  }

  toggleSendOn(stripId: string, busId: string): void {
    this.update(
      (s) => ({
        ...s,
        strips: s.strips.map((st) =>
          st.id === stripId
            ? {
                ...st,
                sends: st.sends.map((snd) => (snd.busId === busId ? { ...snd, on: !snd.on } : snd)),
              }
            : st
        ),
      }),
      stripId
    );
  }

  setSendTap(stripId: string, busId: string, tap: "pre" | "post"): void {
    this.update(
      (s) => ({
        ...s,
        strips: s.strips.map((st) =>
          st.id === stripId
            ? {
                ...st,
                sends: st.sends.map((snd) => (snd.busId === busId ? { ...snd, tap } : snd)),
              }
            : st
        ),
      }),
      stripId
    );
  }

  setPan(stripId: string, pan: number): void {
    const clamped = Math.max(-1, Math.min(1, pan));
    this.update(
      (s) => ({
        ...s,
        strips: s.strips.map((st) => (st.id === stripId ? { ...st, pan: clamped } : st)),
      }),
      stripId
    );
  }

  toggleMute(stripId: string): void {
    this.update(
      (s) => ({
        ...s,
        revision: s.revision + 1,
        strips: s.strips.map((st) => (st.id === stripId ? { ...st, mute: !st.mute } : st)),
      }),
      stripId
    );
  }

  toggleSolo(stripId: string): void {
    this.update((s) => {
      const cue = s.cueBus === "A" ? s.cueA : s.cueB;
      const key = s.cueBus === "A" ? "soloA" : "soloB";
      const target = s.strips.find((st) => st.id === stripId);
      if (!target) return s;
      const turningOn = target[key] === "off";
      return {
        ...s,
        strips: s.strips.map((st) => {
          if (st.id === stripId) {
            return { ...st, [key]: turningOn ? s.soloKeyMode : "off" };
          }
          if (turningOn && cue.exclusiveSolo) {
            return { ...st, [key]: "off" };
          }
          return st;
        }),
      };
    });
  }

  clearSolos(): void {
    this.update((s) => {
      const key = s.cueBus === "A" ? "soloA" : "soloB";
      return {
        ...s,
        strips: s.strips.map((st) => ({ ...st, [key]: "off" })),
      };
    });
  }

  setCueBus(cue: CueId): void {
    this.update((s) => ({ ...s, cueBus: cue }));
  }

  setSoloKeyMode(mode: SoloKeyMode): void {
    this.update((s) => ({ ...s, soloKeyMode: mode }));
  }

  setCueLevelDb(db: number): void {
    this.liveFaders.delete("cue");
    const clamped = !Number.isFinite(db) || db <= -90 ? -Infinity : Math.max(-90, Math.min(10, db));
    this.update((s) =>
      s.cueBus === "A"
        ? { ...s, cueA: { ...s.cueA, levelDb: clamped } }
        : { ...s, cueB: { ...s.cueB, levelDb: clamped } }
    );
  }

  toggleCueDim(): void {
    this.update((s) =>
      s.cueBus === "A"
        ? { ...s, cueA: { ...s.cueA, dim: !s.cueA.dim } }
        : { ...s, cueB: { ...s.cueB, dim: !s.cueB.dim } }
    );
  }

  updateCueSetting(patch: Partial<ShowState["cueA"]>): void {
    const { cueBus, cueA, cueB } = this.state;
    if (patch.sipArmed && (cueBus === "A" ? cueB : cueA).sipArmed) {
      this.showHint(`Cue ${cueBus === "A" ? "B" : "A"} holds solo in place. Disarm it there first.`);
      return;
    }
    this.update((s) => {
      const nextCue =
        s.cueBus === "A" ? { ...s.cueA, ...patch } : { ...s.cueB, ...patch };
      const sipCue =
        (s.cueBus === "A" ? nextCue.sipArmed : s.cueA.sipArmed)
          ? "A"
          : (s.cueBus === "B" ? nextCue.sipArmed : s.cueB.sipArmed)
            ? "B"
            : null;
      return {
        ...s,
        cueA: s.cueBus === "A" ? nextCue : s.cueA,
        cueB: s.cueBus === "B" ? nextCue : s.cueB,
        safety: { ...s.safety, sipCue },
      };
    });
  }

  disarmSip(): void {
    this.update((s) => ({
      ...s,
      cueA: { ...s.cueA, sipArmed: false },
      cueB: { ...s.cueB, sipArmed: false },
      safety: { ...s.safety, sipCue: null },
    }));
  }

  setMixBus(busId: string | null): void {
    if (busId && this.state.activeMixBusId !== busId) this.screen = "mixer";
    this.update((s) => ({
      ...s,
      activeMixBusId: s.activeMixBusId === busId ? null : busId,
    }));
  }

  setDcaSpill(dcaId: string | null): void {
    this.update((s) => {
      if (!dcaId || s.activeDcaSpillId === dcaId) {
        return {
          ...s,
          activeDcaSpillId: null,
          activeLayerIndex: s.preSpillLayerIndex,
          page: 0,
        };
      }
      return {
        ...s,
        preSpillLayerIndex: s.activeDcaSpillId ? s.preSpillLayerIndex : s.activeLayerIndex,
        activeDcaSpillId: dcaId,
        editLayers: false,
        page: 0,
      };
    });
  }

  toggleMuteGroup(mgId: string): void {
    this.update((s) => ({
      ...s,
      muteGroups: s.muteGroups.map((m) => (m.id === mgId ? { ...m, active: !m.active } : m)),
    }));
  }

  toggleInsertBypass(stripId: string, slotIndex: number): void {
    this.update(
      (s) => ({
        ...s,
        strips: s.strips.map((st) => {
          if (st.id !== stripId) return st;
          const next = [...st.inserts];
          const fx = next[slotIndex];
          if (fx) {
            next[slotIndex] = {
              ...fx,
              bypassed: !fx.bypassed,
              state: fx.state === "ready" || fx.state === "bypassed"
                ? fx.bypassed ? "ready" : "bypassed"
                : fx.state,
            };
          }
          return { ...st, inserts: next };
        }),
      }),
      stripId
    );
  }

  updateEqBand(stripId: string, slotIndex: number, bandIdx: number, patch: Partial<EqBand>): void {
    this.update(
      (s) => ({
        ...s,
        strips: s.strips.map((st) => {
          if (st.id !== stripId) return st;
          const next = [...st.inserts];
          const fx = next[slotIndex];
          if (fx?.eqBands) {
            const bands = fx.eqBands.map((b, i) => (i === bandIdx ? { ...b, ...patch } : b));
            next[slotIndex] = { ...fx, eqBands: bands };
          }
          return { ...st, inserts: next };
        }),
      }),
      stripId
    );
  }

  updateDynamics(
    stripId: string,
    slotIndex: number,
    patch: Partial<NonNullable<NonNullable<Strip["inserts"][number]>["dynamics"]>>
  ): void {
    this.update(
      (s) => ({
        ...s,
        strips: s.strips.map((st) => {
          if (st.id !== stripId) return st;
          const next = [...st.inserts];
          const fx = next[slotIndex];
          if (fx?.dynamics) {
            next[slotIndex] = { ...fx, dynamics: { ...fx.dynamics, ...patch } };
          }
          return { ...st, inserts: next };
        }),
      }),
      stripId
    );
  }

  updateTimeEffect(
    stripId: string,
    slotIndex: number,
    patch: Partial<Pick<FxInstance, "mixPct" | "delayMs" | "decaySec">>
  ): void {
    const strip = this.getStrip(stripId);
    const fx = strip?.inserts[slotIndex];
    if (!strip || !fx || (fx.kind !== "delay" && fx.kind !== "reverb")) return;
    const inserts = strip.inserts.slice();
    inserts[slotIndex] = { ...fx, ...patch };
    this.update((s) => ({
      ...s,
      strips: s.strips.map((st) => st.id === stripId ? { ...strip, inserts } : st),
    }), stripId);
  }

  addInsert(stripId: string, slotIndex: number, kind: FxKind, name: string): void {
    this.update(
      (s) => ({
        ...s,
        overlay: { kind: "none" },
        selectedInsertIndex: slotIndex,
        strips: s.strips.map((st) => {
          if (st.id !== stripId) return st;
          const next = [...st.inserts];
          next[slotIndex] = {
            id: crypto.randomUUID(),
            kind,
            name,
            state: "ready",
            bypassed: false,
            disabled: false,
            uncompensated: false,
            latencySamples: kind === "plugin" ? 64 : 0,
            ...defaultProcessing(kind),
          };
          return { ...st, inserts: next };
        }),
      }),
      stripId
    );
  }

  confirmRemoveInsert(): void {
    const { overlay } = this.state;
    if (overlay.kind !== "remove-insert") return;
    const { stripId, slotIndex, fxId } = overlay;
    this.setOverlay({ kind: "none" });
    if (this.getStrip(stripId)?.inserts[slotIndex]?.id !== fxId) return;
    this.update(
      (s) => ({
        ...s,
        strips: s.strips.map((st) => {
          if (st.id !== stripId) return st;
          const next = [...st.inserts];
          next[slotIndex] = null;
          return { ...st, inserts: next };
        }),
      }),
      stripId
    );
  }

  updatePreamp(stripId: string, patch: Partial<Pick<PreampState, "showGainDb" | "pad" | "hpfOn">>): void {
    const p = this.getStrip(stripId)?.preamp;
    if (!p || !canEditPreamp(this.state, p)) return;
    const gain = patch.showGainDb;
    if (gain !== undefined) {
      const steps = (gain - p.minGainDb) / p.stepDb;
      if (!Number.isFinite(steps) || gain < p.minGainDb || gain > p.maxGainDb ||
          Math.abs(steps - Math.round(steps)) > 1e-6) return;
    }
    this.update(
      (s) => ({
        ...s,
        strips: s.strips.map((st) =>
          st.id === stripId && st.preamp
            ? {
                ...st,
                preamp: {
                  ...st.preamp,
                  ...patch,
                  deviceGainDb: patch.showGainDb ?? st.preamp.deviceGainDb,
                },
              }
            : st
        ),
      }),
      stripId
    );
  }

  applyPhantom48v(stripId: string, targetOn?: boolean): void {
    if (!canEditPreamp(this.state, this.getStrip(stripId)?.preamp)) return;
    this.update(
      (s) => ({
        ...s,
        strips: s.strips.map((st) => {
          if (st.id !== stripId || !st.preamp) return st;
          const differs = st.preamp.showPhantom48v !== st.preamp.devicePhantom48v;
          const nextVal = targetOn !== undefined ? targetOn : differs ? st.preamp.showPhantom48v : !st.preamp.showPhantom48v;
          return {
            ...st,
            preamp: {
              ...st.preamp,
              showPhantom48v: nextVal,
              devicePhantom48v: nextVal,
            },
          };
        }),
      }),
      stripId
    );
  }

  keepDevicePhantom48v(stripId: string): void {
    if (!canEditPreamp(this.state, this.getStrip(stripId)?.preamp)) return;
    this.update(
      (s) => ({
        ...s,
        strips: s.strips.map((st) =>
          st.id === stripId && st.preamp
            ? { ...st, preamp: { ...st.preamp, showPhantom48v: st.preamp.devicePhantom48v } }
            : st
        ),
      }),
      stripId
    );
  }

  updateStripInput(
    stripId: string,
    patch: Partial<Pick<Strip, "trimDb" | "polarity" | "delayMs" | "sourceSide" | "name" | "color" | "soloSafe">>
  ): void {
    this.update(
      (s) => ({
        ...s,
        strips: s.strips.map((st) => (st.id === stripId ? { ...st, ...patch } : st)),
      }),
      stripId
    );
  }

  stepNextScene(dir: -1 | 1): void {
    this.update((s) => {
      const idx = s.scenes.findIndex((sc) => sc.id === s.nextSceneId);
      const next = Math.max(0, Math.min(s.scenes.length - 1, (idx === -1 ? 0 : idx) + dir));
      return { ...s, nextSceneId: s.scenes[next]?.id ?? s.nextSceneId };
    });
  }

  setNextScene(sceneId: string): void {
    this.update((s) => ({ ...s, nextSceneId: sceneId }));
  }

  goScene(): void {
    if (!isDemo(this.state) || this.state.goPending) return;
    const targetId = this.state.nextSceneId;
    const prevId = this.state.currentSceneId;
    this.update((s) => ({ ...s, goPending: true }));
    window.setTimeout(() => {
      if (!isDemo(this.state)) {
        this.update((s) => ({ ...s, goPending: false }));
        return;
      }
      this.lastUndoSceneId = prevId;
      this.update((s) => {
        const idx = s.scenes.findIndex((sc) => sc.id === targetId);
        const after = s.scenes[Math.min(s.scenes.length - 1, idx + 1)]?.id ?? targetId;
        return {
          ...s,
          currentSceneId: targetId,
          nextSceneId: s.nextSceneId === targetId ? after : s.nextSceneId,
          canUndoRecall: true,
          goPending: false,
        };
      });
    }, 80);
  }

  undoRecall(): void {
    if (!isDemo(this.state) || this.state.goPending || !this.state.canUndoRecall || !this.lastUndoSceneId) return;
    const prev = this.lastUndoSceneId;
    this.lastUndoSceneId = null;
    this.update((s) => ({
      ...s,
      currentSceneId: prev,
      canUndoRecall: false,
    }));
  }

  toggleGenerator(): void {
    this.update((s) => ({
      ...s,
      safety: { ...s.safety, generatorOn: !s.safety.generatorOn },
    }));
  }

  setTalkback(on: boolean, latched: boolean): void {
    this.update((s) => ({
      ...s,
      safety: { ...s.safety, talkbackOn: on, talkbackLatched: on ? latched : false },
    }));
  }

  toggleSoundcheck(): void {
    if (!isDemo(this.state)) return;
    this.update((s) => ({
      ...s,
      safety: { ...s.safety, soundcheckOn: !s.safety.soundcheckOn },
    }));
  }

  confirmRecording(): void {
    const { overlay, safety, recorderTracks } = this.state;
    if (overlay.kind !== "recording") return;
    const starting = overlay.action === "start";
    this.setOverlay({ kind: "none" });
    if (!isDemo(this.state) || starting === safety.recording) return;
    if (starting && !recorderTracks.some((track) => track.armed)) return;

    if (starting) {
      const startedAt = performance.now();
      this.recordingTimer = window.setInterval(() => {
        if (!isDemo(this.state)) {
          this.stopDemoRecording();
          return;
        }
        const recordingSeconds = Math.floor((performance.now() - startedAt) / 1000);
        this.update((s) => ({ ...s, safety: { ...s.safety, recordingSeconds } }));
      }, 1000);
      this.update((s) => ({
        ...s,
        safety: { ...s.safety, recording: true, recordingSeconds: 0 },
      }));
    } else {
      this.stopDemoRecording();
    }
  }

  private stopDemoRecording(): void {
    if (this.recordingTimer !== null) clearInterval(this.recordingTimer);
    this.recordingTimer = null;
    this.update((s) => ({ ...s, safety: { ...s.safety, recording: false } }));
  }

  setOverlay(overlay: ActiveOverlay): void {
    this.update((s) => ({ ...s, overlay }));
  }

  closeTopmostOverlay(): void {
    if (this.state.touchKeyboardTarget) {
      this.update((s) => ({ ...s, touchKeyboardTarget: null }));
      return;
    }
    if (this.state.overlay.kind !== "none") {
      this.update((s) => ({ ...s, overlay: { kind: "none" } }));
      return;
    }
    if (this.state.editLayers) {
      this.toggleEditLayers();
      return;
    }
    if (this.state.activeVerb) {
      this.update((s) => ({ ...s, activeVerb: null }));
      return;
    }
    if (this.state.activeDcaSpillId) {
      this.setDcaSpill(null);
      return;
    }
    if (this.state.activeMixBusId) {
      this.setMixBus(null);
    }
  }

  setVerb(verb: "copy" | "paste" | "reset" | null): void {
    this.update((s) => ({ ...s, editLayers: false, activeVerb: s.activeVerb === verb ? null : verb }));
  }

  applyVerbOnStrip(stripId: string): boolean {
    const verb = this.state.activeVerb;
    if (!verb) return false;
    const strip = this.getStrip(stripId);
    if (!strip) return false;
    if (verb === "copy") {
      this.update((s) => ({
        ...s,
        activeVerb: null,
        clipboard: { sourceName: strip.name, data: copyProcessing(strip) },
      }));
      this.showHint(`Copied ${strip.name}`);
      return true;
    }

    const clipboard = this.state.clipboard;
    if (verb === "paste" && !clipboard) return false;
    const paste = verb === "paste" && clipboard;
    const result = paste ? pasteProcessing(strip, paste.data) : resetProcessing(strip);
    this.update(
      (s) => ({
        ...s,
        revision: s.revision + 1,
        strips: s.strips.map((st) => st.id === stripId ? result : st),
      }),
      stripId
    );
    this.showHint(paste
      ? `Pasted ${paste.sourceName} onto ${strip.name}`
      : `Reset processing on ${strip.name}`);
    return true;
  }

  restoreDisplayScale(): void {
    let saved = 1;
    try {
      const value = localStorage.getItem("lambda-display-scale")?.trim();
      if (value) saved = value.endsWith("%") ? Number(value.slice(0, -1)) / 100 : Number(value);
    } catch {
      // Browser storage can be disabled.
    }
    const scale = DISPLAY_SCALES.find((sc) => sc === saved && scaleFits(sc, window.innerWidth)) ?? 1;
    if (this.scaleRevertTimer !== null) clearInterval(this.scaleRevertTimer);
    this.scaleRevertTimer = null;
    this.update((s) => ({ ...s, displayScale: scale, pendingScaleRevert: null }));
  }

  setDisplayScale(scale: DisplayScale): void {
    if (scale === this.state.displayScale || !scaleFits(scale, window.innerWidth)) return;
    const previous = this.state.pendingScaleRevert?.previous ?? this.state.displayScale;
    if (this.scaleRevertTimer !== null) clearInterval(this.scaleRevertTimer);
    this.update((s) => ({
      ...s,
      displayScale: scale,
      pendingScaleRevert: { previous, secondsLeft: 10 },
    }));
    this.scaleRevertTimer = window.setInterval(() => {
      const cur = this.state.pendingScaleRevert;
      if (!cur) return;
      if (cur.secondsLeft <= 1) {
        this.revertDisplayScale();
      } else {
        this.update((s) => ({
          ...s,
          pendingScaleRevert: cur ? { ...cur, secondsLeft: cur.secondsLeft - 1 } : null,
        }));
      }
    }, 1000);
  }

  keepDisplayScale(): void {
    if (this.scaleRevertTimer !== null) {
      clearInterval(this.scaleRevertTimer);
      this.scaleRevertTimer = null;
    }
    try {
      localStorage.setItem("lambda-display-scale", String(this.state.displayScale));
    } catch {
      // ignore
    }
    this.update((s) => ({ ...s, pendingScaleRevert: null }));
  }

  revertDisplayScale(): void {
    if (this.scaleRevertTimer !== null) {
      clearInterval(this.scaleRevertTimer);
      this.scaleRevertTimer = null;
    }
    const prev = this.state.pendingScaleRevert?.previous ?? 1.0;
    this.update((s) => ({
      ...s, displayScale: scaleFits(prev, window.innerWidth) ? prev : 1, pendingScaleRevert: null,
    }));
  }

  setScreenLocked(locked: boolean): void {
    this.update((s) => ({ ...s, screenLocked: locked, overlay: { kind: "none" } }));
  }

  openTouchKeyboard(label: string, value: string, onCommit: (v: string) => void): void {
    if (!this.state.touchKeyboardEnabled) return;
    this.update((s) => ({ ...s, touchKeyboardTarget: { label, value, onCommit } }));
  }

  closeTouchKeyboard(): void {
    this.update((s) => ({ ...s, touchKeyboardTarget: null }));
  }

  showHint(message: string): void {
    if (this.hintTimer !== null) clearTimeout(this.hintTimer);
    this.update((s) => ({ ...s, hintToast: message }));
    this.hintTimer = window.setTimeout(() => {
      this.update((s) => ({ ...s, hintToast: null }));
    }, 4000);
  }

  applyPatchInput(inputCh: number, stripId: string, side: "A" | "B"): void {
    this.update(
      (s) => {
        const strip = s.strips.find((st) => st.id === stripId);
        const isStereo = strip?.width === "stereo";
        const ch = isStereo ? Math.min(23, Math.max(1, inputCh)) : Math.min(24, Math.max(1, inputCh));
        const rangeLabel = isStereo ? `In ${ch}–${ch + 1}` : `In ${ch}`;
        return {
          ...s,
          patchInputs: [
            ...s.patchInputs.filter((p) => !(p.stripId === stripId && p.side === side)),
            { id: `pi-${stripId}-${side}`, inputCh: ch, inputLabel: `DT168 ${rangeLabel}`, stripId, side },
          ],
          strips: s.strips.map((st) => (st.id === stripId ? { ...st, inputLabel: rangeLabel } : st)),
        };
      },
      stripId
    );
  }

  toggleRecorderArm(trackId: number): void {
    if (!isDemo(this.state) || this.state.safety.recording) return;
    this.update((s) => ({
      ...s,
      recorderTracks: s.recorderTracks.map((t) =>
        t.id === trackId ? { ...t, armed: !t.armed } : t
      ),
    }));
  }
}

export const lambdaStore = new LambdaStore();

export function useShowState<T>(selector: (s: ShowState) => T): T {
  return useSyncExternalStore(
    lambdaStore.subscribe,
    () => selector(lambdaStore.getState()),
    () => selector(lambdaStore.getState())
  );
}

export function useScreen(): ScreenId {
  return useSyncExternalStore(
    lambdaStore.subscribe,
    lambdaStore.getScreen,
    lambdaStore.getScreen
  );
}

export function useStrip(stripId: string): Strip | undefined {
  const subscribe = useCallback(
    (cb: () => void) => lambdaStore.subscribeStrip(stripId, cb),
    [stripId]
  );
  return useSyncExternalStore(
    subscribe,
    () => lambdaStore.getStrip(stripId),
    () => lambdaStore.getStrip(stripId)
  );
}
