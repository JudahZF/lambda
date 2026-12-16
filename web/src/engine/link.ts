import { paired, pairing, ping } from "@/wasm/console";
import type { Transport, TransportEvents } from "./transport";

// Pairing is a small, separate protocol. Browser TLS supplies the certificate
// check, and credentials never leave the origin that served the console.
const tokenKey = () => `lambda-token:${window.location.host}`;
export function forgetToken(): void {
  localStorage.removeItem(tokenKey());
}

export function savedToken(): Uint8Array | undefined {
  const hex = localStorage.getItem(tokenKey());
  if (!hex || !/^[a-f0-9]{64}$/i.test(hex)) return;
  return Uint8Array.from({length: 32}, (_, i) => parseInt(hex.slice(i * 2, i * 2 + 2), 16));
}

export function browserTransport(pin: string, events: TransportEvents): Transport {
  const heartbeat = ping();
  let token = pin ? undefined : savedToken();
  let socket: WebSocket | undefined;
  let retry: number | undefined;
  let timer: number | undefined;
  let delay = 500;
  let established = false;
  let active = false;

  function clear() {
    active = false;
    clearTimeout(retry);
    clearInterval(timer);
    const old = socket;
    socket = undefined;
    old?.close();
  }

  function lost(message: string, reconnect = false) {
    clear();
    if (reconnect) {
      retry = window.setTimeout(connect, delay);
      delay = Math.min(5000, delay * 2);
    }
    events.closed(message, reconnect);
  }

  function send(bytes: Uint8Array): boolean {
    if (!active || socket?.readyState !== WebSocket.OPEN || socket.bufferedAmount > 1024 * 1024) return false;
    socket.send(new Uint8Array(bytes));
    return true;
  }

  function connect() {
    const url = `wss://${window.location.host}/${token ? "control" : "pair"}`;
    const ws = new WebSocket(url);
    socket = ws;
    ws.binaryType = "arraybuffer";
    let last = performance.now();
    let submitted = false;
    function start() {
      active = true;
      established = true;
      events.open(token);
    }
    timer = window.setInterval(() => {
      if (performance.now() - last >= (active ? 6000 : 10000)) {
        lost("Engine timed out", established);
      } else if (active && !send(heartbeat)) {
        lost("Connection stalled", established);
      }
    }, 2000);
    ws.onopen = () => {
      if (ws !== socket) return;
      last = performance.now();
      if (token) start();
      else ws.send(pairing());
    };
    ws.onmessage = (e) => {
      if (ws !== socket) return;
      if (!(e.data instanceof ArrayBuffer)) return lost("Expected a binary response");
      last = performance.now();
      const bytes = new Uint8Array(e.data);
      if (active) {
        delay = 500;
        return events.frame(bytes);
      }
      try {
        const issued = paired(bytes, submitted);
        if (!issued.length) {
          ws.send(pairing(pin));
          submitted = true;
          return;
        }
        token = issued;
        localStorage.setItem(tokenKey(), Array.from(token, b => b.toString(16).padStart(2, "0")).join(""));
      } catch (error) {
        return lost(String(error));
      }
      start();
    };
    ws.onclose = () => {
      if (ws === socket) lost(established ? "Connection lost" : "No engine answered", established);
    };
  }

  connect();
  return { send, close: clear };
}
