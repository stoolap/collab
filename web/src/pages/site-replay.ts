import { createElement } from "react";
import { object } from "../engine";
import { parseRecording } from "../link/recording";
import { mountTsp } from "../tsp";
import { passiveImage } from "../tsp/kinds/image";
import { memberBar } from "../tsp/kinds/member-bar";
import { webReplayRoles } from "../tsp/role-names";
import { SystemNotices } from "./notify";
import { notifySwitch } from "./notify-switch";
// The recorded time of each step in the homepage's list, and the step that waits for the visitor.
import { planStep, stepTimes } from "./site-steps.json";
import { ThemeSwitch } from "./theme-switch";
import { workingMark } from "./working-mark";
import programCss from "./program.css?inline";
import logo from "site-logo.svg?raw";

const planButtons = 'button:is([data-id$=".plan.actions.approve"], [data-id$=".plan.actions.back"])';
const inactiveParts = '.cb-dock, .cb-rail, .cb-main-floats, .cb-ime, .cb-layer, a, button, input, textarea, select, summary, [contenteditable], [tabindex]';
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

function lockControls(shadow: ShadowRoot, playing: boolean, revised: boolean) {
  const plan = shadow.querySelector(planButtons);
  for (const control of shadow.querySelectorAll<HTMLElement>(inactiveParts)) {
    if (control.matches(".cb-surface, .cb-main-viewport")) {
      control.tabIndex = -1;
    } else if (control.matches(planButtons)) {
      control.inert = playing;
      if (control instanceof HTMLButtonElement && control.dataset.id?.endsWith(".plan.actions.back")) {
        control.disabled = revised;
      }
    } else if (!control.contains(plan)) {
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
  host.dataset.started = "";
  const approve = await recording("./approve.jsonl");
  let alternate: Promise<typeof approve> | undefined;
  const panel = document.createElement("div");
  panel.className = "site-live";
  panel.style.visibility = "hidden";
  // Let the browser move focus out of the reader at either end.
  panel.addEventListener("keydown", event => {
    if (event.key === "Tab") event.stopPropagation();
  }, { capture: true });
  host.append(panel);
  let observer: MutationObserver | undefined;
  let surface: ReturnType<typeof mountTsp> | undefined;
  let step = planStep;
  let records = approve;
  let cursor = 0;
  let at = stepTimes[planStep];
  let timer: number | undefined;
  const shadowRoot = () => panel.firstElementChild?.shadowRoot;
  const isRevisedPlan = () => records !== approve && at >= revisedTime(records);
  function lock() {
    const shadow = shadowRoot();
    if (shadow) lockControls(shadow, timer !== undefined, isRevisedPlan());
  }

  /** The control that the page shows. The plan and the last step wait, so playing on means a new start. */
  function control() {
    if (timer !== undefined) return "Pause";
    return step === planStep || step === stepTimes.length - 1 ? "Replay" : "Play";
  }

  // The page around the frame owns the step list and the play control.
  function report(plan?: "revised" | "unavailable") {
    window.frameElement?.dispatchEvent(new CustomEvent("replay-state", { detail: { step, control: control(), plan } }));
  }

  function stop() {
    clearTimeout(timer);
    timer = undefined;
    lock();
  }

  function pause() {
    stop();
    report();
  }

  function paint(to: number) {
    at = to;
    while (cursor < records.length && records[cursor].t <= to) surface!.accept(records[cursor++]);
    step = stepTimes.filter(time => time <= to).length - 1;
  }

  function seek(to: number, branch = records) {
    stop();
    observer?.disconnect();
    surface?.dispose();
    records = branch;
    cursor = 0;
    // A new view takes the keys for its composer. Here the focus stays on the page's control.
    panel.inert = true;
    surface = mountTsp(panel, {
      reader: true,
      roles: { "collab.member-bar": memberBar, "collab.spin": passiveImage, "collab.view.working.mark": marks },
      rail: { extras: "dock.line.bar.extras", name: "collab", logo: logoUrl,
        storageKey: false, notificationSwitch: demoNotices, themeSwitch: DemoThemeSwitch },
      css: `${programCss}
        .cb-toast-layer { display: none !important; }
        .cb-surface * { pointer-events: none !important; }
        ${planButtons}:not([inert], :disabled) { pointer-events: auto !important; }
        ${planButtons}:disabled { opacity: .55; }`,
      firstDraw() {
        const shadow = shadowRoot();
        if (shadow) {
          lock();
          observer = new MutationObserver(lock);
          observer.observe(shadow, { childList: true, subtree: true });
        }
        panel.inert = false;
        panel.style.visibility = "";
        window.frameElement?.dispatchEvent(new CustomEvent("replay-ready", { detail: { goTo, toggle } }));
      },
      send(message) {
        if (timer !== undefined || step !== planStep || message.verb !== "e") return;
        const body: unknown = message.body;
        if (!object(body)) return;
        const { ev, id, act } = body;
        if (ev !== "action" || act !== "click" || typeof id !== "string") return;
        if (id.endsWith(".plan.actions.approve")) {
          // Rewinding the alternate recording can put the original plan back on screen.
          seek(stepTimes[planStep + 1], isRevisedPlan() ? records : approve);
          play();
        }
        if (id.endsWith(".plan.actions.back") && !isRevisedPlan()) {
          const current = surface;
          const stillWaiting = () => surface === current && timer === undefined && step === planStep;
          alternate ??= recording("./send-back.jsonl").catch(error => {
            alternate = undefined;
            throw error;
          });
          void alternate.then(branch => {
            if (!stillWaiting()) return;
            seek(revisedTime(branch), branch);
            report("revised");
          }).catch(() => {
            if (stillWaiting()) report("unavailable");
          });
        }
      },
    });
    paint(to);
  }

  function revisedTime(branch: typeof approve) {
    return branch.find(({ t }) => t > stepTimes[planStep] && t < stepTimes[planStep + 1])!.t;
  }

  function play() {
    const next = records.find(({ t, verb }) => t > at && verb === "f")?.t;
    // Only the visitor approves the plan.
    if (next === undefined || step === planStep && next >= stepTimes[planStep + 1]) return pause();
    timer = window.setTimeout(() => {
      paint(next);
      play();
    }, 1750);
    lock();
    report();
  }

  function goTo(index: number) {
    seek(stepTimes[index], index === 0 ? approve : records);
    report();
  }

  function toggle() {
    const pressed = control();
    if (pressed === "Pause") return pause();
    if (pressed === "Replay") seek(stepTimes[0], approve);
    play();
  }

  goTo(planStep);
}

void mountSiteReplay().catch(error => {
  window.frameElement?.dispatchEvent(new Event("replay-error"));
  console.error(error);
});
