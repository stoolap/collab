import { afterEach, expect, test, vi } from "vitest";
import { projectFiles } from "../link/files";
import { readImagePreview } from "../link/image-preview";
import { brokenReply, readProblem, saveProblem } from "../tsp/kinds/file-notice";

afterEach(() => vi.unstubAllGlobals());

const access = { token: "a".repeat(64), max_bytes: 1 << 20 };

test("project listing and an empty file use the project grant and pass through cancellation", async () => {
  const fetch = vi.fn().mockResolvedValueOnce(Response.json({ entries: [{ name: "src", dir: true }, { name: "empty", size: 0 }], more: 3 }))
    .mockResolvedValueOnce(new Response("", { headers: { "Content-Length": "0" } }));
  vi.stubGlobal("fetch", fetch);
  const { list, read } = projectFiles(access);
  const { signal } = new AbortController();
  const result = await list("", signal);
  expect(result.entries.map(entry => [entry.name, entry.dir, entry.size])).toEqual([["src", true, undefined], ["empty", undefined, 0]]);
  expect(result.more).toBe(3);
  expect(await read("empty", signal)).toBe("");
  const request = { method: "POST", mode: "same-origin", redirect: "error", referrerPolicy: "strict-origin", cache: "no-store", signal,
    headers: { "Content-Type": "application/json", "X-Collab-Files": access.token } };
  expect(fetch.mock.calls).toEqual([["/files", { ...request, body: '{"path":""}' }], ["/file", { ...request, body: '{"path":"empty"}' }]]);
});

test("a successful reply from an older server opens the file without a save version", async () => {
  const fetch = vi.fn().mockResolvedValueOnce(new Response("one\r\n", { headers: { "Content-Length": "5" } }));
  vi.stubGlobal("fetch", fetch);
  const { signal } = new AbortController();
  expect(await projectFiles(access).load("a.md", signal)).toEqual({ text: "one\r\n", version: undefined });
  expect(fetch).toHaveBeenCalledExactlyOnceWith("/file", expect.objectContaining({ signal }));
});

test("a save names the version it edits and tells a changed file from a refusal", async () => {
  const [base, disk, saved] = ["a", "b", "c"].map(c => c.repeat(64));
  const fetch = vi.fn()
    .mockResolvedValueOnce(new Response("one\r\n", { headers: { "Content-Length": "5", "X-Collab-Version": base } }))
    .mockResolvedValueOnce(Response.json({ version: saved }))
    .mockResolvedValueOnce(Response.json({ error: "changed", version: disk }, { status: 409 }))
    .mockResolvedValueOnce(Response.json({ error: "readonly" }, { status: 403 }))
    .mockResolvedValueOnce(Response.json({ error: "unavailable" }, { status: 404 }))
    .mockResolvedValueOnce(Response.json({ error: "binary" }, { status: 415 }))
    .mockResolvedValueOnce(Response.json({ error: "write" }, { status: 500 }))
    .mockResolvedValueOnce(new Response("x", { headers: { "Content-Length": "1", "X-Collab-Version": "nope" } }));
  vi.stubGlobal("fetch", fetch);
  const files = projectFiles(access);
  const { signal } = new AbortController();
  expect(await files.load("a.md", signal)).toEqual({ text: "one\r\n", version: base });
  expect(await files.save("a.md", base, "two\r\n")).toBe(saved);
  expect(fetch.mock.calls[1]).toEqual(["/file-save", expect.objectContaining({ body: JSON.stringify({ path: "a.md", base, text: "two\r\n" }) })]);
  await expect(files.save("a.md", base, "x")).rejects.toMatchObject({ version: disk, message: "This file changed on disk." });
  const refused = (next: string) => ({ message: "This file was not saved", next });
  await expect(files.save("a.md", base, "x")).rejects.toMatchObject(refused("It is read-only. Copy your changes, or allow writing to it."));
  await expect(files.save("a.md", base, "x")).rejects.toMatchObject(refused("It was moved or deleted. Copy your changes."));
  await expect(files.save("a.md", base, "x\0")).rejects.toMatchObject(refused("It holds a NUL character. Remove it, then save again."));
  await expect(files.save("a.md", base, "x")).rejects.toMatchObject(refused("Writing to the disk failed. Check its free space, then save again."));
  await expect(files.load("a.md", signal)).rejects.toThrow("Could not read from the project.");});

