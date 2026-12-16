import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { Button, Status } from "../../core";
import type { Registry } from "../../engine";
import { Replay } from "../../engine/replay";
import { parseRecording, type RecordedMessage } from "../../link";
import { Tile } from "../tsp-region";
import { TspStore } from "../tsp-store";
import { TspStream } from "../tsp-stream";

/** A recording to play and the registry it was checked against. */
export interface Recording { registry: Registry; source: URL }

const clock = (ms: number) => `${Math.floor(ms / 60000)}:${String(Math.floor(ms / 1000) % 60).padStart(2, "0")}`;

/** The dock's decisions (a permission, a question, a poll): Tern keeps them over the composer, so they end the talk here. */
function Decisions({ store }: { store: TspStore }) {
  const subscribe = useCallback((notify: () => void) => store.subscribe("dock", notify), [store]);
  const children = useSyncExternalStore(subscribe, () => store.node("dock")?.children);
  const decisions = (children ?? []).filter(id => {
    const node = store.node(id);
    return node?.kind === "tool" ? node.props.status === "ask" : node?.props.role === "collab.choice";
  });
  return <>{decisions.map(id => <div key={id} className="t-item"><Tile store={store} id={id} /></div>)}</>;
}

/**
 * The Paper Kite day played at its own pace in the frame's talk: the talk as the design draws it, then
 * the decisions that wait. Its buttons send to nothing but the page's last-action line.
 */
export function DayStream({ registry, source, onAction }: Recording & { onAction: (what: string) => void }) {
  const [messages, setMessages] = useState<RecordedMessage[]>();
  const [failed, setFailed] = useState<string>();
  const [run, setRun] = useState(0);
  const [playing, setPlaying] = useState(true);
  const [at, setAt] = useState(0);
  const action = useRef(onAction);
  action.current = onAction;
  // Start again: a new store and a new replay, so nothing of the last run stays
  const store = useMemo(() => new TspStore(registry, e => action.current(`${e.node} / ${e.action}`)), [registry, run]);
  const player = useMemo(() => ({
    next: 0,
    replay: new Replay(registry, {
      update: (surface, delta) => store.update(surface, delta),
      close: () => {}, // the end of the recording leaves its last view, and the plan still open, in place
      warn: message => setFailed(message),
    }),
  }), [registry, store]);

  useEffect(() => {
    fetch(source).then(r => r.ok ? r.text() : Promise.reject(new Error(`${r.status}`)))
      .then(text => setMessages([...parseRecording(text)]), (e: unknown) => setFailed(String(e)));
  }, [source]);

  useEffect(() => {
    if (!messages || !playing) return;
    const r = player;
    const start = performance.now() - at;
    let timer = 0;
    const tick = () => {
      const now = performance.now() - start;
      while (r.next < messages.length && messages[r.next].t <= now) r.replay.accept(messages[r.next++]);
      setAt(Math.min(now, messages[messages.length - 1].t));
      if (r.next < messages.length) timer = window.setTimeout(tick, Math.max(0, messages[r.next].t - (performance.now() - start)));
      else setPlaying(false);
    };
    tick();
    return () => window.clearTimeout(timer);
    // `at` is read once, to resume where the pause left it
  }, [messages, playing, player]);

  const total = messages?.length ? messages[messages.length - 1].t : 0;
  return <div className="f-col f-replay">
    <div className="f-replay-bar" role="group" aria-label="Replay of the Paper Kite day">
      <Button size="small" variant="quiet" disabled={!messages || (!playing && at >= total)} onClick={() => setPlaying(!playing)}>{playing ? "Pause" : "Play"}</Button>
      <Button size="small" variant="quiet" disabled={!messages} onClick={() => { setAt(0); setRun(run + 1); setPlaying(true); }}>Start again</Button>
      <span className="c-mono" aria-live="off">{clock(at)} / {clock(total)}</span>
      {failed ? <Status tone="bad">{failed}</Status> : null}
    </div>
    <TspStream key={run} store={store} id="main" />
    <Decisions key={`d${run}`} store={store} />
  </div>;
}
