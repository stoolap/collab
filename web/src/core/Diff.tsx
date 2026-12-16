export interface DiffLine {
  kind: "hunk" | "add" | "del" | "ctx";
  /** Line numbers in the old and the new file. */
  old?: number;
  new?: number;
  text: string;
  /** Changed words: [from, to) in UTF-16 units of text. */
  marks?: [number, number][];
}

const SIGN = { add: "+", del: "−", ctx: " ", hunk: "" } as const;
const SAID = { add: "added", del: "removed", ctx: "", hunk: "" } as const;

function marked(text: string, marks: [number, number][] = []) {
  const out = [];
  let at = 0;
  for (const [from, to] of [...marks].sort((a, b) => a[0] - b[0])) {
    if (from < at || to <= from || to > text.length) continue;
    if (from > at) out.push(text.slice(at, from));
    out.push(<mark key={from}>{text.slice(from, to)}</mark>);
    at = to;
  }
  if (at < text.length) out.push(text.slice(at));
  return out;
}

/** A diff as given: the core draws lines, it does not compute them. */
export function Diff({ lines, label }: { lines: DiffLine[]; label: string }) {
  return (
    <div className="c-diff" role="region" aria-label={label} tabIndex={0}>
      {lines.length === 0 ? <div className="c-diff-empty">No changes</div> : null}
      {lines.map((l, i) => (
        <div key={i} className="c-diff-line" data-kind={l.kind}>
          <span className="c-diff-ln" aria-hidden="true">{l.old ?? ""}</span>
          <span className="c-diff-ln" aria-hidden="true">{l.new ?? ""}</span>
          <span className="c-diff-sign" aria-hidden="true">{SIGN[l.kind]}</span>
          <span>
            {SAID[l.kind] ? <span className="c-sr">{SAID[l.kind]}: </span> : null}
            {marked(l.text, l.marks)}
          </span>
        </div>
      ))}
    </div>
  );
}
