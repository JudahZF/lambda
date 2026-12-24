import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { SystemBanners } from "@/components/console/TopBar";
import { encodeCbor, type CborValue } from "@/engine/cbor";
import { lambdaStore } from "@/engine/store";

class FakeSocket {
  static OPEN = 1;
  static last: FakeSocket;
  readyState = 1;
  binaryType = "";
  onopen: (() => void) | null = null;
  onmessage: ((e: { data: ArrayBuffer }) => void) | null = null;
  onclose: (() => void) | null = null;
  onerror: (() => void) | null = null;
  constructor() {
    FakeSocket.last = this;
  }
  send() {}
  close() {}
}

const map = (...entries: Array<[number, CborValue]>) => new Map<number, CborValue>(entries);
const receive = (message: CborValue) =>
  act(() => FakeSocket.last.onmessage?.({ data: encodeCbor(message).slice().buffer as ArrayBuffer }));
const capabilities = (used: number, budget = 933_333) =>
  receive([2, map([9, map([0, 1], [1, map([0, used], [1, budget])])])]);
const hostReport = (reasons: CborValue[], fault?: CborValue) =>
  receive([7, map([0, [0]], [2, reasons], ...(fault ? [[1, fault] as [number, CborValue]] : []))]);
const reason = (limit: number, needed: number) =>
  map([0, limit], [1, needed], [2, 933_333], [3, []]);
const warning = () => screen.queryByTestId("dsp-overload");

beforeEach(() => {
  vi.stubGlobal("WebSocket", FakeSocket);
  render(<SystemBanners />);
  act(() => lambdaStore.connectLiveEngine("engine:5190"));
  act(() => FakeSocket.last.onopen?.());
  receive([10, [0]]);
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  // Replaces the link, so no heartbeat or reconnect outlives the test.
  lambdaStore.connectLiveEngine("engine:5190");
  vi.unstubAllGlobals();
});

it("warns only while the running bound is over the budget", () => {
  expect(warning()).toBeNull();
  capabilities(933_333);
  expect(warning()).toBeNull();
  capabilities(1_200_000);
  expect(warning()?.textContent).toContain("needs 1.200 ms per block, budget 0.933 ms");
  expect(warning()?.textContent).toContain("Disable or remove inserts");
  receive([6, map()]);
  expect(warning()).toBeTruthy();
  capabilities(900_000);
  expect(warning()).toBeNull();
});

it("says that audio is silent when the budget refuses the show, though the running load is 0", () => {
  capabilities(0);
  hostReport([reason(1, 64)]);
  expect(warning()).toBeNull();
  hostReport([reason(1, 64), reason(0, 2_190_000)]);
  expect(warning()?.textContent).toContain("Audio is silent: the show needs 2.190 ms");
  hostReport([reason(0, 2 ** 64)]);
  expect(warning()?.textContent).toContain("Measure the DSP costs again");
  hostReport([]);
  expect(warning()).toBeNull();
});

it("drops the load of an engine that stopped, a new session and a lost connection", () => {
  capabilities(1_200_000);
  hostReport([], [1]);
  expect(warning()).toBeNull();
  capabilities(1_200_000);
  receive([0, map()]);
  expect(warning()).toBeNull();
  capabilities(1_200_000);
  expect(warning()).toBeTruthy();
  vi.useFakeTimers();
  act(() => FakeSocket.last.onclose?.());
  expect(warning()).toBeNull();
});

it("shows no operator notice to a Mix client", () => {
  capabilities(1_200_000);
  receive([10, [1, []]]);
  expect(warning()).toBeNull();
  receive([10, [2]]);
  expect(warning()).toBeTruthy();
});
