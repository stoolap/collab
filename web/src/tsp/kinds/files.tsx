import { useContext, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type KeyboardEvent, type RefObject } from "react";
import { createPortal } from "react-dom";
import { classes, localButton, plain, type NodeView, type Renderer } from "../common";
import type { LoadImagePath } from "../content/blobs";
import { fileIconName } from "../content/source-colors";
import { opener, returnFocus, type Opener } from "../input/return-focus";
import { useStore } from "../view";
import { Segment } from "./chrome";
import { useClipboard } from "./clipboard";
import { FileLinks, FileTreeNavigation } from "./file-link";
import { FileNotice, readProblem, type Problem } from "./file-notice";
import { projectName } from "./project-paths";
import { watchRecordedPaths } from "./recorded-paths";
import { SheetMotion } from "./sheet-motion";
import { Icon } from "./symbols";
import { WindowClose, WindowHead } from "./window-head";

type Preference = { shown: boolean; expanded: string[] };
type FileEntry = { name: string; dir?: boolean; size?: number };
type FileListing = { entries: FileEntry[]; more: number };
type Listing = FileListing | { error: Problem };
type Row = { path: string; depth: number; parent: string } &
  ({ entry: FileEntry; icon: string } | { entry?: undefined; note: string | Problem });

export interface ProjectFiles {
  list(path: string, signal: AbortSignal): Promise<FileListing>;
  read(path: string, signal: AbortSignal): Promise<string>;
  /** The text and its version, if available. Editing needs both a version and `save`. */
  load?(path: string, signal: AbortSignal): Promise<{ text: string; version?: string }>;
  /** Writes `text` when the file is still at `base` and returns the new version. When the file changed on disk it
   * throws an error with the `version` on disk. */
  save?(path: string, base: string, text: string): Promise<string>;
  image: LoadImagePath;
}

const join = (parent: string, child: string) => parent ? `${parent}/${child}` : child;
const rootPath = "";

function preferences(key: string): Preference {
  try {
    const stored = JSON.parse(localStorage.getItem(key) ?? "null");
    if (typeof stored?.shown === "boolean" && Array.isArray(stored.expanded)) {
      return { shown: stored.shown, expanded: stored.expanded.filter((id: unknown): id is string => typeof id === "string" && !!id) };
    }
  } catch { /* Storage does not control access to the files. */ }
  return { shown: false, expanded: [] };
}

function visibleRows(listings: ReadonlyMap<string, Listing>, expanded: ReadonlySet<string>) {
  const result: Row[] = [];
  const append = (parent: string, depth: number) => {
    const page = listings.get(parent);
    const note = (note: string | Problem) => result.push({ path: parent, depth, parent, note });
    if (!page) { note("Loading folder…"); return; }
    if ("error" in page) { note(page.error); return; }
    for (const entry of page.entries) {
      const path = join(parent, entry.name);
      result.push({ path, entry, depth, parent, icon: entry.dir ? "folder" : fileIconName(entry.name) });
      if (entry.dir && expanded.has(path)) append(path, depth + 1);
    }
    if (page.more) note(`${page.more} more`);
    else if (!page.entries.length) note("Empty folder.");
  };
  append(rootPath, 1);
  return result;
}

