import { readFileSync } from "node:fs";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import * as wasm from "@/wasm/console";
import { Console } from "@/screens/Console";
import { browserTransport, savedToken } from "./link";
import { Session } from "./session";
import type { TransportEvents } from "./transport";

const fixture = (name: string) => new Uint8Array(readFileSync("src/wasm/" + name));
wasm.initSync({ module: fixture("console_bg.wasm") });

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  localStorage.clear();
});

describe("Rust console", () => {
  it("round-trips the native protocol suite byte for byte in WebAssembly", () => {
    // The production wasm build omits this export.
    const { roundtrip } = wasm as typeof wasm & {
      roundtrip(bytes: Uint8Array, engine: boolean): Uint8Array;
    };
    for (const engine of [true, false]) {
      const bytes = fixture(engine ? "engines.cbor" : "clients.cbor");
      expect(roundtrip(bytes, engine)).toEqual(bytes);
    }
  });

  it("requires a snapshot, uses confirmed values and cancels drags on access loss or reconnect", () => {
    const session = new Session();
    let events!: TransportEvents;
    const send = vi.fn(() => true);
    session.connect(e => {
      events = e;
      return { send, close: vi.fn() };
    }, true);
    events.open();
    events.frame(fixture("hello.cbor"));
    expect(session.snapshot().mix).toBeUndefined();
    render(<Console session={session} target="" />);
    expect(screen.queryAllByRole("slider")).toHaveLength(0);
    act(() => events.frame(fixture("snapshot.cbor")));
    expect(screen.getByText("Live")).toBeTruthy();
    expect(screen.getByText("Audio unknown")).toBeTruthy();
    const fader = () => screen.getByRole("slider", { name: "Fader Kick" });
    expect(fader().getAttribute("aria-valuenow")).toBe("-5");
    fireEvent.keyDown(fader(), { key: "0" });
    expect(send).toHaveBeenCalledTimes(4); // Hello, snapshot, meter subscription, Set.
    act(() => events.frame(fixture("stale.cbor")));
    expect(screen.getByText(/show changed/)).toBeTruthy();
    expect(fader().getAttribute("aria-valuenow")).toBe("-5");
    const { generation, mix } = session.snapshot();
    const strip = mix!.strips[0];
    session.set(generation, strip.id, -1, false);
    act(() => events.frame(fixture("view.cbor")));
    expect(fader().getAttribute("aria-disabled")).toBe("true");
    expect(screen.queryByText("Save show")).toBeNull();
    act(() => events.closed("Lost", true));
    expect(screen.queryAllByRole("slider")).toHaveLength(0);
    act(() => events.open());
    session.set(generation, strip.id, 0);
    expect(send).toHaveBeenCalledTimes(5);
    act(() => session.disconnect());
    events.frame(fixture("snapshot.cbor"));
    expect(session.snapshot().mode).toBe("disconnected");
  });

  it("discards held gestures on show replacement and blocks control during a host fault", () => {
    const session = new Session();
    let events!: TransportEvents;
    const send = vi.fn(() => true);
    session.connect(e => {
      events = e;
      return { send, close: vi.fn() };
    }, true);
    events.open();
    events.frame(fixture("hello.cbor"));
    events.frame(fixture("snapshot.cbor"));
    const previous = session.snapshot();
    const id = previous.mix!.strips[0].id;
    session.set(previous.generation, id, 0, false);
    events.frame(fixture("replace.cbor"));
    expect(session.snapshot().mix?.strips[0].db).toBe(-6);
    const calls = send.mock.calls.length;
    session.set(previous.generation, id, 0);
    expect(send).toHaveBeenCalledTimes(calls);
    events.frame(fixture("fault.cbor"));
    expect(session.snapshot().notice).toContain("Engine fault");
    expect(session.snapshot().mix).toBeUndefined();
    session.disconnect();
  });

  it("keeps Main visible and targets the correct strip across a 64-input show at 1080p", () => {
    vi.stubGlobal("innerWidth", 1920);
    vi.stubGlobal("innerHeight", 1080);
    const session = new Session();
    session.open(fixture("bank.cbor"));
    render(<Console session={session} target="" />);
    const main = screen.getByText("MAIN").closest("article");
    expect(screen.getAllByRole("slider")).toHaveLength(13);
    for (let i = 0; i < 5; i++) fireEvent.click(screen.getByRole("button", { name: "Next" }));
    expect(screen.getByText("MAIN").closest("article")).toBe(main);
    fireEvent.click(screen.getByRole("button", { name: "Mute Input 64" }));
    const mix = session.snapshot().mix!;
    expect(mix.strips[63].mute).toBe(true);
    expect(mix.strips[62].mute).toBe(false);
    expect(mix.strips.find(s => s.id === mix.main)?.mute).toBe(false);
  });

  it("opens a complete document offline, preserves it on failure and exports edits", () => {
    const session = new Session();
    const bytes = fixture("show.cbor");
    session.open(bytes);
    expect(session.document()).toEqual(bytes);
    const { generation, mix } = session.snapshot();
    session.set(generation, mix!.strips[0].id, -Infinity);
    session.open(Uint8Array.of(1));
    expect(session.snapshot().mode).toBe("offline");
    const copy = new Session();
    copy.open(session.document());
    expect(copy.snapshot().mix?.strips[0].db).toBeNull();
    expect(copy.snapshot().mix?.strips.slice(1)).toEqual(mix!.strips.slice(1));
  });
});

class Socket {
  static OPEN = 1;
  static all: Socket[] = [];
  readyState = 1;
  bufferedAmount = 0;
  send = vi.fn();
  close = vi.fn();
  onopen?: () => void;
  onmessage?: (event: { data: ArrayBuffer }) => void;
  constructor(readonly url: string) { Socket.all.push(this); }
  receive(...bytes: number[]) { this.onmessage?.({ data: Uint8Array.of(...bytes).buffer }); }
}

it("pairs on the serving origin, detects a silent link and reconnects with the saved token", () => {
  vi.useFakeTimers();
  vi.stubGlobal("WebSocket", Socket);
  const events = { open: vi.fn(), frame: vi.fn(), closed: vi.fn() };
  const link = browserTransport("012345", events);
  const socket = Socket.all[0];
  expect(socket.url).toBe("wss://" + location.host + "/pair");
  socket.onopen?.();
  socket.receive(0x82, 4, 0x19, 1, 44);
  expect(socket.send.mock.lastCall?.[0]).toEqual(Uint8Array.of(0x82, 1, 0x66, 48,49,50,51,52,53));
  const token = new Uint8Array(32).fill(0x77);
  socket.receive(0x83, 2, 0x58, 32, ...token, 0x58, 32, ...new Uint8Array(32));
  expect(savedToken()).toEqual(token);
  expect(events.open).toHaveBeenCalledWith(token);
  vi.advanceTimersByTime(6500);
  expect(events.closed).toHaveBeenCalledWith("Engine timed out", true);
  const second = Socket.all[1];
  expect(second.url).toBe("wss://" + location.host + "/control");
  second.onopen?.();
  socket.receive(1);
  expect(events.frame).not.toHaveBeenCalled();
  link.close();
  vi.advanceTimersByTime(10000);
  expect(Socket.all).toHaveLength(2);
});
