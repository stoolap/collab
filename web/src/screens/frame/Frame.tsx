import { useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import { values } from "../../core";
import { Icon } from "./icons";

export interface FrameProps {
  /** The top bar's start: the group's name and the day. */
  brand: ReactNode;
  /** The members, in the top bar. */
  crew?: ReactNode;
  /** The top bar's end: the appearance button. */
  tools?: ReactNode;
  /** The left column: while you were away, the tasks. A drawer below the wide layout. */
  rail: ReactNode;
  /** The talk. It stays mounted while the desk covers it, so its scroll and the draft stay. */
  stream: ReactNode;
  /** What waits for the person; on screen in every layout. */
  waits: ReactNode;
  composer: ReactNode;
  /** The decision on the desk; none closes the desk. */
  desk?: ReactNode;
  onCloseDesk?: () => void;
  foot?: ReactNode;
}

const query = (w: string) => `(max-width: ${w})`;

function useMedia(q: string) {
  const [on, setOn] = useState(() => matchMedia(q).matches);
  useEffect(() => {
    const m = matchMedia(q);
    const change = () => setOn(m.matches);
    m.addEventListener("change", change);
    change();
    return () => m.removeEventListener("change", change);
  }, [q]);
  return on;
}

/**
 * The screen's frame: the top bar, the task rail, the talk with what waits and the composer, the
 * decision desk and the foot. It knows no engine and no TSP; each part comes in from outside.
 * - Wide: rail · talk · desk side by side.
 * - Below the wide breakpoint the rail is a drawer behind a button.
 * - Below the narrow one the desk covers the talk; what waits moves onto the desk, and the talk
 *   stays mounted (inert) under it, so its scroll and the draft are where they were.
 * Opening the desk moves the focus into it; closing it gives the focus back to where it was.
 */
export function Frame({ brand, crew, tools, rail, stream, waits, composer, desk, onCloseDesk, foot }: FrameProps) {
  const mid = useMedia(query(values.scale.breakpoint.wide));
  const narrow = useMedia(query(values.scale.breakpoint.narrow));
  const [drawer, setDrawer] = useState(false);
  const open = desk != null;
  const deskRef = useRef<HTMLElement>(null);
  const railRef = useRef<HTMLElement>(null);
  const drawerBtn = useRef<HTMLButtonElement>(null);
  const streamRef = useRef<HTMLDivElement>(null);
  const back = useRef<HTMLElement | null>(null);

  // the focus goes into the desk as it opens, and back where it was as it closes
  useLayoutEffect(() => {
    if (open) {
      if (!deskRef.current?.contains(document.activeElement)) {
        back.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
        deskRef.current?.querySelector<HTMLElement>("[data-desk-start]")?.focus();
      }
    } else if (back.current) {
      const to = back.current.isConnected ? back.current : streamRef.current;
      back.current = null;
      to?.focus();
    }
  }, [open]);

  // the talk opens at its newest end
  useLayoutEffect(() => {
    const s = streamRef.current;
    if (s) s.scrollTop = s.scrollHeight;
  }, []);

  // an answer swaps the desk's decision and takes its buttons with it: the focus stays on the desk
  useLayoutEffect(() => {
    if (open && (document.activeElement == null || document.activeElement === document.body)) deskRef.current?.querySelector<HTMLElement>("[data-desk-start]")?.focus();
  });

  useLayoutEffect(() => {
    if (!mid) setDrawer(false);
  }, [mid]);
  useLayoutEffect(() => {
    if (drawer) railRef.current?.querySelector<HTMLElement>("button, [href], [tabindex]")?.focus();
  }, [drawer]);
  const closeDrawer = () => { setDrawer(false); drawerBtn.current?.focus(); };

  const onDeskKey = (ev: KeyboardEvent) => {
    if (ev.key === "Escape" && !ev.defaultPrevented) { ev.preventDefault(); onCloseDesk?.(); }
  };
  const onRailKey = (ev: KeyboardEvent) => {
    if (ev.key === "Escape" && drawer) { ev.preventDefault(); closeDrawer(); }
  };
  const waitsOnDesk = narrow && open;

  return (
    <div className="f-frame c-root" data-desk={open ? "open" : "closed"} data-drawer={drawer ? "open" : "closed"}>
      <header className="f-bar">
        {mid ? (
          <button ref={drawerBtn} type="button" className="f-icon" aria-label="Tasks" aria-expanded={drawer} aria-controls="f-rail" onClick={() => setDrawer(!drawer)}>
            <Icon name="menu" />
          </button>
        ) : null}
        <div className="f-brand"><span className="f-mark" aria-hidden="true">collab<b>/</b></span>{brand}</div>
        {crew}
        <div className="f-tools">{tools}</div>
      </header>
      <div className="f-app">
        <aside id="f-rail" ref={railRef} className="f-rail" aria-label="While you were away, and the tasks" inert={mid && !drawer} onKeyDown={onRailKey}>{rail}</aside>
        {mid && drawer ? <div className="f-scrim" aria-hidden="true" onClick={closeDrawer} /> : null}
        <main className="f-talk" inert={narrow && open}>
          <div ref={streamRef} className="f-stream" tabIndex={-1} aria-label="The group's talk">{stream}</div>
          <div className="f-dock">
            {waitsOnDesk ? null : <div className="f-waits">{waits}</div>}
            {composer}
          </div>
        </main>
        {open ? (
          <aside ref={deskRef} className="f-desk" aria-label="Decision desk" onKeyDown={onDeskKey}>
            {waitsOnDesk ? <div className="f-waits f-waits-desk">{waits}</div> : null}
            {desk}
          </aside>
        ) : null}
      </div>
      {foot ? <footer className="f-foot" aria-label="Status">{foot}</footer> : null}
    </div>
  );
}
