import { useSyncExternalStore } from "react";
import { localButton } from "../tsp/common";
import { Icon } from "../tsp/kinds/symbols";
import type { LinkQuality } from "./link-quality";

export function connectionSwitch(quality: LinkQuality, activate: () => void) {
  return function ConnectionSwitch() {
    const { level, ms } = useSyncExternalStore(quality.subscribe, quality.snapshot);
    const label = level === "lost" ? "Connection lost" : `${level === "very-slow" ? "Very slow" : "Slow"} connection · ${ms} ms`;
    return <span className="cb-connection-slot" data-level={level}>
      {level !== "good" && <button type="button" title={label} aria-label={label} {...localButton(activate)} onMouseDown={event => event.preventDefault()}>
        <Icon name={level === "lost" ? "wifi-off" : "wifi"} />
      </button>}
    </span>;
  };
}

export function slowConnection(card: HTMLElement, quality: LinkQuality, blocked: () => boolean, root: () => ShadowRoot | null | undefined) {
  const delay = card.querySelector(".connection-card-value")!;
  let closeTimer: ReturnType<typeof setTimeout> | undefined;
  let layout: ResizeObserver | undefined;
  let before = quality.snapshot().level;
  card.addEventListener("mousedown", event => event.preventDefault());

  function closeOutsideIcon(event: MouseEvent) {
    if (!event.composedPath().some(node => node instanceof Element && node.classList.contains("cb-connection-slot"))) close();
  }
  function close() {
    clearTimeout(closeTimer);
    layout?.disconnect();
    layout = undefined;
    card.hidden = true;
    document.removeEventListener("click", closeOutsideIcon, true);
  }
  function show(automatic: boolean) {
    const shadow = root();
    const view = shadow?.querySelector(".cb-main-viewport");
    const dock = shadow?.querySelector(".cb-reader > .cb-dock");
    if (!view) return;
    const place = () => {
      const { top, left, bottom, width } = view.getBoundingClientRect();
      const end = Math.min(bottom, dock?.getBoundingClientRect().top ?? bottom);
      card.style.setProperty("--flow-width", `${Math.max(0, width - 16)}px`);
      card.style.setProperty("--flow-center", `${left + width / 2}px`);
      card.style.setProperty("--flow-top", `${Math.max(top, (top + end - card.offsetHeight) / 2)}px`);
    };
    card.hidden = false;
    place();
    layout = new ResizeObserver(place);
    layout.observe(view);
    if (dock) layout.observe(dock);
    layout.observe(card);
    document.addEventListener("click", closeOutsideIcon, true);
    if (automatic) closeTimer = setTimeout(close, 5000);
  }

  quality.subscribe(() => {
    const { level, ms } = quality.snapshot();
    const fromGood = before === "good";
    before = level;
    if (level === "lost" || level === "good") return close();
    card.dataset.level = level;
    delay.textContent = `${ms} ms`;
    if (fromGood && !blocked() && quality.takeAutomaticNotice()) show(true);
  });

  return () => {
    const { level } = quality.snapshot();
    if (!card.hidden) close();
    else if ((level === "slow" || level === "very-slow") && !blocked()) show(false);
  };
}
