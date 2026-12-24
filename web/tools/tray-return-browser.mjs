import assert from "node:assert/strict";
import { readJsonl } from "./kind-browser.mjs";

const records = readJsonl(new URL("../fixtures/dock.jsonl", import.meta.url)).filter(record => record.verb !== "x");
records.find(record => record.verb === "f").body.ops.push(["focus", "dock.line.ed"]);
const root = "document.querySelector('.tsp-surface').shadowRoot";

export async function verifyTrayReturn({ evaluate, send, shots, capture }) {
  const delay = ms => evaluate(`new Promise(r => setTimeout(r, ${ms}))`);
  const move = point => send("Input.dispatchMouseEvent", { ...point, type: "mouseMoved" });
  const resize = width => send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
  const point = selector => evaluate(`(() => {
    const { left, top, width, height } = ${root}.querySelector(${JSON.stringify(selector)}).getBoundingClientRect();
    return { x: Math.round(left + width / 2), y: Math.round(top + height / 2) };
  })()`);
  const offset = () => evaluate(`${root}.querySelector('.cb-tray-strip').scrollLeft`);
  const click = async (selector, button = "left") => {
    const at = await point(selector);
    await move(at);
    for (const type of ["mousePressed", "mouseReleased"])
      await send("Input.dispatchMouseEvent", { ...at, type, button, clickCount: 1 });
  };
  const key = async (key, code, windowsVirtualKeyCode) => {
    for (const type of ["keyDown", "keyUp"])
      await send("Input.dispatchKeyEvent", { type, key, code, windowsVirtualKeyCode });
  };
  const outside = { x: 12, y: 12 };
  const waitFor = async (test, message, timeout = 3500) => {
    const end = Date.now() + timeout;
    while (Date.now() < end) {
      if (await test()) return;
      await delay(20);
    }
    assert.fail(`${message}; strip offset: ${await offset()} px`);
  };
  const wheel = async () => {
    const over = await point(".cb-tray-strip");
    await move(over);
    await send("Input.dispatchMouseEvent", { ...over, type: "mouseWheel", deltaX: 600, deltaY: 0 });
    await waitFor(async () => await offset() > 200, "the wheel moves the strip");
    await delay(350);
    return offset();
  };
  const start = (recording = records) => evaluate(`window.drawRecording(${JSON.stringify(recording)}, null, true, true)`);
  const left = () => waitFor(async () => await offset() <= 1, "the first card returns");
  const moving = scrolled => async () => {
    const x = await offset();
    return x > 1 && x < scrolled - 8;
  };
  const context = () => evaluate(`(() => {
    const root = ${root};
    const draft = root.activeElement;
    return { focus: draft?.className, caret: draft?.selectionStart, scroll: root.querySelector('.cb-main-viewport').scrollTop,
      inputs: window.recordingSent.filter(message => message.verb === 'e' || message.verb === 'k') };
  })()`);
  for (const width of [1100, 360]) {
    await resize(width);
    await start();
    const scrolled = await wheel();
    const before = await context();
    assert.match(before.focus, /\bcb-ime\b/, "the composer held focus before the return");
    await move(outside);
    await delay(1000);
    assert.equal(await offset(), scrolled, "leaving does not immediately move the strip");
    if (shots) await capture(`tray-return-${width}-away`);
    await waitFor(moving(scrolled), `the ${width} px strip animates after leaving`);
    if (shots) await capture(`tray-return-${width}-moving`);
    await left();
    if (shots) await capture(`tray-return-${width}-first`);
    assert.deepEqual(await context(), before, "the return does not change the focus, caret, transcript, or program input");
  }

  const lane = ".cb-tray-segs";
  const overLane = () => point(lane).then(move);
  const scrolled = await wheel();
  await move(outside);
  await delay(1000);
  await overLane();
  await delay(1150);
  assert.equal(await offset(), scrolled, "re-entering the segmented bar cancels the pending return");
  await move(outside);
  await waitFor(moving(scrolled), "a second departure starts the return");
  await overLane();
  await delay(50);
  const interrupted = await offset();
  await delay(400);
  assert.ok(interrupted > 1, "re-entering stops a running return before the first card");
  assert.equal(await offset(), interrupted, "the stopped animation does not keep moving the strip");
  await move(outside);
  await left();

  const member = structuredClone(records);
  const dock = member.find(record => record.verb === "f").body.ops.find(op => op[1] === "dock")[4];
  dock.c.find(node => node.id === "dock.line").c.unshift({ id: "dock.focus", k: "row", p: { role: "collab.view.composer.focus" }, c: [
    { id: "dock.focus.agent", k: "text", p: { role: "collab.view.composer.agent", text: "lark" } },
    { id: "dock.focus.exit", k: "text", p: { role: "collab.view.composer.exit", text: "Back" } },
  ] });
  await start(member);
  const viewed = () => evaluate(`${root}.querySelector('.cb-tray-card.viewed')?.dataset.id`);
  await waitFor(async () => await viewed() === "dock.tray.lark", "the member view opens");
  await click(".cb-tray-chev.next");
  await waitFor(async () => await offset() > 1, "a real click on Next moves the strip");
  await move(outside);
  await left();
  assert.equal(await viewed(), "dock.tray.lark", "the return preserves the viewed member's mark");

  await start();
  await wheel();
  await key("Tab", "Tab", 9);
  await evaluate(`${root}.querySelector('.cb-tray-tape').focus({ preventScroll: true })`);
  assert.ok(await evaluate(`${root}.activeElement?.matches('.cb-tray-tape:focus-visible')`), "Tab gives Tape a visible focus ring");
  await move(outside);
  const held = await offset();
  assert.ok(held > 1, "Tape has focus while the strip is away from the first card");
  await delay(2150);
  assert.equal(await offset(), held, "keyboard focus keeps the strip in place");
  await click(".cb-editor");
  await delay(1000);
  assert.equal(await offset(), held, "the delay restarts when keyboard focus leaves the tray");
  await left();

  await key("ArrowLeft", "ArrowLeft", 37);
  await key("ArrowLeft", "ArrowLeft", 37);
  await key("End", "End", 35);
  await waitFor(async () => await offset() > 200, "keyboard selection brings the last card into view");
  await move(outside);
  await delay(2150);
  assert.ok(await offset() > 200, "a keyboard selection keeps the strip in place");
  await key("ArrowDown", "ArrowDown", 40);
  await left();

  await wheel();
  await click(".cb-tray-strip", "right");
  await waitFor(() => evaluate(`!!${root}.querySelector('.cb-tray-menu')`), "the card menu opens");
  await move(outside);
  await delay(2150);
  assert.ok(await offset() > 200, "an open menu holds the strip even outside the tray");
  for (const type of ["mousePressed", "mouseReleased"])
    await send("Input.dispatchMouseEvent", { ...outside, type, button: "left", clickCount: 1 });
  await waitFor(() => evaluate(`!${root}.querySelector('.cb-tray-menu')`), "an outside press closes the card menu");
  await left();

  await wheel();
  await move(outside);
  await delay(1100);
  await resize(390);
  await evaluate(`window.recording.accept({ dir: 'out', verb: 'f', body: { sf: 's1', s: 2, ops: [
    ['del', 'dock.tray.aspen']
  ] } })`);
  assert.ok(await offset() > 200, "a resize and member removal do not jump to the first card");
  await waitFor(async () => await offset() <= 1, "a resize and member removal do not restart the delay", 1800);
  await resize(360);

  await send("Emulation.setTouchEmulationEnabled", { enabled: true, maxTouchPoints: 1 });
  await start();
  const over = await point(".cb-tray-strip");
  const touch = (type, ...touchPoints) => send("Input.dispatchTouchEvent", { type, touchPoints });
  await touch("touchStart", { x: over.x + 110, y: over.y });
  for (const dx of [40, 80, 120, 160, 200, 230]) {
    await touch("touchMove", { x: over.x + 110 - dx, y: over.y });
    await delay(35);
  }
  await waitFor(async () => await offset() > 100, "a finger pans the strip");
  await delay(2150);
  assert.ok(await offset() > 100, "the strip does not return while the finger is down");
  await touch("touchEnd");
  await delay(1100);
  assert.ok(await offset() > 1, "releasing the finger starts a fresh delay");
  await left();
  await send("Emulation.setTouchEmulationEnabled", { enabled: false });

  await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-reduced-motion", value: "reduce" }] });
  const reduced = await wheel();
  await evaluate(`(() => {
    const strip = ${root}.querySelector('.cb-tray-strip');
    window.returnOffsets = [];
    strip.addEventListener('scroll', () => window.returnOffsets.push(strip.scrollLeft));
  })()`);
  await move(outside);
  await left();
  // The position can update before Chromium dispatches the scroll event.
  await waitFor(() => evaluate("window.returnOffsets.includes(0)"), "the return records a scroll event at zero");
  assert.deepEqual(await evaluate(`window.returnOffsets.filter(x => x !== ${reduced})`), [0], "reduced motion skips all intermediate offsets");
  await send("Emulation.setEmulatedMedia", { features: [] });

  await evaluate(`window.recording.dispose()`);
  await resize(1000);
  console.log("Chromium: the wide and narrow tray return after leaving; re-entry, keyboard focus, viewed member, touch and reduced motion passed");
}
