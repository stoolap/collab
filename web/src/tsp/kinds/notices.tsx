import { createContext, useContext, useEffect, useLayoutEffect, useMemo, useState, useSyncExternalStore, type CSSProperties, type ReactNode, type RefObject } from "react";
import { object } from "../../engine";
import { classes, localButton, number, ownClick, pick, text, type NodeView } from "../common";
import type { ViewStore } from "../store";
import { Icon } from "./symbols";

type Notice = { key: string; ttl: number; remaining: number; started?: number; copy: boolean; body: ReactNode };
type NoticeApi = {
  receive(key: string, notice?: Notice): () => void;
  hide(key: string): void;
  cover(): () => void;
  watch(notify: () => void): () => void;
  action(key: string): string | undefined;
};
const Notices = createContext<NoticeApi | null>(null);
const Stack = createContext<{ notices: readonly Notice[]; covered: boolean }>({ notices: [], covered: false });
const rememberedSources = 32;

export function ToastProvider({ store, children }: { store: ViewStore; children: ReactNode }) {
  const [notices, setNotices] = useState<Notice[]>([]);
  const [covers, setCovers] = useState(0);
  const api = useMemo<NoticeApi>(() => {
    const sources = new Set<string>(), retired = new Set<string>();
    return {
      receive(key, notice) {
        const wasRetired = retired.delete(key);
        const fresh = !wasRetired && !sources.has(key);
        sources.add(key);
        if (fresh && notice) setNotices(old => old.some(item => item.key === key) ? old : [notice, ...old]);
        return () => {
          sources.delete(key);
          // A temporary dock removal can return the same sources, even after a card was dismissed.
          retired.add(key);
          if (retired.size > rememberedSources) {
            const oldest = retired.values().next().value;
            if (oldest !== undefined) retired.delete(oldest);
          }
        };
      },
      hide(key) { setNotices(old => old.filter(notice => notice.key !== key)); },
      cover() { setCovers(n => n + 1); return () => setCovers(n => n - 1); },
      // A frame can remove the whole dock without naming each notice in its operations.
      watch(notify) { return store.subscribeFrames(notify); },
      action(key) { return store.canAct(key) ? actionOf(store.node(key)) : undefined; },
    };
  }, [store]);
  return <Notices.Provider value={api}><Stack.Provider value={{ notices, covered: covers > 0 }}>{children}</Stack.Provider></Notices.Provider>;
}

/** A covering sheet holds notices back. A docked side panel leaves their area open. */
export function useNoticeCover(active: boolean, root?: RefObject<HTMLElement | null>) {
  const api = useContext(Notices);
  useLayoutEffect(() => {
    if (!active || !api) return;
    const el = root?.current;
    if (!el) return api.cover();
    let uncover: (() => void) | undefined;
    const sync = () => {
      if (el.hasAttribute("data-beside")) { uncover?.(); uncover = undefined; }
      else uncover ??= api.cover();
    };
    sync();
    const observer = new MutationObserver(sync);
    observer.observe(el, { attributes: true, attributeFilter: ["data-beside"] });
    return () => { observer.disconnect(); uncover?.(); };
  }, [active, api, root]);
}

function remaining(notice: Notice) {
  return Math.max(0, notice.remaining - (notice.started === undefined ? 0 : performance.now() - notice.started));
}

function NoticeTimer({ notice, paused }: { notice: Notice; paused: boolean }) {
  const api = useContext(Notices);
  useLayoutEffect(() => {
    if (!api || paused) return;
    notice.started = performance.now();
    const timer = setTimeout(() => api.hide(notice.key), notice.remaining);
    return () => {
      clearTimeout(timer);
      notice.remaining = remaining(notice);
      notice.started = undefined;
    };
  }, [api, notice, paused]);
  return null;
}

function NoticeLife({ notice }: { notice: Notice }) {
  const [elapsed] = useState(() => notice.ttl - remaining(notice));
  return <span className="cb-notice-life" aria-hidden="true" style={{
    "--notice-duration": `${notice.ttl}ms`, "--notice-elapsed": `${-elapsed}ms`,
  } as CSSProperties} />;
}

export function ToastLayer() {
  const { notices, covered } = useContext(Stack);
  const [hover, setHover] = useState(false);
  const [hidden, setHidden] = useState(() => document.hidden);
  const [narrow, setNarrow] = useState(() => !!window.matchMedia?.("(max-width: 600px)").matches);
  useEffect(() => {
    const media = window.matchMedia?.("(max-width: 600px)");
    const resize = () => setNarrow(!!media?.matches);
    const visibility = () => setHidden(document.hidden);
    media?.addEventListener("change", resize);
    document.addEventListener("visibilitychange", visibility);
    return () => { media?.removeEventListener("change", resize); document.removeEventListener("visibilitychange", visibility); };
  }, []);
  // A copy confirms an action on the current screen, even when that screen covers the stream.
  const visible = covered ? notices.filter(notice => notice.copy) : notices;
  const showing = !hidden && visible.length > 0;
  useEffect(() => { if (!showing) setHover(false); }, [showing]);
  const paused = showing && hover;
  const limit = narrow ? 1 : 3;
  return <div className="cb-toast-layer" hidden={!showing} data-narrow={narrow || undefined} data-paused={paused || undefined} data-over-cover={covered || undefined}
    onPointerEnter={e => { if (e.pointerType !== "touch") setHover(true); }} onPointerLeave={() => setHover(false)}>
    {showing && visible.slice(0, limit).map(notice => <div key={notice.key} className="cb-notice">
      <NoticeTimer notice={notice} paused={paused} />
      {notice.body}<NoticeLife notice={notice} />
    </div>)}
    {showing && visible.length > limit && <div className="cb-notice-more">{visible.length - limit} more</div>}
  </div>;
}

