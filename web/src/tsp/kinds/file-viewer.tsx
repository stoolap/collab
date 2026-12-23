import { useCallback, useContext, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type ReactNode, type RefObject } from "react";
import { localButton, plain } from "../common";
import { decodeRaster, type Asset } from "../content/blobs";
import { hasHtmlTokens, linkKind, splitBlocks } from "../content/markdown-tokens";
import { sourceColorLimit, sourceLanguage } from "../content/source-colors";
import { SourceSyntax, useSourceColors } from "../content/source-syntax";
import { parseSvg } from "../content/svg";
import type { ViewStore } from "../store";
import { CodeView, sourceLines } from "./code";
import { FileEditor, FileQuestion, diskText, editorText, indentUnit, lineEnds } from "./file-editor";
import { FileLinks, FileTreeNavigation, type FileRequest } from "./file-link";
import type { ProjectFiles } from "./files";
import { OpenLoadedImage, OpenPathPreview, Picture } from "./image-preview";
import type { renderHtml } from "./markdown-html";
import { MarkdownImage, markdownBlocks } from "./markdown";
import { Modal } from "./modal";
import { isRasterFile, projectName, type ProjectEntries, type ProjectPath } from "./project-paths";
import { Icon } from "./symbols";
import { ProseLink } from "./text";

