import registry from "../registry.json";
import { Replay } from "./engine/replay";
import { type RecordedMessage, parseRecording } from "./link";
import { PlainReplay } from "./screens/plain-replay";

const viewport = document.querySelector<HTMLElement>("#viewport")!;
const warning = document.querySelector<HTMLOutputElement>("#warning")!;
const hidden = document.querySelector<HTMLInputElement>("#hidden")!;
const views = new Map<string, PlainReplay>();
let messages: RecordedMessage[] = [];
let index = 0;
let replay: Replay;

function load(text: string) {
  messages = [...parseRecording(text)];
  index = 0;
  for (const view of views.values()) view.close();
  views.clear();
  viewport.replaceChildren();
  warning.textContent = "";
  replay = new Replay(registry, {
    update(surface, delta) {
      let view = views.get(surface.id);
      if (!view) {
        const pane = document.createElement("div");
        pane.style.cssText = "height:100%; overflow:auto; overflow-anchor:none";
        viewport.append(pane);
        view = new PlainReplay(pane);
        views.set(surface.id, view);
      }
      view.update(surface, delta);
    },
    close(id) {
      views.get(id)?.close();
      views.delete(id);
    },
    warn(message) { warning.textContent = message; },
  });
  visibility();
}

function visibility() { replay?.visibility(document.hidden || hidden.checked); }
hidden.addEventListener("change", visibility);
document.addEventListener("visibilitychange", visibility);
document.querySelector("#step")!.addEventListener("click", () => {
  if (index < messages.length) replay.accept(messages[index++]);
});
document.querySelector("#run")!.addEventListener("click", () => {
  while (index < messages.length && messages[index].verb !== "x") replay.accept(messages[index++]);
});
document.querySelector<HTMLInputElement>("#recording")!.addEventListener("change", async event => {
  const file = (event.target as HTMLInputElement).files?.[0];
  if (!file) return;
  try { load(await file.text()); }
  catch (error) { warning.textContent = String(error); }
});

const bench = new URLSearchParams(location.search).get("bench");
if (bench === "full" || bench === "window") {
  const { measureScroll } = await import("./screens/scroll-bench");
  warning.textContent = JSON.stringify(await measureScroll(viewport, registry, bench === "full"));
} else {
  try {
    const response = await fetch(new URL("../fixtures/short.jsonl", import.meta.url));
    if (!response.ok) throw new Error(`Could not load the sample recording (${response.status})`);
    load(await response.text());
  } catch (error) {
    warning.textContent = String(error);
  }
}
