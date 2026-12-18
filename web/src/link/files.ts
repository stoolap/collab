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

// A save's refusals; `changed` is not an error but a question (SaveConflict).
const saveMessages: Record<string, string> = {
  readonly: "This file is read-only.",
  size: "This file is too large to save.",
  unavailable: "This file was moved or deleted.",
  outside: messages.outside,
  forbidden: messages.forbidden,
};

/** The file on disk is not the version the tab edited: `version` is the one on disk now. */
export class SaveConflict extends Error {
  constructor(readonly version: string) { super("This file changed on disk."); }
}

const versionPattern = /^[0-9a-f]{64}$/;

export function projectFiles(access: AttachmentAccess) {
  async function post(endpoint: string, body: unknown, signal?: AbortSignal) {
    return fetch(endpoint, { method: "POST", mode: "same-origin", redirect: "error", cache: "no-store", signal,
      headers: { "Content-Type": "application/json", "X-Collab-Files": access.token }, body: JSON.stringify(body) });
  }
  // A body cut off by the connection throws (a TypeError); only a body that is not JSON reads as no detail.
  const reply = async (result: Response) => {
    const body = await result.text();
    let detail: unknown;
    try { detail = JSON.parse(body); } catch { detail = undefined; }
    return object(detail) ? detail : {};
  };
  async function request(endpoint: string, path: string, signal: AbortSignal) {
    const result = await post(endpoint, { path }, signal);
    if (!result.ok) {
      const code = (await reply(result)).error;
      throw new Error(typeof code === "string" && Object.hasOwn(messages, code) ? messages[code] : "Could not read from the project.");
    }
    return result;
  }
  async function file(path: string, signal: AbortSignal) {
    const result = await request("/file", path, signal);
    const version = result.headers.get("X-Collab-Version");
    const bytes = await bounded(result, access.max_bytes);
    return { text: new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes), version };
  }
  return {
    async list(path: string, signal: AbortSignal) {
      return listing(await (await request("/files", path, signal)).json());
    },
    async read(path: string, signal: AbortSignal) {
      return (await file(path, signal)).text;
    },
    /** The text and, when the server supports saving, the version a save names. */
    async load(path: string, signal: AbortSignal) {
      const { text, version } = await file(path, signal);
      if (version !== null && !versionPattern.test(version)) throw new Error("Could not read from the project.");
      return { text, version: version ?? undefined };
    },
    /** Writes `text` over the file when it is still at `base`; the new version. */
    async save(path: string, base: string, text: string) {
      const result = await post("/file-save", { path, base, text });
      const detail = await reply(result);
      if (result.ok && typeof detail.version === "string" && versionPattern.test(detail.version)) return detail.version;
      if (result.status === 409 && detail.error === "changed" && typeof detail.version === "string" && versionPattern.test(detail.version)) {
        throw new SaveConflict(detail.version);
      }
      const code = detail.error;
      throw new Error(typeof code === "string" && Object.hasOwn(saveMessages, code) ? saveMessages[code] : "Could not save the file.");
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
