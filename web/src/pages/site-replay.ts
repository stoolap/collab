import { object } from "../engine";
import { parseRecording } from "../link/recording";
import { mountTsp } from "../tsp";
import { webReplayRoles } from "../tsp/role-names";
import programCss from "./program.css?inline";

const host = document.querySelector<HTMLElement>("#site-surface")!;
const still = document.querySelector<HTMLElement>("#site-still")!;
const bar = document.querySelector<HTMLElement>("#site-playback")!;
const chapters = [...document.querySelectorAll<HTMLElement>("#site-chapters [data-at]")];
const play = bar.querySelector<HTMLButtonElement>("[data-play]")!;
const previous = bar.querySelector<HTMLButtonElement>("[data-previous]")!;
const next = bar.querySelector<HTMLButtonElement>("[data-next]")!;
const status = bar.querySelector<HTMLOutputElement>("output")!;
const clocks = chapters.map(chapter => Number(chapter.dataset.at));

async function recording(path: string) {
  const response = await fetch(path, { credentials: "omit", redirect: "error" });
  if (!response.ok) throw new Error("The replay is not available.");
  return Array.from(parseRecording(await response.text()), webReplayRoles)
    .filter(({ dir, verb }) => dir === "out" && verb !== "x");
}

async function start() {
  const approve = await recording(host.dataset.approve!);
  let alternate: Promise<typeof approve> | undefined;
  const initial = chapters.findIndex(chapter => chapter.hasAttribute("aria-current"));
  const panel = document.createElement("div");
  panel.style.visibility = "hidden";
  host.append(panel);
  let surface: ReturnType<typeof mountTsp> | undefined;
  let chapter = initial;
  let records = approve;
  let cursor = 0;
  let at = clocks[initial];
  let timer: number | undefined;
  let started = 0;

  function pause() {
    if (timer !== undefined) cancelAnimationFrame(timer);
    timer = undefined;
    play.textContent = "Play";
  }

  function paint(to: number) {
    at = to;
    while (cursor < records.length && records[cursor].t <= to) {
      const msg = records[cursor++];
      if (msg.verb === "o" && object(msg.body)) surface!.accept({ ...msg, body: { ...msg.body, mode: "inline" } });
      else surface!.accept(msg);
    }
    const later = clocks.findIndex(clock => clock > to);
    const index = later === -1 ? clocks.length - 1 : later - 1;
    if (index !== chapter || !status.value) {
      chapter = index;
      chapters.forEach((item, i) => {
        if (i === chapter) item.setAttribute("aria-current", "step");
        else item.removeAttribute("aria-current");
      });
      previous.disabled = chapter === 0;
      next.disabled = chapter === chapters.length - 1;
      status.value = `${chapters[chapter].textContent} · ${chapter + 1} of ${chapters.length}`;
    }
  }

  function seek(to: number, branch = records) {
    pause();
    surface?.dispose();
    records = branch;
    cursor = 0;
    status.value = "";
    surface = mountTsp(panel, {
      reader: true,
      css: `${programCss}\n:is(.cb-dock, .cb-toast-layer, button:not(.cb-tool-ask-btn, .cb-work-line), a, input, textarea, select) { display: none !important; }`,
      firstDraw() {
        still.hidden = true;
        panel.style.visibility = "";
        bar.hidden = false;
      },
      send(message) {
        if (chapter !== initial || message.verb !== "e") return;
        const body: unknown = message.body;
        if (!object(body)) return;
        const { ev, id, act } = body;
        if (ev !== "action" || typeof id !== "string" || !/\.plan\.approve\d+$/.test(id)) return;
        if (act === "allow") seek(clocks[initial + 1]);
        if (act === "deny") {
          pause();
          const current = surface;
          alternate ??= recording(host.dataset.sendBack!).catch(error => {
            alternate = undefined;
            throw error;
          });
          void alternate.then(branch => {
            if (surface !== current) return;
            const revised = branch.find(({ t }) => t > clocks[initial] && t < clocks[initial + 1]);
            if (!revised) return;
            seek(revised.t, branch);
            status.value = "The revised plan waits for approval.";
          }).catch(() => {
            if (surface === current) status.value = "Collab could not open the revised plan. Try Send back again.";
          });
        }
      },
    });
    paint(to);
  }

  function tick(now: number) {
    const end = clocks.at(-1)!;
    paint(Math.min(end, now - started));
    if (at < end) timer = requestAnimationFrame(tick);
    else pause();
  }

  play.onclick = () => {
    if (timer !== undefined) return pause();
    if (at === clocks.at(-1)) seek(clocks[0], approve);
    started = performance.now() - at;
    play.textContent = "Pause";
    timer = requestAnimationFrame(tick);
  };
  previous.onclick = () => seek(clocks[chapter - 1]);
  next.onclick = () => seek(clocks[chapter + 1]);
  bar.querySelector<HTMLButtonElement>("[data-reset]")!.onclick = () => seek(clocks[0], approve);
  for (const [i, chapter] of chapters.entries()) {
    const button = document.createElement("button");
    button.type = "button";
    button.textContent = chapter.textContent;
    button.onclick = () => seek(clocks[i]);
    chapter.replaceChildren(button);
  }
  seek(clocks[initial]);
}

void start().catch(error => console.error(error));
