import { Circle, Square } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Card, StatusPill } from "@/components/ui/primitives";
import { Toggle } from "@/components/ui/toggle";
import { isDemo, lambdaStore, useShowState } from "@/engine/store";

export default function RecorderScreen() {
  const tracks = useShowState((s) => s.recorderTracks);
  const safety = useShowState((s) => s.safety);
  const demo = useShowState(isDemo);
  if (!demo) return <p className="p-4 text-ink-dim">Recorder controls are unavailable on this connection.</p>;
  const armedCount = tracks.filter((t) => t.armed).length;

  return (
    <div data-testid="recorder-screen" className="flex-1 min-h-0 p-3 flex flex-col gap-3 overflow-hidden">
      <div className="flex items-center justify-between gap-3 shrink-0">
        <div className="flex items-center gap-3">
          <h1 className="text-[1.125rem] font-semibold text-ink">Demo recorder & virtual soundcheck</h1>
          <StatusPill
            tone={safety.recording ? "fault" : safety.soundcheckOn ? "warn" : "success"}
            label={
              safety.recording
                ? `Recording · ${armedCount} tracks`
                : safety.soundcheckOn
                  ? "Virtual Soundcheck active"
                  : armedCount ? `${armedCount} armed · Ready` : "Arm a track first"
            }
          />
        </div>
        <div className="flex items-center gap-2">
          <Button
            size="control"
            variant={safety.soundcheckOn ? "warn" : "outline"}
            onClick={() => lambdaStore.toggleSoundcheck()}
          >
            {safety.soundcheckOn ? "Return to live" : "Virtual soundcheck"}
          </Button>
          <Button
            size="control"
            variant={safety.recording ? "fault" : "primary"}
            disabled={!safety.recording && armedCount === 0}
            disabledReason="Arm a track first"
            onClick={() => lambdaStore.setOverlay({ kind: "recording", action: safety.recording ? "stop" : "start" })}
          >
            {safety.recording ? (
              <>
                <Square className="w-4 h-4 fill-current" />
                <span>Stop recording</span>
              </>
            ) : (
              <>
                <Circle className="w-4 h-4 fill-current" />
                <span>Record</span>
              </>
            )}
          </Button>
        </div>
      </div>

      <Card className="flex-1 min-h-0 overflow-y-auto grid grid-cols-3 gap-2 content-start">
        {tracks.map((tr) => (
          <div
            key={tr.id}
            className="h-[3.5rem] px-3 rounded-[6px] border border-hairline bg-base flex items-center justify-between gap-2"
          >
            <div className="min-w-0">
              <div className="text-[0.9375rem] font-medium text-ink truncate">{tr.name}</div>
              <div className="font-mono text-[0.75rem] text-ink-dim">{tr.sourceLabel}</div>
            </div>
            <Toggle
              size="row"
              tone="fault"
              disabled={safety.recording}
              pressed={tr.armed}
              onPressedChange={() => lambdaStore.toggleRecorderArm(tr.id)}
            >
              {tr.armed ? "Armed" : "Arm"}
            </Toggle>
          </div>
        ))}
      </Card>
    </div>
  );
}
