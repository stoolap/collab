import type { TokenColor } from "./line-lexer";

export type SourceLanguage = "markup" | "css" | "toml" | "yaml" | "docker";

type FileType = { icon: string; language?: SourceLanguage };
const code = { icon: "file-code" }, text = { icon: "file-text" }, config = { icon: "file-cog" };
const image = { icon: "file-image" }, video = { icon: "file-play" }, audio = { icon: "file-music" };
const archive = { icon: "file-archive" }, shell = { icon: "file-terminal" }, lock = { icon: "file-lock" };
const markup: FileType = { icon: code.icon, language: "markup" };
const yaml: FileType = { icon: config.icon, language: "yaml" };
const docker: FileType = { icon: config.icon, language: "docker" };

const fileTypes: Partial<Record<string, FileType>> = {
  ".htm": markup, ".html": markup, ".css": { icon: code.icon, language: "css" },
  ".toml": { icon: config.icon, language: "toml" }, ".yaml": yaml, ".yml": yaml,
  ".c": code, ".cc": code, ".cpp": code, ".cs": code, ".go": code, ".h": code, ".hpp": code, ".java": code,
  ".js": code, ".jsx": code, ".mjs": code, ".cjs": code, ".kt": code, ".lua": code, ".php": code, ".py": code,
  ".rb": code, ".rs": code, ".sql": code, ".swift": code, ".ts": code, ".tsx": code, ".vue": code,
  ".md": text, ".markdown": text, ".txt": text, ".log": text, ".rst": text,
  ".json": config, ".jsonc": config, ".ini": config, ".conf": config, ".env": config, ".xml": config,
  ".avif": image, ".bmp": image, ".gif": image, ".ico": image, ".jpeg": image, ".jpg": image, ".png": image,
  ".svg": image, ".webp": image, ".tiff": image,
  ".avi": video, ".mkv": video, ".mov": video, ".mp4": video, ".webm": video,
  ".aac": audio, ".flac": audio, ".m4a": audio, ".mp3": audio, ".ogg": audio, ".wav": audio,
  ".7z": archive, ".bz2": archive, ".gz": archive, ".rar": archive, ".tar": archive, ".tgz": archive, ".xz": archive, ".zip": archive,
  ".bash": shell, ".fish": shell, ".sh": shell, ".zsh": shell, ".ps1": shell, ".bat": shell, ".cmd": shell,
  ".lock": lock, "package-lock.json": lock, "npm-shrinkwrap.json": lock, "pnpm-lock.yaml": { icon: lock.icon, language: yaml.language },
  "makefile": code, "gnumakefile": code, "license": text, "readme": text, "copying": text,
};

function fileType(path: string): FileType | undefined {
  const name = path.slice(path.lastIndexOf("/") + 1).toLowerCase();
  if (/^(?:dockerfile|containerfile)(?:\..+)?$/.test(name)) return docker;
  if (Object.hasOwn(fileTypes, name)) return fileTypes[name];
  const dot = name.lastIndexOf(".");
  return dot < 0 ? undefined : fileTypes[name.slice(dot)];
}

export function sourceLanguage(path: string): SourceLanguage | undefined {
  return fileType(path)?.language;
}

export function fileIconName(path: string): string {
  return fileType(path)?.icon ?? "file";
}

export const tokenColors = ["comment", "keyword", "function", "number", "constant", "string", "type"] as const satisfies readonly TokenColor[];

// Bound full-document parsing; on the markup fixture, 128 KiB took 37 ms and 256 KiB took 88 ms.
export const sourceColorLimit = 128 * 1024;
export type SourceColors = { rows: Int32Array<ArrayBuffer>; spans: Int32Array<ArrayBuffer> };
export type ColorRequest = { id: number; language: SourceLanguage; source: string };
export type ColorReply = { id: number } & (SourceColors | { reason: "limit" | "unsupported" | "error" });
