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
  const request = { method: "POST", mode: "same-origin", redirect: "error", cache: "no-store", signal,
    headers: { "Content-Type": "application/json", "X-Collab-Files": access.token } };
  expect(fetch.mock.calls).toEqual([["/files", { ...request, body: '{"path":""}' }], ["/file", { ...request, body: '{"path":"empty"}' }]]);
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
