import * as React from "react";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/primitives";
import { SegmentedControl, SegmentedControlItem } from "@/components/ui/segmented-control";
import { lambdaStore, useShowState } from "@/engine/store";
import { cn } from "@/lib/utils";

/**
 * Patch Screen (contract ui-design.md §6a):
 * Touch-safe Select -> Review -> Apply workflow with confirmation before replacing an existing patch.
 */
export default function PatchScreen() {
  const strips = useShowState((s) => s.strips);
  const patchInputs = useShowState((s) => s.patchInputs);
  const patchOutputs = useShowState((s) => s.patchOutputs);

  const [tab, setTab] = React.useState<"inputs" | "outputs" | "aes67">("inputs");
  const [pending, setPending] = React.useState<{
    inputCh: number;
    stripId: string;
    confirmReplace: boolean;
  } | null>(null);
  const confirmReplace = pending?.confirmReplace;

  React.useEffect(() => {
    if (!pending) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented) return;
      const { screenLocked, overlay, touchKeyboardTarget, pendingScaleRevert } = lambdaStore.getState();
      if (screenLocked || overlay.kind !== "none" || touchKeyboardTarget || pendingScaleRevert) return;
      event.preventDefault();
      setPending(null);
    };
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, [pending]);

  const channels = strips.filter((s) => s.kind === "channel");
  const inputs = Array.from({ length: 24 }, (_, i) => i + 1);

  const pendingChannel = pending ? channels.find((c) => c.id === pending.stripId) ?? null : null;
  const pendingIsStereo = pendingChannel?.width === "stereo";
  const pendingLabel = pending
    ? pendingIsStereo
      ? `In ${pending.inputCh}–${pending.inputCh + 1}`
      : `In ${pending.inputCh}`
    : "";

  const pendingTargetInputs = pending
    ? pendingIsStereo
      ? [pending.inputCh, pending.inputCh + 1]
      : [pending.inputCh]
    : [];
  const sharedWithChannel = pending
    ? channels.find((c) => {
        if (c.id === pending.stripId) return false;
        const p = patchInputs.find((x) => x.stripId === c.id && x.side === "A");
        if (!p) return false;
        const ownerInputs = c.width === "stereo" ? [p.inputCh, p.inputCh + 1] : [p.inputCh];
        return pendingTargetInputs.some((t) => ownerInputs.includes(t));
      }) ?? null
    : null;
  const replacesOwnExisting = pending
    ? Boolean(
        patchInputs.find((p) => p.stripId === pending.stripId && p.side === "A" && p.inputCh !== pending.inputCh)
      )
    : false;

  const handleApplyPending = () => {
    if (!pending || !pendingChannel) return;
    if ((replacesOwnExisting || sharedWithChannel !== null) && !confirmReplace) {
      setPending({ ...pending, confirmReplace: true });
      return;
    }
    lambdaStore.applyPatchInput(pending.inputCh, pending.stripId, "A");
    setPending(null);
    lambdaStore.showHint(`Patched ${pendingLabel} to ${pendingChannel.name}`);
  };

  return (
    <div data-testid="patch-screen" className="flex-1 min-h-0 p-3 flex flex-col gap-3 overflow-hidden">
      <div className="flex flex-wrap items-center justify-between gap-3 shrink-0">
        <div className="flex items-center gap-3">
          <h1 className="text-[1.125rem] font-semibold text-ink">Patch & Routing</h1>
          <SegmentedControl
            aria-label="Patch section"
            value={tab}
            onValueChange={(v) => {
              if (v !== "inputs" && v !== "outputs" && v !== "aes67") return;
              setPending(null);
              setTab(v);
            }}
          >
            <SegmentedControlItem value="inputs">Inputs (Matrix)</SegmentedControlItem>
            <SegmentedControlItem value="outputs">Outputs & Alignment</SegmentedControlItem>
            <SegmentedControlItem value="aes67">AES67 Streams</SegmentedControlItem>
          </SegmentedControl>
        </div>

        {pending && (
          <div className="flex items-center gap-2 rounded-[8px] border border-accent bg-info-tint/50 px-3 py-1">
            <span className="text-[0.875rem] text-ink">
              Patch <strong>{pendingLabel}</strong> →{" "}
              <strong>{pendingChannel?.name}</strong>
              {confirmReplace && (
                <span className="text-warn ml-2">
                  {sharedWithChannel
                    ? `Shares ${pendingLabel} with ${String(sharedWithChannel.index).padStart(2, "0")} ${sharedWithChannel.name}.`
                    : "Replaces existing patch."}
                </span>
              )}
            </span>
            <Button size="row" variant="outline" onClick={() => setPending(null)}>
              Cancel
            </Button>
            <Button
              size="row"
              variant={confirmReplace ? "warn" : "primary"}
              onClick={handleApplyPending}
            >
              {confirmReplace ? (sharedWithChannel ? "Confirm share" : "Confirm replace") : "Apply"}
            </Button>
          </div>
        )}
      </div>

      {tab === "inputs" && (
        <Card className="flex-1 min-h-0 overflow-auto scroll-pt-10 scroll-pl-40 p-0 pr-3 pb-3">
          <table className="w-full border-collapse text-left">
            <thead className="sticky top-0 z-10 bg-surface">
              <tr className="border-b border-hairline">
                <th className="sticky left-0 bg-surface py-2 px-3 font-mono text-[0.75rem] text-ink-dim w-40">Channel</th>
                {inputs.map((inp) => (
                  <th key={inp} className="py-2 text-center font-mono text-[0.75rem] text-ink-dim">
                    {inp}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {channels.map((ch) => {
                const current = patchInputs.find((p) => p.stripId === ch.id && p.side === "A");
                const isStereo = ch.width === "stereo";
                return (
                  <tr key={ch.id} className="border-b border-hairline/60">
                    <th scope="row" className="sticky left-0 bg-surface py-1 px-3 text-[0.875rem] font-medium text-ink whitespace-nowrap">
                      <span className="font-mono text-ink-dim mr-2">{String(ch.index).padStart(2, "0")}</span>
                      {ch.name}
                      {isStereo && (
                        <span className="ml-1.5 font-mono text-[0.6875rem] text-ink-dim">ST</span>
                      )}
                    </th>
                    {inputs.map((inp) => {
                      const activeL = current?.inputCh === inp;
                      const activeR = isStereo && current !== undefined && current.inputCh + 1 === inp;
                      const active = activeL || activeR;
                      const stagedL = pending?.stripId === ch.id && pending?.inputCh === inp;
                      const stagedR = isStereo && pending?.stripId === ch.id && pending?.inputCh + 1 === inp;
                      const staged = stagedL || stagedR;
                      const targetInput = isStereo ? Math.min(23, inp) : inp;
                      return (
                        <td key={inp} className="p-0.5 text-center">
                          <button
                            type="button"
                            onClick={() => setPending({ inputCh: targetInput, stripId: ch.id, confirmReplace: false })}
                            aria-label={`Patch ${isStereo ? `In ${targetInput}–${targetInput + 1}` : `In ${inp}`} to ${ch.name}`}
                            className={cn(
                              "w-full h-10 min-w-10 rounded-[4px] border font-mono text-[0.75rem] cursor-pointer",
                              staged
                                ? "bg-warn text-background border-warn font-semibold"
                                : active
                                  ? "bg-accent text-accent-ink border-accent font-semibold"
                                  : "bg-base border-hairline text-ink-faint hover:bg-hover-fill hover:text-ink"
                            )}
                          >
                            {staged ? (stagedR ? "R" : isStereo ? "L" : "●") : active ? (activeR ? "R" : isStereo ? "L" : "A") : "·"}
                          </button>
                        </td>
                      );
                    })}
                  </tr>
                );
              })}
            </tbody>
          </table>
        </Card>
      )}

      {tab === "outputs" && (
        <Card className="flex-1 min-h-0 overflow-auto flex flex-col gap-2">
          {patchOutputs.map((o) => (
            <div
              key={o.id}
              className="h-[3.25rem] px-3 rounded-[6px] border border-hairline bg-base flex items-center justify-between gap-4"
            >
              <span className="font-mono text-[0.875rem] text-ink font-semibold w-48">{o.outputLabel}</span>
              <span className="text-[0.9375rem] text-ink flex-1">{o.sourceName}</span>
              <span className="px-2 py-0.5 rounded-[4px] bg-segment-off font-mono text-[0.75rem] text-ink">
                {o.sourceKind}
              </span>
              <span className="font-mono text-[0.8125rem] text-ink-dim w-44 text-right tabular-nums">
                {o.groupName} {o.fixedLatencyUs ? `· ${(o.fixedLatencyUs / 1000).toFixed(1)} ms fixed` : ""}
              </span>
            </div>
          ))}
        </Card>
      )}

      {tab === "aes67" && (
        <Card className="max-w-[38.75rem] flex flex-col gap-3">
          <h2 className="text-[1.0625rem] font-semibold text-ink">AES67 & SAP Discovery</h2>
          <p className="text-[0.9375rem] text-ink-dim">
            48 kHz L24 · PTPv2 domain 0 · 1 ms packet time (10 ch/stream). Connect to a live Lambda engine to bind discovered SAP streams.
          </p>
        </Card>
      )}
    </div>
  );
}
