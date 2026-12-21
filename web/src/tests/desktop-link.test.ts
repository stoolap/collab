import { readFileSync } from "node:fs";
import { afterEach, expect, test, vi } from "vitest";
import { liveLink } from "../link/live";

const ipc = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ Channel: class {}, invoke: ipc.invoke }));

const fixture = () => {
  vi.useFakeTimers();
  vi.stubGlobal("window", { __TAURI_INTERNALS__: {} });
  vi.stubGlobal("document", { hidden: false });
  vi.stubGlobal("requestAnimationFrame", (callback: () => void) => setTimeout(callback, 16));
  vi.stubGlobal("cancelAnimationFrame", clearTimeout);
  const channels: { onmessage(bytes: ArrayBuffer): void }[] = [];
  ipc.invoke.mockImplementation(async (name: string, args) => name === "terminal_connect" ? channels.push(args.channel) : undefined);
  const events = { status: vi.fn(), open: vi.fn(), bytes: vi.fn(), closed: vi.fn(), key: vi.fn(), reload: vi.fn() };
  const link = liveLink(new URL("ws://localhost/live"), null, events);
  link.connect();
  return { link, channels, events };
};

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  ipc.invoke.mockReset();
});

test("a recorded scene keeps every frame and batches its delivery count, not its bytes", async () => {
  const { link, events, channels } = fixture();
  await vi.dynamicImportSettled();
  await vi.advanceTimersByTimeAsync(0);
  const frames = readFileSync(new URL("../../fixtures/recorded-changes.jsonl", import.meta.url), "utf8").trim().split("\n").map(line => {
    const { verb, body } = JSON.parse(line);
    return new TextEncoder().encode(`\x1b_tsp;${verb};${JSON.stringify(body)}\x1b\\`);
  });
  for (const frame of frames) channels[0].onmessage(frame.buffer);
  expect(events.bytes.mock.calls).toEqual(frames.map(frame => [frame]));
  expect(ipc.invoke.mock.calls.filter(([name]) => name === "terminal_ack")).toEqual([]);
  await vi.advanceTimersByTimeAsync(16);
  expect(ipc.invoke.mock.calls.filter(([name]) => name === "terminal_ack")).toEqual([["terminal_ack", { id: 1, count: frames.length }]]);
  expect(events.open).toHaveBeenCalledOnce();
  expect(events.key).not.toHaveBeenCalled();
  link.dispose();
});

test("input stays raw and ordered; an expired channel reconnects without reloading", async () => {
  const { link, events, channels } = fixture();
  await vi.dynamicImportSettled();
  await vi.advanceTimersByTimeAsync(0);
  let resume!: () => void;
  ipc.invoke.mockImplementationOnce(() => new Promise<void>(resolve => { resume = resolve; }));
  const one = Uint8Array.of(0, 255), two = Uint8Array.of(27, 95);
  link.send(one);
  link.send(two);
  const writes = () => ipc.invoke.mock.calls.filter(([name]) => name === "terminal_input");
  const opts = { headers: { "collab-terminal": "1" } };
  expect(writes()).toEqual([["terminal_input", one, opts]]);
  resume();
  await vi.advanceTimersByTimeAsync(0);
  expect(writes()).toEqual([["terminal_input", one, opts], ["terminal_input", two, opts]]);
  ipc.invoke.mockRejectedValueOnce("Desktop terminal is closed");
  channels[0].onmessage(one.buffer);
  await vi.advanceTimersByTimeAsync(16 + 250);
  expect(events.closed).toHaveBeenCalledOnce();
  expect(events.open).toHaveBeenCalledTimes(2);
  expect(events.reload).not.toHaveBeenCalled();
  channels[0].onmessage(two.buffer);
  channels[1].onmessage(two.buffer);
  expect(events.bytes.mock.calls).toEqual([[one], [two]]);
  link.dispose();
});
