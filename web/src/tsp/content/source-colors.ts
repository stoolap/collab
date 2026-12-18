import type { TokenColor } from "./line-lexer";

export type SourceLanguage = "markup" | "css" | "toml" | "yaml" | "docker";

export function sourceLanguage(path: string): SourceLanguage | undefined {
  const name = (path.split("/").at(-1) ?? "").toLowerCase();
  if (/^(?:dockerfile|containerfile)(?:\..+)?$/.test(name)) return "docker";
  switch (name.slice(name.lastIndexOf("."))) {
    case ".htm": case ".html": return "markup";
    case ".css": return "css";
    case ".toml": return "toml";
    case ".yml": case ".yaml": return "yaml";
  }
}

export const tokenColors = ["comment", "keyword", "function", "number", "constant", "string", "type"] as const satisfies readonly TokenColor[];

// Bound full-document parsing; on the markup fixture, 128 KiB took 37 ms and 256 KiB took 88 ms.
export const sourceColorLimit = 128 * 1024;
export type SourceColors = { rows: Int32Array<ArrayBuffer>; spans: Int32Array<ArrayBuffer> };
export type ColorRequest = { id: number; language: SourceLanguage; source: string };
export type ColorReply = { id: number } & (SourceColors | { reason: "limit" | "unsupported" | "error" });
