import assert from "node:assert/strict";
import { readKind } from "./kind-browser.mjs";

export async function verifyNarrowTape({ evaluate, send }, { clickKind, harness }) {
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
  } finally {
    await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
  }
}
