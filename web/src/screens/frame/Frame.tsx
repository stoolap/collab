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
  /** Which decision is on the desk: a new one picked outside the desk takes the focus. */
  deskKey?: string | number;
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
export function Frame({ brand, crew, tools, rail, stream, waits, composer, desk, deskKey, onCloseDesk, foot }: FrameProps) {
  const mid = useMedia(query(values.scale.breakpoint.wide));
  const narrow = useMedia(query(values.scale.breakpoint.narrow));
  const [drawer, setDrawer] = useState(false);
  const open = desk != null;
  const deskRef = useRef<HTMLElement>(null);
  const railRef = useRef<HTMLElement>(null);
  const drawerBtn = useRef<HTMLButtonElement>(null);
  const streamRef = useRef<HTMLDivElement>(null);
  const waitsRef = useRef<HTMLDivElement>(null);
  const back = useRef<HTMLElement | null>(null);
  // the last focus outside the desk: on a narrow screen the button that opened the desk moves
  // onto it, so by the time the desk opens the focus has already fallen to the body
  const last = useRef<HTMLElement | null>(null);
  // the desk opened from the drawer: it takes the focus once the drawer has closed
  const pending = useRef(false);
  const toDesk = () => deskRef.current?.querySelector<HTMLElement>("[data-desk-start]")?.focus();

  // the focus goes into the desk as a decision opens on it from outside, and back where it was as
  // the desk closes; a decision picked on the desk itself (Next, an answer) leaves the focus there
  useLayoutEffect(() => {
    if (open) {
      if (!deskRef.current?.contains(document.activeElement)) {
        // a task picked in the drawer: the drawer closes, and its button takes the focus back
        if (drawer) back.current = drawerBtn.current;
        else back.current ??= last.current;
        if (drawer) { pending.current = true; setDrawer(false); } else toDesk();
      }
    } else if (back.current) {
      const was = back.current;
      back.current = null;
      // what waits came back from the desk as new buttons: the same item takes the focus; an item
      // out of reach in the strip gives it to the strip's last button within reach, its "+N"
      const all = [...(waitsRef.current?.querySelectorAll("button") ?? [])];
      const live = all.filter((b) => !b.closest("[inert]"));
      const same = (b: HTMLButtonElement) => b.textContent === was.textContent;
      const again = was.isConnected ? was : live.find(same) ?? (all.some(same) ? live[live.length - 1] : undefined);
      (again ?? streamRef.current)?.focus({ preventScroll: true });
    }
  }, [open, deskKey]);

  // the talk opens at its newest end, and follows it while the person is there; scrolled up, it stays
  // where they read
  const talkRef = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const s = streamRef.current, talk = talkRef.current;
    if (!s || !talk) return;
    s.scrollTop = s.scrollHeight;
    let atEnd = true;
    s.style.overflowAnchor = "none";
    let width = s.clientWidth, height = s.clientHeight, content = s.scrollHeight;
    let anchor: { row: HTMLElement; top: number } | undefined;
    const noteScroll = () => {
      const wasAtEnd = atEnd;
      atEnd = content - s.scrollTop - height <= 2;
      if (wasAtEnd !== atEnd) s.style.overflowAnchor = atEnd ? "none" : "";
      anchor = undefined;
      if (!atEnd) {
        const box = s.getBoundingClientRect();
        const row = document.elementsFromPoint?.(box.left + width / 2, box.top + height / 4)
          .map(el => el.closest<HTMLElement>("[data-scroll-row]"))
          .find(el => el && talk.contains(el));
        if (row) anchor = { row, top: row.getBoundingClientRect().top - box.top };
      }
    };
    const onScroll = () => {
      if (atEnd && Math.abs(content - height - s.scrollTop) <= 2) return;
      // A resize can clamp the scroll position before the observer sees the new layout.
      if (width === s.clientWidth && height === s.clientHeight && content === s.scrollHeight) noteScroll();
    };
    const onWheel = (event: WheelEvent) => {
      // A new frame may resize the talk before the wheel's scroll event arrives.
      if (!atEnd || event.deltaY >= 0 || !s.scrollTop || event.ctrlKey) return;
      atEnd = false;
      s.style.overflowAnchor = "";
    };
    let gutter = -1;
    const dock = s.nextElementSibling as HTMLElement | null;
    const follow = new ResizeObserver(() => {
      const prevWidth = width;
      width = s.clientWidth;
      height = s.clientHeight;
      content = s.scrollHeight;
      if (gutter < 0 || prevWidth !== width) {
        const nextGutter = s.offsetWidth - width;
        if (dock && gutter !== nextGutter) dock.style.marginInlineEnd = `${nextGutter}px`;
        gutter = nextGutter;
      }
      if (atEnd) s.scrollTop = content;
      else if (width !== prevWidth && anchor?.row.isConnected && !anchor.row.hidden) {
        s.scrollTop += anchor.row.getBoundingClientRect().top - s.getBoundingClientRect().top - anchor.top;
      }
    });
    s.addEventListener("scroll", onScroll);
    s.addEventListener("wheel", onWheel, { passive: true });
    follow.observe(s);
    follow.observe(talk);
    return () => { s.removeEventListener("scroll", onScroll); s.removeEventListener("wheel", onWheel); follow.disconnect(); };
  }, []);

  // an answer swaps the desk's decision and takes its buttons with it: the focus stays on the desk
  useLayoutEffect(() => {
    if (!open || drawer) return;
    if (pending.current || document.activeElement == null || document.activeElement === document.body) { pending.current = false; toDesk(); }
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
  // the open drawer covers the talk, the desk and the foot: Tab stays in the drawer and the top bar
  const covered = mid && drawer;

  return (
    <div
      className="f-frame c-root"
      data-desk={open ? "open" : "closed"}
      data-drawer={drawer ? "open" : "closed"}
      onFocus={(ev) => { if (ev.target instanceof HTMLElement && !deskRef.current?.contains(ev.target)) last.current = ev.target; }}
    >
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
        <main className="f-talk" inert={(narrow && open) || covered}>
          <div ref={streamRef} className="f-stream" tabIndex={-1} aria-label="The group's talk"><div ref={talkRef}>{stream}</div></div>
          <div className="f-dock">
            {waitsOnDesk ? null : <div ref={waitsRef} className="f-waits">{waits}</div>}
            {composer}
          </div>
        </main>
        {open ? (
          <aside ref={deskRef} className="f-desk" aria-label="Decision desk" onKeyDown={onDeskKey} inert={covered}>
            {waitsOnDesk ? <div className="f-waits f-waits-desk">{waits}</div> : null}
            {desk}
          </aside>
        ) : null}
      </div>
      {foot ? <footer className="f-foot" aria-label="Status" inert={covered}>{foot}</footer> : null}
    </div>
  );
}
