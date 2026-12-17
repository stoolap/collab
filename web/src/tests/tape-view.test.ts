import { expect, test } from "vitest";
import { category, center, focus, merged, narrowest, pan, place, shown, stepFrom, zoomBy, zoomTo, type Zoom } from "../tsp/kinds/tape-view";

// Times as Tern 0.9.60 showed them for a Tape 20 minutes long (web/fixtures/kinds/tape.jsonl).
const m = 60_000, start = 1_000_000, now = start + 20 * m;
const view = (z: Zoom) => { const v = shown(z, start, now); return [(v.from - start) / 1000, (v.to - start) / 1000]; };
const seconds = (z: Zoom) => Math.floor((z ? z.len : now - start) / 1000);

test("W divides the window by 1.3 down to five seconds, S multiplies it back up to all of it", () => {
  let z: Zoom;
  const len = () => { const v = shown(z, start, now); return v.to - v.from; };
  const seen: number[] = [];
  for (let i = 0; i < 25; i++) { z = zoomTo(z, start, now, len() / zoomBy, now); seen.push(seconds(z)); }
  // 15m 23s, 11m 50s, 9m 06s, 7m 00s … as Tern's label reads them.
  expect(seen.slice(0, 4)).toEqual([923, 710, 546, 420]);
  expect(seen.at(-1)).toBe(narrowest / 1000);
  for (let i = 0; i < 25; i++) z = zoomTo(z, start, now, len() * zoomBy, now);
  expect(z).toBeUndefined();
});

test("zoom keeps the cursor where it is on screen: at the live edge, at the start, or anywhere between", () => {
  // Following, the window ends at now and stays held to it.
  expect(zoomTo(undefined, start, now, 10 * m, now)).toEqual({ len: 10 * m });
  // From the start (Home, then W): 0 … 15:23.
  expect(view(zoomTo(undefined, start, now, 20 * m / zoomBy, start)).map(Math.round)).toEqual([0, 923]);
  // The cursor at 10:00 in 0 … 15:23 keeps its share: 2:19 … 14:09 on Tern's axis.
  const z = zoomTo({ len: 20 * m / zoomBy, from: start }, start, now, 20 * m / zoomBy / zoomBy, start + 10 * m);
  expect(view(z).map(Math.floor)).toEqual([138, 848]);
  // A time outside the window keeps the window's middle.
  expect(view(zoomTo({ len: 4 * m, from: start }, start, now, 2 * m, start + 15 * m))).toEqual([60, 180]);
});

test("A and D move the window a fifth of it and stop at either end; all of it does not move", () => {
  const z: Zoom = { len: 10 * m };
  expect(view(pan(z, start, now, -0.2 * 10 * m))).toEqual([480, 1080]);
  expect(view(pan(z, start, now, -100 * m))).toEqual([0, 600]);
  // Back at the end, the window is held to the live edge again.
  expect(pan({ len: 10 * m, from: start }, start, now, 100 * m)).toEqual({ len: 10 * m });
  expect(pan(undefined, start, now, 5 * m)).toBeUndefined();
});

test("a cursor that leaves the window brings it there, centred, kept inside the Tape", () => {
  const z: Zoom = { len: 7 * m, from: start };
  expect(center(z, start, now, start + 4 * m)).toBe(z);
  expect(view(center(z, start, now, start + 10 * m))).toEqual([390, 810]);
  expect(view(center({ len: 7 * m }, start, now, start))).toEqual([0, 420]);
});

test("F fills the window with the step, a tenth free on each side, kept inside the Tape", () => {
  // Edit 4:00 → 9:00: 3:30 … 9:30, 6m 00s.
  expect(view(focus(start + 4 * m, start + 9 * m, start, now))).toEqual([210, 570]);
  // Read 0:00 → 3:00 at the start: 0 … 3:36.
  expect(view(focus(start, start + 3 * m, start, now))).toEqual([0, 216]);
  // The running Bash 10:00 → now: 8:00 … 20:00, held to the edge.
  expect(focus(start + 10 * m, now, start, now)).toEqual({ len: 12 * m });
  // A step too short for the narrowest window gets that.
  expect(focus(start + m, start + m + 100, start, now)?.len).toBe(narrowest);
});

test("a new start or now keeps the window inside start → now, whichever way it moved", () => {
  const z: Zoom = { len: 5 * m, from: start + 2 * m };
  expect(view(z)).toEqual([120, 420]);
  // The start moves later than the window's: the window begins at it.
  expect(shown(z, start + 4 * m, now)).toEqual({ from: start + 4 * m, to: start + 9 * m });
  // The start moves earlier: the window stays where it was.
  expect(shown(z, start - 10 * m, now)).toEqual({ from: start + 2 * m, to: start + 7 * m });
  // A Tape shorter than the window shows all of it.
  expect(shown(z, start, start + 3 * m)).toEqual({ from: start, to: start + 3 * m });
  // Held to the live edge, the window follows a later now.
  expect(shown({ len: 5 * m }, start, now + m)).toEqual({ from: now - 4 * m, to: now + m });
  expect(place(start, 30 * m, start, now)).toBeUndefined();
});

test(", and . step from the step at the cursor; none before the first or after the last", () => {
  const steps = [{ from: 0 }, { from: 4 }, { from: 10 }];
  expect(stepFrom(steps, steps[1], 1)).toBe(steps[2]);
  expect(stepFrom(steps, steps[1], -1)).toBe(steps[0]);
  expect(stepFrom(steps, steps[2], 1)).toBeUndefined();
  expect(stepFrom(steps, steps[0], -1)).toBeUndefined();
  // No step yet at the cursor: . goes to the first, , nowhere.
  expect(stepFrom(steps, undefined, 1)).toBe(steps[0]);
  expect(stepFrom(steps, undefined, -1)).toBeUndefined();
});

test("tools fall in Tern's categories; a job's spans are Run", () => {
  expect(["read", "grep", "glob", "edit", "write", "bash", "task"].map(t => category(t, "agent")))
    .toEqual(["explore", "explore", "explore", "edit", "edit", "run", "agents"]);
  expect(["ls", "webfetch", "multiedit", "apply_patch", "shell", "ask", "mcp__x__y", undefined].map(t => category(t, "agent")))
    .toEqual(Array(8).fill("other"));
  expect(category(undefined, "job")).toBe("run");
});

test("the overview merges the runs of a category where they touch or overlap", () => {
  expect(merged([{ from: 4, to: 9 }, { from: 0, to: 3 }, { from: 2, to: 6 }, { from: 10, to: 12 }]))
    .toEqual([{ from: 0, to: 9 }, { from: 10, to: 12 }]);
});
