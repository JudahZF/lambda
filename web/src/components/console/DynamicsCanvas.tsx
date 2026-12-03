import * as React from "react";
import { meterBus } from "@/engine/meterBus";
import type { DynamicsParams } from "@/engine/types";
import { TOKENS } from "@/lib/tokens";

export function DynamicsCanvas({
  kind,
  params,
  bypassed = false,
}: {
  kind: "comp" | "gate" | "limiter";
  params: DynamicsParams;
  bypassed?: boolean;
}) {
  const wrapRef = React.useRef<HTMLDivElement>(null);
  const canvasRef = React.useRef<HTMLCanvasElement>(null);
  const sizeRef = React.useRef({ w: 560, h: 240, dpr: 1 });
  const paramsRef = React.useRef(params);
  paramsRef.current = params;

  React.useEffect(() => {
    const el = wrapRef.current;
    const canvas = canvasRef.current;
    if (!el || !canvas) return;
    const update = () => {
      const rect = el.getBoundingClientRect();
      const dpr = Math.min(2, window.devicePixelRatio || 1);
      const w = Math.max(200, Math.floor(rect.width));
      const h = Math.max(150, Math.floor(rect.height));
      sizeRef.current = { w, h, dpr };
      canvas.width = Math.floor(w * dpr);
      canvas.height = Math.floor(h * dpr);
    };
    update();
    const ro = new ResizeObserver(update);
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
      const p = paramsRef.current;
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);

      ctx.fillStyle = TOKENS.base;
      ctx.fillRect(0, 0, w, h);

      const splitX = Math.floor(w * 0.42);

      // Left pane: Transfer curve (-60..0 dB)
      ctx.strokeStyle = TOKENS.hairline;
      ctx.lineWidth = 1;
      for (const db of [-48, -36, -24, -12]) {
        const t = (db + 60) / 60;
        const x = t * splitX;
        const y = h - t * h;
        ctx.beginPath();
        ctx.moveTo(x, 0);
        ctx.lineTo(x, h);
        ctx.moveTo(0, y);
        ctx.lineTo(splitX, y);
        ctx.stroke();
      }

      // Unity 1:1 reference diagonal
      ctx.strokeStyle = TOKENS.faint;
      ctx.setLineDash([4, 4]);
      ctx.beginPath();
      ctx.moveTo(0, h);
      ctx.lineTo(splitX, 0);
      ctx.stroke();
      ctx.setLineDash([]);

      // Transfer function
      ctx.beginPath();
      for (let i = 0; i <= 60; i++) {
        const inDb = -60 + i;
        let outDb = inDb;
        if (kind === "gate") {
          if (inDb < p.thresholdDb) {
            outDb = p.thresholdDb - (p.thresholdDb - inDb) * Math.min(8, p.ratio);
          }
        } else {
          if (inDb > p.thresholdDb) {
            outDb = p.thresholdDb + (inDb - p.thresholdDb) / Math.max(1, p.ratio);
          }
          outDb += p.makeupDb;
        }
        const x = ((inDb + 60) / 60) * splitX;
        const y = h - ((Math.max(-60, Math.min(0, outDb)) + 60) / 60) * h;
        if (i === 0) ctx.moveTo(x, y);
        else ctx.lineTo(x, y);
      }
      ctx.strokeStyle = bypassed ? TOKENS.faint : TOKENS.accent;
      ctx.lineWidth = 2;
      ctx.stroke();

      // Divider
      ctx.strokeStyle = TOKENS.hairline;
      ctx.beginPath();
      ctx.moveTo(splitX + 0.5, 0);
      ctx.lineTo(splitX + 0.5, h);
      ctx.stroke();

      // Right pane: Rolling gain reduction history
      const histW = w - splitX - 1;
      const hist = meterBus.grHistory;
      const head = meterBus.grHistoryHead;
      ctx.beginPath();
      ctx.moveTo(splitX + 1, 0);
      for (let i = 0; i < hist.length; i++) {
        const idx = (head + i) % hist.length;
        const gr = hist[idx];
        const x = splitX + 1 + (i / (hist.length - 1)) * histW;
        const y = (Math.min(18, gr) / 18) * (h * 0.85);
        ctx.lineTo(x, y);
      }
      ctx.lineTo(w, 0);
      ctx.closePath();
      ctx.fillStyle = bypassed ? "rgba(77,77,77,0.18)" : "rgba(254, 154, 0, 0.22)";
      ctx.fill();
      ctx.strokeStyle = bypassed ? TOKENS.faint : TOKENS.warn;
      ctx.lineWidth = 1.5;
      ctx.stroke();

      ctx.fillStyle = TOKENS.dim;
      ctx.font = '11px "IBM Plex Mono", monospace';
      ctx.fillText("Transfer", 8, 16);
      ctx.fillText("Gain reduction (dB)", splitX + 10, 16);
    };

    draw();
    return meterBus.subscribe(draw);
  }, [kind, bypassed]);

  return (
    <div ref={wrapRef} className="relative w-full h-full min-h-[180px] rounded-[8px] border border-hairline overflow-hidden">
      <canvas ref={canvasRef} className="block w-full h-full" />
    </div>
  );
}
