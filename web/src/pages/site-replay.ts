import { createElement } from "react";
import { object } from "../engine";
import { parseRecording } from "../link/recording";
import { mountTsp } from "../tsp";
import { passiveImage } from "../tsp/kinds/image";
import { memberBar } from "../tsp/kinds/member-bar";
import { webReplayRoles } from "../tsp/role-names";
import { SystemNotices } from "./notify";
import { notifySwitch } from "./notify-switch";
// The recorded times that the page and the recorder share: each step, the send, and the revision of the plan.
import { backTime, planStep, revisedTime, sendTime, stepTimes } from "./site-steps.json";
import { ThemeSwitch } from "./theme-switch";
import { workingMark } from "./working-mark";
import programCss from "./program.css?inline";
import logo from "site-logo.svg?raw";

const planButtons = 'button:is([data-id$=".plan.actions.approve"], [data-id$=".plan.actions.back"])';
const sendButton = '[data-role="collab.view.composer.send"]';
const inactiveParts = '.cb-dock, .cb-rail, .cb-main-floats, .cb-ime, .cb-layer, a, button, input, textarea, select, summary, [contenteditable], [tabindex]';
/** How long the send button looks pressed. */
const pressTime = 180;
/** With reduced motion, how long each step stays. */
const stillTime = 1750;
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

/** A script cannot set `:hover` and `:active`. Give the button the product's own rules for both. */
function press(shadow: ShadowRoot) {
  const button = shadow.querySelector<HTMLElement>(sendButton);
  if (!button) return;
  button.dataset.pressed = "";
  for (const sheet of shadow.styleSheets) {
    for (let i = sheet.cssRules.length - 1; i >= 0; i--) {
      const rule = sheet.cssRules[i];
      if (!(rule instanceof CSSStyleRule)) continue;
      const pressed = rule.selectorText.replace(/:(?:hover|active)\b/g, "[data-pressed]");
      if (pressed !== rule.selectorText && button.matches(pressed)) sheet.insertRule(`${pressed} { ${rule.style.cssText} }`, i + 1);
    }
  }
}

async function recording(name: string) {
  const response = await fetch(`./${name}.jsonl`, { credentials: "omit", redirect: "error" });
  if (!response.ok) throw new Error("The replay is not available.");
  return Array.from(parseRecording(await response.text()), webReplayRoles)
    .filter(({ dir, verb }) => dir === "out" && verb !== "x");
}

type Branch = "approve" | "send-back";

