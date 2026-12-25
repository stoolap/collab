import { useSyncExternalStore } from "react";
import { localButton } from "../tsp/common";
import { Icon } from "../tsp/kinds/symbols";
import { placeFlowCard } from "./flow-card";
import type { LinkQuality } from "./link-quality";

export function connectionSwitch(quality: LinkQuality, activate: () => void) {
  return function ConnectionSwitch({ compact = false }: { compact?: boolean }) {
    const { level, ms } = useSyncExternalStore(quality.subscribe, quality.snapshot);
    const label = level === "lost" ? "Connection lost" : `${level === "very-slow" ? "Very slow" : "Slow"} connection · ${ms} ms`;
    const button = level !== "good" &&
      <button type="button" title={label} aria-label={label} className={compact ? undefined : "cb-rail-item cb-connection-row"}
        data-level={level} {...localButton(activate)} onMouseDown={event => event.preventDefault()}>
        <Icon name={level === "lost" ? "wifi-off" : "wifi"} />
        {!compact && <span className="cb-rail-label" aria-hidden="true">{label}</span>}
      </button>;
    return compact ? <span className="cb-connection-slot" data-level={level}>{button}</span> : button;
  };
}

export function slowConnection(card: HTMLElement, quality: LinkQuality, blocked: () => boolean, root: () => ShadowRoot | null | undefined) {
  const delay = card.querySelector(".connection-card-value")!;
  let closeTimer: ReturnType<typeof setTimeout> | undefined;
  let stopLayout: (() => void) | undefined;
  let before = quality.snapshot().level;
  card.addEventListener("mousedown", event => event.preventDefault());

  function closeOutsideIcon(event: MouseEvent) {
    if (!event.composedPath().some(node => node instanceof Element && node.matches(".cb-connection-slot, .cb-connection-row"))) close();
  }
  function close() {
    clearTimeout(closeTimer);
    stopLayout?.();
    stopLayout = undefined;
    card.hidden = true;
    document.removeEventListener("click", closeOutsideIcon, true);
  }
  function show(automatic: boolean) {
    stopLayout = placeFlowCard(card, root());
    if (!stopLayout) return;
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

  function toggle() {
    const { level } = quality.snapshot();
    if (!card.hidden) close();
    else if ((level === "slow" || level === "very-slow") && !blocked()) show(false);
  }
  return { toggle, close };
}