function FileTree({ id, panel, root, provider, folders, onExpanded, showing, onShown, close }: {
  panel: RefObject<HTMLDivElement | null>;
  id: string; root: string; provider: ProjectFiles; folders: string[]; onExpanded(paths: string[]): void;
  showing?: string; onShown(): void; close(): void;
}) {
  const files = useContext(FileLinks);
  const navigation = useContext(FileTreeNavigation);
  const rootName = projectName(root);
  const expanded = useMemo(() => new Set(folders), [folders]);
  const [changed, setChanged] = useState<ReadonlySet<string>>();
  const [listings, setListings] = useState(new Map<string, Listing>());
  const cache = useRef(new Map<string, Listing>());
  const loading = useRef<AbortController | null>(null);
  const [revision, refresh] = useState(0);
  const [focused, focus] = useState<string>();
  const { label: copyStatus, write } = useClipboard();
  const buttons = useRef(new Map<string, HTMLButtonElement>());
  const card = useRef<HTMLElement>(null);
  const rows = useMemo(() => visibleRows(listings, expanded), [listings, expanded]);
  const items = useMemo(() => rows.filter(row => row.entry), [rows]);
  const active = items.find(row => row.path === focused)?.path ?? items[0]?.path;

  useEffect(() => navigation && watchRecordedPaths(navigation.store, root, setChanged), [navigation, root]);

  useLayoutEffect(() => {
    if (showing === undefined) return;
    const element = showing ? buttons.current.get(showing) : card.current;
    if (!element) return;
    element.scrollIntoView({ block: "nearest" });
    element.focus({ preventScroll: true });
    onShown();
  }, [showing, rows, onShown]);

  useEffect(() => {
    const stop = new AbortController();
    loading.current = stop;
    const read = async (path: string) => {
      if (stop.signal.aborted) return;
      let listing = cache.current.get(path);
      if (!listing) {
        try { listing = await provider.list(path, stop.signal); }
        catch (error) { listing = { error: readProblem(error, "folder") }; }
        if (stop.signal.aborted) return;
        cache.current.set(path, listing);
        setListings(new Map(cache.current));
        if (path === rootPath) navigation?.rememberEntries({ root,
          entries: "entries" in listing ? new Set(listing.entries.map(entry => entry.name)) : undefined });
      }
      if ("entries" in listing) for (const entry of listing.entries) {
        if (entry.dir) {
          const child = join(path, entry.name);
          if (expanded.has(child)) await read(child);
        }
      }
    };
    void read(rootPath);
    return () => { stop.abort(); loading.current = null; };
  }, [provider, expanded, revision, navigation, root]);

  function reload() {
    loading.current?.abort();
    cache.current.clear();
    refresh(value => value + 1);
  }
  useEffect(() => {
    const doc = buttons.current.values().next().value?.ownerDocument ?? document;
    const back = () => { if (!doc.hidden) reload(); };
    doc.addEventListener("visibilitychange", back);
    return () => doc.removeEventListener("visibilitychange", back);
  }, []);

  function toggle(path: string, open: boolean) {
    const next = new Set(expanded);
    if (open) {
      if ("error" in (cache.current.get(path) ?? {})) cache.current.delete(path);
      next.add(path);
    } else {
      loading.current?.abort();
      next.delete(path);
      for (const cached of cache.current.keys()) if (cached === path || cached.startsWith(`${path}/`)) cache.current.delete(cached);
      setListings(new Map(cache.current));
    }
    onExpanded([...next]);
  }
  function choose(row: Row, target: HTMLButtonElement) {
    if (row.entry?.dir) toggle(row.path, !expanded.has(row.path));
    else void files?.open({ path: row.path, returnFocus: target });
  }
  function move(target?: string) {
    if (target !== undefined) buttons.current.get(target)?.focus();
  }
  function keys(event: KeyboardEvent<HTMLButtonElement>, row: Row, index: number) {
    if (event.key === "Escape") return; // The sheet closes and restores focus.
    event.stopPropagation();
    const next = items[index + 1];
    switch (event.key) {
      case "ArrowDown": move(next?.path); break;
      case "ArrowUp": move(items[index - 1]?.path); break;
      case "Home": move(items[0]?.path); break;
      case "End": move(items.at(-1)?.path); break;
      case "ArrowRight":
        if (row.entry?.dir && !expanded.has(row.path)) toggle(row.path, true);
        else if (next?.parent === row.path) move(next.path);
        break;
      case "ArrowLeft":
        if (row.entry?.dir && expanded.has(row.path)) toggle(row.path, false);
        else move(row.parent);
        break;
      default: return; // The button handles Space and Enter.
    }
    event.preventDefault();
  }

  let index = 0;
  return <div ref={panel} className="cb-overlay at-side side-left cb-file-sheet" onPointerUp={e => e.stopPropagation()} onKeyDown={e => {
    if (e.key !== "Escape" || e.defaultPrevented) return;
    e.preventDefault(); e.stopPropagation(); close();
  }}>
    <button type="button" tabIndex={-1} aria-label="Close" className="cb-ov-dim cb-file-away" {...localButton(close)} />
    <aside ref={card} id={id} className="cb-ov-card cb-file-card" aria-label="Project files" tabIndex={-1}>
      <WindowHead className="cb-ov-head">
        <span className="cb-ov-ic"><Icon name="folder-open" /></span><span className="cb-ov-title" title={root}>{rootName}</span>
        <span className="cb-ov-end">
          <button type="button" aria-label={copyStatus ?? "Copy project path"} data-tip={copyStatus ?? "Copy project path"} {...localButton(() => write(root))}>
            <Icon name={copyStatus === "Copied" ? "check" : "copy"} />
          </button>
          <button type="button" aria-label="Refresh folders" data-tip="Refresh folders" {...localButton(reload)}><Icon name="repeat" /></button>
          <WindowClose {...localButton(close)} />
        </span>
      </WindowHead>
      <div className="cb-ov-body cb-file-rows" role="tree" aria-label={rootName}>
        {rows.map(row => {
          const style = { "--cb-file-depth": row.depth - 1 } as CSSProperties;
          if (!row.entry) return typeof row.note === "string"
            ? <div key={`note:${row.path}`} className="cb-file-note" role="status" style={style}>{row.note}</div>
            : <div key={`problem:${row.path}`} className="cb-file-note" style={style}><FileNotice {...row.note} /></div>;
          const at = index++;
          const isOpen = row.entry.dir ? expanded.has(row.path) : undefined;
          const recorded = !row.entry.dir && changed?.has(row.path);
          return <button key={row.path} type="button" role="treeitem" aria-level={row.depth} aria-expanded={isOpen} tabIndex={row.path === active ? 0 : -1}
            className="cb-file-row" style={style} title={row.entry.name}
            aria-label={recorded ? `${row.entry.name}, recorded changes` : undefined}
            ref={element => { if (element) buttons.current.set(row.path, element); else buttons.current.delete(row.path); }}
            onFocus={() => focus(row.path)} onKeyDown={event => keys(event, row, at)} onPointerDown={e => e.stopPropagation()}
            onClick={e => { e.stopPropagation(); choose(row, e.currentTarget); }}>
            <span className="cb-file-chevron">{row.entry.dir && <Icon name={isOpen ? "chevron-down" : "chevron-right"} />}</span>
            <Icon name={isOpen ? "folder-open" : row.icon} /><span className="cb-file-name">{row.entry.name}</span>
            {recorded && <span className="cb-file-changed" title="" data-tip="Recorded changes"><Icon name="diff" /></span>}
          </button>;
        })}
      </div>
    </aside>
  </div>;
}

