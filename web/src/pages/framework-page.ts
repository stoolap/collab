import { parseRecording } from "../link";
import { mountTsp, type Message } from "../tsp";

const host = document.querySelector<HTMLElement>("#surface")!;
const events = document.querySelector<HTMLOutputElement>("#events")!;
const input = document.querySelector<HTMLInputElement>("#recording")!;
let dark = matchMedia("(prefers-color-scheme: dark)").matches;
let surface: ReturnType<typeof mountTsp>;

function show(messages: Iterable<Message>) {
  surface?.dispose();
  // The log shows what was sent, never what was typed: keys and an edit's text (a secret's too) show as their length.
  surface = mountTsp(host, { dark, send: message => {
    const body = message.verb === "k" ? { k: `${message.body.data.length} units` }
      : message.verb === "e" && message.body.ev === "edit" ? { ...message.body, text: `${String(message.body.text).length} units` } : message.body;
    events.value = JSON.stringify(body);
  } });
  for (const msg of messages) surface.accept(msg);
}

document.querySelector("#theme")!.addEventListener("click", () => surface.theme(dark = !dark));
input.addEventListener("change", async () => {
  const file = input.files?.[0];
  if (!file) return;
  try {
    const records = [...parseRecording(await file.text())];
    // An inspection of a recording holds the last drawn frame, not the blank screen after exit.
    show(records.at(-1)?.verb === "x" ? records.slice(0, -1) : records);
  } catch (error) {
    events.value = String(error);
  }
});

// An independent program supplies its own tree and style, not layout code.
show([
  { dir: "out", verb: "q", body: { q: "hello", v: [1], app: "field-notes" } },
  { dir: "out", verb: "o", body: { id: "notes", mode: "screen", font: "sans", role: "field.notes" } },
  { dir: "out", verb: "s", body: { sf: "notes", name: "notes", css: '[data-role="page"] {padding: 20px; max-width: 480px; margin: 0 auto; width: 100%}' } },
  { dir: "out", verb: "f", body: { sf: "notes", s: 1, ops: [
    ["add", "main", "notes", null, { id: "main", k: "col", c: [{ id: "page", k: "col", p: { gap: "lg", role: "page" }, c: [
      { id: "station", k: "rule", p: { variant: "pin", label: "Field station 7", time: "06:25" } },
      { id: "instruments", k: "card", p: { head: "Instruments ready", icon: "check", meta: "North trail", status: "done", collapsible: true }, c: [
        { id: "log", k: "empty", p: { title: "No observations yet", text: "The first reading is due at sunrise.", icon: "" } },
      ] },
    ] }] }],
    ["add", "dock", "notes", null, { id: "dock", k: "col", c: [{ id: "footer", k: "rule", p: { label: "Readings saved on this device" } }] }],
  ] } },
]);
