/**
 * The desktop app's engine transport: binary CBOR messages over Tauri IPC to
 * the in-process local engine, or to a certificate-pinned remote engine that
 * `lambda-client` opens in the app (apps/lambda/src/bridge.rs).
 *
 * The app holds the credentials, so `open` carries no token. Each open (also
 * a reopen after link loss) is a new generation: frames that waited for an
 * older generation are dropped, and the app refuses them too.
 */

import type { Transport, TransportEvents } from "./transport";

interface TauriInternals {
  invoke(
    command: string,
    payload?: unknown,
    options?: { headers: Record<string, string> },
  ): Promise<unknown>;
}

interface DesktopStatus {
  remote_target: string | null;
  pairing: {
    name: string;
    code: string;
    expires_in_secs: number;
    access: string;
  } | null;
}

const tauri = (globalThis as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__;

/** True inside the Lambda desktop app. */
export const isDesktop: boolean = tauri !== undefined;

/** Poll records (apps/lambda/src/bridge.rs). */
const FRAME = 0;
const OPEN = 1;
const CLOSED = 2;
const RECORD_HEADER = 5;

/** Frames that wait for the IPC; `send` refuses more. */
const MAX_WAITING_FRAMES = 256;
const MAX_WAITING_BYTES = 4 * 1024 * 1024;

function invoke<T>(
  command: string,
  payload?: unknown,
  options?: { headers: Record<string, string> },
): Promise<T> {
  if (!tauri) return Promise.reject(new Error("This is not the Lambda desktop app."));
  return tauri.invoke(command, payload, options) as Promise<T>;
}

function errorText(error: unknown): string {
  if (typeof error === "string") return error;
  return error instanceof Error ? error.message : "The engine link failed.";
}

/** The `--remote` address that the app started with, or "" for the local engine. */
export async function desktopTarget(): Promise<string> {
  const status = await invoke<DesktopStatus>("desktop_status");
  return status.remote_target ?? "";
}

/**
 * The pairing request that waits on this machine's engine, as one line with
 * the client's name, the code, the access it gets and the time left; null
 * when no client asks.
 */
export async function pairingPrompt(): Promise<string | null> {
  const { pairing } = await invoke<DesktopStatus>("desktop_status");
  if (!pairing) return null;
  return `“${pairing.name}” asks to pair with ${pairing.access}. Code ${pairing.code}, ${pairing.expires_in_secs} s left.`;
}

/**
 * Opens an engine link: the local engine when `address` is empty, else the
 * remote engine at `address`, paired with `pin` (the engine's pairing code)
 * when it is not empty. Events always come asynchronously, in order.
 */
export function desktopTransport(
  address: string,
  pin: string,
  events: TransportEvents,
): Transport {
  let link: number | null = null;
  /** The open generation; 0 while not open. */
  let generation = 0;
  let ended = false;
  let waiting: Uint8Array[] = [];
  let waitingBytes = 0;
  let sending = false;

  const emit = (event: () => void) => {
    try {
      event();
    } catch (error) {
      console.error("Engine link event failed", error);
    }
  };

  const drop = () => {
    generation = 0;
    waiting = [];
    waitingBytes = 0;
  };

  const release = () => {
    if (link !== null) void invoke("link_close", { link }).catch(() => undefined);
  };

  const end = (message: string) => {
    if (ended) return;
    ended = true;
    drop();
    release();
    emit(() => events.closed(message, false));
  };

  const read = (bytes: Uint8Array) => {
    const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    let at = 0;
    while (!ended && at + RECORD_HEADER <= bytes.length) {
      const kind = bytes[at];
      const length = view.getUint32(at + 1);
      at += RECORD_HEADER;
      const payload = bytes.slice(at, at + length);
      at += length;
      if (kind === FRAME) {
        if (generation !== 0) emit(() => events.frame(payload));
      } else if (kind === OPEN) {
        drop();
        generation = new DataView(payload.buffer).getUint32(0);
        emit(() => events.open());
      } else if (kind === CLOSED) {
        const message = new TextDecoder().decode(payload.subarray(1));
        if (payload[0] === 1) {
          drop();
          emit(() => events.closed(message, true));
        } else {
          end(message);
        }
      }
    }
  };

  const poll = async (id: number) => {
    while (!ended) {
      let batch: ArrayBuffer | number[];
      try {
        batch = await invoke<ArrayBuffer | number[]>("link_poll", { link: id });
      } catch (error) {
        end(errorText(error));
        return;
      }
      if (ended) return;
      read(batch instanceof ArrayBuffer ? new Uint8Array(batch) : Uint8Array.from(batch));
    }
  };

  /** Sends what waits, one IPC call at a time, so the order holds. */
  const flush = async (id: number) => {
    sending = true;
    while (!ended && generation !== 0 && waiting.length > 0) {
      const frames = waiting;
      const sent = generation;
      waiting = [];
      waitingBytes = 0;
      const batch = new Uint8Array(frames.reduce((size, frame) => size + 4 + frame.length, 0));
      const view = new DataView(batch.buffer);
      let at = 0;
      for (const frame of frames) {
        view.setUint32(at, frame.length);
        batch.set(frame, at + 4);
        at += 4 + frame.length;
      }
      let taken = 0;
      try {
        taken = await invoke<number>("link_send", batch, {
          headers: { "Lambda-Link": String(id), "Lambda-Generation": String(sent) },
        });
      } catch (error) {
        console.warn("Engine link send failed", error);
      }
      if (taken < frames.length && generation === sent) {
        end("The engine did not accept the full command batch. Reconnect to check the mix.");
      }
    }
    sending = false;
  };

  invoke<number>("link_open", { address, code: pin }).then(
    (id) => {
      link = id;
      if (ended) release();
      else void poll(id);
    },
    (error: unknown) => end(errorText(error)),
  );

  return {
    send(bytes) {
      if (ended || link === null || generation === 0) return false;
      if (waiting.length >= MAX_WAITING_FRAMES || waitingBytes + bytes.length > MAX_WAITING_BYTES) {
        return false;
      }
      waiting.push(bytes.slice());
      waitingBytes += bytes.length;
      if (!sending) void flush(link);
      return true;
    },
    close() {
      if (ended) return;
      ended = true;
      drop();
      release();
    },
  };
}
