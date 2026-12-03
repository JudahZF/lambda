import * as React from "react";
import { evalEqResponseDb } from "@/components/console/MiniEqSvg";
import { meterBus } from "@/engine/meterBus";
import type { EqBand } from "@/engine/types";
import { EQ_BAND_COLORS, TOKENS } from "@/lib/tokens";

const FREQ_TICKS = [50, 100, 200, 500, 1000, 2000, 5000, 10000];
const DB_TICKS = [-12, -6, 0, 6, 12];

function freqToX(freqHz: number, width: number): number {
  return (Math.log10(Math.max(20, Math.min(20000, freqHz)) / 20) / 3) * width;
}

function xToFreq(x: number, width: number): number {
  const t = Math.max(0, Math.min(1, x / Math.max(1, width)));
  return Math.round(20 * Math.pow(1000, t));
}

function dbToY(db: number, height: number): number {
  return height / 2 - (db / 18) * (height * 0.44);
}

function yToDb(y: number, height: number): number {
  return Math.max(-18, Math.min(18, ((height / 2 - y) / (height * 0.44)) * 18));
}

export interface EqCanvasProps {
  bands: EqBand[];
  selectedBand: number;
  bypassed?: boolean;
  onSelectBand: (idx: number) => void;
  onChangeBand: (idx: number, patch: Partial<EqBand>) => void;
}

/**
 * Single DPI-scaled Canvas 2D interactive 8-band Parametric EQ + live 64-band RTA overlay.
 * - Subscribes to meterBus rAF (zero React re-renders for RTA updates).
 * - Multi-touch pointerId drag for EQ nodes (11 px radius handles, wheel adjusts Q).
 */
