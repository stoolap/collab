import { readFileSync } from "node:fs";
import { afterEach, expect, test, vi, type Mock } from "vitest";
import { LiveLink, liveLink, type LiveEvents } from "../link/live";
import { projectFiles } from "../link/files";

const ipc = vi.hoisted(() => ({ invoke: vi.fn(), convertFileSrc: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ Channel: class {}, ...ipc }));

const fixture = (files?: { text: number; image: number }, search = "") => {
  vi.useFakeTimers();
  vi.stubGlobal("window", { __TAURI_INTERNALS__: {}, location: { protocol: "tauri:", host: "localhost", search } });
  vi.stubGlobal("document", { hidden: false, addEventListener: vi.fn() });
  vi.stubGlobal("requestAnimationFrame", (callback: () => void) => setTimeout(callback, 16));
  vi.stubGlobal("cancelAnimationFrame", clearTimeout);
  const channels: { onmessage(bytes: ArrayBuffer): void }[] = [];
  ipc.invoke.mockImplementation(async (name: string, args) => name === "terminal_connect" ? { id: channels.push(args.channel), files } : undefined);
  const events = { status: vi.fn(), open: vi.fn(), bytes: vi.fn(), closed: vi.fn(), key: vi.fn(), reload: vi.fn(), attachmentStopped: vi.fn() };
  const link = liveLink(new URL("ws://localhost/live"), null, events);
  link.connect();
  return { link, channels, events };
};

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  ipc.invoke.mockReset();
  ipc.convertFileSrc.mockReset();
});

test.each([
  ["tauri://localhost/live.html", false],
  ["http://tauri.localhost/live.html", false],
  ["https://tauri.localhost/live.html", false],
  ["http://127.0.0.1:48123/", true],
  ["http://localhost:48123/", true],
  ["https://collab.example:8443/", true],
])("in a desktop window, %s uses the group's socket: %s", (page, socket) => {
  const { protocol, host } = new URL(page);
  vi.stubGlobal("window", { __TAURI_INTERNALS__: {}, location: { protocol, host } });
  expect(liveLink(new URL("ws://localhost/live"), null, {} as LiveEvents) instanceof LiveLink).toBe(socket);
});

test("the replacement page sends its generation only when it connects", async () => {
  const { link } = fixture(undefined, "?generation=3");
  await vi.dynamicImportSettled();
  expect(ipc.invoke).toHaveBeenCalledWith("terminal_connect", expect.objectContaining({ generation: "3" }));
  link.dispose();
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

test("a hidden page confirms its frames without an animation frame", async () => {
  const { link, events, channels } = fixture();
  await vi.dynamicImportSettled();
  await vi.advanceTimersByTimeAsync(0);
  vi.stubGlobal("requestAnimationFrame", () => 1);
  const page = document as unknown as { hidden: boolean; addEventListener: Mock };
  const acks = () => ipc.invoke.mock.calls.filter(([name]) => name === "terminal_ack").map(([, { count }]) => count);
  channels[0].onmessage(Uint8Array.of(1).buffer);
  expect(acks()).toEqual([]);
  page.hidden = true;
  for (const [type, listener] of page.addEventListener.mock.calls) if (type === "visibilitychange") listener();
  expect(acks()).toEqual([1]);
  await vi.advanceTimersByTimeAsync(0);
  channels[0].onmessage(Uint8Array.of(2).buffer);
  channels[0].onmessage(Uint8Array.of(3).buffer);
  await vi.advanceTimersByTimeAsync(0);
  expect(acks()).toEqual([1, 2, 3]);
  expect(events.closed).not.toHaveBeenCalled();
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

test("a desktop request to reload the page ends automatic reconnects", async () => {
  const { link, events, channels } = fixture();
  await vi.dynamicImportSettled();
  await vi.advanceTimersByTimeAsync(0);
  channels[0].onmessage(new ArrayBuffer(0));
  ipc.invoke.mockRejectedValueOnce("Reload project page");
  await vi.advanceTimersByTimeAsync(250);
  expect(events.status).toHaveBeenLastCalledWith("reload-page", "Could not reconnect to the project.");
  link.connect();
  await vi.advanceTimersByTimeAsync(10_000);
  expect(channels).toHaveLength(1);
  expect(ipc.invoke.mock.calls.filter(([name]) => name === "terminal_connect")).toHaveLength(2);
  link.dispose();
});

test.each(["collab-files://localhost", "http://collab-files.localhost"])("desktop file grants use %s and cancel only the current request", async origin => {
  ipc.convertFileSrc.mockReturnValue(origin + "/");
  const { link, events } = fixture({ text: 1024, image: 2048 });
  const fetch = vi.fn(async (_: string, options: RequestInit) => new Promise<Response>((_, reject) => {
    options.signal?.addEventListener("abort", () => reject(options.signal?.reason));
  }));
  vi.stubGlobal("fetch", fetch);
  await vi.dynamicImportSettled();
  await vi.advanceTimersByTimeAsync(0);
  const [attachment, image, files] = events.open.mock.calls[0];
  expect([attachment.max_bytes, image.max_bytes, files.max_bytes]).toEqual([2048, 2048, 1024]);
  const controller = new AbortController();
  const read = projectFiles(files).read("README", controller.signal);
  const [url, options] = fetch.mock.calls[0];
  expect(ipc.convertFileSrc).toHaveBeenCalledExactlyOnceWith("", "collab-files");
  expect(url).toBe(origin + "/file");
  expect(options.mode).toBe("cors");
  expect([...new Headers(options.headers)]).toContainEqual(["collab-terminal", "1"]);
  controller.abort();
  await expect(read).rejects.toMatchObject({ name: "AbortError" });
  expect(ipc.invoke).toHaveBeenCalledWith("file_cancel", { id: 1, path: "/file", sequence: 1 });
  ipc.invoke.mock.calls.find(([name]) => name === "terminal_connect")?.[1].attachmentStopped.onmessage(null);
  expect(events.attachmentStopped).toHaveBeenCalledOnce();
  link.dispose();
});
