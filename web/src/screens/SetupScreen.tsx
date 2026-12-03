import * as React from "react";
import { Button } from "@/components/ui/button";
import { Card, StatusPill } from "@/components/ui/primitives";
import { lambdaStore, useShowState } from "@/engine/store";
import { DISPLAY_SCALES, scaleFits } from "@/lib/tokens";
import { cn } from "@/lib/utils";

type SetupSection = "host" | "clock" | "plugins" | "preamps" | "surface" | "remote" | "screen";

const SECTIONS: Array<{ id: SetupSection; label: string }> = [
  { id: "host", label: "Engine & Host" },
  { id: "clock", label: "Clock & PTP" },
  { id: "plugins", label: "Plug-ins & VM" },
  { id: "preamps", label: "Preamps & Drivers" },
  { id: "surface", label: "MIDI / OSC / Surface" },
  { id: "remote", label: "Remote & Access" },
  { id: "screen", label: "Screen & Scale" },
];

export default function SetupScreen({ windowWidth }: { windowWidth: number }) {
  const [section, setSection] = React.useState<SetupSection>("host");
  const engine = useShowState((s) => s.engine);
  const displayScale = useShowState((s) => s.displayScale);
  const [confirmRestart, setConfirmRestart] = React.useState(false);

  return (
    <div data-testid="setup-screen" className="flex-1 min-h-0 flex overflow-hidden">
      <aside className="w-[14rem] shrink-0 border-r border-hairline bg-surface p-2 flex flex-col gap-1">
        {SECTIONS.map((s) => (
          <button
            key={s.id}
            type="button"
            onClick={() => setSection(s.id)}
            className={cn(
              "h-[3rem] px-3 rounded-[6px] text-left text-[0.9375rem] font-medium cursor-pointer",
              section === s.id
                ? "bg-accent text-accent-ink font-semibold"
                : "text-ink-dim hover:bg-hover-fill hover:text-ink"
            )}
          >
            {s.label}
          </button>
        ))}
      </aside>

      <div className="flex-1 min-w-0 p-4 overflow-y-auto">
        <div className="max-w-[38.75rem] flex flex-col gap-4">
          {section === "host" && (
            <Card className="flex flex-col gap-3">
              <div className="flex items-center justify-between">
                <h2 className="text-[1.125rem] font-semibold text-ink">{engine.engineName}</h2>
                <StatusPill tone="success" label={engine.mode === "demo" ? "Demo engine" : "Running"} />
              </div>
              <div className="grid grid-cols-2 gap-2 font-mono text-[0.875rem]">
                <div className="p-2.5 rounded-[6px] bg-base border border-hairline">
                  <div className="text-ink-dim text-[0.75rem]">Sample rate</div>
                  <div className="text-ink">{engine.sampleRateHz} Hz</div>
                </div>
                <div className="p-2.5 rounded-[6px] bg-base border border-hairline">
                  <div className="text-ink-dim text-[0.75rem]">Block size</div>
                  <div className="text-ink">{engine.blockFrames} frames ({engine.latencyMs} ms)</div>
                </div>
                <div className="p-2.5 rounded-[6px] bg-base border border-hairline">
                  <div className="text-ink-dim text-[0.75rem]">DSP budget</div>
                  <div className="text-ink">{engine.dspLoadPct}% ({engine.budgetBasis})</div>
                </div>
                <div className="p-2.5 rounded-[6px] bg-base border border-hairline">
                  <div className="text-ink-dim text-[0.75rem]">Control address</div>
                  <div className="text-ink truncate">{engine.address}</div>
                </div>
              </div>
              <div className="pt-2 flex items-center gap-2">
                {!confirmRestart ? (
                  <Button size="row" variant="outline" onClick={() => setConfirmRestart(true)}>
                    Restart engine…
                  </Button>
                ) : (
                  <>
                    <Button
                      size="row"
                      variant="fault"
                      onClick={() => {
                        setConfirmRestart(false);
                        lambdaStore.showHint("Engine restart requested.");
                      }}
                    >
                      Confirm restart (interrupts audio)
                    </Button>
                    <Button size="row" variant="outline" onClick={() => setConfirmRestart(false)}>
                      Cancel
                    </Button>
                  </>
                )}
              </div>
            </Card>
          )}

          {section === "screen" && (
            <Card className="flex flex-col gap-3">
              <h2 className="text-[1.125rem] font-semibold text-ink">Display scale</h2>
              <p className="text-[0.875rem] text-ink-dim">
                Scales all text and controls uniformly while keeping streamed plug-in editors at whole screen pixels.
              </p>
              <div className="grid grid-cols-5 gap-2">
                {DISPLAY_SCALES.map((sc) => {
                  const fits = scaleFits(sc, windowWidth);
                  return (
                    <Button
                      key={sc}
                      size="row"
                      variant={displayScale === sc ? "primary" : "outline"}
                      disabled={!fits}
                      disabledReason="Needs a wider window (>= 1920 layout px)"
                      onDisabledPress={(r) => lambdaStore.showHint(r)}
                      onClick={() => lambdaStore.setDisplayScale(sc)}
                    >
                      {Math.round(sc * 100)}%
                    </Button>
                  );
                })}
              </div>
            </Card>
          )}

          {section !== "host" && section !== "screen" && (
            <Card className="flex flex-col gap-2">
              <h2 className="text-[1.125rem] font-semibold text-ink">
                {SECTIONS.find((s) => s.id === section)?.label}
              </h2>
              <p className="text-[0.9375rem] text-ink-dim">
                Configured through the Lambda Host control protocol (`spec/protocol.cddl`). Settings changes use two-step confirmation when they affect audio.
              </p>
            </Card>
          )}
        </div>
      </div>
    </div>
  );
}
