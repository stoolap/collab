import { createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { object } from "../engine";
import { parseRecording } from "../link/recording";
import { mountTsp } from "../tsp";
import { webReplayRoles } from "../tsp/role-names";
import programCss from "./program.css?inline";
import { workingMarkView } from "./working-mark";

async function recording(path: string) {
  const response = await fetch(path, { credentials: "omit", redirect: "error" });
  if (!response.ok) throw new Error("The replay is not available.");
  return Array.from(parseRecording(await response.text()), webReplayRoles)
    .filter(({ dir, verb }) => dir === "out" && verb !== "x");
}

export async function mountSiteReplay(action = "") {
  const host = document.querySelector<HTMLElement>("#site-surface")!;
  const still = document.querySelector<HTMLElement>("#site-still")!;
  const bar = document.querySelector<HTMLElement>("#site-playback")!;
  const chapters = [...document.querySelectorAll<HTMLElement>("#site-chapters [data-at]")];
  const play = bar.querySelector<HTMLButtonElement>("[data-play]")!;
  const previous = bar.querySelector<HTMLButtonElement>("[data-previous]")!;
  const next = bar.querySelector<HTMLButtonElement>("[data-next]")!;
  const status = bar.querySelector<HTMLOutputElement>("output")!;
  const count = bar.querySelector<HTMLElement>("#site-chapter-count");
  const description = document.querySelector<HTMLElement>("#site-description");
  const clock = document.querySelector<HTMLElement>("#site-chapter-time");
  const mark = document.querySelector<HTMLElement>("#site-working");
  const logo = host.querySelector<SVGSVGElement>(".session-loading svg");
  const WorkingMark = logo && workingMarkView(logo);
  let markRoot: Root | undefined;
  const clocks = chapters.map(chapter => Number(chapter.dataset.at));
  const approve = await recording(host.dataset.approve!);
  let alternate = action === "send-back" ? recording(host.dataset.sendBack!) : undefined;
  const firstBranch = await (alternate ?? approve);
  const initial = chapters.findIndex(chapter => chapter.hasAttribute("aria-current"));
  const panel = document.createElement("div");
  panel.className = "site-live";
  panel.style.visibility = "hidden";
  host.append(panel);
  let ready!: () => void;
  const drawn = new Promise<void>(resolve => { ready = resolve; });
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
    if (mark) mark.hidden = true;
    markRoot?.render(null);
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
      previous.setAttribute("aria-disabled", String(chapter === 0));
      next.setAttribute("aria-disabled", String(chapter === chapters.length - 1));
      const { label, time, description: note } = chapters[chapter].dataset;
      const progress = `${chapter + 1} of ${chapters.length}`;
      status.value = `${label ?? chapters[chapter].textContent} · ${progress}`;
      if (count) count.textContent = progress;
      if (clock && time) clock.textContent = `${time} · ${label}`;
      if (description && note) description.textContent = note;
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
      css: `${programCss}\n:is(.cb-dock, .cb-toast-layer, button:not([data-id$=".plan.actions.approve"], [data-id$=".plan.actions.back"], .cb-work-line), a, input, textarea, select) { display: none !important; }`,
      firstDraw() {
        still.hidden = true;
        panel.style.visibility = "";
        bar.hidden = false;
        ready();
      },
      send(message) {
        if (chapter !== initial || message.verb !== "e") return;
        const body: unknown = message.body;
        if (!object(body)) return;
        const { ev, id, act } = body;
        if (ev !== "action" || act !== "click" || typeof id !== "string") return;
        if (id.endsWith(".plan.actions.approve")) {
          // Rewinding the alternate recording can put the original plan back on screen.
          const branch = records !== approve && at >= revisedTime(records) ? records : approve;
          seek(clocks[initial + 1], branch);
        }
        if (id.endsWith(".plan.actions.back")) {
          pause();
          const current = surface;
          alternate ??= recording(host.dataset.sendBack!).catch(error => {
            alternate = undefined;
            throw error;
          });
          void alternate.then(branch => {
            if (surface !== current) return;
            seek(revisedTime(branch), branch);
            status.value = "The revised plan waits for approval.";
          }).catch(() => {
            if (surface === current) status.value = "Collab could not open the revised plan. Try Send back again.";
          });
        }
      },
    });
    paint(to);
  }

  function revisedTime(branch: typeof approve) {
    return branch.find(({ t }) => t > clocks[initial] && t < clocks[initial + 1])!.t;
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
    if (mark && WorkingMark) {
      mark.hidden = false;
      markRoot ??= createRoot(mark);
      markRoot.render(createElement(WorkingMark, { active: true }));
    }
    timer = requestAnimationFrame(tick);
  };
  previous.onclick = () => { if (chapter > 0) seek(clocks[chapter - 1]); };
  next.onclick = () => { if (chapter < clocks.length - 1) seek(clocks[chapter + 1]); };
  bar.querySelector<HTMLButtonElement>("[data-reset]")!.onclick = () => seek(clocks[0], approve);
  for (const [i, chapter] of chapters.entries()) {
    let button = chapter.querySelector("button");
    if (!button) {
      button = document.createElement("button");
      button.type = "button";
      button.textContent = chapter.textContent;
      chapter.replaceChildren(button);
    }
    button.onclick = () => seek(clocks[i]);
  }
  const index = action === "approve" || action === "next" ? initial + 1
    : action === "previous" ? initial - 1
    : action.startsWith("chapter-") ? Number(action.slice(8))
    : action === "reset" ? 0 : initial;
  seek(action === "send-back" ? revisedTime(firstBranch) : clocks[index], firstBranch);
  if (action === "send-back") status.value = "The revised plan waits for approval.";
  if (action === "play") play.click();
  return drawn;
}
