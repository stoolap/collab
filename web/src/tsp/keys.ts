// What Tern writes to the program's input for a key, a paste and IME text. The
// host writes it to the program unchanged, so the program reads the web as it
// reads Tern: the kitty keyboard protocol (flag 1, as the SDK asks) or legacy
// xterm keys, and bracketed paste.

export interface KeyModes { kitty: boolean; paste: boolean }
export type Key = Pick<KeyboardEvent, "key" | "code" | "shiftKey" | "ctrlKey" | "altKey" | "metaKey">;

const CSI = "\x1b[";
// Keys with a legacy `CSI n ~` or `CSI 1;m X` form. F3 is `13~` in kitty (CSI R is a cursor report).
const tilde: Record<string, number> = { Insert: 2, Delete: 3, PageUp: 5, PageDown: 6, F5: 15, F6: 17, F7: 18, F8: 19, F9: 20, F10: 21, F11: 23, F12: 24 };
const letter: Record<string, string> = { ArrowUp: "A", ArrowDown: "B", ArrowRight: "C", ArrowLeft: "D", Home: "H", End: "F", F1: "P", F2: "Q", F4: "S" };
const legacy: Record<string, string> = { Enter: "\r", Tab: "\t", Backspace: "\x7f", Escape: "\x1b" };
const codes: Record<string, number> = { Enter: 13, Tab: 9, Backspace: 127, Escape: 27 };

/** Drop ESC and the other C0 and C1 controls but tab and line breaks: pasted text cannot end a paste or forge a TSP event. */
export const clean = (text: string) => text.replace(/[\x00-\x08\x0b\x0c\x0e-\x1f\x7f-\x9f]/g, "");

export const paste = (text: string, modes: KeyModes) => modes.paste ? `${CSI}200~${clean(text)}${CSI}201~` : clean(text);

const modifiers = (e: Key) => (e.shiftKey ? 1 : 0) | (e.altKey ? 2 : 0) | (e.ctrlKey ? 4 : 0) | (e.metaKey ? 8 : 0);

// The key without shift, as kitty names it: `a` for ⇧A, `1` for ⇧1.
function base(e: Key) {
  const code = e.code;
  if (/^Key[A-Z]$/.test(code)) return code.slice(3).toLowerCase();
  if (/^Digit\d$/.test(code)) return code.slice(5);
  if (code === "Space") return " ";
  return [...e.key].length === 1 ? e.key.toLowerCase() : undefined;
}

/** A key's bytes, or undefined for a key that writes nothing (a lone modifier, a dead key). Text keys go as their text. */
export function encode(e: Key, modes: KeyModes): string | undefined {
  const mods = modifiers(e);
  const m = mods ? `;${mods + 1}` : "";
  const named = tilde[e.key] ?? (e.key === "F3" && modes.kitty ? 13 : undefined);
  if (named !== undefined) return `${CSI}${named}${m}~`;
  const final = letter[e.key] ?? (e.key === "F3" ? "R" : undefined);
  if (final) return mods ? `${CSI}1${m}${final}` : (/^F/.test(e.key) && !modes.kitty ? "\x1bO" : CSI) + final;
  if (e.key in codes) {
    if (!mods) return modes.kitty ? (e.key === "Escape" ? `${CSI}27u` : legacy[e.key]) : legacy[e.key];
    if (modes.kitty) return `${CSI}${codes[e.key]}${m}u`;
    if (e.key === "Tab" && mods === 1) return `${CSI}Z`;
    return (e.altKey ? "\x1b" : "") + (e.key === "Backspace" && e.ctrlKey ? "\b" : legacy[e.key]);
  }
  const key = base(e);
  if (key === undefined) return;
  if (!(mods & ~1)) return [...e.key].length === 1 || e.key === " " ? e.key : undefined;
  if (modes.kitty) return `${CSI}${key.codePointAt(0)}${m}u`;
  if (e.metaKey) return;
  let text = e.shiftKey ? e.key : key;
  if (e.ctrlKey) {
    const at = text.toUpperCase().charCodeAt(0);
    if (text === " " || text === "2" || text === "@") text = "\0";
    else if (at >= 64 && at <= 95) text = String.fromCharCode(at & 0x1f);
    else return;
  }
  return (e.altKey ? "\x1b" : "") + text;
}
