// What a field will hold once the program applies the inputs sent since its
// last frame. The program owns the text: these rules only repeat what it does
// with an input, so a slow frame does not hold back what the person typed.
// Where the page cannot know the result, the prediction stops until a frame
// shows it: a late text is better than a wrong one.

/** A field's text and caret. Offsets are UTF-16. */
export type FieldValue = { readonly text: string; readonly cursor: number };

/** One input sent to the program. */
export type Input =
  /** Text at the program's caret, as keys or a paste. */
  | { readonly type: "text"; readonly text: string }
  | { readonly type: "back" | "delete" | "left" | "right" | "enter" }
  /** An `edit` event, and the value it was measured on. `kept` is the field's count of kept drafts then. */
  | { readonly type: "edit"; readonly from: number; readonly to: number; readonly text: string; readonly cursor: number; readonly on: FieldValue; readonly kept: number }
  /** A `send` event: the program takes the whole text. A refused one comes back with its frame. */
  | { readonly type: "send" }
  /** An input whose result only the program knows. */
  | { readonly type: "unknown" };

const graphemes = new Intl.Segmenter(undefined, { granularity: "grapheme" });

export const next = (text: string, at: number) => {
  for (const { index } of graphemes.segment(text)) if (index > at) return index;
  return text.length;
};
export const previous = (text: string, at: number) => {
  let last = 0;
  for (const { index } of graphemes.segment(text)) { if (index >= at) break; last = index; }
  return last;
};

const wordBefore = (text: string, at: number) => /[^ \n\t]*$/.exec(text.slice(0, at))![0];
/** The program makes an emoji of the word before a space: `:)`, `<3`. */
const face = /^(?:[:;]-?[)(DPpOo*]|:'\(|<3)[,.!?]?$/;
/** A deletion in a reference (`task://12`, or its glyph and number) takes it whole. */
const inReference = (text: string, at: number) => /:\/\/|\u00a0/.test(wordBefore(text, at) + /^[^ \n\t]*/.exec(text.slice(at))![0]);
/** Enter takes the item of an open list: a command, a name or a number. */
const listed = (text: string, at: number) => text.startsWith("/") || /^!*[@#]/.test(wordBefore(text, at));
/** The program draws a mark for the path of a file. */
export const isPath = (text: string) => /^\s*['"]?(?:[/~]|[A-Za-z]:\\|file:).{8}/.test(text) || /\.(?:png|jpe?g|gif|webp)['"]?\s*$/i.test(text);

const splice = ({ text }: FieldValue, from: number, to: number, add: string, cursor: number): FieldValue =>
  ({ text: text.slice(0, from) + add + text.slice(Math.max(from, to)), cursor });

/** The value after `input`, or undefined when only the program knows it. `kept` is the field's count of kept drafts now. */
export function apply(value: FieldValue, input: Input, kept: number): FieldValue | undefined {
  const { text, cursor } = value;
  switch (input.type) {
    case "text":
      if (/[\r\n\t]/.test(input.text) || /^\s/.test(input.text) && face.test(wordBefore(text, cursor))) return undefined;
      return splice(value, cursor, cursor, input.text, cursor + input.text.length);
    case "back": {
      if (inReference(text, cursor)) return undefined;
      const from = previous(text, cursor);
      return splice(value, from, cursor, "", from);
    }
    case "delete": return splice(value, cursor, next(text, cursor), "", cursor);
    case "left": return { text, cursor: previous(text, cursor) };
    // At the end, → takes the rest of an earlier message.
    case "right": return cursor < text.length ? { text, cursor: next(text, cursor) } : undefined;
    case "enter": return !text.trim() || listed(text, cursor) ? undefined : { text: "", cursor: 0 };
    case "send": return { text: "", cursor: 0 };
    case "edit": {
      const { on } = input;
      let at = 0;
      if (on.text.length !== text.length) {
        // Measured on the empty field of a send that the program did not take: it goes on the draft that stayed.
        // The program drops any other edit that was measured on another text.
        at = cursor - on.cursor;
        if (kept <= input.kept || at < 0 || !text.startsWith(on.text, at)) return value;
      }
      if (!input.text && input.to > input.from && inReference(text, input.to + at) || isPath(input.text)) return undefined;
      return splice(value, input.from + at, input.to + at, input.text, input.cursor + at);
    }
    case "unknown": return undefined;
  }
}
