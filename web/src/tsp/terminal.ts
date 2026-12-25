import { useLayoutEffect, useSyncExternalStore } from "react";

type Cell = { w: number; h: number };

export type TerminalEvent =
  | { ev: "ack"; sf: string; s: number }
  | { ev: "resize"; cols: number; cell: Cell; visible: boolean }
  | { ev: "visible"; visible: boolean }
  | { ev: "motion"; reduce: boolean }
  | { ev: "theme"; dark: boolean };

/**
 * Frames that can be on their way at once. With 2, an answer on a slow link waits for the receipt of the frames that a
 * writing member sends before it. More than 8 gains little, and a link that the frames fill then holds a longer queue.
 */
const credits = 8;

export type TerminalCapabilities = {
  apc: number;
  credits: number;
  cols: number;
  cell: Cell;
  hour12: boolean;
  reduceMotion: boolean;
};

/** Pane-wide terminal reports. Enable them only after hello and a listening surface. */
export function terminalReports(host: HTMLElement, send: (event: TerminalEvent) => void) {
  const doc = host.ownerDocument;
  const win = doc.defaultView;
  const motion = win?.matchMedia?.("(prefers-reduced-motion: reduce)");
  const fonts = doc.fonts;
  // The surface uses a 13px monospace font with an 18px line height (layout.css).
  const cell: Cell = { w: 8, h: 18 };
  let measured = false;
  let cols = 1;
  let active = false;
  let visible = !doc.hidden;
  const monoFont = () => {
    const style = win?.getComputedStyle(host);
    const size = style?.getPropertyValue("--theme-cell-size").trim() || "13px";
    const font = style?.getPropertyValue("--tsp-mono").trim() || style?.getPropertyValue("--theme-mono").trim() || "ui-monospace, monospace";
    return `${size} ${font}`;
  };
  const measure = () => {
    const width = host.clientWidth;
    if (width <= 0) return cols;
    if (!measured) {
      const ctx = doc.createElement("canvas").getContext("2d");
      if (ctx) {
        ctx.font = monoFont();
        cell.w = ctx.measureText("0").width || cell.w;
      }
      measured = true;
    }
    return Math.max(1, Math.floor(width / cell.w));
  };
  const resize = (force = false) => {
    const previousWidth = cell.w;
    const next = measure();
    if (!force && next === cols && previousWidth === cell.w) return;
    cols = next;
    send({ ev: "resize", cols, cell: { ...cell }, visible: !doc.hidden });
  };
  const visibility = () => {
    if (!active) return;
    const next = !doc.hidden;
    if (visible === next) return;
    visible = next;
    send({ ev: "visible", visible });
  };
  const reduced = () => send({ ev: "motion", reduce: motion?.matches ?? false });
  const fontsChanged = () => {
    if (!active) return;
    measured = false;
    resize();
  };
  const observer = win?.ResizeObserver && new win.ResizeObserver(() => { if (active) resize(); });

  function setActive(value: boolean) {
    if (value === active) {
      if (value) resize(true);
      return;
    }
    active = value;
    if (active) {
      visible = !doc.hidden;
      motion?.addEventListener?.("change", reduced);
      fonts?.addEventListener("loadingdone", fontsChanged);
      observer?.observe(host);
      resize(true);
      // Get the cell font even when the document starts with prose only.
      void fonts?.load(monoFont(), "0").catch(() => {});
    } else {
      motion?.removeEventListener?.("change", reduced);
      fonts?.removeEventListener("loadingdone", fontsChanged);
      observer?.disconnect();
      measured = false;
    }
  }

  return {
    capabilities(): TerminalCapabilities {
      cols = measure();
      return { apc: 65_536, credits, cols, cell: { ...cell },
        hour12: new Intl.DateTimeFormat(undefined, { hour: "numeric" }).resolvedOptions().hour12 ?? false,
        reduceMotion: motion?.matches ?? false };
    },
    setActive,
    visibility,
    theme(dark: boolean) { if (active) send({ ev: "theme", dark }); },
    dispose() { setActive(false); },
  };
}

export function frameReceipt(send: (sequence: number) => void) {
  let version = 0;
  let pending: number | undefined;
  let notify: (() => void) | undefined;
  return {
    accept(value: number) {
      pending = value;
      version++;
      notify?.();
    },
    subscribe(listener: () => void) {
      notify = listener;
      return () => { notify = undefined; };
    },
    current: () => version,
    flush(drawn = version) {
      if (pending === undefined || drawn !== version) return;
      const sequence = pending;
      pending = undefined;
      send(sequence);
    },
    cancel() { pending = undefined; },
  };
}

/** Runs with the surface's React commit, even when the frame changes no nodes. */
export function FrameCommit({ receipt, whenDrawn }: { receipt: ReturnType<typeof frameReceipt>; whenDrawn(version: number): void }) {
  const drawn = useSyncExternalStore(receipt.subscribe, receipt.current);
  useLayoutEffect(() => {
    if (drawn === 0) return;
    // Let frame effects finish before releasing credit. Do not reenter render from send.
    queueMicrotask(() => {
      if (receipt.current() === drawn) whenDrawn(drawn);
    });
  }, [drawn, receipt, whenDrawn]);
  return null;
}
