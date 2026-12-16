import * as React from "react";
import { Fader } from "@/components/console/Fader";
import { MeterBar } from "@/components/console/MeterBar";
import { Button } from "@/components/ui/button";
import { Card, Input, StatusPill } from "@/components/ui/primitives";
import { desktopTarget, desktopTransport, isDesktop, pairingPrompt } from "@/engine/desktop";
import { browserTransport, forgetToken, savedToken } from "@/engine/link";
import { Session } from "@/engine/session";

const Demo = React.lazy(() => import("@/App").then(({ DemoApp }) => ({ default: DemoApp })));
// Reserve a column for Main. At 1920 px twelve other strips fit beside it.
function visibleBankSize() {
  return Math.max(1, Math.min(12, Math.floor((window.innerWidth - 16) / 142) - 1));
}

function connect(session: Session, address: string, pin: string) {
  session.connect(events => isDesktop
    ? desktopTransport(address, pin, events)
    : browserTransport(pin, events), isDesktop && !address);
}

export async function startup(session: Session) {
  try {
    if (isDesktop) {
      const address = await desktopTarget();
      connect(session, address, "");
      return address;
    }
    if (savedToken()) connect(session, "", "");
  } catch (error) {
    session.disconnect(String(error));
  }
  return "";
}

function Pairing() {
  const [prompt, setPrompt] = React.useState<string | null>(null);
  React.useEffect(() => {
    if (!isDesktop) return;
    const timer = window.setInterval(() => {
      void pairingPrompt().then(setPrompt, () => setPrompt(null));
    }, 1000);
    return () => clearInterval(timer);
  }, []);
  return prompt && <div className="p-2 bg-warn-tint text-warn text-center">{prompt}</div>;
}

function download(session: Session, name: string) {
  const url = URL.createObjectURL(new Blob([new Uint8Array(session.document())]));
  const anchor = document.createElement("a");
  anchor.href = url;
  anchor.download = name + ".cbor";
  anchor.click();
  window.setTimeout(() => URL.revokeObjectURL(url), 1000);
}

