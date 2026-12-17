import * as React from "react";
import {
  EQ_MAX_Q,
  EQ_MIN_Q,
  EQ_RANGE_DB,
  freqGrid,
  freqToNorm,
  logFreqs,
  normToFreq,
  responseDb,
  type FreqGrid,
  type SampleRateHz,
} from "@/components/console/eqResponse";
import { meterBus } from "@/engine/meterBus";
import { useShowState } from "@/engine/store";
import type { EqBand } from "@/engine/types";
import { EQ_BAND_COLORS, TOKENS } from "@/lib/tokens";

const FREQ_TICKS = [50, 100, 200, 500, 1000, 2000, 5000, 10000];
const DB_TICKS = [-12, -6, 0, 6, 12];
/** Touch hit radius of a band node, in CSS px. */
const HIT_RADIUS = 26;
/** Q change per wheel notch (100 px of deltaY). */
const Q_PER_NOTCH = 1.12;

interface Size {
  w: number;
  h: number;
  dpr: number;
}

function dbToY(db: number, h: number): number {
  const clamped = Math.max(-EQ_RANGE_DB * 1.2, Math.min(EQ_RANGE_DB * 1.2, db));
  return h / 2 - (clamped / EQ_RANGE_DB) * (h * 0.44);
}

function yToDb(y: number, h: number): number {
  return Math.max(-EQ_RANGE_DB, Math.min(EQ_RANGE_DB, ((h / 2 - y) / (h * 0.44)) * EQ_RANGE_DB));
}

function isCut(band: EqBand): boolean {
  return band.shape === "hpf" || band.shape === "lpf";
}

function nodeXY(band: EqBand, { w, h }: Size): { x: number; y: number } {
  return { x: freqToNorm(band.freqHz) * w, y: dbToY(isCut(band) ? 0 : band.gainDb, h) };
}

/** Scales the layer to CSS px and clears it. */
function layer(canvas: HTMLCanvasElement | null, { w, h, dpr }: Size): CanvasRenderingContext2D | null {
  const ctx = canvas?.getContext("2d") ?? null;
  if (!ctx) return null;
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.clearRect(0, 0, w, h);
  return ctx;
}

function drawGrid(ctx: CanvasRenderingContext2D, { w, h }: Size): void {
  ctx.fillStyle = TOKENS.base;
  ctx.fillRect(0, 0, w, h);
  ctx.lineWidth = 1;
  ctx.font = '11px "IBM Plex Mono", monospace';
  ctx.fillStyle = TOKENS.dim;
  ctx.strokeStyle = TOKENS.hairline;
  for (const f of FREQ_TICKS) {
    const x = Math.round(freqToNorm(f) * w) + 0.5;
    ctx.beginPath();
    ctx.moveTo(x, 0);
    ctx.lineTo(x, h);
    ctx.stroke();
    ctx.fillText(f >= 1000 ? `${f / 1000}k` : String(f), x + 4, h - 6);
  }
  for (const db of DB_TICKS) {
    const y = Math.round(dbToY(db, h)) + 0.5;
    ctx.strokeStyle = db === 0 ? "#383838" : TOKENS.hairline;
    ctx.beginPath();
    ctx.moveTo(0, y);
    ctx.lineTo(w, y);
    ctx.stroke();
    ctx.fillText(db > 0 ? `+${db}` : String(db), 6, y - 3);
  }
}

/** Live 64-band RTA spectrum: subtle, it never fights the EQ curve. */
function drawRta(ctx: CanvasRenderingContext2D, { w, h }: Size, bins: Float32Array): void {
  ctx.beginPath();
  for (let i = 0; i < bins.length; i++) {
    const x = (i / (bins.length - 1)) * w;
    const norm = Math.max(0, Math.min(1, (bins[i] + 72) / 68));
    const y = h - norm * (h * 0.85);
    if (i === 0) ctx.moveTo(x, y);
    else ctx.lineTo(x, y);
  }
  ctx.lineTo(w, h);
  ctx.lineTo(0, h);
  ctx.closePath();
  ctx.fillStyle = "rgba(52, 107, 241, 0.10)";
  ctx.fill();
  ctx.strokeStyle = "rgba(52, 107, 241, 0.35)";
  ctx.lineWidth = 1;
  ctx.stroke();
}

