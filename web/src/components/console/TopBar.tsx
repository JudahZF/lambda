import { Lock, Monitor, SlidersHorizontal } from "lucide-react";
import { Button } from "@/components/ui/button";
import { StatusPill } from "@/components/ui/primitives";
import { dspOverload } from "@/engine/dspLoad";
import { isDemo, lambdaStore, useScreen, useShowState } from "@/engine/store";
import type { ScreenId } from "@/engine/types";
import { STRIP_COLORS } from "@/lib/tokens";
import { cn } from "@/lib/utils";

const SCREENS: Array<{ id: ScreenId; label: string }> = [
  { id: "mixer", label: "Mixer" },
  { id: "strip", label: "Strip" },
  { id: "meters", label: "Meters" },
  { id: "patch", label: "Patch" },
  { id: "scenes", label: "Scenes" },
  { id: "recorder", label: "Recorder" },
  { id: "setup", label: "Setup" },
  { id: "network", label: "Network" },
  { id: "connect", label: "Connect" },
];

function formatRecTime(sec: number): string {
  const m = Math.floor(sec / 60);
  const s = sec % 60;
  return `${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
}

export function TopBar() {
  const screen = useScreen();
  const demo = useShowState(isDemo);
  const engine = useShowState((s) => s.engine);
  const safety = useShowState((s) => s.safety);
  const activeMixBusId = useShowState((s) => s.activeMixBusId);
  const activeDcaSpillId = useShowState((s) => s.activeDcaSpillId);
  const strips = useShowState((s) => s.strips);
  const dcas = useShowState((s) => s.dcas);
  const activeVerb = useShowState((s) => s.activeVerb);
  const clipboard = useShowState((s) => s.clipboard);

  const mixBus = activeMixBusId ? strips.find((st) => st.id === activeMixBusId) : null;
  const spillDca = activeDcaSpillId ? dcas.find((d) => d.id === activeDcaSpillId) : null;

  const alerts = [
    safety.recording, safety.sipCue, safety.generatorOn, safety.talkbackOn,
    safety.soundcheckOn, mixBus, spillDca,
  ].filter(Boolean).length;

  return (
    <header
      data-testid="lambda-topbar"
      className="@container min-h-[4rem] py-[3px] shrink-0 border-b border-hairline bg-surface px-3 flex flex-wrap items-center gap-x-2.5 gap-y-1"
    >
      {/* Wordmark + Engine status */}
      <div className="flex items-center gap-2.5 shrink-0 pr-2 border-r border-hairline">
        <div className="flex items-center gap-1.5">
          <span className="inline-flex items-center justify-center w-7 h-7 rounded-[6px] bg-accent text-accent-ink font-semibold text-[1rem]">
            λ
          </span>
          <span className="text-[1.125rem] font-semibold tracking-tight text-ink">
            Lambda
          </span>
        </div>
        <div className="flex flex-col leading-tight">
          <StatusPill
            tone={
              engine.connection === "connected"
                ? "success"
                : engine.connection === "connecting"
                  ? "warn"
                  : "fault"
            }
            label={
              engine.connection === "connected"
                ? engine.mode === "demo"
                  ? "Ready · Demo"
                  : "Connected"
                : engine.connection === "connecting"
                  ? "Connecting"
                  : "Offline"
            }
          />
          {demo && <span className="font-mono text-[0.75rem] text-ink-dim tabular-nums">
            {engine.sampleRateHz / 1000}k · {engine.blockFrames} · {engine.latencyMs.toFixed(1)} ms · {engine.dspLoadPct}%
          </span>}
        </div>
      </div>

      {/* Priority 1: Safety states (never clipped) */}
      <div
        data-testid="safety-states"
        className={cn(
          "order-last w-full flex flex-wrap items-center gap-1.5 shrink-0 empty:hidden",
          alerts <= 2 && "@min-[118rem]:order-none @min-[118rem]:w-auto",
          alerts === 1 && "@min-[104rem]:order-none @min-[104rem]:w-auto"
        )}
      >
        {demo && safety.recording && (
          <div className="h-[3.5rem] px-2.5 rounded-[6px] bg-fault-tint border border-fault flex items-center gap-2">
            <span className="w-2.5 h-2.5 rounded-full bg-fault shrink-0" />
            <span className="font-mono text-[0.875rem] text-fault font-semibold tabular-nums">
              Rec {formatRecTime(safety.recordingSeconds)}
            </span>
            <Button
              size="row"
              variant="fault"
              onClick={() => lambdaStore.setOverlay({ kind: "recording", action: "stop" })}
            >
              Stop
            </Button>
          </div>
        )}
        {safety.sipCue && (
          <div className="h-[3.5rem] px-2.5 rounded-[6px] bg-fault-tint border border-fault flex items-center gap-2">
            <span className="text-[0.875rem] text-fault font-semibold whitespace-nowrap">
              SIP Cue {safety.sipCue}
            </span>
            <Button size="row" variant="fault" onClick={() => lambdaStore.disarmSip()}>
              Disarm
            </Button>
          </div>
        )}
        {safety.generatorOn && (
          <div className="h-[3.5rem] px-2.5 rounded-[6px] bg-warn-tint border border-warn flex items-center gap-2">
            <span className="text-[0.875rem] text-warn font-semibold whitespace-nowrap">
              Generator on
            </span>
            <Button size="row" variant="warn" onClick={() => lambdaStore.toggleGenerator()}>
              Turn off
            </Button>
          </div>
        )}
        {safety.talkbackOn && (
          <div className="h-[3.5rem] px-2.5 rounded-[6px] bg-warn-tint border border-warn flex items-center gap-2">
            <span className="text-[0.875rem] text-warn font-semibold whitespace-nowrap">
              Talkback {safety.talkbackLatched ? "latched" : "on"}
            </span>
            <Button
              size="row"
              variant="warn"
              onClick={() => lambdaStore.setTalkback(false, false)}
            >
              Turn off
            </Button>
          </div>
        )}
        {safety.soundcheckOn && (
          <div className="h-[3.5rem] px-2.5 rounded-[6px] bg-warn-tint border border-warn flex items-center gap-2">
            <span className="text-[0.875rem] text-warn font-semibold whitespace-nowrap">
              Soundcheck
            </span>
            <Button size="row" variant="warn" onClick={() => lambdaStore.toggleSoundcheck()}>
              Return to live
            </Button>
          </div>
        )}

        {/* Active Mix-on-Faders pill in the bus's own colour (contract §4.1) */}
        {mixBus && (
          <div
            style={{
              backgroundColor: STRIP_COLORS[mixBus.color]?.tint ?? "#111C2D",
              borderColor: STRIP_COLORS[mixBus.color]?.bar ?? "#346BF1",
            }}
            className="h-[3.5rem] px-2.5 rounded-[6px] border-2 flex items-center gap-2"
          >
            <span
              style={{ backgroundColor: STRIP_COLORS[mixBus.color]?.bar ?? "#346BF1" }}
              className="w-2.5 h-2.5 rounded-full shrink-0"
            />
            <span className="text-[0.875rem] font-semibold text-ink whitespace-nowrap">
              Mix · {mixBus.name}
            </span>
            <Button
              size="row"
              variant="default"
              onClick={() => lambdaStore.setMixBus(null)}
            >
              End mix
            </Button>
          </div>
        )}

        {/* Active DCA Spill pill in the DCA's own colour (contract §4.3) */}
        {spillDca && (
          <div
            style={{
              backgroundColor: STRIP_COLORS[spillDca.color]?.tint ?? "#111C2D",
              borderColor: STRIP_COLORS[spillDca.color]?.bar ?? "#346BF1",
            }}
            className="h-[3.5rem] px-2.5 rounded-[6px] border-2 flex items-center gap-2"
          >
            <span
              style={{ backgroundColor: STRIP_COLORS[spillDca.color]?.bar ?? "#346BF1" }}
              className="w-2.5 h-2.5 rounded-full shrink-0"
            />
            <span className="text-[0.875rem] font-semibold text-ink whitespace-nowrap">
              Spill · {spillDca.name}
            </span>
            <Button
              size="row"
              variant="default"
              onClick={() => lambdaStore.setDcaSpill(null)}
            >
              End spill
            </Button>
          </div>
        )}
      </div>

      {/* Priority 2: Screen tabs */}
      <nav
        aria-label="Screens"
        className="flex-1 min-w-0 flex items-center gap-1 overflow-x-auto"
      >
        {SCREENS.map((tab) => {
          const active = screen === tab.id;
          return (
            <button
              key={tab.id}
              type="button"
              role="tab"
              aria-selected={active}
              data-live-control="true"
              onClick={() => lambdaStore.setScreen(tab.id)}
              className={cn(
                "h-[3rem] min-w-[3rem] px-3 rounded-[6px] text-[0.9375rem] font-medium whitespace-nowrap cursor-pointer shrink-0",
                active
                  ? "bg-accent text-accent-ink font-semibold"
                  : "text-ink-dim hover:bg-hover-fill hover:text-ink"
              )}
            >
              {tab.label}
            </button>
          );
        })}
      </nav>

      {/* Right actions: Copy / Paste / Reset verbs + Screen panel */}
      <div className="flex items-center gap-1 shrink-0 pl-2 border-l border-hairline">
        <Button
          size="row"
          variant={activeVerb === "copy" ? "primary" : "outline"}
          onClick={() => lambdaStore.setVerb("copy")}
          data-live-control="true"
        >
          Copy
        </Button>
        <Button
          size="row"
          variant={activeVerb === "paste" ? "primary" : "outline"}
          disabled={!clipboard}
          disabledReason="Copy strip processing first"
          onDisabledPress={(r) => lambdaStore.showHint(r)}
          onClick={() => lambdaStore.setVerb("paste")}
          data-live-control="true"
        >
          Paste
        </Button>
        <Button
          size="row"
          variant={activeVerb === "reset" ? "warn" : "outline"}
          onClick={() => lambdaStore.setVerb("reset")}
          data-live-control="true"
        >
          Reset
        </Button>
        <Button
          size="row"
          variant="outline"
          onClick={() => lambdaStore.setOverlay({ kind: "screen" })}
          title="Screen scale and surface lock"
          data-live-control="true"
        >
          <Monitor className="w-4 h-4" />
          <span>Screen</span>
        </Button>
        <Button
          size="icon"
          variant="outline"
          onClick={() => lambdaStore.setScreenLocked(true)}
          title="Lock screen"
          aria-label="Lock screen"
          data-live-control="true"
        >
          <Lock className="w-4 h-4" />
        </Button>
      </div>
    </header>
  );
}

/** Optional fault banner + pending scale revert prompt under the top bar. */
export function SystemBanners() {
  const editLayers = useShowState((s) => s.editLayers);
  const engine = useShowState((s) => s.engine);
  const { faultBanner } = engine;
  const overload = dspOverload(engine);
  const pendingScale = useShowState((s) => s.pendingScaleRevert);
  const hintToast = useShowState((s) => s.hintToast);
  const activeVerb = useShowState((s) => s.activeVerb);

  if (!faultBanner && !overload && !pendingScale && !hintToast && !activeVerb && !editLayers) return null;

  return (
    <div className="shrink-0 flex flex-col">
      {faultBanner && (
        <div className="min-h-[3.5rem] px-4 py-2 bg-fault-tint border-b border-fault flex items-center justify-between gap-4">
          <div className="flex items-center gap-2.5">
            <span className="w-2.5 h-2.5 rounded-full bg-fault shrink-0" />
            <span className="text-[0.9375rem] font-semibold text-fault">Engine fault</span>
            <span className="text-[0.9375rem] text-ink">{faultBanner}</span>
          </div>
          <Button size="row" variant="fault" onClick={() => lambdaStore.setScreen("setup")}>
            Open Setup
          </Button>
        </div>
      )}

      {overload && (
        <div
          role="alert"
          data-testid="dsp-overload"
          className={cn(
            "min-h-[3.5rem] px-4 py-1.5 border-b flex items-center gap-2.5 text-[0.9375rem] leading-snug",
            overload.silent ? "bg-fault-tint border-fault" : "bg-warn-tint border-warn"
          )}
        >
          <span
            aria-hidden="true"
            className={cn("w-2.5 h-2.5 rounded-full shrink-0", overload.silent ? "bg-fault" : "bg-warn")}
          />
          <span className={cn("font-semibold shrink-0", overload.silent ? "text-fault" : "text-warn")}>
            {overload.silent ? "DSP budget" : "DSP over budget"}
          </span>
          <span className="min-w-0 text-ink">{overload.message}</span>
        </div>
      )}

      {pendingScale && (
        <div className="h-[3.5rem] px-4 bg-info-tint border-b border-info flex items-center justify-between gap-4">
          <span className="text-[0.9375rem] text-ink">
            Keep this display size? Reverting in{" "}
            <strong className="font-mono tabular-nums">{pendingScale.secondsLeft} s</strong>.
          </span>
          <div className="flex items-center gap-2">
            <Button size="row" variant="outline" onClick={() => lambdaStore.revertDisplayScale()}>
              Go back
            </Button>
            <Button size="row" variant="primary" onClick={() => lambdaStore.keepDisplayScale()}>
              Keep
            </Button>
          </div>
        </div>
      )}

      {editLayers && (
        <div className="h-[3.5rem] px-4 bg-info-tint border-b border-info flex items-center text-[0.875rem]">
          Tap a name tile or an empty column to assign a strip. Press Esc to finish.
        </div>
      )}

      {activeVerb && (
        <div className="h-[3.5rem] px-4 bg-info-tint border-b border-info flex items-center justify-between">
          <span className="inline-flex items-center gap-2 text-[0.875rem] text-ink">
            <SlidersHorizontal className="w-4 h-4 text-info" />
            Tap a name tile to <strong className="text-info">{activeVerb}</strong> processing. Press Esc to cancel.
          </span>
          <Button size="row" variant="outline" onClick={() => lambdaStore.setVerb(null)}>
            Cancel
          </Button>
        </div>
      )}

      {hintToast && (
        <div
          role="status"
          className="h-[2.5rem] px-4 bg-surface border-b border-hairline flex items-center text-[0.875rem] text-warn"
        >
          {hintToast}
        </div>
      )}
    </div>
  );
}
