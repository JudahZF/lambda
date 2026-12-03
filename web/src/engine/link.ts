/**
 * Binary WebSocket + deterministic CBOR EngineLink speaking lambda/spec/protocol.cddl.
 *
 * - Single transport shared by desktop Tauri CEF and remote browser clients.
 * - 2 s ClientMessage::Ping ([2]) / 6 s silence watchdog (docs/remote-control.md).
 * - Exponential backoff reconnect (500 ms -> 5000 ms).
 * - Separate reliable action queue (Mute/Solo/Go/Edit) and rAF-coalesced param queue (faders/EQ).
 * - Raw DEFLATE (`deflate-raw`) picture decompression helper for streamed VST3 editor rects.
 */

import { decodeCbor, encodeCbor, type CborValue } from "@/engine/cbor";

const PROTOCOL_VERSION: CborValue = [1, 0, 7]; // major 1, minor 0, PRERELEASE_BUILD 7
const PING_INTERVAL_MS = 2000;
const SILENCE_LIMIT_MS = 6000;
const RECONNECT_FIRST_MS = 500;
const RECONNECT_MAX_MS = 5000;

export type LinkStatus = "disconnected" | "connecting" | "connected";

export interface WebEngineCallbacks {
  onStatus: (status: LinkStatus, error?: string) => void;
  onMessage: (message: CborValue) => void;
}

export function loadTokenHex(host: string): string | null {
  try {
    return localStorage.getItem(`lambda-token:${host}`);
  } catch {
    return null;
  }
}

export function saveTokenHex(host: string, hex: string): void {
  try {
    localStorage.setItem(`lambda-token:${host}`, hex);
  } catch {
    // ignore storage errors in restricted contexts
  }
}

export function forgetToken(host: string): void {
  try {
    localStorage.removeItem(`lambda-token:${host}`);
  } catch {
    // ignore
  }
}

export function hexToBytes(hex: string): Uint8Array | null {
  const clean = hex.trim();
  if (clean.length !== 64 || !/^[0-9a-fA-F]+$/.test(clean)) return null;
  const out = new Uint8Array(32);
  for (let i = 0; i < 32; i++) {
    out[i] = parseInt(clean.slice(i * 2, i * 2 + 2), 16);
  }
  return out;
}

/**
 * Inflate raw DEFLATE bytes (`spec/protocol.cddl` picture format) using native
 * `DecompressionStream('deflate-raw')` when supported.
 */
export async function inflateRawPicture(compressed: Uint8Array): Promise<Uint8Array> {
  if (typeof DecompressionStream === "undefined") {
    throw new Error("deflate-raw DecompressionStream is unavailable in this browser");
  }
  const ds = new DecompressionStream("deflate-raw");
  const writer = ds.writable.getWriter();
  const copy = new Uint8Array(compressed.byteLength);
  copy.set(compressed);
  void writer.write(copy);
  void writer.close();
  const out = await new Response(ds.readable).arrayBuffer();
  return new Uint8Array(out);
}

export class WebEngineLink {
  private ws: WebSocket | null = null;
  private address: string;
  private callbacks: WebEngineCallbacks;
  private pingTimer: number | null = null;
  private reconnectTimer: number | null = null;
  private backoffMs = RECONNECT_FIRST_MS;
  private lastRecvMs = 0;
  private nextRequestId = 1;
  private closedByUser = false;

  // Coalesced parameter batch queue (flushed once per rAF; never holds Mute/Solo/Go)
  private coalescedParams = new Map<string, CborValue>();
  private flushScheduled = false;

  constructor(address: string, callbacks: WebEngineCallbacks) {
    this.address = address;
    this.callbacks = callbacks;
  }

  connect(): void {
    this.closedByUser = false;
    this.openSocket();
  }

  disconnect(): void {
    this.closedByUser = true;
    this.cleanupSocket();
    this.callbacks.onStatus("disconnected");
  }

  /** Reliable immediate send (for Mute, Solo, Go, structural edits, preamp 48V). */
  sendRequest(request: CborValue): number {
    const id = this.nextRequestId++;
    this.sendRaw([1, id, request]);
    return id;
  }

  /** Coalesced continuous parameter send (faders, pan, EQ drag). */
  queueCoalescedParam(key: string, paramSet: CborValue): void {
    this.coalescedParams.set(key, paramSet);
    if (!this.flushScheduled && typeof requestAnimationFrame !== "undefined") {
      this.flushScheduled = true;
      requestAnimationFrame(() => {
        this.flushScheduled = false;
        this.flushCoalescedParams();
      });
    }
  }

  /** Immediate flush on pointerup / pointercancel / lostpointercapture. */
  flushCoalescedParams(): void {
    if (this.coalescedParams.size === 0) return;
    const sets = [...this.coalescedParams.values()];
    this.coalescedParams.clear();
    // Request::Set variant
    this.sendRequest([2, sets]);
  }

  private openSocket(): void {
    this.cleanupSocket();
    this.callbacks.onStatus("connecting");
    const proto = typeof window !== "undefined" && window.location.protocol === "http:" ? "ws" : "wss";
    const ws = new WebSocket(`${proto}://${this.address}/control`);
    ws.binaryType = "arraybuffer";
    this.ws = ws;

    ws.onopen = () => {
      this.backoffMs = RECONNECT_FIRST_MS;
      this.lastRecvMs = performance.now();
      const hello = new Map<number, CborValue>([[0, PROTOCOL_VERSION]]);
      const tokenHex = loadTokenHex(this.address);
      const token = tokenHex ? hexToBytes(tokenHex) : null;
      if (token) hello.set(1, token);
      this.sendRaw([0, hello]);
      this.callbacks.onStatus("connected");
      this.startHeartbeat();
    };

    ws.onmessage = (event) => {
      this.lastRecvMs = performance.now();
      if (!(event.data instanceof ArrayBuffer)) return;
      try {
        const msg = decodeCbor(new Uint8Array(event.data));
        this.callbacks.onMessage(msg);
      } catch {
        // Ignore malformed frame per protocol forward-compat rule
      }
    };

    ws.onerror = () => {
      this.callbacks.onStatus("disconnected", "No engine answered");
    };

    ws.onclose = () => {
      this.cleanupSocket();
      if (!this.closedByUser) {
        this.callbacks.onStatus("connecting");
        this.reconnectTimer = window.setTimeout(() => {
          this.backoffMs = Math.min(RECONNECT_MAX_MS, this.backoffMs * 2);
          this.openSocket();
        }, this.backoffMs);
      }
    };
  }

  private sendRaw(message: CborValue): void {
    if (!this.ws || this.ws.readyState !== WebSocket.OPEN) return;
    this.ws.send(encodeCbor(message));
  }

  private startHeartbeat(): void {
    this.pingTimer = window.setInterval(() => {
      if (!this.ws || this.ws.readyState !== WebSocket.OPEN) return;
      if (performance.now() - this.lastRecvMs >= SILENCE_LIMIT_MS) {
        this.ws.close();
        return;
      }
      // ClientMessage::Ping = [2]
      this.sendRaw([2]);
    }, PING_INTERVAL_MS);
  }

  private cleanupSocket(): void {
    if (this.pingTimer !== null) {
      clearInterval(this.pingTimer);
      this.pingTimer = null;
    }
    if (this.reconnectTimer !== null) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
    if (this.ws) {
      this.ws.onopen = null;
      this.ws.onmessage = null;
      this.ws.onerror = null;
      this.ws.onclose = null;
      try {
        this.ws.close();
      } catch {
        // ignore
      }
      this.ws = null;
    }
  }
}