function tracePath(ctx: CanvasRenderingContext2D, db: Float64Array, { w, h }: Size): void {
  const last = db.length - 1;
  ctx.beginPath();
  for (let i = 0; i <= last; i++) {
    const x = (i / last) * w;
    const y = dbToY(db[i], h);
    if (i === 0) ctx.moveTo(x, y);
    else ctx.lineTo(x, y);
  }
}

interface CurveScene {
  bands: readonly EqBand[];
  selected: number;
  bypassed: boolean;
  grid: FreqGrid;
  buf: Float64Array;
}

/** The selected band's own response, the combined curve and the band nodes. */
function drawCurve(ctx: CanvasRenderingContext2D, size: Size, scene: CurveScene): void {
  const { bands, selected, bypassed, grid, buf } = scene;
  const { h } = size;
  const sel = bands[selected];
  const selColor = EQ_BAND_COLORS[selected % EQ_BAND_COLORS.length];

  if (sel?.enabled && !bypassed) {
    responseDb([sel], grid, buf);
    tracePath(ctx, buf, size);
    const zeroY = dbToY(0, h);
    ctx.lineTo(size.w, zeroY);
    ctx.lineTo(0, zeroY);
    ctx.closePath();
    ctx.globalAlpha = 0.16;
    ctx.fillStyle = selColor;
    ctx.fill();
    ctx.globalAlpha = 1;
  }

  responseDb(bands, grid, buf);
  tracePath(ctx, buf, size);
  ctx.strokeStyle = bypassed ? TOKENS.faint : TOKENS.text;
  ctx.lineWidth = 2;
  ctx.lineJoin = "round";
  ctx.stroke();

  ctx.font = '600 11px "Inter", sans-serif';
  ctx.textAlign = "center";
  ctx.textBaseline = "middle";
  bands.forEach((b, idx) => {
    const { x, y } = nodeXY(b, size);
    const color = EQ_BAND_COLORS[idx % EQ_BAND_COLORS.length];
    const isSel = idx === selected;
    ctx.beginPath();
    ctx.arc(x, y, isSel ? 12 : 10, 0, Math.PI * 2);
    ctx.fillStyle = b.enabled ? (isSel ? color : TOKENS.surface) : TOKENS.base;
    ctx.fill();
    ctx.lineWidth = isSel ? 2.5 : 1.5;
    ctx.strokeStyle = b.enabled ? color : TOKENS.faint;
    ctx.stroke();
    ctx.fillStyle = b.enabled && isSel ? TOKENS.base : TOKENS.text;
    ctx.fillText(String(idx + 1), x, y + 0.5);
  });
  ctx.textAlign = "start";
  ctx.textBaseline = "alphabetic";
}

export interface EqCanvasProps {
  bands: EqBand[];
  selectedBand: number;
  bypassed?: boolean;
  onSelectBand: (idx: number) => void;
  onChangeBand: (idx: number, patch: Partial<EqBand>) => void;
}

interface Drag {
  bandIdx: number;
  /** Pointer offset from the node centre at grab, so the node does not jump. */
  dx: number;
  dy: number;
  patch: Partial<EqBand> | null;
}

/**
 * Interactive parametric EQ display with three stacked DPI-scaled canvases:
 * - grid: drawn on resize only;
 * - RTA: drawn from the meterBus rAF only when the 64 bins change;
 * - curve and nodes: the settled kernel response (`eqResponse.ts`), drawn when
 *   the bands, selection, bypass, rate or size change, at most once a frame
 *   during a drag.
 * Each pointer drags its own band (multi-touch). A drag draws a local draft and
 * commits once on release. The wheel scales the selected band's Q, committed
 * at most once a frame.
 */
