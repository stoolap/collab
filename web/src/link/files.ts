import type { AttachmentAccess } from "./live";
import { filePost } from "./local-post";
import { IncompleteReply, object, readRefusals, readReply, Refusal, replyDetail, whole } from "./refusal";

export const projectFolderRole = "collab.project-folder";
export const projectFolderNode = "dock.line.bar.extras.folder";

// A save's refusals; `changed` is not an error but a question (SaveConflict).
const saveRefusals: Record<string, string> = {
  readonly: "It is read-only. Copy your changes, or allow writing to it.",
  size: "It is too large to save. Make it smaller, or copy your changes.",
  unavailable: "It was moved or deleted. Copy your changes.",
  outside: "It is outside the project. Copy your changes.",
  forbidden: "This tab no longer has access to project files. Copy your changes, then reload the page.",
  binary: "It holds a NUL character. Remove it, then save again.",
  write: "Writing to the disk failed. Check its free space, then save again.",
};

/** The file on disk is not the version the tab edited: `version` is the one on disk now. */
export class SaveConflict extends Error {
  constructor(readonly version: string) { super("This file changed on disk."); }
}

const versionPattern = /^[0-9a-f]{64}$/;

export function projectFiles(access: AttachmentAccess) {
  async function post(endpoint: string, body: unknown, signal?: AbortSignal) {
    return filePost(access, endpoint, { cache: "no-store", signal,
      headers: { "Content-Type": "application/json", "X-Collab-Files": access.token }, body: JSON.stringify(body) });
  }
  const request = async (endpoint: string, path: string, signal: AbortSignal) => readReply(await post(endpoint, { path }, signal));
  async function file(path: string, signal: AbortSignal) {
    const result = await request("/file", path, signal);
    const version = result.headers.get("X-Collab-Version");
    const bytes = await bounded(result, access.max_bytes);
    try { return { text: new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes), version }; }
    catch { throw new Refusal(...readRefusals.binary); }
  }
  return {
    async list(path: string, signal: AbortSignal) {
      return listing(await replyDetail(await request("/files", path, signal)));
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
      const detail = await replyDetail(result);
      if (result.ok && typeof detail.version === "string" && versionPattern.test(detail.version)) return detail.version;
      if (result.status === 409 && detail.error === "changed" && typeof detail.version === "string" && versionPattern.test(detail.version)) {
        throw new SaveConflict(detail.version);
      }
      const code = detail.error;
      if (typeof code === "string" && Object.hasOwn(saveRefusals, code)) throw new Refusal("This file was not saved", saveRefusals[code]);
      throw new Error("Could not save the file.");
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
  const bytes = new Uint8Array(await whole(result.arrayBuffer()));
  if (bytes.byteLength !== size) throw new IncompleteReply("Could not read the complete file.");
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
