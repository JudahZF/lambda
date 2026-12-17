import { Lock } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/primitives";
import { isDemo, lambdaStore, useShowState } from "@/engine/store";
import { cn } from "@/lib/utils";

const ALL_GROUPS = ["Input", "Inserts", "Fader", "Mute", "Sends", "Groups"] as const;

/**
 * Scenes Screen (contract ui-design.md §6b):
 * Clearly distinguishes values that are STORED in a scene from values that WILL RECALL.
 */
export default function ScenesScreen() {
  const scenes = useShowState((s) => s.scenes);
  const currentSceneId = useShowState((s) => s.currentSceneId);
  const nextSceneId = useShowState((s) => s.nextSceneId);
  const canUndoRecall = useShowState((s) => s.canUndoRecall);
  const demo = useShowState(isDemo);
  const goPending = useShowState((s) => s.goPending);

  const selectedScene = scenes.find((sc) => sc.id === nextSceneId) ?? scenes[0];

  return (
    <div data-testid="scenes-screen" className="flex-1 min-h-0 p-3 grid grid-cols-12 gap-3 overflow-hidden">
      {/* Cue List (Left) */}
      <Card className="col-span-7 flex flex-col min-h-0 gap-3">
        <div className="flex items-center justify-between shrink-0">
          <h1 className="text-[1.125rem] font-semibold text-ink">{demo ? "Demo scenes & cue list" : "Scene recall unavailable"}</h1>
          <div className="flex items-center gap-2">
            {demo && canUndoRecall && (
              <Button size="row" variant="outline" disabled={goPending} onClick={() => lambdaStore.undoRecall()}>
                Undo recall
              </Button>
            )}
            <Button
              size="control"
              variant="primary"
              disabled={!demo || goPending || !selectedScene}
              onClick={() => lambdaStore.goScene()}
            >
              Go · {selectedScene?.name}
            </Button>
          </div>
        </div>

        <div className="flex-1 min-h-0 overflow-y-auto flex flex-col gap-1.5">
          {scenes.map((sc) => {
            const isCurrent = sc.id === currentSceneId;
            const isNext = sc.id === nextSceneId;
            return (
              <button
                key={sc.id}
                type="button"
                onClick={() => lambdaStore.setNextScene(sc.id)}
                className={cn(
                  "min-h-[3.75rem] px-3 py-2 rounded-[8px] border text-left flex items-center justify-between gap-3 cursor-pointer",
                  isNext
                    ? "border-2 border-accent bg-info-tint/30"
                    : "border-hairline bg-base hover:bg-hover-fill"
                )}
              >
                <div className="flex items-center gap-3 min-w-0">
                  <span className="font-mono text-[0.9375rem] text-ink-dim tabular-nums w-7">
                    {String(sc.number).padStart(2, "0")}
                  </span>
                  <div className="min-w-0">
                    <div className="flex items-center gap-2">
                      <span className="text-[0.9375rem] font-semibold text-ink truncate">
                        {sc.name}
                      </span>
                      {sc.locked && <Lock className="w-3.5 h-3.5 text-warn shrink-0" />}
                      {isCurrent && (
                        <span className="px-1.5 py-0.5 rounded-[4px] bg-success/20 text-success text-[0.75rem] font-semibold">
                          Current
                        </span>
                      )}
                      {isNext && (
                        <span className="px-1.5 py-0.5 rounded-[4px] bg-accent text-accent-ink text-[0.75rem] font-semibold">
                          Next
                        </span>
                      )}
                    </div>
                    <p className="text-[0.8125rem] text-ink-dim truncate">{sc.notes}</p>
                  </div>
                </div>
                <span className="font-mono text-[0.8125rem] text-ink-dim tabular-nums shrink-0">
                  {sc.rampMs} ms
                </span>
              </button>
            );
          })}
        </div>
      </Card>

      {/* Scene Scope & Safes (Right, max 620 px readable card) */}
      <Card className="col-span-5 flex flex-col gap-4 overflow-y-auto">
        {selectedScene && (
          <>
            <div>
              <h2 className="text-[1.125rem] font-semibold text-ink">
                {String(selectedScene.number).padStart(2, "0")} {selectedScene.name}
              </h2>
              <p className="text-[0.9375rem] text-ink-dim mt-1">{selectedScene.notes}</p>
            </div>

            <div className="border-t border-hairline pt-3 flex flex-col gap-2">
              <h3 className="text-[0.9375rem] font-semibold text-ink">
                Stored vs. Recall scope
              </h3>
              <p className="text-[0.8125rem] text-ink-dim">
                The demo advances the cue list. Audio settings stay unchanged.
              </p>
              <div className="grid grid-cols-2 gap-2 mt-1">
                {ALL_GROUPS.map((g) => {
                  const stored = selectedScene.storedGroups.includes(g);
                  const recalls = selectedScene.recalledGroups.includes(g);
                  return (
                    <div
                      key={g}
                      className="h-[3rem] px-3 rounded-[6px] border border-hairline bg-base flex items-center justify-between"
                    >
                      <span className="text-[0.9375rem] text-ink">{g}</span>
                      <span
                        className={cn(
                          "px-2 py-0.5 rounded-[4px] text-[0.75rem] font-semibold",
                          recalls
                            ? "bg-accent text-accent-ink"
                            : stored
                              ? "bg-warn-tint border border-warn text-warn"
                              : "bg-surface border border-hairline text-ink-dim"
                        )}
                      >
                        {recalls ? "Recalls" : stored ? "Stored (Safe)" : "Not stored"}
                      </span>
                    </div>
                  );
                })}
              </div>
            </div>
          </>
        )}
      </Card>
    </div>
  );
}
