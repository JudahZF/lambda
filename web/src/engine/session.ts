import { Mirror } from "@/wasm/console";
import { meterBus } from "./meterBus";
import type { Transport, TransportEvents } from "./transport";

interface ShowEntry { id: string; name: string }
interface MixStrip extends ShowEntry {
  bus: boolean;
  color: string;
  db: number | null;
  mute: boolean;
  cause: string | null;
  stereo: boolean;
  editable: boolean;
}
interface Mix extends ShowEntry {
  main: string | null;
  rate: number;
  revision: string;
  access: "full" | "mix" | "view";
  strips: MixStrip[];
}

type Event =
  | { kind: "hello" | "access" | "resync" }
  | { kind: "ready" | "done"; id: number }
  | { kind: "error"; id: number; error: string }
  | { kind: "shows"; id: number; shows: ShowEntry[] }
  | { kind: "delta"; structural: boolean }
  | { kind: "audio" | "fault"; status: string }
  | { kind: "meters"; peaks: [string, number, number][] };

interface State {
  mode: "disconnected" | "connecting" | "live" | "offline";
  audio: string;
  notice: string;
  mix?: Mix;
  shows?: ShowEntry[];
  busy: boolean;
  loading: boolean;
  generation: number;
}

const initial: State = {
  mode: "disconnected", audio: "Audio unknown", notice: "", busy: false, loading: false, generation: 0,
};

/** One control surface. A transport can reconnect to its own mirror only.
 * Never carry drags, commands, or meter samples across a session boundary. */
export class Session {
  private state = initial;
  private listeners = new Set<() => void>();
  private mirror = new Mirror();
  private link?: Transport;
  private id = 0;
  private frame?: number;
  private meterTimeout?: number;
  private syncTimeout?: number;
  private showRequest?: { id: number; action: string };
  private subscription?: number;
  private refreshMeters = false;