export function EqCanvas({
  bands,
  selectedBand,
  bypassed = false,
  onSelectBand,
  onChangeBand,
}: EqCanvasProps) {
  const wrapRef = React.useRef<HTMLDivElement>(null);
  const canvasRef = React.useRef<HTMLCanvasElement>(null);
  const sizeRef = React.useRef({ w: 640, h: 280, dpr: 1 });
  const bandsRef = React.useRef(bands);
  const selectedRef = React.useRef(selectedBand);
  const bypassedRef = React.useRef(bypassed);
  const onChangeBandRef = React.useRef(onChangeBand);
  const drawRef = React.useRef<() => void>(() => {});
  const draftBandsRef = React.useRef<EqBand[] | null>(null);
  const dragRef = React.useRef<{
    pointerId: number;
    bandIdx: number;
    lastPatch: Partial<EqBand> | null;
  } | null>(null);

  bandsRef.current = bands;
  selectedRef.current = selectedBand;
  bypassedRef.current = bypassed;
  onChangeBandRef.current = onChangeBand;

  // Cache canvas dimensions with ResizeObserver (never read layout inside rAF)
  React.useEffect(() => {
    const el = wrapRef.current;
    const canvas = canvasRef.current;
    if (!el || !canvas) return;

    const updateSize = () => {
      const rect = el.getBoundingClientRect();
      const dpr = Math.min(2, window.devicePixelRatio || 1);
      const w = Math.max(200, Math.floor(rect.width));
      const h = Math.max(160, Math.floor(rect.height));
      sizeRef.current = { w, h, dpr };
      canvas.width = Math.floor(w * dpr);
      canvas.height = Math.floor(h * dpr);
    };

    updateSize();
    const ro = new ResizeObserver(updateSize);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  React.useEffect(() => {
    const draw = () => {
      const canvas = canvasRef.current;
      if (!canvas) return;
      const ctx = canvas.getContext("2d");
      if (!ctx) return;
      const { w, h, dpr } = sizeRef.current;
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);

      // Background
      ctx.fillStyle = TOKENS.base;
      ctx.fillRect(0, 0, w, h);

      // Grid lines
      ctx.strokeStyle = TOKENS.hairline;
      ctx.lineWidth = 1;
      ctx.font = '11px "IBM Plex Mono", monospace';
      ctx.fillStyle = TOKENS.dim;

      for (const f of FREQ_TICKS) {
        const x = Math.round(freqToX(f, w)) + 0.5;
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

      // Live 64-band RTA spectrum (subtle, never fights the EQ curve)
      const bins = meterBus.rtaBins;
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

      // Combined EQ transfer curve (renders live draft during pointer drag with zero React commits)
      const curBands = draftBandsRef.current ?? bandsRef.current;
      const isBypassed = bypassedRef.current;
      ctx.beginPath();
      const samples = 140;
      for (let i = 0; i <= samples; i++) {
        const x = (i / samples) * w;
        const f = xToFreq(x, w);
        const db = evalEqResponseDb(curBands, f);
        const y = dbToY(db, h);
        if (i === 0) ctx.moveTo(x, y);
        else ctx.lineTo(x, y);
      }
      ctx.strokeStyle = isBypassed ? TOKENS.faint : TOKENS.text;
      ctx.lineWidth = 2;
      ctx.stroke();

      // Band nodes (11 px radius touch handles)
      curBands.forEach((b, idx) => {
        const x = freqToX(b.freqHz, w);
        const y = dbToY(b.shape === "hpf" || b.shape === "lpf" ? 0 : b.gainDb, h);
        const color = EQ_BAND_COLORS[idx % EQ_BAND_COLORS.length];
        const isSel = idx === selectedRef.current;

        ctx.beginPath();
        ctx.arc(x, y, isSel ? 12 : 10, 0, Math.PI * 2);
        ctx.fillStyle = b.enabled ? (isSel ? color : TOKENS.surface) : TOKENS.base;
        ctx.fill();
        ctx.lineWidth = isSel ? 2.5 : 1.5;
        ctx.strokeStyle = b.enabled ? color : TOKENS.faint;
        ctx.stroke();

        ctx.fillStyle = b.enabled && isSel ? TOKENS.base : TOKENS.text;
        ctx.font = '600 11px "Inter", sans-serif';
        ctx.textAlign = "center";
        ctx.textBaseline = "middle";
        ctx.fillText(String(idx + 1), x, y + 0.5);
        ctx.textAlign = "start";
        ctx.textBaseline = "alphabetic";
      });
    };

    drawRef.current = draw;
    draw();
    return meterBus.subscribe(draw);
  }, []);

  // Redraw immediately on prop edits (numpad/steppers/wheel) even when meterBus rAF is idle
  React.useEffect(() => {
    drawRef.current();
  }, [bands, selectedBand, bypassed]);

  // Native non-passive wheel listener for Q adjustment
  React.useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      const idx = selectedRef.current;
      const cur = bandsRef.current[idx];
      if (!cur) return;
      const nextQ = Math.max(0.3, Math.min(12, Math.round((cur.q + (e.deltaY < 0 ? 0.2 : -0.2)) * 10) / 10));
      onChangeBandRef.current(idx, { q: nextQ });
    };
    canvas.addEventListener("wheel", onWheel, { passive: false });
    return () => canvas.removeEventListener("wheel", onWheel);
  }, []);

  const handlePointerDown = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const rect = canvas.getBoundingClientRect();
    const px = e.clientX - rect.left;
    const py = e.clientY - rect.top;

    let hitIdx = -1;
    let bestDist = 26; // generous touch hit radius
    bands.forEach((b, idx) => {
      const bx = freqToX(b.freqHz, rect.width);
      const by = dbToY(b.shape === "hpf" || b.shape === "lpf" ? 0 : b.gainDb, rect.height);
      const d = Math.hypot(px - bx, py - by);
      if (d < bestDist) {
        bestDist = d;
        hitIdx = idx;
      }
    });

    if (hitIdx >= 0) {
      e.preventDefault();
      canvas.setPointerCapture?.(e.pointerId);
      draftBandsRef.current = bands.map((b) => ({ ...b }));
      dragRef.current = { pointerId: e.pointerId, bandIdx: hitIdx, lastPatch: null };
      onSelectBand(hitIdx);
    }
  };

  const handlePointerMove = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const drag = dragRef.current;
    const canvas = canvasRef.current;
    if (!drag || drag.pointerId !== e.pointerId || !canvas) return;
    e.preventDefault();
    const rect = canvas.getBoundingClientRect();
    const freqHz = xToFreq(e.clientX - rect.left, rect.width);
    const gainDb = Math.round(yToDb(e.clientY - rect.top, rect.height) * 10) / 10;
    const band = bandsRef.current[drag.bandIdx];
    const patch: Partial<EqBand> = {
      enabled: true,
      freqHz,
      gainDb: band.shape === "hpf" || band.shape === "lpf" ? 0 : gainDb,
    };
    drag.lastPatch = patch;
    // Update live canvas draft only — commit to React store once on release
    if (draftBandsRef.current) {
      draftBandsRef.current[drag.bandIdx] = { ...draftBandsRef.current[drag.bandIdx], ...patch };
      drawRef.current();
    }
  };

  const handlePointerEnd = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const drag = dragRef.current;
    if (drag && drag.pointerId === e.pointerId) {
      dragRef.current = null;
      draftBandsRef.current = null;
      try {
        canvasRef.current?.releasePointerCapture?.(e.pointerId);
      } catch {
        // ignore
      }
      if (drag.lastPatch) {
        onChangeBand(drag.bandIdx, drag.lastPatch);
      }
    }
  };

  return (
    <div ref={wrapRef} className="relative w-full h-full min-h-[200px] rounded-[8px] border border-hairline overflow-hidden">
      <canvas
        ref={canvasRef}
        onPointerDown={handlePointerDown}
        onPointerMove={handlePointerMove}
        onPointerUp={handlePointerEnd}
        onPointerCancel={handlePointerEnd}
        onLostPointerCapture={handlePointerEnd}
        onContextMenu={(e) => e.preventDefault()}
        className="block w-full h-full touch-none cursor-crosshair"
      />
    </div>
  );
}
