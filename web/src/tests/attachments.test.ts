import { afterEach, expect, test, vi } from "vitest";
import { Attachments } from "../pages/attachments";

vi.mock("../pages/attachment-worker?worker", () => ({ default: class {
  onmessage?: (event: { data: { image: Blob } }) => void;
  postMessage({ file }: { file: File }) { queueMicrotask(() => this.onmessage?.({ data: { image: file } })); }
  terminate() { this.onmessage = undefined; }
} }));

afterEach(() => vi.unstubAllGlobals());

const file = new File(["fixture"], "fixture.png", { type: "image/png" });

test("an upload blocks only its field's send and cannot insert into a replacement editor", async () => {
  const notices = vi.fn();
  let release!: (response: { ok: boolean; json(): Promise<{ path: string }> }) => void;
  const fetch = vi.fn(() => new Promise(resolve => { release = resolve; }));
  vi.stubGlobal("fetch", fetch);
  const images = new Attachments({ token: "fixture", max_bytes: 1024 }, notices);
  const insert = vi.fn(() => true);
  let current = true;
  const done = images.add("reply", [file], () => current, insert);
  await vi.waitFor(() => expect(fetch).toHaveBeenCalledTimes(1));
  expect(images.wait("main")).toBe(false);
  expect(images.wait("reply")).toBe(true);
  expect(notices).toHaveBeenLastCalledWith("Wait for the image to finish uploading, then send again.");
  current = false;
  release({ ok: true, json: async () => ({ path: "/private/image-a.png" }) });
  await done;
  expect(insert).not.toHaveBeenCalled();
  expect(notices).toHaveBeenLastCalledWith("Image attachment canceled because the editor changed.");
  expect(images.pending("reply")).toBe(false);
});

test("cancellation aborts a running POST and permits a new batch", async () => {
  const notices = vi.fn();
  const fetch = vi.fn((_url: string, { signal }: { signal: AbortSignal }) => new Promise((_resolve, reject) => {
    signal.addEventListener("abort", () => reject(signal.reason), { once: true });
  }));
  vi.stubGlobal("fetch", fetch);
  const images = new Attachments({ token: "fixture", max_bytes: 1024 }, notices);
  const insert = vi.fn(() => true);
  const done = images.add("main", [file], () => true, insert);
  await vi.waitFor(() => expect(fetch).toHaveBeenCalledTimes(1));
  expect(images.cancel("Stopped")).toBe(true);
  expect(fetch.mock.calls[0]?.[1].signal.aborted).toBe(true);
  await done;
  expect(insert).not.toHaveBeenCalled();
  expect(notices).toHaveBeenCalledExactlyOnceWith("Stopped");
  expect(images.pending("main")).toBe(false);

  const next = images.add("main", [file], () => true, insert);
  expect(images.pending("main")).toBe(true);
  expect(images.cancel()).toBe(true);
  await next;
  expect(fetch).toHaveBeenCalledTimes(1);
});

test("a completed upload that cannot enter the draft reports it instead of silently succeeding", async () => {
  vi.stubGlobal("fetch", vi.fn(async () => ({ ok: true, json: async () => ({ path: "/private/image-a.png" }) })));
  const notices = vi.fn();
  const images = new Attachments({ token: "fixture", max_bytes: 1024 }, notices);
  vi.useFakeTimers({ toFake: ["setTimeout", "Date"] });
  try {
    const done = images.add("main", [file], () => true, () => false);
    await vi.advanceTimersByTimeAsync(5100);
    await done;
  } finally {
    vi.useRealTimers();
  }
  expect(notices).toHaveBeenCalledExactlyOnceWith("fixture.png: Wait for your draft to update, then attach the image again.");
  expect(images.pending("main")).toBe(false);
});

test("the next image waits until the draft shows the previous one", async () => {
  vi.stubGlobal("fetch", vi.fn(async () => ({ ok: true, json: async () => ({ path: "/private/a/image.png" }) })));
  const notices = vi.fn();
  const images = new Attachments({ token: "fixture", max_bytes: 1024 }, notices);
  const progress = vi.fn(() => images.uploading());
  const unsubscribe = images.subscribe(progress);
  let shown = false;
  const insert = vi.fn(() => {
    if (!shown) return false;
    shown = false;
    return true;
  });
  const done = images.add("main", [file, file], () => true, insert);
  expect(images.uploading()).toEqual({ field: "main", name: "fixture.png", index: 1, total: 2 });
  await vi.waitFor(() => expect(insert).toHaveBeenCalled());
  shown = true;
  await vi.waitFor(() => expect(insert).toHaveReturnedWith(true));
  shown = true;
  await done;
  expect(insert.mock.results.filter(result => result.value === true)).toHaveLength(2);
  expect(progress.mock.results.map(result => result.value?.index)).toEqual([1, 2, undefined]);
  unsubscribe();
  expect(notices).not.toHaveBeenCalled();
});
