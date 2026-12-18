import { Fragment, memo, useContext, useId, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { Node } from "../../engine";
import { localButton, text } from "../common";
import type { ViewStore } from "../store";
import { Diff, parse } from "./diff";
import { FileLinks } from "./file-link";
import { isTool, type Step } from "./fold-model";
import { Modal } from "./modal";
import { projectPath } from "./project-paths";
import { Icon } from "./symbols";
import { ChangeCounts } from "./work-meta";

type Lookup = (id: string) => Node | undefined;
type Hunk = { oldStart: number; newStart: number; lines: string[] };
export type FileChange = { path: string; from?: string; dir: string; name: string; hunks: Hunk[]; added: number; removed: number };
export type Recorded = { files: FileChange[]; added: number; removed: number };

const patches = new WeakMap<Node["props"], ReturnType<typeof parse>>();

export function recordedPatch(node: Node, lookup: Lookup) {
  let patch = patches.get(node.props);
  if (!patch) {
    patch = parse(text(node.props.text) ?? "", node.props.hunks);
    patches.set(node.props, patch);
  }
  if (!patch.hunks.length && !patch.from) return;
  const path = text(node.props.path) ?? patch.path ?? text(lookup(node.parent)?.props.target) ?? "";
  return { path, from: patch.from, hunks: patch.hunks };
}

/** The diffs that a run's finished tools recorded, by file, each file's in the order they were made. */
export function recordedChanges(steps: readonly Step[], lookup: Lookup): Recorded {
  const byPath = new Map<string, FileChange>();
  const recorded: Recorded = { files: [], added: 0, removed: 0 };
  const visit = (node: Node, done: boolean) => {
    if (node.kind === "diff") {
      const patch = done && recordedPatch(node, lookup);
      if (!patch) return;
      const { path } = patch;
      let file = byPath.get(path);
      if (!file) {
        const cut = path.lastIndexOf("/") + 1;
        file = { path, dir: path.slice(0, Math.max(0, cut - 1)), name: path.slice(cut), hunks: [], added: 0, removed: 0 };
        byPath.set(path, file);
      }
      if (patch.from) file.from = patch.from;
      for (const hunk of patch.hunks) {
        file.hunks.push({ oldStart: hunk.old, newStart: hunk.next, lines: hunk.lines });
        for (const line of hunk.lines) {
          if (line[0] === "+") file.added++;
          else if (line[0] === "-") file.removed++;
        }
      }
      return;
    }
    const own = isTool(node) ? node.props.status === "done" : done;
    for (const id of node.children) {
      const child = lookup(id);
      if (child) visit(child, own);
    }
  };
  for (const step of steps) {
    if (step.thought) continue;
    for (const id of step.members) {
      const node = lookup(id);
      if (node) visit(node, false);
    }
  }
  recorded.files = [...byPath.values()].sort((a, b) => a.dir.localeCompare(b.dir) || a.name.localeCompare(b.name));
  for (const file of recorded.files) {
    recorded.added += file.added;
    recorded.removed += file.removed;
  }
  return recorded;
}

function folders(files: readonly FileChange[]) {
  const groups: { dir: string; files: FileChange[] }[] = [];
  for (const file of files) {
    if (groups.at(-1)?.dir === file.dir) groups.at(-1)!.files.push(file);
    else groups.push({ dir: file.dir, files: [file] });
  }
  return groups;
}

function Counts({ added, removed }: { added: number; removed: number }) {
  return <span className="sf-fold-stat">{added || removed ? <ChangeCounts added={added} removed={removed} /> : "+0 −0"}</span>;
}

const fileLabel = (file: FileChange) => file.from ? `${file.from} → ${file.name}` : file.name;

function FileTip({ id, steps, store }: { id: string; steps: readonly Step[]; store: ViewStore }) {
  const { files } = recordedChanges(steps, store.node);
  const tip = useRef<HTMLSpanElement>(null);
  // Near the right edge the list moves left, so it stays inside the conversation.
  useLayoutEffect(() => {
    const el = tip.current, area = el?.closest(".sf-main-viewport") ?? el?.ownerDocument.documentElement;
    if (!el || !area) return;
    const over = el.getBoundingClientRect().right - area.getBoundingClientRect().left - area.clientWidth;
    if (over > 0) el.style.translate = `${-Math.ceil(over)}px 0`;
  }, []);
  return <span ref={tip} role="tooltip" id={id} className="sf-changes-tip">
    {files.length ? folders(files).map(group => <Fragment key={group.dir}>
      {group.dir && <span className="sf-changes-dir"><Icon name="folder" /><span className="sf-changes-name">{group.dir}</span></span>}
      {group.files.map(file => <span key={file.path} className="sf-changes-tip-file" data-nested={group.dir ? "" : undefined}>
        <Icon name="file" /><span className="sf-changes-name">{fileLabel(file)}</span><Counts added={file.added} removed={file.removed} />
      </span>)}
    </Fragment>) : <span className="sf-changes-none">No recorded diffs</span>}
  </span>;
}

function Missing({ added, removed }: { added: number; removed: number }) {
  if (added <= 0 && removed <= 0) return null;
  return <p className="sf-changes-note" role="note">
    <Counts added={Math.max(0, added)} removed={Math.max(0, removed)} /> of the run's lines {added + removed === 1 ? "has" : "have"} no
    recorded diff: a step failed, was stopped or still runs, or gave a count without a diff.
  </p>;
}

function ChangesDialog({ store, steps, added, removed, close }: {
  store: ViewStore; steps: readonly Step[]; added: number; removed: number; close(): void;
}) {
  const changes = useMemo(() => recordedChanges(steps, store.node), [steps, store]);
  const [picked, pick] = useState<string>();
  const [split, setSplit] = useState(false);
  const [at, setAt] = useState(0);
  const pane = useRef<HTMLDivElement>(null);
  const titleId = useId();
  const file = changes.files.find(item => item.path === picked) ?? changes.files[0];
  const files = useContext(FileLinks);
  const target = file && files && projectPath(files.root, file.path);
  const props = useMemo(() => file && { hunks: file.hunks, path: file.path, mode: split ? "split" : "unified" }, [file, split]);
  const count = file?.hunks.length ?? 0;
  const index = Math.min(at, Math.max(0, count - 1));
  const go = (next: number) => {
    setAt(next);
    const view = pane.current;
    if (!view) return;
    const mark = next > 0 ? view.querySelectorAll<HTMLElement>(".sf-dsep")[next - 1] : undefined;
    view.scrollTop = mark ? view.scrollTop + mark.getBoundingClientRect().top - view.getBoundingClientRect().top : 0;
  };
  const choose = (path: string) => {
    pick(path);
    setAt(0);
    if (pane.current) pane.current.scrollTop = 0;
  };
  return <Modal store={store} className="sf-changes" labelledBy={titleId} close={close}>
    <header className="sf-changes-bar">
      <Icon name="diff" /><h2 id={titleId}>Recorded changes</h2>
      <button type="button" className="sf-changes-close" data-autofocus aria-label="Close recorded changes" title="Close" onClick={close}><Icon name="x" /></button>
    </header>
    {file && props ? <div className="sf-changes-main">
      <section className="sf-changes-view" aria-label={file.path}>
        <div className="sf-changes-filebar">
          <Icon name="file" />
          <span className="sf-changes-path sf-changes-selected-path" title={file.path}>
            {file.dir && <span className="sf-changes-dir-name">{file.dir}/</span>}
            {target && files ? <button type="button" className="sf-changes-open-file" aria-label={`Open full file: ${target.path}`}
              onClick={e => void files.open({ path: target.path, returnFocus: e.currentTarget, leaveForFolder: close })}>{file.name}</button> : <b>{file.name}</b>}
          </span>
          <Counts added={file.added} removed={file.removed} />
          {count > 0 && <span className="sf-changes-tools">
            <span className="sf-changes-modes" role="group" aria-label="Layout">
              <button type="button" aria-pressed={!split} aria-label="One column" title="One column" onClick={() => setSplit(false)}><Icon name="lines" /></button>
              <button type="button" aria-pressed={split} aria-label="Two columns" title="Two columns" onClick={() => setSplit(true)}><Icon name="columns" /></button>
            </span>
            <button type="button" aria-label="Previous change" title="Previous change" disabled={index <= 0} onClick={() => go(index - 1)}><Icon name="chevron-up" /></button>
            <span className="sf-changes-count" aria-live="polite">{index + 1}/{count}</span>
            <button type="button" aria-label="Next change" title="Next change" disabled={index >= count - 1} onClick={() => go(index + 1)}><Icon name="chevron-down" /></button>
          </span>}
        </div>
        <div ref={pane} className="sf-changes-diff" tabIndex={0} aria-label={`Changes in ${file.path}`}>
          {count > 0 ? <Diff props={props} attrs={{ className: "sf sf-diff" }} /> : <p className="sf-diff-empty">Moved from {file.from}. No line changes.</p>}
        </div>
      </section>
      <nav className="sf-changes-files" aria-label="Files">
        <div className="sf-changes-files-head">Files <span className="sf-changes-n">{changes.files.length}</span><Counts added={changes.added} removed={changes.removed} /></div>
        <ul>{folders(changes.files).map(group => <Fragment key={group.dir}>
          {group.dir && <li className="sf-changes-dir" title={group.dir}><Icon name="folder" /><span className="sf-changes-name">{group.dir}</span></li>}
          {group.files.map(item => <li key={item.path}>
            <button type="button" className="sf-changes-file" aria-current={item === file ? "true" : undefined} data-nested={group.dir ? "" : undefined}
              title={item.from ? `${item.from} → ${item.path}` : item.path} onClick={() => choose(item.path)}>
              <Icon name="file" /><span className="sf-changes-name">{fileLabel(item)}</span><Counts added={item.added} removed={item.removed} />
            </button>
          </li>)}
        </Fragment>)}</ul>
        <Missing added={added - changes.added} removed={removed - changes.removed} />
      </nav>
    </div> : <div className="sf-changes-main sf-changes-empty">
      <p>This run has no recorded diffs.</p>
      <Missing added={added} removed={removed} />
    </div>}
  </Modal>;
}

type ButtonProps = { store: ViewStore; steps: readonly Step[]; added: number; removed: number };
// A frame rebuilds the run's steps; the count draws again only when one of them changed.
const sameStep = (a: Step, b: Step) => a === b || a.id === b.id && a.status === b.status && a.added === b.added && a.removed === b.removed &&
  a.members.length === b.members.length;
const sameButton = (a: ButtonProps, b: ButtonProps) => a.store === b.store && a.added === b.added && a.removed === b.removed &&
  a.steps.length === b.steps.length && a.steps.every((step, i) => sameStep(step, b.steps[i]));

/** The run head's change count: hover lists the files, a click opens their recorded diffs. */
export const ChangesButton = memo(function ChangesButton({ store, steps, added, removed }: ButtonProps) {
  const [tip, setTip] = useState(false);
  const [open, setOpen] = useState(false);
  const timer = useRef<ReturnType<typeof setTimeout>>(undefined);
  const tipId = useId();
  useLayoutEffect(() => () => clearTimeout(timer.current), []);
  const show = (on: boolean, delay = 0) => {
    clearTimeout(timer.current);
    if (delay) timer.current = setTimeout(() => setTip(on), delay);
    else setTip(on);
  };
  if (!added && !removed) return null;
  return <span className="sf-changes-at">
    <button type="button" className="sf-fold-stat sf-changes-stat" aria-haspopup="dialog" aria-describedby={tip ? tipId : undefined}
      aria-label={`Recorded changes: ${added} added, ${removed} removed`}
      onPointerEnter={() => show(true, 300)} onPointerLeave={() => show(false)}
      onFocus={e => { if (e.currentTarget.matches(":focus-visible")) show(true); }} onBlur={() => show(false)}
      {...localButton(() => { show(false); setOpen(true); })}>
      <ChangeCounts added={added} removed={removed} />
    </button>
    {tip && !open && <FileTip id={tipId} steps={steps} store={store} />}
    {open && <ChangesDialog store={store} steps={steps} added={added} removed={removed} close={() => setOpen(false)} />}
  </span>;
}, sameButton);
