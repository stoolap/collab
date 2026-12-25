import { memo, useId, useLayoutEffect, useMemo, useRef, useState } from "react";
import { localButton } from "../common";
import { highlight, language, supportsHighlight } from "../content/highlight";
import { sourceLanguage, type SourceColors } from "../content/source-colors";
import { coloredLine, useSourceColors, type SourceSyntax } from "../content/source-syntax";
import type { ViewStore } from "../store";
import { Modal } from "./modal";
import { Keys } from "./symbols";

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

// The source view colors each line on its own. Find the visible slice from the closer end,
// without splitting a large file on every input. Keep native text for unusually long lines.
function visibleLines(text: string, lines: number, first: number, count: number) {
  let start = 0;
  if (first <= lines / 2) {
    for (let i = 0; i < first; i++) start = text.indexOf("\n", start) + 1;
  } else {
    let last = text.length;
    for (let i = lines - 1; i >= first; i--) last = text.lastIndexOf("\n", last - 1);
    start = last + 1;
  }
  const rows = [];
  for (let i = 0; i < count; i++) {
    const next = text.indexOf("\n", start);
    const end = next === -1 ? text.length : next;
    if (end - start > 4096) return undefined;
    rows.push(text.slice(start, end));
    start = end + 1;
  }
  return rows;
}

const ColorLine = memo(function ColorLine({ text, lang, colors, row }: { text: string; lang: string; colors?: SourceColors; row: number }) {
  return <>{colors ? coloredLine(text, colors, row) : highlight(text, lang)}{"\n"}</>;
});

/**
 * The browser's own text area over a file, with line numbers beside it: lines do not wrap, so each number stays
 * beside its line. Tab indents; Esc leaves the field, so a second Esc closes the window.
 */
export function FileEditor({ initial, path, label, indent, syntax, onText, onLeave }: {
  initial: string; path: string; label: string; indent: string; syntax: SourceSyntax; onText(text: string): void; onLeave(): void;
}) {
  const area = useRef<HTMLTextAreaElement>(null);
  const lang = language(undefined, path);
  const [source, setSource] = useState(initial);
  const lines = useMemo(() => lineCount(source), [source]);
  const [composing, setComposing] = useState(false);
  const grammar = sourceLanguage(path);
  const colors = useSourceColors(syntax, grammar, composing ? "" : source, source === initial ? 0 : 120);
  // Only the numbers in view are drawn: a column of every number in a long file is laid out again on each key.
  const [view, setView] = useState({ top: 0, left: 0, width: 0, height: 0, line: 1 });
  const measure = () => {
    const el = area.current;
    if (!el) return;
    const css = getComputedStyle(el);
    const height = el.clientHeight;
    // At fractional zoom the native line box can differ from the computed line height.
    // Read its total length when the text scrolls, so rounding does not accumulate at deep lines.
    const line = el.scrollHeight > height
      ? (el.scrollHeight - parseFloat(css.paddingTop) - parseFloat(css.paddingBottom)) / lines
      : parseFloat(css.lineHeight) || 1;
    setView({ top: el.scrollTop, left: el.scrollLeft, width: el.clientWidth, height, line });
  };
  useLayoutEffect(() => {
    measure();
    // Measured in the next frame: a state change inside the observer would lay out again in the same frame.
    const sizes = new ResizeObserver(() => requestAnimationFrame(measure));
    sizes.observe(area.current!);
    return () => sizes.disconnect();
  }, [lines]);
  const first = Math.max(0, Math.min(lines - 1, Math.floor(view.top / view.line)));
  const count = Math.min(lines - first, Math.ceil(view.height / view.line) + 1);
  const numbers = useMemo(() => Array.from({ length: count }, (_, i) => first + i + 1).join("\n"), [first, count]);
  const colored = grammar ? !!colors : supportsHighlight(lang);
  const rows = useMemo(() => colored && view.height && !composing
    ? visibleLines(source, lines, first, count) : undefined, [colored, view.height, composing, source, lines, first, count]);
  const y = first * view.line - view.top;
  return <div className="cb-file-editor" data-colored={rows ? "" : undefined} style={{ ["--cb-file-digits" as string]: String(lines).length }}>
    <div className="cb-file-gutter" aria-hidden="true">
      <div style={{ transform: `translateY(${y}px)` }}>{numbers}</div>
    </div>
    {rows && <div className="cb-file-colors" aria-hidden="true" style={{ width: view.width, height: view.height }}>
      <div style={{ transform: `translate(${-view.left}px, ${y}px)` }}>
        {rows.map((text, index) => <ColorLine key={first + index} text={text} lang={lang} colors={colors} row={first + index} />)}
      </div>
    </div>}
    <textarea ref={area} defaultValue={initial} wrap="off" spellCheck={false} autoCapitalize="off" autoComplete="off" autoCorrect="off"
      aria-label={label} autoFocus
      onInput={e => {
        const text = e.currentTarget.value;
        setSource(text);
        onText(text);
      }}
      onScroll={measure}
      onCompositionStart={() => setComposing(true)}
      onCompositionEnd={() => setComposing(false)}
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
export function FileQuestion({ store, title, path, body, choices }: { store: ViewStore; title: string; path: string; body: string; choices: Choice[] }) {
  const id = useId();
  const cancel = choices.at(-1);
  return <Modal store={store} labelledBy={id} className="cb-changes cb-file-question" close={() => cancel?.act()}>
    <h2 id={id}>{title}</h2>
    <div className="cb-file-question-path">{path}</div>
    <p>{body}</p>
    <div className="cb-file-choices">{choices.map(choice => {
      const keys = choice === cancel ? "Esc" : choice.primary ? "Enter" : undefined;
      return <button key={choice.label} type="button" className="cb-button" data-autofocus={choice.focus || undefined}
        data-variant={choice === cancel ? "quiet" : choice.primary ? "primary" : "default"} {...localButton(choice.act)}>
        <span className="cb-btn-label">{choice.label}</span>
        {keys && <Keys keys={keys} attrs={{ className: "cb-kbd", "aria-hidden": "true" }} />}
      </button>;
    })}</div>
  </Modal>;
}