  snapshot = () => this.state;
  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => void this.listeners.delete(listener);
  };

  private update(change: Partial<State>) {
    this.state = { ...this.state, ...change };
    for (const listener of this.listeners) listener();
  }

  private reset(mode: State["mode"], notice = "") {
    if (this.frame !== undefined) cancelAnimationFrame(this.frame);
    this.frame = undefined;
    clearTimeout(this.meterTimeout);
    clearTimeout(this.syncTimeout);
    meterBus.reset();
    this.showRequest = undefined;
    this.subscription = undefined;
    this.refreshMeters = false;
    this.update({ ...initial, mode, notice, mix: undefined, shows: undefined,
      generation: this.state.generation + 1 });
  }

  disconnect(message = "") {
    const link = this.link;
    this.link = undefined;
    link?.close();
    this.reset("disconnected", message);
  }

  private send(bytes: Uint8Array) {
    if (!this.link?.send(bytes)) this.disconnect("Connection stalled. Reconnect to check the mix.");
  }

  connect(create: (events: TransportEvents) => Transport, local = false) {
    this.disconnect();
    this.mirror.free();
    this.mirror = new Mirror();
    this.reset("connecting");
    try {
      const link = create({
        open: (token) => {
          if (link !== this.link) return;
          this.reset("connecting");
          try {
            this.send(this.mirror.hello(token ?? new Uint8Array(), local));
          } catch (error) { this.disconnect(String(error)); }
        },
        frame: (bytes) => {
          if (link !== this.link) return;
          try {
            const event: Event | null = JSON.parse(this.mirror.feed(bytes));
            if (event) this.receive(event);
          } catch (error) { this.disconnect(String(error)); }
        },
        closed: (message, retrying) => {
          if (link !== this.link) return;
          if (retrying) this.reset("connecting", message);
          else this.disconnect(message);
        },
      });
      this.link = link;
    } catch (error) { this.disconnect(String(error)); }
  }

  private sync() {
    this.subscription = ++this.id;
    clearTimeout(this.syncTimeout);
    this.syncTimeout = window.setTimeout(() => this.disconnect("Show synchronization timed out"), 10000);
    this.send(this.mirror.subscribe(this.subscription));
  }

  private view(): Mix {
    return JSON.parse(this.mirror.view());
  }

  private receive(event: Event) {
    switch (event.kind) {
      case "hello":
      case "resync": {
        const audio = this.state.audio;
        this.reset("connecting", "Synchronizing show…");
        if (event.kind === "resync") this.update({ audio });
        this.refreshMeters = true;
        this.sync();
        break;
      }
      case "ready":
        if (event.id !== this.subscription) return;
        this.subscription = undefined;
        clearTimeout(this.syncTimeout);
        this.update({ mode: "live", mix: this.view(),
          notice: this.state.mix ? this.state.notice : "" });
        if (this.refreshMeters) {
          // The first snapshot tells us which stable IDs to meter.
          this.refreshMeters = false;
          this.sync();
        }
        break;
      case "delta":
        if (this.state.mode !== "live") break; // Replay is published at Subscribed.
        this.update({ mix: this.view(),
          generation: this.state.generation + (event.structural ? 1 : 0) });
        if (event.structural) {
          meterBus.reset();
          if (this.subscription === undefined) this.sync();
          else this.refreshMeters = true;
        }
        break;
      case "access":
        if (this.state.mix) {
          this.showRequest = undefined;
          this.update({ mix: this.view(), shows: undefined, busy: false, loading: false,
            generation: this.state.generation + 1 });
        }
        break;
      case "fault":
        this.reset("connecting", event.status);
        break;
      case "audio":
        if (this.state.audio !== event.status) this.update({ audio: event.status });
        break;
      case "meters":
        for (const [id, left, right] of event.peaks) meterBus.pushMeter(id, left, right);
        clearTimeout(this.meterTimeout);
        this.meterTimeout = window.setTimeout(() => meterBus.reset(), 1000);
        break;
      case "shows":
      case "done":
        if (this.showRequest?.id !== event.id) break;
        this.update({ busy: false, loading: false, shows: event.kind === "shows" ? event.shows : undefined,
          notice: this.showRequest.action === "save" ? "Show saved" : "" });
        this.showRequest = undefined;
        break;
      case "error":
        if (event.id === this.subscription) return this.disconnect(event.error);
        if (event.id === this.showRequest?.id) this.showRequest = undefined;
        this.update({ notice: event.error, busy: !!this.showRequest, loading: !!this.showRequest && this.state.loading,
          generation: this.state.generation + 1 });
        break;
    }
  }

  shows(action: string) {
    if (this.showRequest || this.state.mode !== "live") return;
    this.flush();
    if (!this.link) return;
    try {
      const id = ++this.id;
      const bytes = this.mirror.shows(id, action);
      this.showRequest = { id, action };
      this.update({ notice: "", busy: true, loading: action !== "save" && action !== "list",
        shows: undefined });
      this.send(bytes);
    } catch (error) { this.update({ notice: String(error) }); }
  }

  closeList() {
    this.update({ shows: undefined });
  }

  set(generation: number, id: string, value: number | boolean, commit = true) {
    if (this.state.generation !== generation || !this.state.mix || this.state.loading) return;
    try {
      if (typeof value === "boolean") this.mirror.mute(id, value);
      else this.mirror.fader(id, value);
      if (commit) this.flush();
      else if (this.frame === undefined) this.frame = requestAnimationFrame(this.flush);
    } catch (error) {
      this.update({ notice: String(error), generation: generation + 1 });
    }
  }

  private flush = () => {
    if (this.frame !== undefined) cancelAnimationFrame(this.frame);
    this.frame = undefined;
    if (!this.state.mix) return;
    const bytes = this.mirror.flush(++this.id);
    if (this.state.mode === "offline") this.update({ mix: this.view() });
    else if (bytes.length) this.send(bytes);
  };

  open(bytes: Uint8Array) {
    const document = new Mirror();
    try {
      document.open(bytes);
    } catch (error) {
      document.free();
      this.update({ notice: String(error) });
      return;
    }
    this.disconnect();
    this.mirror.free();
    this.mirror = document;
    this.update({ mode: "offline", mix: this.view(), audio: "No audio" });
  }

  document() {
    this.flush();
    return this.mirror.document();
  }
}
