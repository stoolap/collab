import { useCallback, useSyncExternalStore } from "react";
import { flushSync } from "react-dom";
import { createRoot } from "react-dom/client";
import registry from "../registry.json";
import { applyValues, values } from "./core";
import { Replay } from "./engine/replay";
import { type RecordedMessage, parseRecording } from "./link";
import { TspRegion } from "./screens/tsp-region";
import { TspStore } from "./screens/tsp-store";
import { TspStream } from "./screens/tsp-stream";

const root = createRoot(document.querySelector("#surfaces")!);
const result = document.querySelector<HTMLOutputElement>("#result")!;
const theme = document.querySelector<HTMLSelectElement>("#theme")!;
const stores = new Map<string, TspStore>();
const benchmark = new URLSearchParams(location.search).has("bench");
const times: { apply: number; draw: number }[] = [];
let messages: RecordedMessage[] = [];
let cursor = 0;
let start = 0;
let applied: number | undefined;

/** A surface's roots; the talk (`main`) as the design draws it. */
function Roots({ store }: { store: TspStore }) {
  const subscribe = useCallback((notify: () => void) => store.subscribe("", notify), [store]);
  const roots = useSyncExternalStore(subscribe, store.roots);
  return <>{roots.map(id => id === "main" ? <TspStream key={id} store={store} id={id} /> : <TspRegion key={id} store={store} id={id} />)}</>;
}

function draw() {
  root.render([...stores].map(([id, store]) => <Roots key={id} store={store} />));
}

function replay() {
  return new Replay(registry, {
    update(surface, delta) {
      if (benchmark && delta) applied = performance.now();
      let store = stores.get(surface.id);
      if (!store) {
        store = new TspStore(registry, event => { result.textContent = `Recorded action: ${event.node} / ${event.action}`; });
        stores.set(surface.id, store);
        draw();
      }
      store.update(surface, delta);
    },
    close(id) {
      stores.get(id)?.update();
      stores.delete(id);
      draw();
    },
    warn(message) { result.textContent = message; },
  });
}

let player = replay();
function load(source: string) {
  messages = [...parseRecording(source)];
  cursor = 0;
  times.length = 0;
  stores.clear();
  draw();
  player = replay();
  result.textContent = "Recording ready.";
}

function step() {
  const message = messages[cursor++];
  applied = undefined;
  if (benchmark) start = performance.now();
  flushSync(() => player.accept(message));
  if (applied !== undefined) times.push({ apply: applied - start, draw: performance.now() - applied });
}

function applyTheme() {
  const selected = theme.value === "github-dark" ? "github-dark" : "github-light";
  applyValues(values, selected);
}
applyTheme();
theme.addEventListener("change", applyTheme);
document.querySelector("#step")!.addEventListener("click", () => { if (cursor < messages.length) step(); });
document.querySelector("#run")!.addEventListener("click", () => {
  while (cursor < messages.length && messages[cursor].verb !== "x") step();
  if (benchmark) result.textContent = JSON.stringify(times);
});
document.querySelector<HTMLInputElement>("#recording")!.addEventListener("change", async event => {
  const file = (event.currentTarget as HTMLInputElement).files?.[0];
  if (file) try { load(await file.text()); } catch (error) { result.textContent = String(error); }
});
const response = await fetch(new URL("../fixtures/short.jsonl", import.meta.url));
if (response.ok) load(await response.text());
else result.textContent = `Could not load the sample recording (${response.status}).`;
