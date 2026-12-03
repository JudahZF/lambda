import * as React from "react";
import { Button } from "@/components/ui/button";
import { StatusPill } from "@/components/ui/primitives";

export interface PluginStreamCanvasProps {
  pluginName: string;
  vendor: string;
  editorOpen: boolean;
  onToggleEditor: () => void;
  onPointerEvent?: (kind: "down" | "move" | "up", x: number, y: number) => void;
}

/**
 * Whole-device-pixel streamed VST3 plug-in editor canvas.
 * Contract (ui-design.md §2.1 & §5):
 * - Sizes canvas in integer device pixels (`Math.floor(dpr)`) with `image-rendering: pixelated`
 *   so editors stay crisp at every DisplayScale (85%..200%).
 * - Shrinks to fit without ever enlarging past 1:1 pixel ratio.
 */
export function PluginStreamCanvas({
  pluginName,
  vendor,
  editorOpen,
  onToggleEditor,
  onPointerEvent,
}: PluginStreamCanvasProps) {
  const canvasRef = React.useRef<HTMLCanvasElement>(null);

  React.useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    const w = 720;
    const h = 340;
    const scale = Math.max(1, Math.floor(window.devicePixelRatio || 1));
    canvas.width = w * scale;
    canvas.height = h * scale;
    ctx.setTransform(scale, 0, 0, scale, 0, 0);

    // Render crisp mock plug-in face snapshot for preview/standalone mode
    ctx.fillStyle = "#0e1014";
    ctx.fillRect(0, 0, w, h);
    ctx.strokeStyle = "#232323";
    ctx.strokeRect(0.5, 0.5, w - 1, h - 1);

    // Subtle EQ analyzer backdrop inside plug-in preview
    ctx.strokeStyle = "#262626";
    for (let x = 60; x < w; x += 90) {
      ctx.beginPath();
      ctx.moveTo(x + 0.5, 44);
      ctx.lineTo(x + 0.5, h - 44);
      ctx.stroke();
    }
    ctx.beginPath();
    ctx.moveTo(24, h * 0.56);
    ctx.bezierCurveTo(180, h * 0.64, 280, h * 0.34, 440, h * 0.44);
    ctx.bezierCurveTo(540, h * 0.5, 620, h * 0.36, w - 24, h * 0.48);
    ctx.strokeStyle = "#FE9A00";
    ctx.lineWidth = 2;
    ctx.stroke();

    ctx.fillStyle = "#F5F5F5";
    ctx.font = '600 15px "Inter", sans-serif';
    ctx.fillText(pluginName, 20, 28);
    ctx.fillStyle = "#818181";
    ctx.font = '12px "IBM Plex Mono", monospace';
    ctx.fillText(`${vendor} · VST3 · 720×340 (1:1 integer pixels)`, 20, h - 16);
  }, [pluginName, vendor]);

  const mapCoords = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const rect = e.currentTarget.getBoundingClientRect();
    const x = Math.round(((e.clientX - rect.left) / Math.max(1, rect.width)) * 720);
    const y = Math.round(((e.clientY - rect.top) / Math.max(1, rect.height)) * 340);
    return { x, y };
  };

  return (
    <div className="relative flex-1 min-h-0 flex flex-col items-center justify-center rounded-[8px] border border-hairline bg-base p-3 overflow-hidden">
      <div className="relative max-w-full max-h-full flex items-center justify-center">
        <canvas
          ref={canvasRef}
          onPointerDown={(e) => {
            if (!editorOpen) return;
            const p = mapCoords(e);
            onPointerEvent?.("down", p.x, p.y);
          }}
          onPointerMove={(e) => {
            if (!editorOpen || e.buttons === 0) return;
            const p = mapCoords(e);
            onPointerEvent?.("move", p.x, p.y);
          }}
          onPointerUp={(e) => {
            if (!editorOpen) return;
            const p = mapCoords(e);
            onPointerEvent?.("up", p.x, p.y);
          }}
          className="pixelated-canvas max-w-[720px] max-h-full w-auto h-auto rounded-[6px] touch-none"
        />
        {!editorOpen && (
          <div className="absolute inset-0 flex items-center justify-center bg-black/55 rounded-[6px]">
            <div className="rounded-[10px] border border-hairline bg-surface p-4 flex flex-col items-center gap-3 shadow-xl">
              <StatusPill tone="dim" label="The editor is closed" />
              <Button variant="primary" size="control" onClick={onToggleEditor}>
                Open streamed editor
              </Button>
            </div>
          </div>
        )}
      </div>
    </div>
  );
}