async function mountSiteReplay() {
  const host = document.querySelector<HTMLElement>("#site-surface")!;
  host.dataset.started = "";
  const opening = await recording("opening");
  const branches = new Map<Branch, Promise<typeof opening>>();
  const still = matchMedia("(prefers-reduced-motion: reduce)");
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
  // The opening, then the branch that the visitor chose.
  let records = opening;
  let cursor = 0;
  let at = 0;
  let playing = false;
  let timer: number | undefined;
  // Each command of the visitor ends the one before it, and the start by itself.
  let command = new AbortController();
  const shadowRoot = () => panel.firstElementChild?.shadowRoot;
  const planWaits = () => at === stepTimes[planStep] || at === revisedTime;
  const ended = () => planWaits() || at === stepTimes.at(-1);

  /** The step of the list. A plan that went back is in the plan step again. */
  function step() {
    return at >= backTime && at < revisedTime ? planStep - 1 : stepTimes.filter(time => time <= at).length - 1;
  }

  function lock() {
    const shadow = shadowRoot();
    if (shadow) lockControls(shadow, playing, at === revisedTime);
  }

  // The page around the frame owns the step list and the play control.
  function report(plan?: "revised" | "unavailable") {
    const control = playing ? "Pause" : ended() ? "Replay" : "Play";
    window.frameElement?.dispatchEvent(new CustomEvent("replay-state", { detail: { step: step(), control, plan } }));
  }

  function stop() {
    clearTimeout(timer);
    playing = false;
    lock();
  }

  function newCommand() {
    stop();
    command.abort();
    command = new AbortController();
    return command.signal;
  }

  function paint(to: number) {
    at = to;
    while (cursor < records.length && records[cursor].t <= to) surface!.accept(records[cursor++]);
    // The approval is the usual next step, so have that part ready.
    if (at === stepTimes[planStep]) void load("approve").catch(nothing);
  }

  /** The last frame of the part that starts at `from`. */
  function partEnd(from: number) {
    const next = Math.min(...[...stepTimes, backTime, revisedTime].filter(time => time > from));
    return records.filter(({ t }) => t < next).at(-1)!.t;
  }

  function load(branch: Branch) {
    let loading = branches.get(branch);
    if (!loading) {
      loading = recording(branch);
      branches.set(branch, loading);
      loading.catch(() => branches.delete(branch));
    }
    return loading;
  }

  function mount(to: number) {
    observer?.disconnect();
    surface?.dispose();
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
        if (playing || !planWaits() || message.verb !== "e") return;
        const body: unknown = message.body;
        if (!object(body)) return;
        const { ev, id, act } = body;
        if (ev !== "action" || act !== "click" || typeof id !== "string") return;
        const revised = at === revisedTime;
        if (id.endsWith(".plan.actions.approve")) void decide(revised ? "send-back" : "approve", stepTimes[planStep + 1]);
        if (id.endsWith(".plan.actions.back") && !revised) void decide("send-back", backTime);
      },
    });
    paint(to);
  }

  /** Put `branch` after the opening. The frames on screen stay: both branches have the same opening. */
  async function follow(branch: Branch, signal: AbortSignal) {
    try {
      const rest = await load(branch);
      if (signal.aborted) return false;
      records = [...opening, ...rest];
      return true;
    } catch {
      if (!signal.aborted) report("unavailable");
      return false;
    }
  }

  async function decide(branch: Branch, next: number) {
    if (!await follow(branch, newCommand())) return;
    paint(still.matches ? partEnd(next) : next);
    play();
    report();
  }

  function next() {
    // Only the visitor decides about the plan.
    if (ended()) {
      stop();
      return report(at === revisedTime ? "revised" : undefined);
    }
    // A hidden page waits, and goes on when it shows again.
    if (document.hidden) return;
    const frame = records[cursor].t;
    const pressAt = sendTime - pressTime;
    const presses = !still.matches && frame === sendTime && at < pressAt;
    const to = still.matches ? partEnd(frame) : presses ? pressAt : frame;
    timer = window.setTimeout(() => {
      const before = step();
      if (presses) press(shadowRoot()!);
      paint(to);
      if (step() !== before && !ended()) report();
      next();
    }, still.matches ? stillTime : to - at);
  }

  function play() {
    playing = true;
    lock();
    next();
  }

  async function goTo(index: number) {
    const signal = newCommand();
    report();
    if (index === 0) records = opening;
    if (index > planStep && records === opening && !await follow("approve", signal)) return;
    const revised = index === planStep && records.some(({ t }) => t === revisedTime);
    mount(partEnd(revised ? revisedTime : stepTimes[index]));
    report();
  }

  function toggle() {
    const stops = playing;
    newCommand();
    if (!stops) {
      // The welcome may have been mounted off screen before the visitor saw it.
      if (ended() || at === 0) {
        records = opening;
        mount(0);
      }
      play();
    }
    report();
  }

  /** In the page, the first part plays by itself one time, when the visitor can see it. */
  function startWhenSeen() {
    let seen = false;
    const start = () => {
      if (seen && !document.hidden) toggle();
    };
    // The request is typed at the lower edge. On a phone that edge can be below the first view.
    const inView = new IntersectionObserver(entries => {
      const { intersectionRatio, intersectionRect, boundingClientRect } = entries.at(-1)!;
      seen = intersectionRatio >= .5 && intersectionRect.bottom >= boundingClientRect.bottom - 1;
      start();
    }, { threshold: Array.from({ length: 51 }, (_, i) => .5 + i / 100) });
    inView.observe(host);
    document.addEventListener("visibilitychange", start, { signal: command.signal });
    command.signal.addEventListener("abort", () => inView.disconnect());
  }

  document.addEventListener("visibilitychange", () => {
    clearTimeout(timer);
    if (playing) next();
  });
  if (window.frameElement && !still.matches) {
    mount(0);
    startWhenSeen();
  } else {
    mount(stepTimes[planStep]);
  }
  report();
}

void mountSiteReplay().catch(error => {
  window.frameElement?.dispatchEvent(new Event("replay-error"));
  console.error(error);
});
