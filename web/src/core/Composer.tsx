import { useId, useLayoutEffect, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import { Button } from "./Button";

/** One entry of the @ or # list: what it shows and the text it puts in place of what was typed. */
export interface Suggestion {
  id: string;
  label: ReactNode;
  detail?: ReactNode;
  insert: string;
}

export interface ComposerProps {
  value: string;
  onChange: (value: string) => void;
  onSend: (value: string) => void;
  placeholder?: string;
  /** Who it goes to, above the text. */
  to?: ReactNode;
  /** Sending: the text stays, Send waits. */
  busy?: boolean;
  disabled?: boolean;
  /** Why the last send failed; the text stays. */
  error?: string;
  label?: string;
  /** The entries for "@name" (members) or "#12" (tasks) as it is typed; none closes the list. */
  suggest?: (trigger: "@" | "#", query: string) => Suggestion[];
}

interface Open { from: number; to: number; items: Suggestion[]; active: number }

/** The "@" or "#" word that ends at the caret, if any. */
function wordAt(text: string, caret: number) {
  const m = /(^|\s)([@#])([^\s@#]*)$/.exec(text.slice(0, caret));
  return m ? { trigger: m[2] as "@" | "#", query: m[3], from: caret - m[3].length - 1 } : null;
}

/**
 * The message box. Enter sends, Shift+Enter starts a new line, and a key that is still composing a
 * letter (an input method) never sends. Typing @ or # opens a list under the caret's word; the focus
 * stays in the text: the arrows move the list's choice (aria-activedescendant), Enter or Tab takes
 * it and Esc closes the list.
 */
export function Composer({ value, onChange, onSend, placeholder, to, busy = false, disabled = false, error, label = "Message", suggest }: ComposerProps) {
  const errId = useId();
  const listId = useId();
  const box = useRef<HTMLTextAreaElement>(null);
  const [open, setOpen] = useState<Open | null>(null);
  const caretAfter = useRef<number | null>(null);

  useLayoutEffect(() => {
    if (caretAfter.current == null || !box.current) return;
    box.current.setSelectionRange(caretAfter.current, caretAfter.current);
    caretAfter.current = null;
  }, [value]);

  const look = (text: string, caret: number) => {
    const w = suggest ? wordAt(text, caret) : null;
    const items = w ? suggest!(w.trigger, w.query) : [];
    setOpen(w && items.length ? { from: w.from, to: caret, items, active: 0 } : null);
  };
  const take = (s: Suggestion) => {
    if (!open) return;
    const next = value.slice(0, open.from) + s.insert + " " + value.slice(open.to);
    caretAfter.current = open.from + s.insert.length + 1;
    setOpen(null);
    onChange(next);
  };
  const send = () => { if (!busy && !disabled && value.trim()) onSend(value); };

  const onKeyDown = (ev: KeyboardEvent<HTMLTextAreaElement>) => {
    if (ev.nativeEvent.isComposing || ev.keyCode === 229) return; // a letter is still being composed
    if (open) {
      const n = open.items.length;
      if (ev.key === "ArrowDown" || ev.key === "ArrowUp") {
        ev.preventDefault();
        setOpen({ ...open, active: (open.active + (ev.key === "ArrowDown" ? 1 : n - 1)) % n });
        return;
      }
      if (ev.key === "Enter" || ev.key === "Tab") { ev.preventDefault(); take(open.items[open.active]); return; }
      if (ev.key === "Escape") { ev.preventDefault(); ev.stopPropagation(); setOpen(null); return; }
    }
    if (ev.key !== "Enter" || ev.shiftKey) return;
    ev.preventDefault();
    send();
  };

  const optionId = (i: number) => `${listId}-${i}`;
  return (
    <form className="c-composer" data-error={error ? true : undefined} onSubmit={(ev) => { ev.preventDefault(); send(); }}>
      {to ? <div className="c-composer-to">{to}</div> : null}
      <div className="c-composer-field">
        <textarea
          ref={box}
          rows={1}
          value={value}
          placeholder={placeholder}
          aria-label={label}
          aria-invalid={error ? true : undefined}
          aria-describedby={error ? errId : undefined}
          aria-autocomplete={suggest ? "list" : undefined}
          aria-controls={open ? listId : undefined}
          aria-activedescendant={open ? optionId(open.active) : undefined}
          disabled={disabled}
          onChange={(ev) => { onChange(ev.target.value); look(ev.target.value, ev.target.selectionStart); }}
          onKeyDown={onKeyDown}
          onSelect={(ev) => {
            // the caret moved (Home, an arrow, a click): the list follows the word at the caret, or closes
            const b = ev.currentTarget;
            if (open && (b.selectionStart !== open.to || b.selectionEnd !== open.to)) {
              if (b.selectionStart === b.selectionEnd) look(b.value, b.selectionStart);
              else setOpen(null);
            }
          }}
          onBlur={() => setOpen(null)}
        />
        <Button type="submit" variant="primary" className="c-composer-send" busy={busy} disabled={disabled || !value.trim()}>Send</Button>
        {open ? (
          <ul className="c-suggest" id={listId} role="listbox" aria-label={label + " suggestions"}>
            {open.items.map((s, i) => (
              <li
                key={s.id}
                id={optionId(i)}
                role="option"
                aria-selected={i === open.active}
                className="c-suggest-item"
                onMouseDown={(ev) => { ev.preventDefault(); take(s); }}
              >
                <span>{s.label}</span>
                {s.detail ? <span className="c-suggest-detail">{s.detail}</span> : null}
              </li>
            ))}
          </ul>
        ) : null}
      </div>
      {error ? <div className="c-composer-error" id={errId} role="alert">{error}</div> : null}
    </form>
  );
}