test("a save whose reply is cut off after its head fails as a broken connection, not as a refusal", async () => {
  const cut = new ReadableStream({ start(stream) { stream.enqueue(new TextEncoder().encode('{"vers')); stream.error(new TypeError("network error")); } });
  const fetch = vi.fn().mockResolvedValueOnce(new Response(cut, { headers: { "Content-Type": "application/json" } }));
  vi.stubGlobal("fetch", fetch);
  const error = await projectFiles(access).save("a.md", "a".repeat(64), "x").catch((error: unknown) => error);
  // The viewer reads the file again after this error: the save may have reached the disk.
  expect(brokenReply(error)).toBe("incomplete reply");
  expect(saveProblem(error)).toEqual({ title: "This file was not saved", next: "Check the connection, then save again.", detail: "file save · incomplete reply" });
  expect(fetch).toHaveBeenCalledTimes(1);
});

test("an image outside the project window names the server's refusal", async () => {
  for (const [code, status, problem] of [
    ["forbidden", 403, { title: "This tab no longer has access to project files", next: "Reload the page." }],
    ["unavailable", 404, { title: "Not found or not readable", next: "Check that it exists and that you may read it, then open it again." }],
    ["size", 413, { title: "This file is too large to preview", next: "Open it in another program." }],
    ["type", 415, { title: "This file is not a supported image", next: "Open it in another program." }],
    ["other", 500, { title: "Could not read this image", next: "Check the connection, then open it again.", detail: "image read · unrecognized reply" }],
  ] as const) {
    vi.stubGlobal("fetch", vi.fn().mockResolvedValueOnce(Response.json({ error: code }, { status })));
    const error = await readImagePreview(access, "/tmp/a.png", new AbortController().signal).catch((error: unknown) => error);
    expect(readProblem(error, "image")).toEqual(problem);
  }
});

test("a failed read shows fixed words, never the browser's or the server's", async () => {
  const general = (detail: string) => ({ title: "Could not read this file", next: "Check the connection, then open it again.", detail: `file read · ${detail}` });
  const cut = () => new ReadableStream({ start(stream) { stream.enqueue(new Uint8Array([120])); stream.error(new TypeError("network error")); } });
  const text = (body: BodyInit, length: number) => new Response(body, { headers: { "Content-Length": String(length) } });
  for (const [answer, problem] of [
    [Promise.reject(new TypeError("Failed to fetch")), general("no reply")],
    [text(cut(), 5), general("incomplete reply")],
    [text("x", 5), general("incomplete reply")],
    [text("x", -1), general("unrecognized reply")],
    [Response.json({ error: "Traceback: /srv/app.py" }, { status: 500 }), general("unrecognized reply")],
    [new Response("<html>Bad gateway</html>", { status: 502 }), general("unrecognized reply")],
    [text(new Uint8Array([0xff]), 1), { title: "This file is not UTF-8 text", next: "Open it in another program." }],
    [Response.json({ error: "forbidden" }, { status: 403 }), { title: "This tab no longer has access to project files", next: "Reload the page." }],
  ] as const) {
    vi.stubGlobal("fetch", vi.fn().mockReturnValueOnce(answer));
    const error = await projectFiles(access).load("a.md", new AbortController().signal).catch((error: unknown) => error);
    expect(readProblem(error, "file")).toEqual(problem);
  }
});

test("a project image does not fall back to unrestricted image access", async () => {
  const fetch = vi.fn().mockResolvedValue(Response.json({ error: "outside" }, { status: 403 }));
  vi.stubGlobal("fetch", fetch);
  const { signal } = new AbortController();
  await expect(projectFiles(access).image("linked.png", signal)).rejects.toThrow("outside the project");
  expect(fetch).toHaveBeenCalledExactlyOnceWith("/image-preview", expect.objectContaining({
    signal, headers: { "Content-Type": "application/json", "X-Collab-Files": access.token }, body: '{"path":"linked.png"}',
  }));
});
