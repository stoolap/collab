import { object } from "../engine";
import { parseRecording, type RecordedMessage } from "../link/recording";
import { mountTsp, type Message } from "../tsp";
import { webReplayRoles } from "../tsp/role-names";
import { legacyNotifyRoles } from "./notify-switch";
import programCss from "./program.css?inline";

const host = document.querySelector<HTMLElement>("#surface")!;
const events = document.querySelector<HTMLOutputElement>("#events")!;
const input = document.querySelector<HTMLInputElement>("#recording")!;
const catalog = document.querySelector<HTMLElement>("#catalog")!;
const scenes = document.querySelector<HTMLSelectElement>("#scenes")!;
const timeline = document.querySelector<HTMLElement>("#timeline")!;
const frame = document.querySelector<HTMLInputElement>("#frame")!;
const position = document.querySelector<HTMLOutputElement>("#position")!;
let dark = matchMedia("(prefers-color-scheme: dark)").matches;
let surface: ReturnType<typeof mountTsp>;
let records: RecordedMessage[] = [];
type Frame = { end: number; at: number };
let frames: Frame[] = [];
let loadId = 0;
let reader = false;

function show(messages: Iterable<Message>) {
  surface?.dispose();
  // The log shows what was sent, never what was typed: keys and an edit's text (a secret's too) show as their length.
  // Collab's recordings play here with the live page's rules for collab's roles.
  surface = mountTsp(host, { dark, reader, css: programCss, roles: legacyNotifyRoles, send: message => {
    const body = message.verb === "k" ? { k: `${message.body.data.length} units` }
      : message.verb === "e" && message.body.ev === "edit" ? { ...message.body, text: `${String(message.body.text).length} units` } : message.body;
    events.value = JSON.stringify(body);
  } });
  for (const msg of messages) {
    // SDK screen recordings keep their tree; Collab's browser uses the inline Reader layout.
    if (reader && msg.dir === "out" && msg.verb === "o" && object(msg.body) && msg.body.mode === "screen") {
      surface.accept({ ...msg, body: { ...msg.body, mode: "inline" } });
    } else surface.accept(msg);
  }
}

document.querySelector("#theme")!.addEventListener("click", () => surface.theme(dark = !dark));

function showFrame() {
  const n = frame.valueAsNumber;
  const stop = frames[n - 1];
  if (!stop) return;
  show(records.slice(0, stop.end + 1));
  const value = `${n} / ${frames.length} · ${(stop.at / 1000).toFixed(1)} s`;
  position.value = value;
  frame.setAttribute("aria-valuetext", value);
}

async function load(source: () => Promise<string>) {
  const id = ++loadId;
  try {
    const next = Array.from(parseRecording(await source()), webReplayRoles);
    if (id !== loadId) return;
    const stops: Frame[] = [];
    let stop: Frame | undefined;
    next.forEach((record, i) => {
      if (record.dir !== "out") return;
      if (record.verb === "f") stops.push(stop = { end: i, at: record.t });
      // Keep late blobs and styles for a still-open frame, but not its close.
      else if (record.verb === "x") stop = undefined;
      else if (stop && (record.verb === "b" || record.verb === "s")) stop.end = i;
    });
    if (!stops.length) throw new Error("This recording has no drawn frame.");
    reader = next.some(({ dir, verb, body }) => dir === "out" && verb === "q" && object(body) && body.q === "hello" && body.app === "collab");
    records = next;
    frames = stops;
    frame.max = String(frames.length);
    frame.value = frame.max;
    timeline.hidden = false;
    showFrame();
  } catch (error) {
    if (id === loadId) events.value = String(error);
  }
}

async function readCorpusFile(file: string) {
  const response = await fetch(`./corpus/${file}`);
  if (!response.ok) throw new Error(`Could not open ${file} (${response.status}).`);
  return response.text();
}

function openScene() {
  if (!scenes.value) return;
  input.value = "";
  const file = scenes.value;
  void load(() => readCorpusFile(file));
}

frame.addEventListener("input", showFrame);
scenes.addEventListener("change", openScene);
input.addEventListener("change", () => {
  const file = input.files?.[0];
  if (!file) return;
  scenes.value = "";
  void load(() => file.text());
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

if (new URLSearchParams(location.search).has("corpus")) {
  void readCorpusFile("index.json").then(source => {
    const files: unknown = JSON.parse(source);
    if (!Array.isArray(files) || files.length === 0 || !files.every(file => typeof file === "string" && /^[\w-]+\.jsonl$/.test(file))) {
      throw new Error("No SDK recordings found.");
    }
    scenes.append(new Option("Choose a recording", ""), ...files.map(file => new Option(file.replace(/\.jsonl$/, ""), file)));
    catalog.hidden = false;
    if (loadId !== 0) return;
    scenes.value = files.includes("group.jsonl") ? "group.jsonl" : files[0];
    openScene();
  }).catch(error => { events.value = String(error); });
}
