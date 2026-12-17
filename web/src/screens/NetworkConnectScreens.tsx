import { Button } from "@/components/ui/button";
import { Card, StatusPill } from "@/components/ui/primitives";

export function NetworkScreen() {
  return (
    <div data-testid="network-screen" className="flex-1 min-h-0 p-4 overflow-y-auto">
      <div className="max-w-[44rem] flex flex-col gap-4">
        <h1 className="text-[1.125rem] font-semibold text-ink">Tunnel Network Routes</h1>
        <Card className="flex flex-col gap-2">
          <div className="flex items-center justify-between">
            <span className="text-[0.9375rem] font-semibold text-ink">Phonon 16·8 (Stage Left)</span>
            <StatusPill tone="success" label="Protected · 24 frames" />
          </div>
          <span className="font-mono text-[0.8125rem] text-ink-dim">
            16 ch in (Ch 1–16) · 8 ch out (Mon 1–3, Main L/R) · PTP Grandmaster locked
          </span>
        </Card>
      </div>
    </div>
  );
}

export function ConnectScreen({ onExit }: { onExit: () => void }) {
  return (
    <div className="p-4">
      <Button onClick={onExit}>Leave demo and connect to an engine</Button>
    </div>
  );
}