export function EqCanvas({ bands, selectedBand, bypassed = false, onSelectBand, onChangeBand }: EqCanvasProps) {
  const rateHz = useShowState((s) => s.engine.sampleRateHz);
  const wrapRef = React.useRef<HTMLDivElement>(null);
  const gridRef = React.useRef<HTMLCanvasElement>(null);
  const rtaRef = React.useRef<HTMLCanvasElement>(null);
  const curveRef = React.useRef<HTMLCanvasElement>(null);
  const sizeRef = React.useRef<Size>({ w: 640, h: 280, dpr: 1 });
  const propsRef = React.useRef({ bands, selectedBand, bypassed, rateHz, onChangeBand });
  propsRef.current = { bands, selectedBand, bypassed, rateHz, onChangeBand };
  const draftRef = React.useRef<EqBand[] | null>(null);
  const dragsRef = React.useRef(new Map<number, Drag>());
  const sceneRef = React.useRef<{ w: number; rate: SampleRateHz; grid: FreqGrid; buf: Float64Array } | null>(null);
  const rtaDrawnRef = React.useRef<Float32Array | null>(null);
  const curveFrameRef = React.useRef<number | null>(null);
  const wheelRef = React.useRef<{ bandIdx: number; q: number; frame: number } | null>(null);

  const renderCurve = React.useCallback(() => {
    const size = sizeRef.current;
    const ctx = layer(curveRef.current, size);
    if (!ctx) return;
    const { bands: committed, selectedBand: selected, bypassed: isBypassed, rateHz: rate } = propsRef.current;
    let scene = sceneRef.current;
    if (!scene || scene.w !== size.w || scene.rate !== rate) {
      // One probe per CSS px: narrow Q10 bells stay exact at any width.
      const freqs = logFreqs(size.w + 1);
      scene = { w: size.w, rate, grid: freqGrid(freqs, rate), buf: new Float64Array(size.w + 1) };
      sceneRef.current = scene;
    }
    drawCurve(ctx, size, {
      bands: draftRef.current ?? committed,
      selected,
      bypassed: isBypassed,
      grid: scene.grid,
      buf: scene.buf,
    });
  }, []);

  const scheduleCurve = React.useCallback(() => {
    if (curveFrameRef.current !== null) return;
    curveFrameRef.current = requestAnimationFrame(() => {
      curveFrameRef.current = null;
      renderCurve();
    });
  }, [renderCurve]);

  const renderRta = React.useCallback(() => {
    const bins = meterBus.rtaBins;
    const drawn = rtaDrawnRef.current;
    if (drawn && drawn.every((v, i) => v === bins[i])) return;
    const ctx = layer(rtaRef.current, sizeRef.current);
    if (!ctx) return;
    drawRta(ctx, sizeRef.current, bins);
    if (drawn) drawn.set(bins);
    else rtaDrawnRef.current = Float32Array.from(bins);
  }, []);

  // Size all layers from a ResizeObserver (no layout reads while drawing) and
  // redraw them, since a new backing size clears a canvas.
  React.useEffect(() => {
    const el = wrapRef.current;
    if (!el) return;
    const updateSize = () => {
      const rect = el.getBoundingClientRect();
      const dpr = Math.min(2, window.devicePixelRatio || 1);
      const size = { w: Math.max(200, Math.floor(rect.width)), h: Math.max(160, Math.floor(rect.height)), dpr };
      sizeRef.current = size;
      for (const canvas of [gridRef.current, rtaRef.current, curveRef.current]) {
        if (!canvas) continue;
        canvas.width = Math.floor(size.w * dpr);
        canvas.height = Math.floor(size.h * dpr);
      }
      const gridCtx = layer(gridRef.current, size);
      if (gridCtx) drawGrid(gridCtx, size);
      rtaDrawnRef.current = null;
      renderRta();
      renderCurve();
    };
    updateSize();
    const ro = new ResizeObserver(updateSize);
    ro.observe(el);
    return () => ro.disconnect();
  }, [renderCurve, renderRta]);

  React.useEffect(() => meterBus.subscribe(renderRta), [renderRta]);

  React.useEffect(() => {
    renderCurve();
  }, [bands, selectedBand, bypassed, rateHz, renderCurve]);

  React.useEffect(
    () => () => {
      if (curveFrameRef.current !== null) cancelAnimationFrame(curveFrameRef.current);
      if (wheelRef.current) cancelAnimationFrame(wheelRef.current.frame);
    },
    [],
  );

  // Native non-passive wheel listener: scale the selected band's Q.
  React.useEffect(() => {
    const canvas = curveRef.current;
    if (!canvas) return;
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      const { bands: cur, selectedBand: idx } = propsRef.current;
      const band = cur[idx];
      if (!band) return;
      const notches = (e.deltaMode === WheelEvent.DOM_DELTA_PIXEL ? e.deltaY / 100 : e.deltaY / 3) * -1;
      const pending = wheelRef.current;
      const fromQ = pending?.bandIdx === idx ? pending.q : band.q;
      const q = Math.max(EQ_MIN_Q, Math.min(EQ_MAX_Q, fromQ * Math.pow(Q_PER_NOTCH, notches)));
      if (pending?.bandIdx === idx) {
        pending.q = q;
        return;
      }
      if (pending) cancelAnimationFrame(pending.frame);
      const frame = requestAnimationFrame(() => {
        const w = wheelRef.current;
        wheelRef.current = null;
        if (w) propsRef.current.onChangeBand(w.bandIdx, { q: Math.round(w.q * 100) / 100 });
      });
      wheelRef.current = { bandIdx: idx, q, frame };
    };
    canvas.addEventListener("wheel", onWheel, { passive: false });
    return () => canvas.removeEventListener("wheel", onWheel);
  }, []);

  const handlePointerDown = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const px = e.nativeEvent.offsetX;
    const py = e.nativeEvent.offsetY;
    const shown = draftRef.current ?? bands;
    const drags = dragsRef.current;
    const busy = new Set(Array.from(drags.values(), (d) => d.bandIdx));
    let hit: { idx: number; dx: number; dy: number } | null = null;
    let bestDist = HIT_RADIUS;
    for (const [idx, b] of shown.entries()) {
      if (busy.has(idx)) continue;
      const { x, y } = nodeXY(b, sizeRef.current);
      // Prefer the selected band when nodes overlap.
      const d = Math.hypot(px - x, py - y) - (idx === selectedBand ? 4 : 0);
      if (d < bestDist) {
        bestDist = d;
        hit = { idx, dx: px - x, dy: py - y };
      }
    }
    if (!hit) return;
    const { idx, dx, dy } = hit;
    e.preventDefault();
    e.currentTarget.setPointerCapture?.(e.pointerId);
    draftRef.current ??= bands.map((b) => ({ ...b }));
    drags.set(e.pointerId, { bandIdx: idx, dx, dy, patch: null });
    onSelectBand(idx);
  };

  const handlePointerMove = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const drag = dragsRef.current.get(e.pointerId);
    const draft = draftRef.current;
    if (!drag || !draft) return;
    e.preventDefault();
    const { w, h } = sizeRef.current;
    const band = draft[drag.bandIdx];
    const patch: Partial<EqBand> = {
      enabled: true,
      freqHz: Math.round(normToFreq((e.nativeEvent.offsetX - drag.dx) / w)),
      gainDb: isCut(band) ? band.gainDb : Math.round(yToDb(e.nativeEvent.offsetY - drag.dy, h) * 10) / 10,
    };
    drag.patch = patch;
    draft[drag.bandIdx] = { ...band, ...patch };
    scheduleCurve();
  };

  const handlePointerEnd = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const drags = dragsRef.current;
    const drag = drags.get(e.pointerId);
    if (!drag) return;
    drags.delete(e.pointerId);
    if (drags.size === 0) draftRef.current = null;
    if (drag.patch) onChangeBand(drag.bandIdx, drag.patch);
    else if (drags.size === 0) scheduleCurve();
  };

  const layerClass = "absolute inset-0 block w-full h-full";
  return (
    <div ref={wrapRef} className="relative w-full h-full min-h-[200px] rounded-[8px] border border-hairline overflow-hidden">
      <canvas ref={gridRef} className={layerClass} aria-hidden="true" />
      <canvas ref={rtaRef} className={layerClass} aria-hidden="true" />
      <canvas
        ref={curveRef}
        onPointerDown={handlePointerDown}
        onPointerMove={handlePointerMove}
        onPointerUp={handlePointerEnd}
        onPointerCancel={handlePointerEnd}
        onLostPointerCapture={handlePointerEnd}
        onContextMenu={(e) => e.preventDefault()}
        className={`${layerClass} touch-none cursor-crosshair`}
      />
    </div>
  );
}