type Signal = { caption: string; suffix?: string; appearance: string; sentBack?: boolean; icon: ReactNode; preview: string | undefined; time: string | undefined };
function signalFor({ node, children }: NodeView): Signal {
  const p = node.props;
  const signal = object(p.signal) ? p.signal : {};
  const tone = p.tone === "warn" ? "warning" : pick(p.tone, ["error", "warning", "info", "accent", "neutral", "pending", "muted", "success"]) ?? "success";
  const preview = text(p.sub), time = text(p.time);
  const member = text(signal.member);
  if (signal.kind === "message" && member) return {
    caption: `${member} → you`, suffix: text(signal.postKind), appearance: "message", icon: children[0] ?? <Icon name="message" />, preview, time,
  };
  const event = pick(signal.event, ["finished", "approved", "merged", "sent back"]);
  const task = number(signal.task);
  if (signal.kind === "task" && task !== undefined && member && event) return {
    caption: `Task ${task}`, suffix: `${event} · ${member}`, appearance: tone, sentBack: event === "sent back",
    icon: <Icon name={tone === "error" ? "x" : "check"} />, preview, time,
  };
  if (signal.kind === "copy") return { caption: "Copied", appearance: "copy", icon: <Icon name="copy" />, preview, time };
  const caption = text(p.text) ?? "";
  return { caption, appearance: tone, icon: <Icon name="info" />, preview,
    time: time ?? (caption ? new Date().toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" }) : undefined) };
}

function readingTime({ caption, suffix, preview, appearance, sentBack }: Signal) {
  if (appearance === "copy") return 2200;
  const length = [...`${caption}${suffix ?? ""}${preview ?? ""}`].length;
  const minimum = appearance === "error" || sentBack ? 6000 : 4000;
  return Math.min(10000, Math.max(minimum, 2000 + 55 * length));
}

const actionOf = (node: NodeView["node"] | undefined) => text(node?.props.action);
function NoticeCard({ signal, source, dismiss }: { signal: Signal; source: NodeView; dismiss: () => void }) {
  const { caption, suffix, appearance, preview, time, icon } = signal;
  const { node, press, emit } = source;
  const host = useContext(Notices)!;
  const action = useSyncExternalStore(host.watch, () => host.action(node.id));
  const label = text(node.props.label) ?? action?.replace(/[._=-].*$/, "").replace(/^./, ch => ch.toUpperCase());
  const activate = ownClick(press(actionOf, act => { dismiss(); emit({ ev: "action", act }); }));
  return <div className={classes("cb-notice-card", `cb-notice-${appearance}`)}>
    <div className="cb-notice-content" role={appearance === "error" ? "alert" : "status"}>
      <span className="cb-notice-tile" aria-hidden="true">{icon}</span>
      <div className="cb-notice-copytext">
        <div className="cb-notice-caption" title={suffix ? `${caption} · ${suffix}` : caption}>
          {caption}{suffix && <span> · {suffix}</span>}
          {appearance === "copy" && preview && <span className="cb-notice-copied-line"> · {preview}</span>}
        </div>
        {appearance !== "copy" && preview && <div className="cb-notice-preview" title={preview}>{preview}</div>}
      </div>
      {time && <time className="cb-notice-time">{time}</time>}
    </div>
    {action && <button type="button" className="cb-notice-open" aria-label={label} {...activate} />}
    <button type="button" className="cb-notice-dismiss" aria-label="Dismiss notice" {...localButton(dismiss)}><Icon name="x" /></button>
  </div>;
}

export function Toast(source: NodeView) {
  const { attrs, node } = source;
  const host = useContext(Notices);
  const key = node.id;
  const { text: head, sub, ttl: duration, tone } = node.props;
  useEffect(() => {
    if (!host || !(head || sub)) return;
    if (document.hidden) return host.receive(key);
    const signal = signalFor(source);
    const ttl = Math.min(number(duration) ?? Infinity, readingTime(signal));
    if (ttl <= 0) return;
    return host.receive(key, { key, ttl, remaining: ttl, copy: signal.appearance === "copy",
      body: <NoticeCard signal={signal} source={source} dismiss={() => host.hide(key)} /> });
  }, [host, key, head, sub, tone, duration]);
  return <div {...attrs} aria-hidden="true" />;
}
