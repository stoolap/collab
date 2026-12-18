import { afterEach, expect, test, vi } from "vitest";
import { fileIconName, sourceColorLimit, sourceLanguage, tokenColors, type ColorReply, type ColorRequest, type SourceLanguage } from "../tsp/content/source-colors";
import { colorSource } from "../tsp/content/source-grammar";
import { SourceSyntax } from "../tsp/content/source-syntax";

test.each([
  ["site/index.HTML", "markup"], ["index.htm", "markup"], ["theme.css", "css"],
  ["cargo.toml", "toml"], ["settings.yaml", "yaml"], ["settings.YML", "yaml"], ["pnpm-lock.yaml", "yaml"],
  ["Dockerfile", "docker"], ["Dockerfile.dev", "docker"], ["Containerfile", "docker"],
  ["containerfile.local", "docker"], ["html", undefined], ["a.html/readme", undefined],
  ["readme.txt", undefined], ["Dockerfiled", undefined],
])("selects a source grammar for %s by name only", (path, expected) => {
  expect(sourceLanguage(path)).toBe(expected);
});

test.each([
  ["src/main.rs", "file-code"], ["Makefile", "file-code"], ["Dockerfile", "file-cog"],
  ["Containerfile.dev", "file-cog"], ["page.HTML", "file-code"], ["style.css", "file-code"],
  ["REPORT.MD", "file-text"], ["LICENSE", "file-text"], ["notes.txt", "file-text"],
  ["settings.json", "file-cog"], ["Cargo.toml", "file-cog"], ["build.YML", "file-cog"],
  ["photo.PNG", "file-image"], ["clip.mp4", "file-play"], ["song.flac", "file-music"],
  ["release.tar.gz", "file-archive"], ["ci.sh", "file-terminal"], ["Cargo.lock", "file-lock"], ["pnpm-lock.yaml", "file-lock"],
  ["a.rs/unknown", "file"], ["unknown.xyz", "file"], ["plain", "file"],
])("selects the file icon for %s", (path, expected) => {
  expect(fileIconName(path)).toBe(expected);
});

async function tokens(source: string, language: SourceLanguage) {
  const result = await colorSource({ id: 1, language, source });
  if ("reason" in result) throw Error(result.reason);
  const lines = source.split("\n");
  expect(result.rows.length).toBe(lines.length + 1);
  return lines.flatMap((line, row) => {
    const colored: string[][] = [];
    let previous = 0;
    for (let i = result.rows[row]; i < result.rows[row + 1]; i += 3) {
      const [start, end, color] = result.spans.subarray(i, i + 3);
      expect(start).toBeGreaterThanOrEqual(previous);
      expect(end).toBeLessThanOrEqual(line.length);
      colored.push([line.slice(start, end), tokenColors[color]]);
      previous = end;
    }
    return colored;
  });
}

test("HTML keeps its source offsets and colors raw style and script bodies", async () => {
  const source = '<!-- start\ncontinued -->\n<div title="💡&amp;">x</div>\n<style>.x{color:red}</style>\n<script>let n = 7;</script>';
  expect(await tokens(source, "markup")).toEqual(expect.arrayContaining([
    ["<!-- start", "comment"], ["continued -->", "comment"], ["title", "type"],
    ["color", "type"], ["let", "keyword"], ["7", "number"],
  ]));
});

test.each([
  ["css", ".x { color: red }", "color"],
  ["toml", 'title = "name"', '"name"'],
  ["yaml", "enabled: true", "true"],
  ["docker", "FROM alpine:3.21", "FROM"],
] as const)("colors %s source", async (language, source, match) => {
  expect((await tokens(source, language)).some(([text]) => text === match)).toBe(true);
});

test("large and unknown inputs are not parsed", async () => {
  expect(await colorSource({ id: 1, language: "markup", source: "💡".repeat(sourceColorLimit / 2) })).toEqual({ id: 1, reason: "limit" });
  expect(await colorSource({ id: 2, language: "txt" as SourceLanguage, source: "<div>" })).toEqual({ id: 2, reason: "unsupported" });
});

class WorkerProbe {
  static workers: WorkerProbe[] = [];
  requests: ColorRequest[] = [];
  onmessage?: (event: { data: ColorReply }) => void;
  onerror?: () => void;
  terminate = vi.fn();
  constructor() { WorkerProbe.workers.push(this); }
  postMessage(request: ColorRequest) { this.requests.push(request); }
  reply(id: number) { this.onmessage?.({ data: { id, rows: new Int32Array([0, 0]), spans: new Int32Array() } }); }
}

afterEach(() => { vi.useRealTimers(); vi.unstubAllGlobals(); WorkerProbe.workers.length = 0; });

test("closing a file drops its reply; edits keep only the most recent request", () => {
  vi.stubGlobal("Worker", WorkerProbe);
  const syntax = new SourceSyntax(), old = vi.fn(), current = vi.fn();
  const cancel = syntax.color("markup", "old", old);
  const [first] = WorkerProbe.workers;
  cancel();
  syntax.color("markup", "skip", old)();
  syntax.color("markup", "new", current);
  first.reply(first.requests[0].id);
  expect(first.requests.map(request => request.source)).toEqual(["old", "new"]);
  expect(old).not.toHaveBeenCalled();
  first.reply(first.requests[1].id);
  expect(current).toHaveBeenCalledOnce();

  syntax.color("markup", "closing", old);
  syntax.close();
  const another = new SourceSyntax();
  another.color("css", "another", current);
  const [, second] = WorkerProbe.workers;
  first.reply(first.requests[2].id);
  expect(old).not.toHaveBeenCalled();
  expect(current).toHaveBeenCalledOnce();
  second.reply(second.requests[0].id);
  expect(current).toHaveBeenCalledTimes(2);
  another.close();
});

test("a broken worker restarts once; its second failure leaves plain text", () => {
  vi.stubGlobal("Worker", WorkerProbe);
  const syntax = new SourceSyntax(), receive = vi.fn();
  syntax.color("css", ".first {}", receive);
  WorkerProbe.workers[0].onerror?.();
  WorkerProbe.workers[1].onerror?.();
  syntax.color("css", ".later {}", receive);
  expect(WorkerProbe.workers).toHaveLength(2);
  expect(WorkerProbe.workers.every(worker => worker.terminate.mock.calls.length === 1)).toBe(true);
  expect(receive).not.toHaveBeenCalled();
});

test("a stuck grammar is stopped and leaves this file plain", () => {
  vi.useFakeTimers();
  vi.stubGlobal("Worker", WorkerProbe);
  const syntax = new SourceSyntax(), receive = vi.fn();
  syntax.color("css", ".stuck {}", receive);
  vi.runAllTimers();
  syntax.color("css", ".later {}", receive);
  expect(WorkerProbe.workers).toHaveLength(1);
  expect(WorkerProbe.workers[0].terminate).toHaveBeenCalledOnce();
  expect(receive).not.toHaveBeenCalled();
});
