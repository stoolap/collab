import type { AttachmentAccess } from "./live";

export const projectFolderRole = "collab.project-folder";
export const projectFolderNode = "dock.line.bar.extras.folder";
const object = (value: unknown): value is Record<string, unknown> => !!value && typeof value === "object" && !Array.isArray(value);

const messages: Record<string, string> = {
  path: "This project path is not valid.",
  outside: "This path points outside the project.",
  unavailable: "Not found or not readable.",
  binary: "This file is not UTF-8 text.",
  type: "This file is not a supported image.",
  size: "This file is too large to preview.",
  forbidden: "This tab no longer has access to project files.",
};

export function projectFiles(access: AttachmentAccess) {
  async function request(endpoint: string, path: string, signal: AbortSignal) {
    const result = await fetch(endpoint, { method: "POST", mode: "same-origin", redirect: "error", cache: "no-store", signal,
      headers: { "Content-Type": "application/json", "X-Collab-Files": access.token }, body: JSON.stringify({ path }) });
    if (!result.ok) {
      const detail: unknown = await result.json().catch(() => undefined);
      const code = object(detail) && typeof detail.error === "string" ? detail.error : "";
      throw new Error(Object.hasOwn(messages, code) ? messages[code] : "Could not read from the project.");
    }
    return result;
  }
  return {
    async list(path: string, signal: AbortSignal) {
      return listing(await (await request("/files", path, signal)).json());
    },
    async read(path: string, signal: AbortSignal) {
      const bytes = await bounded(await request("/file", path, signal), access.max_bytes);
      return new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes);
    },
    async image(path: string, signal: AbortSignal) {
      return bounded(await request("/image-preview", path, signal), 2 << 20);
    },
  };
}

async function bounded(result: Response, limit: number) {
  const header = result.headers.get("Content-Length");
  const size = header === null ? NaN : Number(header);
  if (!Number.isSafeInteger(size) || size < 0 || size > limit) throw new Error("Invalid file size.");
  const bytes = new Uint8Array(await result.arrayBuffer());
  if (bytes.byteLength !== size) throw new Error("Could not read the complete file.");
  return bytes;
}

function listing(value: unknown) {
  if (!object(value) || !Array.isArray(value.entries) || value.entries.length > 2000 || !count(value.more)) throw new Error("Invalid folder listing.");
  const entries = [];
  const names = new Set<string>();
  for (const entry of value.entries) {
    if (!object(entry) || typeof entry.name !== "string" || !entry.name || /[\/\0]/.test(entry.name) ||
      entry.name === "." || entry.name === ".." || names.has(entry.name) ||
      (entry.dir !== undefined && typeof entry.dir !== "boolean") || (entry.size !== undefined && !count(entry.size))) {
      throw new Error("Invalid folder entry.");
    }
    names.add(entry.name);
    entries.push({ name: entry.name, dir: entry.dir, size: entry.size });
  }
  return { entries, more: value.more };
}

function count(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
}