export function projectFolder(provider: ProjectFiles, keyPrefix: string): Renderer {
  return { props: [], ownClick: true, View: view => {
    const root = plain(view.node.props.spans ?? view.node.props.text);
    return <ProjectFolder key={root} view={view} root={root} provider={provider} storageKey={`${keyPrefix}:${root}`} />;
  } };
}

function ProjectFolder({ view, root, provider, storageKey }: { view: NodeView; root: string; provider: ProjectFiles; storageKey: string }) {
  const [pref, setPref] = useState(() => preferences(storageKey));
  const [showing, showFolder] = useState<string>();
  const navigation = useContext(FileTreeNavigation);
  const [layer, setLayer] = useState<Element | null>(null);
  const trigger = useRef<HTMLDivElement>(null);
  const from = useRef<Opener>(null);
  const store = useStore();
  const panel = useRef<HTMLDivElement>(null);
  const motion = useRef<SheetMotion>(null);
  const enter = useRef(false);
  const id = useId();
  useLayoutEffect(() => {
    setLayer(trigger.current?.closest(".cb-surface")?.querySelector(":scope > .cb-layer") ?? null);
  }, []);
  useLayoutEffect(() => {
    const el = panel.current;
    if (!el) return;
    const sheets = motion.current ??= new SheetMotion();
    sheets.draw(id, el, true, enter.current);
    enter.current = false;
    return () => sheets.forget(id, el);
  }, [id, layer, pref.shown]);
  useLayoutEffect(() => () => motion.current?.dispose(), []);
  useLayoutEffect(() => {
    if (!navigation) return;
    navigation.reveal.current = path => {
      const expanded = new Set(pref.expanded);
      const parts = path ? path.split("/") : [];
      for (let i = 1; i <= parts.length; i++) expanded.add(parts.slice(0, i).join("/"));
      save({ shown: true, expanded: [...expanded] });
      showFolder(path);
    };
    return () => { navigation.reveal.current = undefined; };
  }, [navigation, pref, storageKey]);
  function save(next: Preference) {
    if (next.shown && !pref.shown) enter.current = true;
    setPref(next);
    try { localStorage.setItem(storageKey, JSON.stringify(next)); } catch { /* Optional persistence. */ }
  }
  function close() {
    if (panel.current) motion.current?.dismiss(id, panel.current);
    showFolder(undefined);
    save({ ...pref, shown: false });
    if (trigger.current) returnFocus(from.current, trigger.current, store?.keys, panel.current);
  }
  function toggle() {
    if (pref.shown) return close();
    from.current = opener(trigger.current);
    save({ ...pref, shown: true });
    if (view.rail) showFolder(rootPath);
  }
  const action = pref.shown ? "Close" : "Open project files";
  const attrs = { ...view.attrs, ...localButton(toggle),
    className: classes(view.attrs.className, "cb-act"), title: view.rail ? action : undefined, "data-tip": view.rail ? undefined : action,
    role: "button", tabIndex: 0, "aria-label": "Project files", "aria-expanded": pref.shown, "aria-controls": pref.shown ? id : undefined,
    onKeyDown: (e: KeyboardEvent<HTMLElement>) => {
      if (e.key !== "Enter" && e.key !== " ") return;
      e.preventDefault(); e.stopPropagation();
      toggle();
    } };
  return <><Segment {...view} attrs={attrs} element={trigger} node={{ ...view.node,
    props: { ...view.node.props, min: { w: "4ch" }, icon: pref.shown ? "folder-open" : "folder" } }} />
    {pref.shown && layer && createPortal(<FileTree id={id} panel={panel} root={root} provider={provider} folders={pref.expanded}
      onExpanded={expanded => save({ ...pref, expanded })} showing={showing} onShown={() => showFolder(undefined)} close={close} />, layer)}
  </>;
}