// Resolve a Markdown image relative to the document, without ever making it a browser URL.
export function imageInProject(file: string, href: string) {
  let path: string;
  try { path = decodeURIComponent(href); } catch { return undefined; }
  if (!path || path.startsWith("/") || /[:\\\u0000-\u001f\u007f?#]/.test(path)) return undefined;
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

type ImageReads = Pick<ProjectFiles, "read" | "image">;

function documentImages(provider: ProjectFiles): ImageReads {
  // The project server cancels the previous read when a new file or image read starts.
  let pending = Promise.resolve();
  const afterRead = <T,>(load: () => Promise<T>, signal: AbortSignal) => {
    const result = pending.then(() => { signal.throwIfAborted(); return load(); });
    pending = result.then(() => {}, () => {});
    return result;
  };
  return {
    read: (path, signal) => afterRead(() => provider.read(path, signal), signal),
    image: (path, signal) => afterRead(() => provider.image(path, signal), signal),
  };
}

function DocumentImage({ path, alt, width, height, provider }: {
  path: string; alt: string; width?: number; height?: number; provider: ImageReads;
}) {
  const [asset, setAsset] = useState<Asset>();
  useEffect(() => {
    const stop = new AbortController();
    let src: string | undefined;
    const load = async () => {
      if (/\.svg$/i.test(path)) {
        const source = await provider.read(path, stop.signal);
        if (stop.signal.aborted || source.length > 256 * 1024) return;
        const vector = parseSvg(source);
        if (vector) setAsset({ ...vector, src: "" });
      } else if (isRasterFile(path)) {
        const bytes = await provider.image(path, stop.signal);
        if (stop.signal.aborted) return;
        const raster = await decodeRaster(bytes);
        if (!raster) return;
        if (stop.signal.aborted) URL.revokeObjectURL(raster.src);
        else { src = raster.src; setAsset(raster); }
      }
    };
    void load().catch(() => { /* Display alternate text if an image is unavailable. */ });
    return () => { stop.abort(); if (src) URL.revokeObjectURL(src); };
  }, [path, provider]);
  if (!asset) return <span className="md-img-alt">{alt}</span>;
  const w = width ?? (height ? asset.width * height / asset.height : asset.width);
  return <span className="cb-file-md-picture" style={{ width: w, aspectRatio: `${w} / ${height ?? (w * asset.height / asset.width)}` }}>
    <Picture blob={asset} alt={alt} />
  </span>;
}

function FileMarkdown({ source, path, provider }: { source: string; path: string; provider: ProjectFiles }) {
  const open = useContext(OpenLoadedImage);
  const [html, setHtml] = useState<typeof renderHtml>();
  const images = useMemo(() => documentImages(provider), [path, provider]);
  const tokens = useMemo(() => splitBlocks(source).tokens, [source]);
  const hasMarkup = useMemo(() => source.includes("<") && hasHtmlTokens(tokens), [source, tokens]);
  useEffect(() => {
    if (!hasMarkup) return;
    let active = true;
    void import("./markdown-html").then(module => { if (active) setHtml(() => module.renderHtml); }, () => {});
    return () => { active = false; };
  }, [hasMarkup]);
  const blocks = useMemo(() => markdownBlocks(tokens, false, false, undefined, {
    html,
    link(href, children) {
      if (href.startsWith("#") || linkKind(href) === "web") return <ProseLink href={href}>{children}</ProseLink>;
      const target = imageInProject(path, href);
      return target ? <ProseLink href={target.split("/").map(encodeURIComponent).join("/")}>{children}</ProseLink> : children;
    },
    image(src, alt, width, height) {
      const target = imageInProject(path, src);
      return target ? <DocumentImage key={target} path={target} provider={images} alt={alt} width={width} height={height} />
        : <span className="md-img-alt">{alt}</span>;
    },
  }), [tokens, path, images, html]);
  return <OpenPathPreview.Provider value={undefined}><MarkdownImage.Provider value={(href, alt) => {
    const image = imageInProject(path, href);
    return image && <button type="button" className="cb-file-image" onClick={e => open(image, e.currentTarget, images.image)}>
      <Icon name="image" />{alt || href}
    </button> || undefined;
  }}><div className="cb-md cb-file-markdown">{blocks}</div></MarkdownImage.Provider></OpenPathPreview.Provider>;
}

const pageLines = 500;

function Source({ source, lines, path, line, syntax }: { source: string; lines: string[]; path: string; line?: number; syntax: SourceSyntax }) {
  const selected = line === undefined ? undefined : Math.min(line, lines.length);
  const [page, setPage] = useState(() => Math.floor(((selected ?? 1) - 1) / pageLines));
  const bodyRef = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const row = bodyRef.current?.querySelector<HTMLElement>(".cb-ln.mk");
    const view = bodyRef.current?.closest(".cb-file-content");
    if (row && view) view.scrollTop += row.getBoundingClientRect().top - view.getBoundingClientRect().top - view.clientHeight / 3;
  }, [selected]);
  const offset = page * pageLines;
  const end = Math.min(offset + pageLines, lines.length);
  const body = lines.slice(offset, end).join("\n");
  const grammar = sourceLanguage(path);
  const colorText = useMemo(() => grammar && source.length <= sourceColorLimit ? source.replaceAll("\r\n", "\n") : "", [grammar, source]);
  const colors = useSourceColors(syntax, grammar, colorText);
  return <>
    {lines.length > pageLines && <nav className="cb-file-pages" aria-label="Source pages">
      <button type="button" aria-label="Previous lines" data-tip="Previous lines" disabled={!page} onClick={() => setPage(page - 1)}>
        <Icon name="chevron-up" />Previous
      </button>
      <span aria-live="polite">{offset + 1}–{end} of {lines.length}</span>
      <button type="button" aria-label="Next lines" data-tip="Next lines" disabled={end === lines.length} onClick={() => setPage(page + 1)}>
        Next<Icon name="chevron-down" />
      </button>
    </nav>}
    <div ref={bodyRef}><CodeView colors={colors} rowOffset={offset} node={{ props: { text: body, path, start: offset + 1, numbers: true, wrap: false,
      marks: selected === undefined ? undefined : [{ line: selected }] } }} attrs={{ className: "cb cb-code" }} /></div>
  </>;
}

type Loaded = { source: string; version?: string };
type Asking = { answer(ok: boolean): void };
const errorText = (error: unknown, fallback: string) => error instanceof Error ? error.message : fallback;
const conflictVersion = (error: unknown) =>
  error instanceof Error && "version" in error && typeof error.version === "string" ? error.version : undefined;

function Breadcrumbs({ path, root, heading, headingRef, reveal }: {
  path: string; root: string; heading: string; headingRef: RefObject<HTMLHeadingElement | null>; reveal(path: string): void;
}) {
  const parts = path.split("/");
  return <nav className="cb-file-trail" aria-label="File path">
    {[projectName(root), ...parts.slice(0, -1)].map((name, index) => {
      const folder = parts.slice(0, index).join("/");
      return <span key={folder} className="cb-file-crumb">
        <button type="button" title={folder || root} aria-label={`Show folder: ${folder || name}`} onClick={() => reveal(folder)}>{name}</button>
        <Icon name="chevron-right" />
      </span>;
    })}
    <h2 id={heading} ref={headingRef} tabIndex={-1} aria-label={path} title={path}>{parts.at(-1)}</h2>
  </nav>;
}

export function FileViewer({ path, line, returnFocus, provider, store, close, guard, root, back, forward, reveal, reconnect }: FileRequest & {
  provider: ProjectFiles; store: ViewStore; close(): void;
  /** Set once the connection ended for good: nothing can be saved from here. */
  reconnect?: () => void;
  /** Set while the viewer is open: asks before its unsaved changes are left; false keeps the viewer. */
  guard: RefObject<(() => Promise<boolean>) | undefined>;
  root: string; back?: () => void; forward?: () => void; reveal(path: string): void;
}) {
  const heading = useId();
  const headingRef = useRef<HTMLHeadingElement>(null);
  const name = path.split("/").at(-1) ?? path;
  const markdown = /\.md$/i.test(path);
  const [raw, setRaw] = useState(line !== undefined);
  const [result, setResult] = useState<Loaded | { error: string }>();
  // A reload reads the file again and starts a new editor over it.
  const [generation, setGeneration] = useState(0);
  const [editing, setEditing] = useState(false);
  const [dirty, setDirty] = useState(false);
  const [saving, setSaving] = useState(false);
  const syntax = useMemo(() => new SourceSyntax(), []);
  useEffect(() => () => syntax.close(), [syntax]);
  const [note, setNote] = useState<string>();
  const [asking, setAsking] = useState<Asking>();
  // The version on disk when a save found the file changed: the bar above the text offers it (as Tern 0.9.60).
  const [conflict, setConflict] = useState<string>();
  const draft = useRef<string>(undefined);
  useEffect(() => {
    const stop = new AbortController();
    const read = provider.load ? provider.load(path, stop.signal).then(({ text, version }) => ({ source: text, version }))
      : provider.read(path, stop.signal).then(source => ({ source }));
    void read.then(loaded => {
      if (stop.signal.aborted) return;
      setResult(loaded);
      draft.current = undefined;
      setDirty(false);
      setConflict(undefined);
    }, (error: unknown) => {
      if (!stop.signal.aborted) setResult({ error: errorText(error, "Could not read this file.") });
    });
    return () => stop.abort();
  }, [path, provider, generation]);
  const loaded = result && "source" in result ? result : undefined;
  const lines = useMemo(() => loaded?.source ? sourceLines(loaded.source) : [], [loaded?.source]);
  const ends = useMemo(() => loaded ? lineEnds(loaded.source) : "lf", [loaded]);
  const shown = useMemo(() => loaded ? editorText(loaded.source, ends) : "", [loaded, ends]);
  const indent = useMemo(() => indentUnit(shown), [shown]);
  const editable = !!loaded?.version && !!provider.save;

  const ask = () => new Promise<boolean>(answer => setAsking({ answer }));
  const answer = (ok: boolean) => { asking?.answer(ok); setAsking(undefined); };
  // One save at a time: a second asks for the result of the one that runs.
  const running = useRef<Promise<boolean>>(undefined);
  const save = (base: string) => running.current ??= write(base).finally(() => { running.current = undefined; });
  // Writes the draft over `base`; true once the file on disk holds the draft as it is now.
  const write = async (base: string): Promise<boolean> => {
    if (!provider.save || draft.current === undefined) return true;
    const text = diskText(draft.current, ends);
    setSaving(true);
    setNote(undefined);
    const sent = draft.current;
    // What was typed while the save ran stays unsaved.
    const saved = (version: string) => {
      setResult({ source: text, version });
      setDirty(draft.current !== sent);
      setConflict(undefined);
      return draft.current === sent;
    };
    try {
      return saved(await provider.save(path, base, text));
    } catch (error) {
      let version = conflictVersion(error);
      // The connection broke: the save may have reached the disk. Read the file before writing again.
      if (version === undefined && error instanceof TypeError && provider.load) {
        const now = await provider.load(path, new AbortController().signal).catch(() => undefined);
        if (now?.version && now.text === text) return saved(now.version);
        version = now?.version;
      }
      if (version !== undefined) {
        setConflict(version);
        return false;
      }
      setNote(errorText(error, "Could not save the file."));
      return false;
    } finally {
      setSaving(false);
    }
  };
  const saveNow = () => { if (loaded?.version && dirty && !saving && !reconnect) void save(loaded.version); };
  // Set in an effect so the guard asks with this render's draft state.
  useEffect(() => {
    guard.current = dirty ? ask : undefined;
    return () => { guard.current = undefined; };
  });
  useEffect(() => {
    if (!dirty) return;
    const warn = (event: BeforeUnloadEvent) => event.preventDefault();
    addEventListener("beforeunload", warn);
    return () => removeEventListener("beforeunload", warn);
  }, [dirty]);

  // A save that finds the file changed closes the question and keeps the viewer: the bar then says why.
  const questions = asking && <FileQuestion store={store} title="Save changes?" body={`${name} has unsaved changes.`} choices={[
    ...(reconnect ? [] : [{ label: "Save", primary: true, focus: true, act: () => { const pending = asking; setAsking(undefined); void (loaded?.version ? save(loaded.version) : Promise.resolve(false)).then(pending.answer); } }]),
    { label: "Don't Save", act: () => answer(true) },
    { label: "Cancel", focus: !!reconnect, act: () => answer(false) },
  ]} />;
  // The bar never takes the focus: the text stays where the user types, and Tab reaches its buttons.
  const bar = reconnect ? <div className="cb-file-conflict" role="alert">
    <Icon name="warning" /><span>Connection ended. Copy your changes.</span>
    <span className="cb-file-conflict-acts"><button type="button" {...localButton(reconnect)}>Reconnect</button></span>
  </div> : conflict && <div className="cb-file-conflict" role="alert">
    <Icon name="warning" /><span>Changed on disk since you edited it.</span>
    <span className="cb-file-conflict-acts">
      <button type="button" {...localButton(() => { if (!saving) void save(conflict); })}>Keep mine</button>
      <button type="button" {...localButton(() => { setResult(undefined); setGeneration(n => n + 1); })}>Use disk version</button>
    </span>
  </div>;

  return <Modal store={store} labelledBy={heading} className="cb-changes cb-file-viewer" close={close} returnTo={returnFocus}
    onKey={e => {
      if (e.key.toLowerCase() !== "s" || !(e.ctrlKey || e.metaKey) || e.altKey || e.shiftKey) return;
      e.preventDefault();
      saveNow();
    }}>
    <header className="cb-changes-bar cb-file-header">
      <div className="cb-file-location">
        <div className="cb-file-history" role="group" aria-label="File history">
          <button type="button" aria-label="Previous file" data-tip="Previous file" disabled={!back} onClick={back}><Icon name="chevron-left" /></button>
          <button type="button" aria-label="Next file" data-tip="Next file" disabled={!forward} onClick={forward}><Icon name="chevron-right" /></button>
        </div>
        <Breadcrumbs path={path} root={root} heading={heading} headingRef={headingRef} reveal={reveal} />
      </div>
      <div className="cb-file-actions">
        {dirty && <span className="cb-file-dirty" role="img" aria-label="Unsaved changes" data-tip="Unsaved changes" tabIndex={0}>●</span>}
        {loaded && <span className="cb-file-details">{lines.length} {lines.length === 1 ? "line" : "lines"} · UTF-8</span>}
        {note && <span className="cb-file-save-note" role="alert">{note}</span>}
        {markdown && loaded && !editing && <button type="button" className="cb-file-mode" onClick={() => setRaw(!raw)}>{raw ? "Preview" : "Source"}</button>}
        {editable && !editing && (ends === "mixed" ? <span className="cb-file-save-note">Mixed line endings: editing is off for this file.</span>
          : <button type="button" aria-label="Edit" data-tip="Edit" {...localButton(() => { setRaw(true); setEditing(true); })}><Icon name="pen" /></button>)}
        {editing && <button type="button" aria-keyshortcuts="Control+S Meta+S" data-tip="Save (Ctrl+S)" disabled={!dirty || saving || !!reconnect}
          {...localButton(saveNow)}>{saving ? "Saving…" : "Save"}</button>}
        <button type="button" aria-label="Close file" aria-keyshortcuts="Escape" data-tip="Close (Esc)" data-autofocus {...localButton(close)}><Icon name="x" /></button>
      </div>
    </header>
    <div className={editing ? "cb-file-content editing" : "cb-file-content"} tabIndex={editing ? undefined : 0} aria-label="File content">
      {!result ? <p role="status">Opening file…</p> : "error" in result ? <p role="alert">{result.error}</p>
        : editing ? <>{bar}<FileEditor key={generation} initial={draft.current ?? shown} path={path} label={`Edit ${name}`} indent={indent} syntax={syntax}
          onText={text => { draft.current = text; setDirty(text !== shown); }} onLeave={() => headingRef.current?.focus()} /></>
          : !result.source ? <p>Empty file.</p> : markdown && !raw ? <FileMarkdown source={result.source} path={path} provider={provider} />
            : <Source source={result.source} lines={lines} path={path} line={line} syntax={syntax} />}
    </div>
    {questions}
  </Modal>;
}

/** The end of a connection that does not come back by itself. An open file stays until the person leaves it. */
export type FileViewEnding = { subscribe(notify: () => void): () => void; over(): boolean; reconnect(): void; leave(): void };
export type FileViewOptions = { folder: string; provider: ProjectFiles; ending?: FileViewEnding };
const never = { subscribe: () => () => {}, over: () => false };
type History = { root: string; entries: ProjectPath[]; index: number };

export function FileViewHost({ options, store, children }: { options: FileViewOptions; store: ViewStore; children: ReactNode }) {
  const subscribe = useCallback((notify: () => void) => store.subscribe(options.folder, notify), [store, options.folder]);
  const root = useSyncExternalStore(subscribe, () => {
    const p = store.node(options.folder)?.props;
    return plain(p?.spans ?? p?.text);
  });
  const image = useContext(OpenLoadedImage);
  const [file, select] = useState<{ root: string; request: FileRequest }>();
  const [history, setHistory] = useState<History>();
  const [known, rememberEntries] = useState<ProjectEntries>();
  const { provider, ending } = options;
  const over = useSyncExternalStore((ending ?? never).subscribe, (ending ?? never).over);
  useEffect(() => { if (over && !file) ending?.leave(); }, [over, file, ending]);
  useEffect(() => {
    if (!root) return;
    const stop = new AbortController();
    // A file name without a folder needs the root listing even when the tree stays closed.
    void provider.list("", stop.signal).then(listing => {
      if (stop.signal.aborted) return;
      const entries = new Set(listing.entries.map(entry => entry.name));
      // The tree may have loaded a newer listing since this read started.
      rememberEntries(current => current?.root === root ? current : { root, entries });
    }, () => { /* Without a listing, ambiguous names stay plain text. */ });
    return () => stop.abort();
  }, [root, provider]);
  const reveal = useRef<(path: string) => void>(undefined);
  const tree = useMemo(() => ({ store, reveal, rememberEntries }), [store]);
  const guard = useRef<() => Promise<boolean>>(undefined);
  // Leaving the open file (closing it, or opening another) asks first when it has unsaved changes; false: it stays.
  // Without unsaved changes it leaves at once, so the focus goes back in the same task.
  const leave = useCallback((then: () => void) => {
    const asking = guard.current?.();
    if (!asking) return then(), true;
    return asking.then(ok => (ok && then(), ok));
  }, []);
  const close = useCallback(() => leave(() => select(undefined)), [leave]);
  const open = useCallback(async (request: FileRequest, index?: number) => {
    if (!root) return false;
    if (isRasterFile(request.path)) {
      image(request.path, request.returnFocus, options.provider.image);
      return true;
    }
    return leave(() => {
      const { path, line } = request;
      setHistory(previous => {
        const entries = previous?.root === root ? previous.entries : [];
        const at = previous?.root === root ? previous.index : -1;
        if (index !== undefined) return { root, entries, index };
        if (entries[at]?.path === path && entries[at].line === line) return previous;
        return { root, entries: [...entries.slice(0, at + 1), { path, line }], index: at + 1 };
      });
      select({ root, request });
    });
  }, [root, image, options.provider, leave]);
  const entries = known?.root === root ? known.entries : undefined;
  const links = useMemo(() => root ? { root, open, entries } : undefined, [root, open, entries]);
  const move = (offset: number) => {
    const index = (history?.index ?? -1) + offset;
    const next = history?.root === root ? history.entries[index] : undefined;
    return next && (() => void open({ ...next, returnFocus: file?.request.returnFocus, leaveForFolder: file?.request.leaveForFolder }, index));
  };
  return <FileTreeNavigation.Provider value={tree}><FileLinks.Provider value={links}>{children}
    {root && file?.root === root && <FileViewer key={`${file.request.path}:${file.request.line ?? 0}`} {...file.request}
      provider={options.provider} store={store} reconnect={over ? ending?.reconnect : undefined} close={() => void close()} guard={guard} root={root} back={move(-1)} forward={move(1)}
      reveal={async path => {
        if (await close()) {
          file.request.leaveForFolder?.();
          reveal.current?.(path);
        }
      }} />}
  </FileLinks.Provider></FileTreeNavigation.Provider>;
}
