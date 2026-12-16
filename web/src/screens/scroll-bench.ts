import { type Registry, Surface } from "../engine";

/** Compare the same scroll path with full and windowed DOM, not longer TSP history. */
export async function measureScroll(viewport: HTMLElement, registry: Registry, full: boolean) {
  const count = 20_000;
  const height = 24;
  const children = Array.from({ length: count }, (_, n) => ({ id: `row${n}`, k: "text", p: { text: `Fixture row ${n}` } }));
  const surface = new Surface("s1", registry);
  const { error } = surface.apply(1, [["add", "main", "s1", null, { id: "main", k: "col", c: children }]]);
  if (error) throw new Error(error);
  const ids = surface.node("main")!.children;
  const doc = viewport.ownerDocument;
  const track = doc.createElement("div");
  const strip = doc.createElement("div");
  track.style.cssText = `height:${count * height}px; position:relative`;
  strip.style.cssText = "position:absolute; top:0; right:0; left:0";
  track.append(strip);
  viewport.replaceChildren(track);

  const row = (i: number) => {
    const item = doc.createElement("div");
    item.style.height = `${height}px`;
    item.textContent = String(surface.node(ids[i])!.props.text);
    return item;
  };
  const windowSize = Math.ceil(viewport.clientHeight / height) + 8;
  for (let i = 0; i < (full ? count : windowSize); i++) strip.append(row(i));
  const paint = () => {
    if (full) return;
    const first = Math.max(0, Math.min(count - windowSize, Math.floor(viewport.scrollTop / height) - 4));
    strip.style.transform = `translateY(${first * height}px)`;
    for (let i = 0; i < windowSize; i++) strip.children[i].textContent = String(surface.node(ids[first + i])!.props.text);
  };
  const raf = () => new Promise<number>(resolve => requestAnimationFrame(resolve));
  const intervals: number[] = [];
  const work: number[] = [];
  let previous = await raf();
  for (let i = 0; i < 190; i++) {
    const now = await raf();
    const start = performance.now();
    viewport.scrollTop = i / 189 * (track.offsetHeight - viewport.clientHeight);
    paint();
    if (i >= 10) {
      intervals.push(now - previous);
      work.push(performance.now() - start);
    }
    previous = now;
  }
  intervals.sort((a, b) => a - b);
  work.sort((a, b) => a - b);
  return {
    rows: count, domRows: strip.childElementCount, frames: intervals.length,
    medianFrameMs: intervals[90], p95FrameMs: intervals[170], maxFrameMs: intervals[179],
    above25ms: intervals.filter(ms => ms > 25).length, p95ScrollJsMs: work[170],
  };
}
