import assert from "node:assert/strict";
import { readKind } from "./kind-browser.mjs";

export async function verifyNarrowTape({ evaluate, send, shots, capture }, { clickKind, harness }) {
  const scene = JSON.stringify(readKind("tape"));
  const root = "document.querySelector('.tsp-surface').shadowRoot";
  const cursor = () => evaluate(`${root}.querySelector('.cb-tape-time').textContent`);
  await send("Emulation.setDeviceMetricsOverride", { width: 360, height: 700, deviceScaleFactor: 1, mobile: false });
  try {
    for (const dark of [false, true]) {
      await evaluate(`drawKind(${scene}, ${dark}, 0, { height: 700 })`);
      const layout = () => evaluate(`(() => {
        const tape = ${root}.querySelector('.cb-tape');
        const rect = el => el.getBoundingClientRect();
        const fits = (inner, outer) => inner.left >= outer.left && inner.right <= outer.right;
        const buttons = [...tape.querySelectorAll('.cb-tape-back, .cb-tape-follow, .cb-tape-fit')];
        const axis = rect(tape.querySelector('.cb-tape-ticks'));
        const labels = [...tape.querySelectorAll('.cb-tape-tick, .cb-tape-ph')].filter(el => el.checkVisibility()).map(rect).sort((a, b) => a.left - b.left);
        const steps = [...tape.querySelectorAll('.cb-tape-call, .cb-tape-cmd')];
        return {
          buttons: buttons.every(el => rect(el).height >= 24 && fits(rect(el), rect(tape)) && [...el.children].every(child => fits(rect(child), rect(el)) && rect(child).top >= rect(el).top && rect(child).bottom <= rect(el).bottom)),
          labels: labels.length > 0 && labels.every((r, i) => fits(r, axis) && (!i || r.left >= labels[i - 1].right)),
          steps: steps.length > 0 && steps.every(el => rect(el).height >= 24 && fits(rect(el), rect(tape))) && rect(steps[0].querySelector('.cb-tape-call-l')).width > 100,
          axis: axis.height >= 24,
        };
      })()`);
      const expected = { buttons: true, labels: true, steps: true, axis: true };
      assert.deepEqual(await layout(), expected, "narrow Tape fits while following live");
      await clickKind(".cb-tape-ticks");
      assert.equal(await cursor(), "Time cursor · 10:00");
      await harness("key", "ArrowRight");
      assert.equal(await cursor(), "Time cursor · 10:30");
      await harness("key", ",");
      assert.equal(await cursor(), "Time cursor · 04:00");
      await clickKind(".cb-tape-call");
      assert.equal(await cursor(), "Time cursor · 00:00");
      await clickKind(".cb-tape-zin");
      assert.deepEqual(await layout(), expected, "narrow Tape fits while zoomed and scrubbed");
      await clickKind(".cb-tape-follow");
      await harness("key", "a");
      assert.deepEqual(await layout(), expected, "the panned axis keeps a time label off the live edge");
      await clickKind(".cb-tape-fit");
      const tap = async selector => {
        const point = await evaluate(`centerOf(${JSON.stringify(selector)})`);
        await send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [point] });
        await send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
        await evaluate("new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))");
      };
      await tap(".cb-tape-ticks");
      assert.equal(await cursor(), "Time cursor · 10:00");
      await tap(".cb-tape-call");
      assert.equal(await cursor(), "Time cursor · 00:00");
      assert.deepEqual(await layout(), expected, "the playhead is fully visible at the start");
      await clickKind(".cb-tape-follow");
      assert.equal(await cursor(), "Time cursor · 20:00");
      await clickKind('.cb-tape-head button[aria-label="Close"][title="Close"]');
      const exits = () => evaluate("window.kindEvents.filter(e => e.ev === 'action' && e.act === 'fleet.tape' && e.value === 'off').length");
      assert.equal(await exits(), 1);
      await harness("key", "Escape");
      assert.equal(await exits(), 2);
    }
    console.log("Chromium: the narrow Work Tape fits and time and steps respond to mouse, touch, and keyboard in both themes");
    const day = new Date(2026, 11, 20).getTime(), min = 60_000, now = day + 12 * 60 * min;
    const tape = "layer.tape.t", history = `${tape}.history`, members = `${tape}.members`;
    const roster = {
      cedar: { task: 19, last: "Needs your permission", since: now - 6 * min, decision: ["Allow", "permission:32"] },
      finch: { task: 20, last: "Checks the report", since: now - 11 * min }, pebble: { idle: true, last: "Reviewed the proof", since: now - 22 * min },
    };
    const task = (id, owner, from, to, rest = {}) => ({ id: `${history}.${id}`, k: "col", p: {
      detail: { task: id, owner, title: `Keep the saved report columns in their original order`, from: now + from * min, to: to === undefined ? undefined : now + to * min, ...rest },
    } });
    const frame = { dir: "out", verb: "f", body: { sf: "s1", s: 2, ops: [
      ["set", tape, { detail: "task-timeline" }],
      ["add", members, tape, null, { id: members, k: "col", p: { detail: roster }, c: Object.keys(roster).map(name =>
        ({ id: `${members}.${name}`, k: "avatar", p: { seed: name, text: name, variant: "pixel" } })) }],
      ["add", history, tape, null, { id: history, k: "col", p: { start: day, detail: {
        task: 17, stages: [{ millis: 28 * min, count: 2 }, { millis: 4 * min, count: 2 }, { millis: 11 * min, count: 2 }, { millis: 2 * min, count: 1 }],
        marks: [{ at: now - 22 * min, kind: "review-back", actor: "pebble", finding: "Keep the saved report columns in their original order." },
          { at: now - 15 * min, kind: "merged", actor: "cedar" }], parts: [], stepCount: 2,
      } }, c: [
        task(17, "cedar", -60, -15, { ticks: [[now - 22 * min, "review-back", "pebble"]] }),
        task(18, "cedar", -45, -43), task(19, "cedar", -44), task(20, "finch", -100, -60, { hasParts: true }), task(21, "finch", -380, -362),
      ] }],
    ] } };
    const draw = async (width, dark) => {
      await send("Emulation.setDeviceMetricsOverride", { width, height: 730, deviceScaleFactor: 1, mobile: false });
      await evaluate(`drawKind([...${scene}, ${JSON.stringify(frame)}], ${dark}, 0, { height: 730 })`);
    };
    await evaluate(`window.savedTapeClock = Date.now; Date.now = () => ${now}`);
    try {
      for (const dark of [false, true]) {
        await draw(1440, dark);
        const blocks = await evaluate(`(() => {
          const tape = ${root}.querySelector('.cb-task-tape');
          return [17, 18, 19].map(id => {
            const block = tape.querySelector('[data-task="' + id + '"]');
            return { label: block.querySelector('.cb-task-tape-no').checkVisibility(), width: block.getBoundingClientRect().width,
              row: block.style.getPropertyValue('--tape-row'), fill: getComputedStyle(block).backgroundColor };
          });
        })()`);
        assert.deepEqual(blocks.map(b => b.label), [true, false, true]);
        assert.ok(blocks[0].width >= 44 && blocks[1].width < 44 && blocks[2].width >= 44);
        assert.deepEqual(blocks.map(b => b.row), ["0", "1", "2"]);
        assert.notEqual(blocks[0].fill, "rgba(0, 0, 0, 0)", "completed blocks have a visible fill");
        assert.notEqual(blocks[0].fill, blocks[2].fill, "an open block uses its own state color");
        assert.equal(await evaluate("window.kindEvents.filter(e => e.act === 'range').length"), 1);
        if (shots) await capture(`task-tape-4h-1440-${dark ? "dark" : "light"}`);
        const hover = await evaluate(`centerOf('[data-task="18"]')`);
        await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: hover.x, y: hover.y });
        assert.match(await evaluate(`${root}.querySelector('.cb-task-tape-hint')?.textContent`), /^#18 .* · cedar · worked · 2m$/);
        if (shots && !dark) await capture("task-tape-hover-1440-light");
        await clickKind('[data-task="17"]');
        assert.match(await evaluate(`${root}.querySelector('.cb-task-tape-story')?.textContent`), /Review sent it back .*pebble/);
        assert.equal(await evaluate(`!!${root}.querySelector('.cb-task-tape-member[data-decision="approve"]')`), true);
        if (shots) await capture(`task-tape-story-1440-${dark ? "dark" : "light"}`);
        await evaluate(`${root}.querySelector('[data-task="17"]').focus()`);
        await harness("key", "Escape");
        await evaluate("new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))");
        assert.deepEqual(await evaluate("window.kindEvents.filter(e => e.act === 'story').map(e => e.value)"), [17, 0]);
        assert.equal(await evaluate(`!!${root}.querySelector('.cb-task-tape-story')`), false);
      }
      const start = await evaluate("centerOf('.cb-task-tape-axis > div:last-child')");
      await send("Input.dispatchMouseEvent", { type: "mousePressed", button: "left", buttons: 1, clickCount: 1, ...start });
      await send("Input.dispatchMouseEvent", { type: "mouseMoved", button: "left", buttons: 1, x: start.x + 280, y: start.y });
      await send("Input.dispatchMouseEvent", { type: "mouseReleased", button: "left", clickCount: 1, x: start.x + 280, y: start.y });
      await evaluate("new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))");
      assert.equal(await evaluate(`!!${root}.querySelector('.cb-task-tape-nowline')`), false, "drag pans away from Now");
      assert.equal(await evaluate("window.kindEvents.filter(e => e.act === 'range').length"), 1, "pan stays in the browser");
      await draw(390, false);
      assert.deepEqual(await evaluate(`(() => {
        const tape = ${root}.querySelector('.cb-task-tape');
        return { fits: tape.scrollWidth === tape.clientWidth, ids: [...tape.querySelectorAll('[data-task]')].map(el => el.dataset.task), axis: !!tape.querySelector('.cb-task-tape-axis') };
      })()`), { fits: true, ids: ["19", "18", "17", "20"], axis: false });
      if (shots) await capture("task-tape-list-390-light");
      console.log("Chromium: task Tape uses three overlap rows, hides a short number, shows its hover, and fits the 390 px list");
    } finally {
      await evaluate("Date.now = window.savedTapeClock; delete window.savedTapeClock");
    }
  } finally {
    await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
  }
}
