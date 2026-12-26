import { createElement } from "react";
import { object } from "../engine";
import { parseRecording } from "../link/recording";
import { mountTsp } from "../tsp";
import { passiveImage } from "../tsp/kinds/image";
import { memberBar } from "../tsp/kinds/member-bar";
import { webReplayRoles } from "../tsp/role-names";
import { SystemNotices } from "./notify";
import { notifySwitch } from "./notify-switch";
import { ThemeSwitch } from "./theme-switch";
import { workingMark } from "./working-mark";
import programCss from "./program.css?inline";
import logo from "site-logo.svg?raw";

const planButtons = 'button:is([data-id$=".plan.actions.approve"], [data-id$=".plan.actions.back"])';
const inactiveParts = '.cb-dock, .cb-rail, .cb-main-floats, .cb-ime, .cb-layer, a, button, input, textarea, select, [contenteditable], [tabindex]';
const nothing = () => {};
const themeChoice = { choice: "system", dark: false, next: "light" } as const;
const demoTheme = {
  snapshot: () => themeChoice,
  subscribe: () => nothing,
  advance: nothing,
};
const DemoThemeSwitch = (props: { compact?: boolean }) => createElement(ThemeSwitch, { ...props, theme: demoTheme });
const demoNotices = notifySwitch(new SystemNotices({ document, focus: nothing, returned: nothing }), nothing);
const marks = workingMark(new DOMParser().parseFromString(logo, "image/svg+xml").documentElement as unknown as SVGSVGElement);
const logoUrl = `data:image/svg+xml,${encodeURIComponent(logo)}`;

function lockControls(shadow: ShadowRoot) {
  const plan = shadow.querySelector(planButtons);
  for (const control of shadow.querySelectorAll<HTMLElement>(inactiveParts)) {
    if (control.matches(".cb-surface, .cb-main-viewport")) {
      control.tabIndex = -1;
    } else if (!control.matches(planButtons) && !control.contains(plan)) {
      control.inert = true;
    }
  }
}

async function recording(path: string) {
  const response = await fetch(path, { credentials: "omit", redirect: "error" });
  if (!response.ok) throw new Error("The replay is not available.");
  return Array.from(parseRecording(await response.text()), webReplayRoles)
    .filter(({ dir, verb }) => dir === "out" && verb !== "x");
}

async function mountSiteReplay() {
  const host = document.querySelector<HTMLElement>("#site-surface")!;
  const bar = document.querySelector<HTMLElement>("#site-playback")!;
  const chapters = [...document.querySelectorAll<HTMLElement>("#site-chapters [data-at]")];
  const play = bar.querySelector<HTMLButtonElement>("[data-play]")!;
  const status = bar.querySelector<HTMLOutputElement>("output")!;
  const clocks = chapters.map(chapter => Number(chapter.dataset.at));
  bar.dataset.started = "";
  const approve = await recording("./approve.jsonl");
  let alternate: Promise<typeof approve> | undefined;
  const initial = chapters.findIndex(chapter => chapter.hasAttribute("aria-current"));
  const panel = document.createElement("div");
  panel.className = "site-live";
  panel.style.visibility = "hidden";
  host.append(panel);
  let observer: MutationObserver | undefined;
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
    while (cursor < records.length && records[cursor].t <= to) surface!.accept(records[cursor++]);
    const later = clocks.findIndex(clock => clock > to);
    const index = later === -1 ? clocks.length - 1 : later - 1;
    if (index !== chapter || !status.value) {
      chapter = index;
      chapters.forEach((item, i) => {
        if (i === chapter) item.setAttribute("aria-current", "step");
        else item.removeAttribute("aria-current");
      });
      const label = chapters[chapter].querySelector("button")!.firstChild!.textContent!.trim();
      status.value = `${label} · ${chapter + 1} of ${chapters.length}`;
    }
  }

  function seek(to: number, branch = records) {
    pause();
    observer?.disconnect();
    surface?.dispose();
    records = branch;
    cursor = 0;
    status.value = "";
    surface = mountTsp(panel, {
      reader: true,
      roles: { "collab.member-bar": memberBar, "collab.spin": passiveImage, "collab.view.working.mark": marks },
      rail: { extras: "dock.line.bar.extras", name: "collab", logo: logoUrl,
        storageKey: false, notificationSwitch: demoNotices, themeSwitch: DemoThemeSwitch },
      css: `${programCss}
        .cb-toast-layer { display: none !important; }
        .cb-surface * { pointer-events: none !important; }
        ${planButtons} { pointer-events: auto !important; }`,
      firstDraw() {
        const shadow = panel.firstElementChild?.shadowRoot;
        if (shadow) {
          lockControls(shadow);
          observer = new MutationObserver(() => lockControls(shadow));
          observer.observe(shadow, { childList: true, subtree: true });
        }
        panel.style.visibility = "";
        bar.hidden = false;
        window.frameElement?.dispatchEvent(new Event("replay-ready"));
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
          alternate ??= recording("./send-back.jsonl").catch(error => {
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
    timer = requestAnimationFrame(tick);
  };
  for (const [i, chapter] of chapters.entries()) {
    chapter.querySelector("button")!.onclick = () => seek(clocks[i], i === 0 ? approve : records);
  }
  seek(clocks[initial]);
}

void mountSiteReplay().catch(error => {
  window.frameElement?.dispatchEvent(new Event("replay-error"));
  console.error(error);
});
