import { afterEach, expect, test, vi } from "vitest";
import { projectFiles } from "../link/files";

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
    .mockResolvedValueOnce(Response.json({ error: "write" }, { status: 500 }))
    .mockResolvedValueOnce(new Response("x", { headers: { "Content-Length": "1", "X-Collab-Version": "nope" } }));
  vi.stubGlobal("fetch", fetch);
  const files = projectFiles(access);
  const { signal } = new AbortController();
  expect(await files.load("a.md", signal)).toEqual({ text: "one\r\n", version: base });
  expect(await files.save("a.md", base, "two\r\n")).toBe(saved);
  expect(fetch.mock.calls[1]).toEqual(["/file-save", expect.objectContaining({ body: JSON.stringify({ path: "a.md", base, text: "two\r\n" }) })]);
  await expect(files.save("a.md", base, "x")).rejects.toMatchObject({ version: disk, message: "This file changed on disk." });
  await expect(files.save("a.md", base, "x")).rejects.toThrow("This file is read-only.");
  await expect(files.save("a.md", base, "x")).rejects.toThrow("This file was moved or deleted.");
  await expect(files.save("a.md", base, "x")).rejects.toThrow("Could not save the file.");
  await expect(files.load("a.md", signal)).rejects.toThrow("Could not read from the project.");
});

test("a save whose reply is cut off after its head fails as a broken connection, not as a refusal", async () => {
  const cut = new ReadableStream({ start(stream) { stream.enqueue(new TextEncoder().encode('{"vers')); stream.error(new TypeError("network error")); } });
  const fetch = vi.fn().mockResolvedValueOnce(new Response(cut, { headers: { "Content-Type": "application/json" } }));
  vi.stubGlobal("fetch", fetch);
  await expect(projectFiles(access).save("a.md", "a".repeat(64), "x")).rejects.toBeInstanceOf(TypeError);
  expect(fetch).toHaveBeenCalledTimes(1);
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
