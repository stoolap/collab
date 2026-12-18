import { useContext, useEffect, useId, useMemo, useState } from "react";
import { localButton } from "../common";
import { splitBlocks } from "../content/markdown-tokens";
import type { ViewStore } from "../store";
import { CodeView, sourceLines } from "./code";
import type { ProjectFiles } from "./files";
import { OpenLoadedImage, OpenPathPreview } from "./image-preview";
import { MarkdownImage, markdownBlocks } from "./markdown";
import { Modal } from "./modal";
import { Icon } from "./symbols";

// Resolve a Markdown image relative to the document, without ever making it a browser URL.
export function imageInProject(file: string, href: string) {
  let path: string;
  try { path = decodeURIComponent(href); } catch { return undefined; }
  if (!path || path.startsWith("/") || /[:\\\0?#]/.test(path)) return undefined;
  const parts = file.split("/").slice(0, -1);
  for (const part of path.split("/")) {
    if (part === "..") {
      if (!parts.length) return undefined;
      parts.pop();
    } else if (part === ".git") return undefined;
    else if (part && part !== ".") parts.push(part);
  }
  return parts.join("/") || undefined;
}

function FileMarkdown({ source, path, provider }: { source: string; path: string; provider: ProjectFiles }) {
  const open = useContext(OpenLoadedImage);
  const blocks = useMemo(() => markdownBlocks(splitBlocks(source).tokens, false, true), [source]);
  return <OpenPathPreview.Provider value={undefined}><MarkdownImage.Provider value={(href, alt) => {
    const image = imageInProject(path, href);
    return image && <button type="button" className="sf-file-image" onClick={e => open(image, e.currentTarget, provider.image)}>
      <Icon name="image" />{alt || href}
    </button> || undefined;
  }}>{blocks}</MarkdownImage.Provider></OpenPathPreview.Provider>;
}

const pageLines = 500;

function Source({ source, path }: { source: string; path: string }) {
  const lines = useMemo(() => sourceLines(source), [source]);
  const [page, setPage] = useState(0);
  const offset = page * pageLines;
  const end = Math.min(offset + pageLines, lines.length);
  const body = lines.slice(offset, end).join("\n");
  return <>
    {lines.length > pageLines && <nav className="sf-file-pages" aria-label="Source pages">
      <button type="button" disabled={!page} onClick={() => setPage(page - 1)}>Previous lines</button>
      <span aria-live="polite">{offset + 1}–{end} of {lines.length}</span>
      <button type="button" disabled={end === lines.length} onClick={() => setPage(page + 1)}>Next lines</button>
    </nav>}
    <CodeView node={{ props: { text: body, path, start: offset + 1, numbers: true, wrap: false } }} attrs={{ className: "sf sf-code" }} />
  </>;
}

export function FileViewer({ path, provider, store, close }: { path: string; provider: ProjectFiles; store: ViewStore; close(): void }) {
  const heading = useId();
  const markdown = /\.md$/i.test(path);
  const [raw, setRaw] = useState(false);
  const [result, setResult] = useState<{ source: string } | { error: string }>();
  useEffect(() => {
    const stop = new AbortController();
    void provider.read(path, stop.signal).then(source => {
      if (!stop.signal.aborted) setResult({ source });
    }, (error: unknown) => {
      if (!stop.signal.aborted) setResult({ error: error instanceof Error ? error.message : "Could not read this file." });
    });
    return () => stop.abort();
  }, [path, provider]);
  return <Modal store={store} labelledBy={heading} className="sf-changes sf-file-viewer" close={close}>
    <header className="sf-changes-bar">
      <Icon name="file" /><h2 id={heading} className="sf-changes-path" title={path}>{path}</h2>
      {markdown && result && "source" in result && <button type="button" onClick={() => setRaw(!raw)}>{raw ? "Preview" : "Source"}</button>}
      <button type="button" aria-label="Close file" title="Close" data-autofocus {...localButton(close)}><Icon name="x" /></button>
    </header>
    <div className="sf-file-content" tabIndex={0} aria-label="File content">
      {!result ? <p role="status">Opening file…</p> : "error" in result ? <p role="alert">{result.error}</p>
        : !result.source ? <p>Empty file.</p> : markdown && !raw ? <FileMarkdown source={result.source} path={path} provider={provider} />
          : <Source source={result.source} path={path} />}
    </div>
  </Modal>;
}
