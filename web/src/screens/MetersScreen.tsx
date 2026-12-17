import * as React from "react";
import { MeterBar, MeterScaleRail } from "@/components/console/MeterBar";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/primitives";
import { meterBus } from "@/engine/meterBus";
import { lambdaStore, useShowState } from "@/engine/store";
import { STRIP_COLORS } from "@/lib/tokens";

export default function MetersScreen() {
  const strips = useShowState((s) => s.strips);
  const channels = strips.filter((s) => s.kind === "channel");
  const buses = strips.filter((s) => s.kind === "bus");

  const momRef = React.useRef<HTMLSpanElement>(null);
  const shortRef = React.useRef<HTMLSpanElement>(null);
  const intRef = React.useRef<HTMLSpanElement>(null);
  const tpRef = React.useRef<HTMLSpanElement>(null);
  const corrRef = React.useRef<HTMLSpanElement>(null);

  // Imperative 12 Hz textContent updates (zero React re-renders!)
  React.useEffect(() => {
    const write = (el: HTMLElement | null, text: string) => {
      if (el && el.textContent !== text) el.textContent = text;
    };
    let lastMs = -Infinity;
    return meterBus.subscribe((_, now) => {
      if (now - lastMs < 80) return;
      lastMs = now;
      const l = meterBus.loudness;
      write(momRef.current, `${l.momentaryLufs.toFixed(1)} LUFS`);
      write(shortRef.current, `${l.shortTermLufs.toFixed(1)} LUFS`);
      write(intRef.current, `${l.integratedLufs.toFixed(1)} LUFS`);
      write(tpRef.current, `${l.truePeakDb.toFixed(1)} dBTP`);
      write(corrRef.current, `${l.correlation >= 0 ? "+" : ""}${l.correlation.toFixed(2)}`);
    });
  }, []);

  return (
    <div data-testid="meters-screen" className="flex-1 min-h-0 p-3 flex flex-col gap-3 overflow-hidden">
      <div className="flex items-center justify-between shrink-0">
        <div className="flex items-center gap-4">
          <h1 className="text-[1.125rem] font-semibold text-ink">Meters & Loudness</h1>
          <div className="flex items-center gap-3 font-mono text-[0.875rem] tabular-nums">
            <span className="text-ink-dim">M <strong ref={momRef} className="text-ink">-18.4 LUFS</strong></span>
            <span className="text-ink-dim">S <strong ref={shortRef} className="text-ink">-17.9 LUFS</strong></span>
            <span className="text-ink-dim">I <strong ref={intRef} className="text-ink">-18.2 LUFS</strong></span>
            <span className="text-ink-dim">TP <strong ref={tpRef} className="text-ink">-1.4 dBTP</strong></span>
            <span className="text-ink-dim">Corr <strong ref={corrRef} className="text-success">+0.84</strong></span>
          </div>
        </div>
        <Button size="row" variant="outline" onClick={() => meterBus.clearAllClips()}>
          Clear all clips
        </Button>
      </div>

      <div className="flex-1 min-h-0 grid grid-cols-12 gap-3 overflow-hidden">
        <Card className="col-span-8 flex flex-col min-h-0">
          <span className="text-[0.875rem] font-semibold text-ink-dim mb-2">Channels ({channels.length})</span>
          <div className="flex-1 min-h-0 flex items-stretch gap-1">
            <MeterScaleRail rows={2} />
            <div className="flex-1 min-h-0 grid grid-cols-16 gap-1">
              {channels.map((ch) => {
                const color = STRIP_COLORS[ch.color] ?? STRIP_COLORS.slate;
                return (
                  <div
                    key={ch.id}
                    role="button"
                    tabIndex={0}
                    onClick={() => {
                      lambdaStore.selectStrip(ch.id);
                      lambdaStore.setScreen("strip");
                    }}
                    onKeyDown={(e) => {
                      if ((e.target as HTMLElement | null)?.closest?.("button")) return;
                      if (e.key === "Enter" || e.key === " ") {
                        e.preventDefault();
                        lambdaStore.selectStrip(ch.id);
                        lambdaStore.setScreen("strip");
                      }
                    }}
                    className="h-full min-h-0 flex flex-col items-center p-1 rounded-[6px] bg-base border border-hairline hover:border-ink-faint cursor-pointer"
                  >
                    <div style={{ backgroundColor: color.bar }} className="w-full h-[2px] mb-1 rounded-full shrink-0" />
                    <div className="flex-1 min-h-0 flex items-stretch justify-center">
                      <MeterBar stripId={ch.id} stereo={ch.width === "stereo"} showGr />
                    </div>
                    <span className="mt-1 font-mono text-[0.6875rem] leading-[1rem] text-ink-dim tabular-nums shrink-0">
                      {String(ch.index).padStart(2, "0")}
                    </span>
                    <span className="text-[0.6875rem] leading-[1rem] text-ink truncate w-full text-center shrink-0" title={ch.name}>
                      {ch.name}
                    </span>
                  </div>
                );
              })}
            </div>
          </div>
        </Card>

        <Card className="col-span-4 flex flex-col min-h-0">
          <span className="text-[0.875rem] font-semibold text-ink-dim mb-2">Buses & Cue</span>
          <div className="flex-1 min-h-0 flex items-stretch gap-1">
            <MeterScaleRail rows={1} />
            <div className="flex-1 min-h-0 grid grid-cols-7 gap-1.5">
              {buses.map((bus) => {
                const color = STRIP_COLORS[bus.color] ?? STRIP_COLORS.slate;
                return (
                  <div
                    key={bus.id}
                    className="h-full min-h-0 flex flex-col items-center p-1 rounded-[6px] bg-base border border-hairline"
                  >
                    <div style={{ backgroundColor: color.bar }} className="w-full h-[2px] mb-1 rounded-full shrink-0" />
                    <div className="flex-1 min-h-0 flex items-stretch justify-center">
                      <MeterBar stripId={bus.id} stereo />
                    </div>
                    <span className="mt-1 text-[0.6875rem] leading-[1rem] text-ink truncate w-full text-center shrink-0" title={bus.name}>
                      {bus.name}
                    </span>
                  </div>
                );
              })}
              <div className="h-full min-h-0 flex flex-col items-center p-1 rounded-[6px] bg-base border border-info/50">
                <div className="w-full h-[2px] mb-1 rounded-full bg-info shrink-0" />
                <div className="flex-1 min-h-0 flex items-stretch justify-center">
                  <MeterBar stripId="cue" stereo showScale={false} />
                </div>
                <span className="mt-1 text-[0.6875rem] leading-[1rem] text-info font-semibold shrink-0">Cue</span>
              </div>
            </div>
          </div>
        </Card>
      </div>
    </div>
  );
}
