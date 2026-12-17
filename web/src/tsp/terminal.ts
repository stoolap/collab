import { useLayoutEffect, useSyncExternalStore } from "react";

type Cell = { w: number; h: number };

export type TerminalEvent =
  | { ev: "ack"; sf: string; s: number }
  | { ev: "resize"; cols: number; cell: Cell; visible: boolean }
  | { ev: "visible"; visible: boolean }
  | { ev: "motion"; reduce: boolean }
  | { ev: "theme"; dark: boolean };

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
  // The surface uses a 13px monospace font with an 18px line height (layout.css).
  const cell: Cell = { w: 8, h: 18 };
  let measured = false;
  let cols = 1;
  let active = false;
  let visible = !doc.hidden;
  const measure = () => {
    const width = host.clientWidth;
    if (width <= 0) return cols;
    if (!measured) {
      const ctx = doc.createElement("canvas").getContext("2d");
      if (ctx) {
        ctx.font = "13px ui-monospace, monospace";
        cell.w = ctx.measureText("0").width || cell.w;
      }
      measured = true;
    }
    return Math.max(1, Math.floor(width / cell.w));
  };
  const resize = (force = false) => {
    const next = measure();
    if (!force && next === cols) return;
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
      observer?.observe(host);
      resize(true);
    } else {
      motion?.removeEventListener?.("change", reduced);
      observer?.disconnect();
    }
  }

  return {
    capabilities(): TerminalCapabilities {
      cols = measure();
      return { apc: 65_536, credits: 2, cols, cell: { ...cell },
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
export function FrameCommit({ receipt, onDraw }: { receipt: ReturnType<typeof frameReceipt>; onDraw?: () => void }) {
  const drawn = useSyncExternalStore(receipt.subscribe, receipt.current);
  useLayoutEffect(() => {
    if (drawn === 0) return;
    // Let synchronous frame effects finish before releasing credit. Do not reenter render from send.
    queueMicrotask(() => {
      try {
        if (onDraw && receipt.current() === drawn) onDraw();
      } finally {
        receipt.flush(drawn);
      }
    });
  }, [drawn, receipt, onDraw]);
  return null;
}
