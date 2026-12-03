import * as React from "react";
import { Button } from "@/components/ui/button";
import { Card, Input, StatusPill } from "@/components/ui/primitives";
import { lambdaStore, useShowState } from "@/engine/store";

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

export function ConnectScreen() {
  const engine = useShowState((s) => s.engine);
  const [address, setAddress] = React.useState(engine.address);
  const [pin, setPin] = React.useState("");

  return (
    <div data-testid="connect-screen" className="flex-1 min-h-0 p-4 overflow-y-auto">
      <div className="max-w-[38.75rem] flex flex-col gap-4">
        <h1 className="text-[1.125rem] font-semibold text-ink">Connect to Engine</h1>
        <Card className="flex flex-col gap-3">
          <div className="flex items-center justify-between">
            <span className="text-[0.9375rem] font-semibold text-ink">Engine address</span>
            <StatusPill
              tone={engine.connection === "connected" ? "success" : "warn"}
              label={engine.mode === "demo" ? "Demo session active" : engine.connection}
            />
          </div>
          <Input
            aria-label="Engine address"
            value={address}
            onChange={(e) => setAddress(e.target.value)}
            placeholder="host:5190"
          />
          <div className="flex flex-col gap-1.5">
            <span className="text-[0.875rem] text-ink-dim">6-digit pairing code (first connection)</span>
            <Input
              aria-label="Pairing code"
              value={pin}
              maxLength={6}
              onChange={(e) => setPin(e.target.value.replace(/\D/g, ""))}
              placeholder="000000"
              className="font-mono tracking-[0.25em] text-[1.25rem]"
            />
          </div>
          <div className="flex items-center gap-2 pt-1">
            <Button
              size="control"
              variant="primary"
              onClick={() => {
                lambdaStore.connectLiveEngine(address);
                lambdaStore.showHint(`Connecting to wss://${address}/control…`);
              }}
            >
              Connect
            </Button>
            <Button size="control" variant="outline" onClick={() => lambdaStore.setScreen("mixer")}>
              Return to Mixer
            </Button>
          </div>
        </Card>
      </div>
    </div>
  );
}