export function Console({ session, target }: { session: Session; target: string }) {
  const state = React.useSyncExternalStore(session.subscribe, session.snapshot);
  const [demo, setDemo] = React.useState(false);
  const [address, setAddress] = React.useState(target);
  const [pin, setPin] = React.useState("");
  const [page, setPage] = React.useState(0);
  const [bankSize, setBankSize] = React.useState(visibleBankSize);
  React.useEffect(() => {
    const resize = () => setBankSize(visibleBankSize());
    window.addEventListener("resize", resize);
    return () => window.removeEventListener("resize", resize);
  }, []);
  const [confirm, setConfirm] = React.useState<string>();
  const [reading, setReading] = React.useState(false);
  const { mix, mode, notice, generation } = state;
  const offline = mode === "offline";
  const connecting = mode === "connecting";
  React.useEffect(() => { setPage(0); }, [mix?.id]);
  React.useEffect(() => { setConfirm(undefined); }, [state.shows, mix?.id]);

  if (demo) return <React.Suspense fallback="Loading demo…">
    <Demo onExit={() => setDemo(false)} />
  </React.Suspense>;

  if (!mix) return (
    <main className="h-screen bg-base text-ink flex flex-col">
      <Pairing />
      <Card className="m-auto w-[32rem] flex flex-col gap-4 p-6">
        <h1 className="font-semibold text-xl">Lambda · {connecting ? "Connecting…" : "Connect to engine"}</h1>
        {notice && <p role="status" className="text-warn">{notice}</p>}
        {connecting ? <Button onClick={() => session.disconnect()}>Cancel</Button> : <>
          {isDesktop
            ? <label>Engine address · Leave blank for this computer
                <Input value={address} onChange={e => setAddress(e.target.value)} placeholder="host:5190" />
              </label>
            : <p className="font-mono text-ink-dim">{window.location.host}</p>}
          {(!isDesktop || address.trim()) && <label>Pairing code · Connect once to request a code
            <Input inputMode="numeric" value={pin} maxLength={6} placeholder="Six digits"
              onChange={e => setPin(e.target.value.replace(/\D/g, ""))} />
          </label>}
          <div className="flex gap-2">
            <Button variant="primary" className="flex-1" disabled={reading || ((!isDesktop || !!address.trim()) && pin.length > 0 && pin.length < 6)}
              onClick={() => {
                connect(session, address.trim(), isDesktop && !address.trim() ? "" : pin);
                setPin("");
              }}>Connect</Button>
            {!isDesktop && <Button disabled={reading} onClick={() => {
              try {
                forgetToken();
                session.disconnect("Browser token cleared");
              } catch (error) { session.disconnect(String(error)); }
            }}>Forget token</Button>}
          </div>
          <div className="border-t border-hairline pt-4">
            <label>Open a show file offline
              <input type="file" className="block mt-2 w-full text-ink-dim file:p-3 file:bg-hover-fill file:text-ink"
                disabled={reading} onChange={async e => {
                  const file = e.target.files?.[0];
                  e.target.value = "";
                  if (!file) return;
                  setReading(true);
                  try {
                    if (file.size > 256 * 1024 * 1024) throw new Error("Show exceeds 256 MiB");
                    session.open(new Uint8Array(await file.arrayBuffer()));
                  } catch (error) { session.disconnect(String(error)); }
                  finally { setReading(false); }
                }} />
            </label>
          </div>
          <Button variant="outline" disabled={reading} onClick={() => setDemo(true)}>Explore simulated demo</Button>
        </>}
      </Card>
    </main>
  );

  const main = mix.strips.find(strip => strip.id === mix.main);
  const pageable = main ? mix.strips.filter(strip => strip !== main) : mix.strips;
  const bank = Math.min(page, Math.max(0, Math.ceil(pageable.length / bankSize) - 1));
  const start = bank * bankSize;
  const strips = pageable.slice(start, start + bankSize);
  const columns = main ? [...strips, main] : strips;
  const leaving = confirm === "leave";
  return (
    <main className="flex flex-col h-screen gap-3 bg-base text-ink p-3">
      <Pairing />
      <header className="flex shrink-0 gap-4 items-center border-b border-hairline pb-3">
        <h1 className="font-semibold text-xl truncate">Lambda · {mix.name}</h1>
        <StatusPill label={offline ? "Offline" : "Live"} tone={offline ? "warn" : "success"} />
        <StatusPill className="max-w-[38rem] [&>span:last-child]:truncate" label={state.audio} tone={state.audio === "Audio running" ? "success" : "warn"} />
        <span className="text-ink-dim font-mono text-sm">{mix.rate / 1000} kHz · rev {mix.revision}</span>
        <span className="uppercase text-sm">{mix.access} access</span>
        <div className="ml-auto flex gap-2">
          {offline ? <Button onClick={() => download(session, mix.name)}>Download show</Button>
            : mix.access === "full" && <>
              <Button disabled={state.busy} onClick={() => session.shows("list")}>Open show</Button>
              <Button disabled={state.busy} onClick={() => session.shows("save")}>Save show</Button>
            </>}
          <Button variant="outline" onClick={() => offline && mix.revision !== "0"
            ? setConfirm("leave") : session.disconnect()}>{offline ? "Close" : "Disconnect"}</Button>
        </div>
      </header>
      <div className="flex gap-3 items-center">
        <Button disabled={!bank} onClick={() => setPage(bank - 1)}>Previous</Button>
        <span className="font-mono">{strips.length ? start + 1 : 0}–{start + strips.length} / {pageable.length}</span>
        <Button disabled={start + bankSize >= pageable.length} onClick={() => setPage(bank + 1)}>Next</Button>
        {!offline && <span className="text-ink-dim">Post-fader · dBFS</span>}
        <span role="status" className="ml-auto text-warn truncate">{state.busy ? "Waiting for engine…" : notice}</span>
      </div>
      {state.shows || leaving ? (
        <Card className="flex flex-col gap-2 max-w-2xl overflow-y-auto">
          <Button onClick={() => { setConfirm(undefined); session.closeList(); }}>Back to mixer</Button>
          {leaving ? <Button variant="warn" onClick={() => session.disconnect()}>Close and discard offline changes</Button>
            : <>
              <h2>Open a stored show on the engine</h2>
              {!state.shows?.length && <p>No stored shows</p>}
              {state.shows?.map(show => (
                <Button key={show.id} variant={confirm === show.id ? "warn" : "outline"}
                  onClick={() => confirm === show.id ? session.shows(show.id) : setConfirm(show.id)}>
                  {confirm === show.id ? "Replace running mix with " : ""}{show.name} · {show.id.slice(0, 8)}
                </Button>
              ))}
            </>}
        </Card>
      ) : (
        <section key={generation} className="grid gap-2 flex-1 min-h-0 overflow-x-auto"
          style={{ gridTemplateColumns: "repeat(" + (main ? bankSize + 1 : bankSize) + ", minmax(134px, 1fr))" }}>
          {!columns.length && <p className="col-span-full text-ink-dim">This show has no strips.</p>}
          {columns.map((strip, i) => (
            <article key={strip.id} className="min-w-0 flex flex-col items-stretch gap-2 bg-surface p-3 rounded-md border-t-4"
              style={{ borderColor: strip.color, gridColumn: strip === main ? -2 : undefined }}>
              <span className="font-mono text-sm text-ink-dim">{strip === main ? "MAIN" : (start + i + 1) + (strip.bus ? " · BUS" : " · INPUT")}</span>
              <h2 className="font-semibold truncate" title={strip.name}>{strip.name}</h2>
              <div className="flex flex-1 min-h-0 justify-center gap-2 py-2">
                <Fader stripId={strip.id} label={strip.name} valueDb={strip.db ?? -Infinity}
                  disabled={!strip.editable || state.loading} muted={strip.mute || !!strip.cause}
                  onDragLive={db => session.set(generation, strip.id, db, false)}
                  onCommit={db => session.set(generation, strip.id, db)} />
                {!offline && <MeterBar stripId={strip.id} stereo={strip.stereo} className="w-7" />}
              </div>
              <span className="truncate text-sm h-5 text-warn" title={strip.cause ?? ""}>
                {strip.cause ? "Muted · " + strip.cause : !strip.editable ? "Read only" : ""}
              </span>
              <Button aria-label={"Mute " + strip.name} aria-pressed={strip.mute}
                variant={strip.mute ? "fault" : "default"} disabled={!strip.editable || state.loading}
                onClick={() => session.set(generation, strip.id, !strip.mute)}>MUTE</Button>
            </article>
          ))}
        </section>
      )}
    </main>
  );
}
