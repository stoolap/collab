import { useId, useLayoutEffect, useMemo, useRef, useState } from "react";
import { localButton } from "../common";
import type { ViewStore } from "../store";
import { Modal } from "./modal";

/** How a file ends its lines. A text area keeps only `\n`, so a CRLF file gets its `\r` back when it is saved;
 * a file with both, or a lone `\r`, cannot be given back byte for byte and is not edited. */
export type LineEnds = "lf" | "crlf" | "mixed";

export function lineEnds(text: string): LineEnds {
  let crlf = 0, lf = 0;
  for (let at = text.indexOf("\n"); at >= 0; at = text.indexOf("\n", at + 1)) {
    lf++;
    if (text[at - 1] === "\r") crlf++;
  }
  const cr = text.split("\r").length - 1;
  if (cr !== crlf || crlf && crlf !== lf) return "mixed";
  return crlf ? "crlf" : "lf";
}

/** The text the editor shows, and the text a save writes back. */
export const editorText = (text: string, ends: LineEnds) => ends === "crlf" ? text.replaceAll("\r\n", "\n") : text;
export const diskText = (text: string, ends: LineEnds) => ends === "crlf" ? text.replaceAll("\n", "\r\n") : text;

/** What Tab inserts: a tab when the file indents with tabs, else its narrowest indent of two or more spaces, else four. */
export function indentUnit(text: string) {
  if (/^\t/m.test(text)) return "\t";
  let unit = 0;
  for (const [, spaces] of text.matchAll(/^( {2,})\S/gm)) {
    if (!unit || spaces.length < unit) unit = spaces.length;
    if (unit === 2) break;
  }
  return " ".repeat(unit || 4);
}

const lineCount = (text: string) => {
  let lines = 1;
  for (let at = text.indexOf("\n"); at >= 0; at = text.indexOf("\n", at + 1)) lines++;
  return lines;
};

/**
 * The browser's own text area over a file, with line numbers beside it: lines do not wrap, so each number stays
 * beside its line. Tab indents; Esc leaves the field, so a second Esc closes the window.
 */
export function FileEditor({ initial, label, indent, onText, onLeave }: {
  initial: string; label: string; indent: string; onText(text: string): void; onLeave(): void;
}) {
  const area = useRef<HTMLTextAreaElement>(null);
  const [lines, setLines] = useState(() => lineCount(initial));
  // Only the numbers in view are drawn: a column of every number in a long file is laid out again on each key.
  const [view, setView] = useState({ top: 0, height: 0, line: 1 });
  const measure = () => {
    const el = area.current;
    if (el) setView({ top: el.scrollTop, height: el.clientHeight, line: parseFloat(getComputedStyle(el).lineHeight) || 1 });
  };
  useLayoutEffect(() => {
    measure();
    // Measured in the next frame: a state change inside the observer would lay out again in the same frame.
    const sizes = new ResizeObserver(() => requestAnimationFrame(measure));
    sizes.observe(area.current!);
    return () => sizes.disconnect();
  }, []);
  const first = Math.min(lines - 1, Math.floor(view.top / view.line));
  const count = Math.min(lines - first, Math.ceil(view.height / view.line) + 1);
  const numbers = useMemo(() => Array.from({ length: count }, (_, i) => first + i + 1).join("\n"), [first, count]);
  return <div className="sf-file-editor" style={{ ["--sf-file-digits" as string]: String(lines).length }}>
    <div className="sf-file-gutter" aria-hidden="true">
      <div style={{ transform: `translateY(${first * view.line - view.top}px)` }}>{numbers}</div>
    </div>
    <textarea ref={area} defaultValue={initial} wrap="off" spellCheck={false} autoCapitalize="off" autoComplete="off" autoCorrect="off"
      aria-label={label} autoFocus
      onInput={e => {
        const text = e.currentTarget.value;
        setLines(lineCount(text));
        onText(text);
      }}
      onScroll={measure}
      onPaste={e => e.stopPropagation()}
      onKeyDown={e => {
        if (e.key === "Escape") {
          e.preventDefault();
          e.stopPropagation();
          onLeave();
        } else if (e.key === "Tab" && !e.shiftKey && !e.ctrlKey && !e.metaKey && !e.altKey) {
          e.preventDefault();
          e.stopPropagation();
          // insertText keeps the browser's undo; a browser without it gets the text without undo.
          const area = e.currentTarget;
          if (!document.execCommand("insertText", false, indent)) {
            area.setRangeText(indent, area.selectionStart, area.selectionEnd, "end");
            area.dispatchEvent(new Event("input", { bubbles: true }));
          }
        }
      }} />
  </div>;
}

export type Choice = { label: string; act(): void; primary?: boolean; focus?: boolean };

/** A question over the file window; Esc or a press outside it is its last choice, Cancel. */
export function FileQuestion({ store, title, body, choices }: { store: ViewStore; title: string; body: string; choices: Choice[] }) {
  const id = useId();
  return <Modal store={store} labelledBy={id} className="sf-changes sf-file-question" close={() => choices.at(-1)?.act()}>
    <h2 id={id}>{title}</h2>
    <p>{body}</p>
    <div className="sf-file-choices">{choices.map(choice =>
      <button key={choice.label} type="button" data-variant={choice.primary ? "primary" : undefined} data-autofocus={choice.focus || undefined}
        {...localButton(choice.act)}>{choice.label}</button>)}</div>
  </Modal>;
}
