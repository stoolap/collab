import assert from "node:assert/strict";
import { readKind } from "./kind-browser.mjs";
import { scrollFrame, scrollScene } from "./scroll-scene.mjs";

async function verifyScrollJump({ evaluate, send, shots, capture }) {
  const root = "document.querySelector('.tsp-surface').shadowRoot";
  const get = selector => `${root}.querySelector(${JSON.stringify(selector)})`;
  const view = get(".cb-main-viewport"), dock = get(".cb-dock"), jump = get(".cb-main-jump:not([hidden])");
  const ticks = () => evaluate("new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))");
  const resize = width => send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
  const draw = (records, dark = false, reader = false, rail) => evaluate(`drawKind(${JSON.stringify(records)}, ${dark}, 0, { height: 700, reader: ${reader}, rail: ${JSON.stringify(rail)} })`);
  const wheel = async deltaY => {
    await send("Input.dispatchMouseEvent", { type: "mouseWheel", x: 150, y: 70, deltaX: 0, deltaY });
    await ticks();
  };
  const point = selector => evaluate(`(() => {
    const r = ${selector}.getBoundingClientRect(); return { x: r.right - 16, y: r.top + r.height / 2 };
  })()`);
  const move = position => send("Input.dispatchMouseEvent", { type: "mouseMoved", ...position });
  const key = async (key, windowsVirtualKeyCode) => {
    for (const type of ["keyDown", "keyUp"]) await send("Input.dispatchKeyEvent", { type, key, code: key, windowsVirtualKeyCode,
      text: type === "keyDown" && key === "Enter" ? "\r" : undefined });
    await ticks();
  };
  const click = async (selector = jump) => {
    const xy = await point(selector);
    for (const type of ["mousePressed", "mouseReleased"]) await send("Input.dispatchMouseEvent", { type, ...xy, button: "left", clickCount: 1 });
  };
  const until = (condition, description) => evaluate(`new Promise((resolve, reject) => {
    const deadline = performance.now() + 2000;
    function check() {
      if (${condition}) resolve();
      else if (performance.now() >= deadline) reject(new Error(${JSON.stringify(description)}));
      else requestAnimationFrame(check);
    }
    check();
  })`);
  const finished = () => until(`${view}.hasAttribute('data-following') && !${jump}`, "stream jump did not finish");
  const state = () => evaluate(`(() => {
    const view = ${view}, button = ${jump};
    return { top: view.scrollTop, height: view.clientHeight, gap: view.scrollHeight - view.clientHeight - view.scrollTop,
      follows: view.hasAttribute('data-following'), button: !!button, name: button?.getAttribute('aria-label') };
  })()`);
  const paint = (selector, interaction = "") => evaluate(`(() => {
    const button = ${selector}, style = getComputedStyle(button);
    const probe = button.parentElement.appendChild(document.createElement('i'));
    probe.style.cssText = 'color: var(--theme-${interaction ? "text" : "muted"}); border-top-color: var(--theme-line);';
    probe.style.backgroundColor = ${JSON.stringify(interaction === "hover"
      ? "color-mix(in srgb, var(--theme-text) var(--theme-hover-strength), var(--card))" : "var(--card)")};
    const expected = getComputedStyle(probe);
    const result = { edge: style.borderTopWidth === '1px' && style.borderTopColor === expected.borderTopColor,
      shadowless: style.boxShadow === 'none',
      ink: style.color === expected.color, fill: style.backgroundColor === expected.backgroundColor,
      hover: button.matches(':hover') === ${interaction === "hover"},
      focus: button.matches(':focus-visible') === ${interaction === "focus"} &&
        (${interaction !== "focus"} || style.outlineStyle === 'solid' && parseFloat(style.outlineWidth) >= 2) };
    probe.remove();
    return result;
  })()`);
  const checkPaint = async (selector, interaction) => assert.deepEqual(await paint(selector, interaction), {
    edge: true, shadowless: true, ink: true, fill: true, hover: true, focus: true,
  }, `jump paint: ${interaction || "rest"} on ${selector}`);
  const end = async () => {
    await ticks();
    const s = await state();
    assert.ok(s.gap <= 2 && s.follows && !s.button, JSON.stringify(s));
    assert.ok(await evaluate(`(() => {
      const last = ${view}.querySelector('.cb-main > :last-child').getBoundingClientRect();
      const pane = ${view}.getBoundingClientRect(); return last.bottom <= ${dock}.getBoundingClientRect().top + 2 && last.bottom >= pane.top;
    })()`), "the last row ends above the dock after layout settles");
    assert.deepEqual(await evaluate("kindEvents"), [], "the scroll control sends no event or key");
  };
  const add = (id, parent, node) => ["add", id, parent, null, { id, ...node }];
  let sequence = 1;
  const apply = async ops => {
    await evaluate(`kind.accept(${JSON.stringify(scrollFrame(++sequence, ops))})`);
    await ticks();
  };

  await resize(1100);
  await draw(scrollScene(1));
  await end();
  await draw(scrollScene());
  assert.ok(await evaluate(`!${get(".cb-reader")}`), "test the independent surface, not Reader");
  await end();
  await wheel(-640);
  const reading = await state();
  assert.ok(reading.gap > 500 && !reading.follows && reading.button, "the wheel shows the jump on an independent surface");
  await checkPaint(jump);
  const xy = await point(jump);
  await move(xy);
  await ticks();
  await checkPaint(jump, "hover");
  const hovered = await state();
  assert.match(hovered.name, /^\d+ lines below$/);
  assert.equal(Number.parseInt(hovered.name, 10), Math.ceil(hovered.gap / await evaluate(`parseFloat(getComputedStyle(${view}).getPropertyValue('--theme-prose-line'))`)));
  for (let i = 0; i < 3; i++) await apply([["text", "row.299", "append", "\n" + "Streaming text\n".repeat(8)]]);
  const streamed = await state();
  assert.equal(streamed.top, reading.top);
  assert.ok(streamed.button && Number.parseInt(streamed.name, 10) > Number.parseInt(hovered.name, 10));
  const draft = () => evaluate(`(() => {
    const draft = ${get('[data-id="draft"]')}, caret = draft.querySelector('.cb-caret').getBoundingClientRect();
    return { focus: ${root}.activeElement?.className, text: draft.textContent, cursor: caret.left - draft.getBoundingClientRect().left };
  })()`);
  const before = await draft();
  assert.equal(before.focus, "cb-ime");
  // Start far enough away to exercise the three-screen cap on the same jump we capture.
  await wheel(-100000);
  const start = await state();
  assert.ok(start.gap > 3 * start.height);
  if (shots) await capture("jump-motion-1-start");
  await click();
  await until(`${view}.scrollTop > ${start.top}`, "stream jump did not start");
  const middle = await state();
  assert.ok(middle.gap > 2 && middle.gap <= 3 * middle.height + 1 && middle.button && !middle.follows, JSON.stringify(middle));
  if (shots) await capture("jump-motion-2-middle");
  await apply([["text", "row.299", "append", "\n" + "Arrived during the jump\n".repeat(15)]]);
  await finished();
  await end();
  if (shots) await capture("jump-motion-3-end");
  assert.deepEqual(await draft(), before, "mouse activation keeps composer focus and draft");
  assert.ok((await state()).top > start.top + start.gap, "the jump reaches the end of content added after it began");
  await apply([["text", "row.299", "append", "\nFollowing again"]]);
  await end();

  await wheel(-800);
  const beforeKeyboard = await state();
  await evaluate(`${jump}.focus({ preventScroll: true })`);
  await key("Enter", 13);
  await until(`${view}.scrollTop > ${beforeKeyboard.top}`, "keyboard did not start the stream jump");
  assert.ok((await state()).gap > 2, "keyboard activation animates");
  await wheel(-350);
  const stopped = await state();
  await new Promise(resolve => setTimeout(resolve, 400));
  assert.deepEqual(await state(), stopped, "the wheel stops the jump without restoring follow");
  assert.ok(stopped.gap > 12 && !stopped.follows);
  await click();
  await finished();

  async function interruptWith(description, input) {
    const before = await state();
    await click();
    await until(`${view}.scrollTop > ${before.top}`, `jump did not start before ${description}`);
    await input();
    await new Promise(resolve => setTimeout(resolve, 400));
    const after = await state();
    assert.ok(after.gap > 12 && !after.follows && after.button, `${description} did not stop the jump: ${JSON.stringify(after)}`);
    await click();
    await finished();
  }
  await wheel(-800);
  await interruptWith("scrollbar press", async () => {
    const p = await evaluate(`(() => {
      const el = ${view}, box = el.getBoundingClientRect(), width = el.offsetWidth - el.clientWidth;
      return { x: Math.round(box.right - width / 2), y: Math.round(box.top + 10), width };
    })()`);
    assert.ok(p.width > 0, "the test must have a native scrollbar");
    for (const type of ["mousePressed", "mouseReleased"]) await send("Input.dispatchMouseEvent", {
      type, x: p.x, y: p.y, button: "left", clickCount: 1,
    });
  });
  await wheel(-800);
  await send("Emulation.setTouchEmulationEnabled", { enabled: true });
  try {
    await interruptWith("touch scroll", async () => {
      await send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x: 400, y: 120 }] });
      await send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: [{ x: 400, y: 250 }] });
      await send("Input.dispatchTouchEvent", { type: "touchCancel", touchPoints: [] });
    });
  } finally { await send("Emulation.setTouchEmulationEnabled", { enabled: false }); }

  await move({ x: 10, y: 10 });
  await evaluate(`${view}.scrollTop -= 12; ${view}.dispatchEvent(new Event('scroll'));`);
  await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-reduced-motion", value: "reduce" }] });
  await evaluate(`${view}.focus({preventScroll: true})`);
  await key("Tab", 9);
  assert.equal(await evaluate(`${root}.activeElement === ${jump}`), true, "Tab reaches the jump after the viewport");
  await checkPaint(jump, "focus");
  assert.equal((await state()).name, "1 line below");
  assert.equal(await evaluate(`getComputedStyle(${jump}.querySelector('.cb-jump-label')).transitionDuration`), "0s");
  await key("Enter", 13);
  await end();
  assert.equal(await evaluate(`${root}.activeElement === ${view}`), true, "keyboard returns focus to the viewport");
  await send("Emulation.setEmulatedMedia", { features: [] });

  const more = get(".cb-scroll-more");
  for (const dark of [false, true]) {
    await move({ x: 10, y: 10 });
    await draw(readKind("scroll"), dark);
    await checkPaint(more);
    await move(await point(more));
    await ticks();
    await checkPaint(more, "hover");
    await move({ x: 10, y: 10 });
    await evaluate(`${get('[data-id="main.fade"] .cb-scroll-view')}.focus({preventScroll:true})`);
    await key("Tab", 9);
    await checkPaint(more, "focus");
  }
  await draw(scrollScene());
  await resize(360);
  await send("Emulation.setTouchEmulationEnabled", { enabled: true });
  try {
    await evaluate(`${get(".cb-ime")}.focus({preventScroll: true})`);
    await wheel(-300);
    const touch = await point(jump);
    const before = await draft();
    await send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [touch] });
    await send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
    await finished();
    await end();
    assert.deepEqual(await draft(), before, "one tap jumps without changing focus or draft");
  } finally { await send("Emulation.setTouchEmulationEnabled", { enabled: false }); }

  const screen = scrollScene(0);
  screen[0].body.mode = "screen";
  screen[1].body.ops[2][4].c = [{ id: "panel", k: "overlay", p: { side: "right", head: "Messages" }, c: [
    { id: "stick", k: "scroll", p: { stick: "end", max: { h: "14lines" }, pinned: false }, c: scrollScene(50)[1].body.ops[0][4].c },
  ] }];
  await resize(1100);
  await draw(screen);
  const panelJump = get(".cb-scroll-dock .cb-scroll-jump");
  const panelView = get(".cb-scroll-view");
  assert.ok(await evaluate(`!!${panelJump} && !${jump}`), "a side-panel scroll has only its own jump");
  await checkPaint(panelJump);
  await evaluate(`${panelView}.focus({ preventScroll: true })`);
  await key("Tab", 9);
  assert.ok(await evaluate(`${root}.activeElement === ${panelJump}`), "Tab reaches the side-panel jump");
  await key("Enter", 13);
  await until(`${panelView}.scrollTop > 0`, "keyboard did not start the panel jump");
  assert.ok(await evaluate(`!!${panelJump} && ${panelView}.scrollHeight - ${panelView}.clientHeight - ${panelView}.scrollTop > 2`));
  await key("Home", 36);
  await new Promise(resolve => setTimeout(resolve, 400));
  assert.ok(await evaluate(`!!${panelJump} && ${panelView}.scrollTop <= 1`), "Home interrupts a panel jump");
  await click(panelJump);
  await until(`!${panelJump}`, "panel jump did not finish");
  assert.ok(await evaluate(`${panelView}.scrollHeight - ${panelView}.clientHeight - ${panelView}.scrollTop <= 1`));
  await evaluate(`${panelView}.scrollTop = 0; ${panelView}.dispatchEvent(new Event('scroll'));`);
  await until(`!!${panelJump}`, "panel jump did not return after scrolling up");
  await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-reduced-motion", value: "reduce" }] });
  await click(panelJump);
  await ticks();
  assert.ok(await evaluate(`!${panelJump}`), "reduced motion jumps to the panel end immediately");
  await send("Emulation.setEmulatedMedia", { features: [] });
  console.log("Chromium: both jumps animate; the stream caps distance, tracks new content, cancels, and respects reduced motion");

  await resize(1440);
  await draw(scrollScene(), false, true, { extras: "dock.extras", name: "collab", logo: "", storageKey: "stream unread test" });
  await apply([add("dock.extras", "dock", { k: "status", c: [
    { id: "dock.extras.unread", k: "seg", p: { text: "messages" } },
  ] })]);
  await wheel(-640);
  const unread = get(".cb-rail [data-id='dock.extras.unread'] .cb-rail-count");
  const beforeUnread = await state();
  assert.ok(!beforeUnread.follows && beforeUnread.button);
  assert.equal(await evaluate(`!!${unread}`), false);
  await apply([["text", "row.299", "append", "\nA new message while reading"], ["set", "dock.extras.unread", { text: "messages · 1 new" }]]);
  assert.equal((await state()).top, beforeUnread.top);
  assert.deepEqual(await evaluate(`[${unread}.textContent, getComputedStyle(${unread}).display]`), ["1", "block"]);
  if (shots) await capture("stream-reading-with-unread");
  console.log("Chromium: an incoming message updates the unread badge without moving the stream reader");

  const side = add("side", "layer", { k: "overlay", p: { head: "Messages", side: "right", end: "close", actions: { outside: "close" } }, c: [{ id: "close", k: "button", p: { label: "Close" } }] });
  const rect = selector => evaluate(`(() => { const r = ${selector}.getBoundingClientRect(); return { top: r.top, bottom: r.bottom, left: r.left, right: r.right }; })()`);
  const outside = async (upper, lower) => assert.ok((await rect(upper)).bottom <= (await rect(lower)).top, "vertical bounds do not overlap");
  const layouts = shots ? [[1100, false], [1100, true], [360, false], [360, true], [1440, false]] : [[360, false], [1440, true]];
  const fade = () => evaluate(`(() => {
    const view = ${view}, band = view.querySelector('.cb-main-fade');
    const r = band?.getBoundingClientRect(), blur = band && getComputedStyle(band, '::before');
    return { height: r?.height ?? 0, bottom: r?.bottom, pageEnd: view.scrollHeight - view.clientHeight,
      overlap: parseFloat(getComputedStyle(view).scrollPaddingBottom), viewHeight: view.clientHeight,
      pointer: band && getComputedStyle(band).pointerEvents,
      background: band && getComputedStyle(band, '::after').backgroundImage,
      blur: blur?.backdropFilter, mask: blur?.maskImage };
  })()`);
  const dockFadeDepth = 128;
  const opaqueAt = background => Number(/ (\d+(?:\.\d+)?)px\)$/.exec(background)?.[1]);
  await resize(360);
  await draw(scrollScene(), false, true);
  await end();
  await wheel(-400);
  const shallow = await fade();
  assert.ok(shallow.overlap > 0 && shallow.overlap < dockFadeDepth);
  assert.ok(Math.abs(opaqueAt(shallow.background) - shallow.height) <= 0.1,
    "an opacity stop deeper than a short dock ends at the dock's bottom");
  for (const [width, dark] of layouts) {
    sequence = 1;
    await resize(width);
    const scene = scrollScene();
    scene[1].body.ops[0][4].c[295] = { id: "fade-button", k: "button", p: { text: "Open this step" } };
    const dockRows = scene[1].body.ops.find(op => op[1] === "dock")[4].c;
    dockRows.unshift(
      { id: "check", k: "row", p: { role: "collab.view.hud.progress", align: "center" }, c: [
        { id: "check.label", k: "text", p: { spans: [{ t: "check · task 2080", s: "dim" }] } },
        { id: "check.bar", k: "progress", p: { value: 0.35, max: { w: "18ch" } } },
        { id: "check.time", k: "elapsed", p: { age: 13_400, format: "short" } },
      ] },
      { id: "activity", k: "row", p: { role: "collab.view.hud.activity" }, c: [
        { id: "status", k: "row", p: { role: "collab.view.working" }, c: [
          { id: "status.label", k: "text", p: { text: "4 working" } },
        ] },
        { id: "todo", k: "checklist", p: { role: "collab.view.hud.todo", mode: "hud", phases: [
          { id: "tasks", items: [{ id: "2080", text: "Task in progress", status: "active" }] },
        ] } },
      ] },
      { id: "queue.item", k: "row", p: { role: "collab.view.queue.item" }, c: [
        { id: "queue.item.label", k: "text", p: { text: "The next message waits here" } },
      ] },
    );
    await draw(scene, dark, true);
    await move({ x: 10, y: 10 });
    await end();
    const tail = await fade();
    assert.equal(tail.height, 0, "the tail does not fade while following");
    const checkInk = () => evaluate(`['check.label', 'check.bar', 'check.time'].map(id => {
      const { webkitTextStrokeWidth, paintOrder } = getComputedStyle(${dock}.querySelector('[data-id="' + id + '"]'));
      return [webkitTextStrokeWidth, paintOrder];
    })`);
    assert.deepEqual(await checkInk(), Array(3).fill(["0px", "normal"]));
    const name = `jump-${width}-${dark ? "dark" : "light"}`;
    if (shots) await capture(`${name}-tail`);
    await wheel(-400);
    await checkPaint(jump);
    const ids = ["check.label", "check.time", "status", "todo", "queue.item"];
    const paintBehindStatus = await evaluate(`${JSON.stringify(ids)}.map(id => {
      const node = ${dock}.querySelector('[data-id="' + id + '"]');
      const { backgroundColor, boxShadow } = getComputedStyle(node);
      return [id, backgroundColor, boxShadow];
    })`);
    assert.deepEqual(paintBehindStatus, ids.map(id => [id, "rgba(0, 0, 0, 0)", "none"]),
      "the dock fade does not give status, check and queue labels separate boxes");
    assert.deepEqual(await checkInk(), [["1.5px", "stroke"], ["0px", "normal"], ["1.5px", "stroke"]],
      "only the check text has an outline when the transcript crosses the dock");
    const gradient = await fade();
    assert.match(gradient.background, /^linear-gradient\(.*\/ 0\.08\) 32px, .*\/ 0\.18\) 64px, .*\/ 0\.52\) .*?, .*\/ 0\.76\)/,
      "the transcript retains the gradual fade above and behind the dock");
    assert.deepEqual([gradient.pointer, gradient.pageEnd, gradient.viewHeight], ["none", tail.pageEnd, tail.viewHeight]);
    const dockBox = await rect(dock);
    assert.ok(gradient.overlap > 0 && Math.abs(gradient.overlap - (dockBox.bottom - dockBox.top)) < 1);
    assert.ok(Math.abs(gradient.height - 64 - gradient.overlap) < 1);
    // A new dock height restyles the parts that take it, not each node of the transcript.
    const reach = await evaluate(`[${view}, ${view}.querySelector('.cb-main > *')].map(el => getComputedStyle(el).getPropertyValue('--cb-dock-height'))`);
    assert.deepEqual([Math.abs(parseFloat(reach[0]) - gradient.overlap) < 1, reach[1]], [true, "0px"],
      `the dock height reaches the viewport and not the transcript inside it: ${reach}`);
    assert.ok(Math.abs(opaqueAt(gradient.background) - (64 + Math.min(dockFadeDepth, gradient.overlap))) <= 0.1,
      `the fade becomes opaque ${dockFadeDepth}px into the dock, or at its bottom: ${gradient.background}`);
    assert.ok(Math.abs(gradient.bottom - dockBox.bottom) < 1, "the transcript fades to the bottom of the dock");
    assert.equal(gradient.blur, "blur(4px)");
    assert.match(gradient.mask, /^linear-gradient\(/);
    if (shots) await capture(`${name}-round`);
    const pill = get('[data-id="todo"] > button');
    const pillFill = tone => evaluate(`(() => {
      const button = ${pill};
      const probe = document.createElement('i');
      probe.style.background = 'var(--theme-${tone}-fill)';
      button.parentNode.append(probe);
      const match = getComputedStyle(button).backgroundColor === getComputedStyle(probe).backgroundColor;
      probe.remove();
      return match;
    })()`);
    assert.equal(await evaluate(`getComputedStyle(${pill}).backgroundColor`), "rgba(0, 0, 0, 0)");
    const pillPoint = await point(pill);
    await move(pillPoint);
    assert.ok(await pillFill("hover"), "the task button keeps its hover fill");
    if (shots) await capture(`${name}-task-hover`);
    await send("Input.dispatchMouseEvent", { type: "mousePressed", ...pillPoint, button: "left", buttons: 1, clickCount: 1 });
    assert.ok(await pillFill("press"), "the task button paints its pressed fill");
    await send("Input.dispatchMouseEvent", { type: "mouseReleased", x: 10, y: 10, button: "left", clickCount: 1 });
    await move({ x: 10, y: 10 });
    await evaluate(`${jump}.focus({ preventScroll: true })`);
    await key("Tab", 9);
    assert.ok(await evaluate(`(() => {
      const button = ${pill};
      const style = getComputedStyle(button);
      return ${root}.activeElement === button && button.matches(':focus-visible') && style.outlineStyle !== 'none';
    })()`), "the task button keeps its keyboard focus ring");
    const underFade = await evaluate(`(async () => {
      const view = ${view}, button = ${get('[data-id="fade-button"]')};
      const bottom = ${dock}.getBoundingClientRect().top;
      const r = button.getBoundingClientRect();
      view.scrollTop += r.top + r.height / 2 - bottom + 24;
      await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
      const b = button.getBoundingClientRect();
      return { x: b.left + 20, y: b.top + b.height / 2 };
    })()`);
    assert.ok(Math.abs((await rect(dock)).top - underFade.y - 24) < 1, "the click is in the faded band");
    for (const type of ["mousePressed", "mouseReleased"]) await send("Input.dispatchMouseEvent", { type, ...underFade, button: "left", clickCount: 1 });
    assert.deepEqual(await evaluate("kindEvents.splice(0)"), [{ ev: "action", id: "fade-button", act: "click", sf: "scroll-scene" }]);
    const [start, stop] = await evaluate(`(async () => {
      const view = ${view}, text = ${get('[data-id="row.296"]')}.firstChild;
      const range = document.createRange();
      range.setStart(text, 0); range.setEnd(text, 12);
      const first = range.getBoundingClientRect();
      view.scrollTop += first.top + first.height / 2 - ${dock}.getBoundingClientRect().top + 24;
      await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
      const r = range.getBoundingClientRect(), y = Math.round(r.top + r.height / 2);
      return [{ x: Math.round(r.left + 1), y }, { x: Math.round(r.right - 1), y }];
    })()`);
    assert.equal(await evaluate(`${root}.elementFromPoint(${start.x}, ${start.y}).dataset.id`), "row.296");
    await send("Input.dispatchMouseEvent", { type: "mousePressed", ...start, button: "left", buttons: 1, clickCount: 1 });
    await send("Input.dispatchMouseEvent", { type: "mouseMoved", ...stop, button: "left", buttons: 1 });
    await ticks();
    await send("Input.dispatchMouseEvent", { type: "mouseReleased", ...stop, button: "left", clickCount: 1 });
    await ticks();
    assert.match(await evaluate(`${root}.getSelection().toString()`), /A line/);
    await evaluate(`${root}.getSelection().removeAllRanges()`);
    const selectedAt = (await state()).top;
    await send("Input.dispatchMouseEvent", { type: "mouseWheel", ...start, deltaX: 0, deltaY: -96 });
    await ticks();
    assert.ok((await state()).top < selectedAt, "the wheel scrolls through the faded band");
    await move(await point(jump));
    await ticks();
    await checkPaint(jump, "hover");
    if (shots) await evaluate(`Promise.all(${jump}.querySelector('.cb-jump-label').getAnimations().map(a => a.finished))`);
    if (shots) await capture(`${name}-expanded`);
    await outside(jump, dock);
    const readTop = (await state()).top;
    await apply([add("approval", "dock", { k: "text", p: { text: "Approval\n".repeat(5) } })]);
    await outside(jump, dock);
    assert.equal((await state()).top, readTop, "a taller dock keeps the reading position");
    await apply([add("notice", "dock", { k: "toast", p: { text: "A notice at the top of the conversation", ttl: 10000 } })]);
    await outside(get(".cb-toast-layer > .cb-notice"), jump);
    await apply([["del", "notice"], ["del", "approval"], side]);
    await evaluate(`Promise.all([...${root}.querySelectorAll('.cb-main-area, .cb-ov-card')].flatMap(el => el.getAnimations().map(a => a.finished)))`);
    await ticks();
    if (width >= 1440) {
      assert.ok((await rect(jump)).right <= (await rect(get(".cb-ov-card"))).left, "beside panel leaves the jump on its left");
      if (shots) await capture(`${name}-panel`);
      const xy = await point(jump);
      for (const type of ["mousePressed", "mouseReleased"]) await send("Input.dispatchMouseEvent", { type, ...xy, button: "left", clickCount: 1 });
      await finished();
      await end();
      assert.equal((await fade()).height, 0, "returning to the tail clears the fade");
    } else {
      const { x, y } = await point(jump);
      assert.equal(await evaluate(`!!${root}.elementFromPoint(${x}, ${y})?.closest('.cb-ov-card')`), true, "covering panel owns the point");
      if (shots) await capture(`${name}-panel`);
    }
    await apply([["del", "side"]]);
    await evaluate(`${view}.scrollTop = ${view}.scrollHeight; ${view}.dispatchEvent(new Event('scroll'))`);
    await end();
    const grown = { text: "The draft grows\n".repeat(4) + "and ends here" };
    const queued = add("queue", "dock", { k: "text", p: { text: "Next message", role: "collab.view.queue" } });
    const approval = add("decision", "dock", { k: "tool", p: { status: "ask", title: "Approval", confirm: "card" }, c: [
      { id: "decision.body", k: "text", p: { text: "A command to review\n".repeat(30) } },
    ] });
    const startDock = (await rect(dock)).top;
    for (const op of [["set", "draft", grown], queued, approval]) {
      await apply([op]);
      await end();
    }
    assert.ok((await rect(dock)).top < startDock, "the draft and cards can grow the dock");

    await wheel(-650);
    const tall = await fade();
    await apply([["del", "decision"]]);
    const short = await fade();
    assert.ok(tall.overlap > short.overlap && short.overlap >= dockFadeDepth, "compare a draft with and without a long approval");
    assert.equal(tall.background, short.background, "the opacity at a fixed depth does not depend on the dock height");
    await apply([approval]);
    const beforePaging = (await state()).top;
    const visible = (await rect(dock)).top - (await rect(view)).top;
    await evaluate(`${get(".cb-ime")}.focus({preventScroll:true})`);
    await key("PageUp", 33);
    const afterPaging = (await state()).top;
    assert.ok(beforePaging - afterPaging > 0 && beforePaging - afterPaging <= visible, "paging from the draft cannot skip rows behind the dock");
    await apply([["scroll", "row.10", "page-down"]]);
    assert.ok((await state()).top - afterPaging <= visible && (await state()).top > afterPaging, "a program page step uses the visible height");
    const beforePageKey = (await state()).top;
    await evaluate(`${view}.focus({preventScroll:true})`);
    await key("PageDown", 34);
    const fromPageKey = (await state()).top - beforePageKey;
    assert.ok(fromPageKey > 0 && fromPageKey <= visible, "PageDown with the transcript focused cannot skip rows");
    const button = get('[data-id="fade-button"]');
    const putBehindDock = () => evaluate(`(() => {
      const view = ${view}, button = ${button}, dock = ${dock};
      view.scrollTop += button.getBoundingClientRect().top - dock.getBoundingClientRect().top - 16;
      view.dispatchEvent(new Event('scroll'));
    })()`);
    await putBehindDock();
    assert.ok((await rect(button)).top > (await rect(dock)).top, "the target starts behind the dock");
    await apply([["reveal", "fade-button", "nearest"]]);
    await outside(button, dock);
    await putBehindDock();
    await evaluate(`${view}.focus({preventScroll:true})`);
    await key("Tab", 9);
    assert.equal(await evaluate(`${root}.activeElement === ${button}`), true, "Tab reaches the hidden conversation button");
    await outside(button, dock);
    await wheel(-480);
    const position = (await state()).top;
    for (const op of [["set", "draft", { text: "Short draft" }], ["del", "queue"], ["del", "decision"]]) {
      await apply([op]);
      const resized = await state();
      assert.equal(resized.top, position, `changing ${op[1]} keeps the reading position: ${JSON.stringify(resized)}`);
    }
  }
  console.log("Chromium: return to end follows again, preserves draft and respects scroll, input, notices and panels");
}

async function verifySteps({ evaluate, send, shots, capture }) {
  // The approval is synthetic; clicks only collect local TSP events.
  const frame = (s, ops) => ({ dir: "out", verb: "f", body: { sf: "steps", s, ops } });
  const open = { dir: "out", verb: "o", body: { id: "steps", mode: "inline", role: "collab.view.session" } };
  const message = (id, text, prompt = false) => ({ id, k: "message", p: {
    author: "@member", time: "20:15 · review", chatPart: prompt ? "prompt" : "reply", side: prompt ? "end" : "start",
    actions: [{ act: "copy" }], ...(!prompt && { variant: "bubble", avatar: `${id}.avatar` }),
  }, c: [{ id: `${id}.text`, k: "md", p: { text } }, ...(!prompt ? [{ id: `${id}.avatar`, k: "avatar", p: { text: "member", size: "sm" } }] : [])] });
  const error = { id: "error", k: "tool", p: { name: "check", status: "error", exit: 1,
    target: "verify this example", targetKind: "command", meta: ["@member"], collapsible: true, collapsed: true, preview: { tail: 3 } }, c: [
    { id: "error.out", k: "ansi", p: { text: "   Checking the example\nerror[EXAMPLE]: a required value is missing from the input" } },
  ] };
  const example = { id: "mock", k: "tool", p: { name: "check", title: "Synthetic approval",
    target: "A synthetic step with a long description", targetKind: "command", meta: ["@member"], status: "ask" } };
  const rows = [message("prompt", "How does the synthetic example screen look?", true),
    message("plan", "**Two checks**, in parallel:\n- verify the content\n- check the layout, `position`"), error,
    message("report", "The demo is ready: `example status`. The last step contains the mock approval."),
    { id: "running", k: "tool", p: { name: "check", status: "running", target: "check the example", targetKind: "command" } }];
  const start = frame(1, [["add", "layer", "steps", null, { id: "layer", k: "col", c: [
    { id: "panel", k: "overlay", p: { side: "right", size: "md", head: "Steps · synthetic approval" }, c: [
      { id: "stream", k: "scroll", p: { stick: "end", grow: true }, c: [...rows, example] },
    ] },
  ] }]]);
  const measure = () => evaluate(`(() => {
    const root = document.querySelector('.tsp-surface').shadowRoot;
    const view = root.querySelector('[data-id="stream"] .cb-scroll-view');
    const card = root.querySelector('[data-id="mock"]');
    const button = card.querySelector('[data-variant="primary"]');
    const box = button.getBoundingClientRect(), rect = view.getBoundingClientRect();
    const x = box.x + box.width / 2, y = box.y + box.height / 2;
    return { top: view.scrollTop, gap: view.scrollHeight - view.clientHeight - view.scrollTop,
      bottom: card.getBoundingClientRect().bottom - rect.bottom, height: card.offsetHeight,
      hit: button.contains(root.elementFromPoint(x, y)), x, y, wheelY: rect.top + 40 };
  })()`);
  const click = async ({ x, y }) => {
    await send("Input.dispatchMouseEvent", { type: "mousePressed", x, y, button: "left", buttons: 1, clickCount: 1 });
    await send("Input.dispatchMouseEvent", { type: "mouseReleased", x, y, button: "left", clickCount: 1 });
  };
  const approvals = () => evaluate(`window.kindEvents.filter(e => e.ev === 'action' && e.id === 'mock' && e.act === 'allow').length`);
  const settle = () => evaluate(`new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))`);
  const grow = async (s, repeats) => {
    await evaluate(`window.kind.accept(${JSON.stringify(frame(s, [["set", "mock", {
      ask: { text: "This synthetic approval does not run a command. ".repeat(repeats) },
    }]]))})`);
    await settle();
  };
  const atEnd = (state, label) => assert.ok(state.gap <= 1 && state.bottom <= 1 && state.hit, `${label}: ${JSON.stringify(state)}`);
  for (const width of [900, 360]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
    await evaluate(`window.drawKind(${JSON.stringify([open, start])}, false, 300, { reader: true })`);
    const initial = await measure();
    atEnd(initial, `${width}px on open`);
    await click(initial);
    assert.equal(await approvals(), 1, `${width}px: the first click reached the approval`);
    await grow(2, 4);
    const grown = await measure();
    assert.ok(grown.height > initial.height, `${width}px: the last step grew`);
    atEnd(grown, `${width}px after growth`);
    if (shots) await capture(`steps-end-${width}`);
    await click(grown);
    assert.equal(await approvals(), 2, `${width}px: the click reached the grown approval`);
    await send("Input.dispatchMouseEvent", { type: "mouseWheel", x: grown.x, y: grown.wheelY, deltaY: -96, deltaX: 0 });
    await settle();
    const reading = await measure();
    assert.ok(reading.top > 0 && reading.top < grown.top - 20, `${width}px: the wheel moved up into the history`);
    await grow(3, 8);
    const changed = await measure();
    assert.ok(changed.height > grown.height, `${width}px: the last step grew again`);
    assert.equal(changed.top, reading.top, `${width}px: keep the user's reading position`);
  }
  await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
  console.log("Chromium: Steps follows on open and growth, keeps approval buttons clickable, and preserves manual scroll");
}

export async function verifyThoughtSteps({ evaluate, send }) {
  for (const width of [1100, 360]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
    const result = await evaluate(`(async () => {
      const { mountTsp } = await import('/src/tsp/index.tsx');
      const host = document.createElement('main');
      host.style.cssText = 'position:fixed;inset:0';
      document.body.append(host);
      const tsp = mountTsp(host, { reader: true, send() {} });
      const out = (verb, body) => tsp.accept({ dir: 'out', verb, body });
      const frame = (s, ops) => out('f', { sf: 'thought-steps', s, ops });
      const draw = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      const thought = (id, head, text) => ({ id, k: 'col', p: { chatPart: 'reply' }, c: [
        { id: id + '.section', k: 'section', p: { chatPart: 'thought', head, collapsible: true, collapsed: true }, c: [
          { id: id + '.body', k: 'md', p: { text } },
        ] },
      ] });
      const tool = i => ({ id: 'tool.' + i, k: 'tool', p: { title: 'Call ' + i, status: 'done' } });
      const plain = 'A long plain paragraph from an older recording.';
      try {
        out('o', { id: 'thought-steps', mode: 'inline' });
        frame(1, [['add', 'main', 'thought-steps', null, { id: 'main', k: 'col', c: [
          thought('plain', plain, plain),
          thought('titled', 'Legacy label', '**First**\\n\\nDetails\\n\\n**Second**\\n\\n**Third**'),
          tool(0), { id: 'answer', k: 'text', p: { text: 'Answer' } },
        ] }]]);
        await draw();
        const root = host.querySelector('.tsp-surface').shadowRoot;
        const item = id => root.querySelector('[data-id="' + id + '"]');
        const heads = () => [...item('titled').querySelectorAll('.cb-section-head .cb-head')].map(n => n.textContent);
        const titles = heads();
        const copies = item('plain').textContent.split(plain).length - 1;
        frame(2, Array.from({ length: 4 }, (_, i) => {
          const node = tool(i + 1);
          return ['add', node.id, 'main', 'answer', node];
        }));
        await draw();
        const older = root.querySelector('.cb-fold-older')?.textContent;
        root.querySelector('.cb-work-toggle').click();
        await draw();
        const oldHead = item('titled').querySelector('.cb-section-head');
        const heading = getComputedStyle(oldHead.querySelector('.cb-head'));
        const body = getComputedStyle(item('titled').querySelector('.cb-section-body'));
        const typography = [heading.fontWeight, body.fontStyle, heading.color !== body.color];
        oldHead.click();
        await draw();
        const closed = oldHead.getAttribute('aria-expanded') === 'false' && oldHead.textContent.includes('Thought');
        oldHead.click();
        await draw();
        root.querySelector('.cb-work-toggle').click();
        await draw();
        frame(3, [['add', 'tool.5', 'main', 'answer', tool(5)]]);
        await draw();
        const pinned = oldHead.checkVisibility() && oldHead.getAttribute('aria-expanded') === 'true';
        const dot = getComputedStyle(oldHead, '::before');
        const thoughtX = oldHead.getBoundingClientRect().left - oldHead.closest('.cb-work-run').getBoundingClientRect().left;
        const marker = [dot.width, dot.height, thoughtX + parseFloat(dot.left) + parseFloat(dot.width) / 2,
          parseFloat(dot.top) + parseFloat(dot.height) / 2];
        return { titles, copies, older, pinned, typography, closed, marker };
      } finally { tsp.dispose(); host.remove(); }
    })()`);
    assert.deepEqual(result, { titles: ["First", "Second", "Third"], copies: 1, older: "4 earlier steps", pinned: true,
      typography: ["600", "normal", true], closed: true, marker: ["8px", "8px", 13, 10] },
      `${width}px: each thought heading takes one work slot and an opened step stays visible`);
  }
  await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
  console.log("Chromium: distinct thoughts share the five-step window and an opened older step stays visible");
  await verifyPlainThoughtSteps(evaluate);
  await verifyFoldReads(evaluate);
}

async function verifyFoldReads(evaluate) {
  const result = await evaluate(`(async () => {
    const { mountTsp } = await import('/src/tsp/index.tsx');
    const host = document.createElement('main');
    host.style.cssText = 'position:fixed;inset:0';
    document.body.append(host);
    const tsp = mountTsp(host, { reader: true, send() {} });
    const out = (verb, body) => tsp.accept({ dir: 'out', verb, body });
    const frame = (s, ops) => out('f', { sf: 'fold-reads', s, ops });
    const draw = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    const tool = (id, status) => ({ id, k: 'tool', p: { title: id, status }, c: [
      { id: id + '.out', k: 'md', p: { text: 'Output across the fold. '.repeat(80) } },
    ] });
    const row = id => ({ id, k: 'text', p: { text: id } });
    const selectionChanged = () => { changes++; };
    let changes = 0;
    document.addEventListener('selectionchange', selectionChanged);
    try {
      out('o', { id: 'fold-reads', mode: 'inline' });
      frame(1, [['add', 'main', 'fold-reads', null, { id: 'main', k: 'col', c: [
        tool('earlier', 'done'), ...Array.from({ length: 18 }, (_, i) => row('above.' + i)), row('reading'),
        ...Array.from({ length: 35 }, (_, i) => row('below.' + i)), tool('live', 'running'),
      ] }]]);
      await draw();
      const root = host.querySelector('.tsp-surface').shadowRoot;
      const item = id => root.querySelector('[data-id="' + id + '"]');
      const view = root.querySelector('.cb-main-viewport');
      view.style.overflowAnchor = 'none'; // Test the fold anchor, not native scroll anchoring.
      frame(2, [['reveal', 'reading', 'start']]);
      await draw();
      const position = () => item('reading').getBoundingClientRect().top;
      const initial = position();
      const head = item('earlier').querySelector('.cb-work-line');
      head.click();
      await draw();
      const openShift = position() - initial;
      const opened = item('earlier.out').checkVisibility();
      head.click();
      await draw();
      const closeShift = position() - initial;
      const closed = !item('earlier.out').checkVisibility();

      const range = document.createRange();
      range.setStart(item('below.34'), 0);
      range.setEnd(item('live.out').querySelector('p').firstChild, 10);
      const selection = root.getSelection();
      selection.addRange(range);
      const picked = selection.toString();
      const beforeEvent = changes;
      // The reveal op commits the update in this task, ahead of the browser's event.
      frame(3, [['set', 'live', { status: 'done' }], ['add', 'end', 'main', null, row('end')], ['reveal', 'reading', 'start']]);
      const sync = changes === beforeEvent && !item('live').classList.contains('cb-work-now');
      const held = picked.endsWith('Output acr') && selection.toString().endsWith('Output acr') && item('live.out').checkVisibility();
      await draw();
      const event = changes > beforeEvent;
      frame(4, [...Array.from({ length: 30 }, (_, i) => {
        const n = row('after.' + i);
        return ['add', n.id, 'main', null, n];
      }), ['reveal', 'end', 'start']]);
      await draw();
      const prior = item('end').getBoundingClientRect().top;
      selection.removeAllRanges();
      await draw();
      frame(5, [['add', 'tail', 'main', null, row('tail')]]);
      await draw();
      const dropped = !item('live.out').checkVisibility();
      const dropShift = item('end').getBoundingClientRect().top - prior;
      return { opened, closed, openShift, closeShift, sync, held, event, dropped, dropShift };
    } finally {
      document.removeEventListener('selectionchange', selectionChanged);
      tsp.dispose();
      host.remove();
    }
  })()`);
  assert.deepEqual(result, { opened: true, closed: true, openShift: 0, closeShift: 0, sync: true, held: true, event: true, dropped: true, dropShift: 0 });
  console.log("Chromium: folds above the viewport preserve the anchor and a settling fold preserves selection before selectionchange");
}

// Tern's steps for untitled thoughts: before the first title each paragraph is a step, named by the
// thought's author; a list keeps the paragraph after it, a code block does not. The records are those of a Tern shot.
async function verifyPlainThoughtSteps(evaluate) {
  const result = await evaluate(`(async () => {
    const { mountTsp } = await import('/src/tsp/index.tsx');
    const host = document.createElement('main');
    host.style.cssText = 'position:fixed;inset:0';
    document.body.append(host);
    const tsp = mountTsp(host, { reader: true, send() {} });
    const out = (verb, body) => tsp.accept({ dir: 'out', verb, body });
    const draw = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    const thought = (id, text, author) => ({ id, k: 'col', p: { chatPart: 'reply', at: 4000 }, c: [
      { id: id + '.section', k: 'section', p: { role: 'collab.view.thinking', chatPart: 'thought', head: 'Thinking', collapsible: true, collapsed: true, took: 900,
        ...(author && { author }) }, c: [
        { id: id + '.body', k: 'md', p: { text } },
      ] },
    ] });
    const scenes = {
      duz: thought('duz', 'first plain paragraph\\n\\nsecond plain paragraph', '@moss'),
      duzbaslik: thought('duzbaslik', '**One title**\\n\\nfirst under the title\\n\\nsecond under the title', '@cedar'),
      duzliste: thought('duzliste', 'before a list\\n\\n- item one\\n- item two\\n\\nafter the list\\n\\n\\x60\\x60\\x60\\ncode\\n\\x60\\x60\\x60\\n\\nafter code'),
    };
    const got = {};
    try {
      for (const [name, node] of Object.entries(scenes)) {
        const sf = 'steps-' + name;
        out('o', { id: sf, mode: 'inline' });
        out('f', { sf, s: 1, ops: [['add', 'main', sf, null, { id: 'main', k: 'col', c: [node] }]] });
        await draw();
        const root = host.querySelector('.tsp-surface').shadowRoot;
        got[name] = [...root.querySelectorAll('.cb-thought-step')].filter(el => el.checkVisibility()).map(el => el.innerText.replace(/\\s+/g, ' ').trim());
        out('x', { id: sf, keep: false });
      }
      return got;
    } finally { tsp.dispose(); host.remove(); }
  })()`);
  assert.deepEqual(result, {
    duz: ["@moss · first plain paragraph", "@moss · second plain paragraph"],
    duzbaslik: ["@cedar · One title first under the title second under the title"],
    duzliste: ["before a list item one item two after the list text Copy code", "after code"],
  }, `untitled thoughts split into Tern's steps: ${JSON.stringify(result)}`);
  console.log("Chromium: before a title each thought paragraph is its own named step; a list keeps the next paragraph, code does not");
}

export async function verifyThoughtScrolling({ evaluate }) {
  const result = await evaluate(`(async () => {
    const { mountTsp } = await import('/src/tsp/index.tsx');
    const host = document.createElement('main');
    host.style.cssText = 'position:fixed;inset:0';
    document.body.append(host);
    const tsp = mountTsp(host, { reader: true, dark: false, send() {} });
    const send = (verb, body) => tsp.accept({ dir: 'out', verb, body });
    const frame = (s, ops) => send('f', { sf: 'thinking', s, ops });
    const draw = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    try {
      send('o', { id: 'thinking', mode: 'inline' });
      frame(1, [['add', 'main', 'thinking', null, { id: 'main', k: 'col', c: [
        ...Array.from({ length: 80 }, (_, i) => ({ id: 'history.' + i, k: 'text', p: { text: 'History ' + i } })),
        { id: 'reason', k: 'col', p: { chatPart: 'reply' }, c: [
          { id: 'thought', k: 'section', p: { chatPart: 'thought', head: 'Thinking', live: true, collapsible: true, collapsed: true }, c: [
            { id: 'body', k: 'md', p: { text: 'The first thought.' } },
          ] },
        ] },
      ] }]]);
      await draw();
      const root = host.querySelector('.tsp-surface').shadowRoot;
      const pane = root.querySelector('.cb-main-viewport');
      // The whole thought: each new paragraph is its own step.
      const height = () => root.querySelector('[data-id="thought"]').getBoundingClientRect().height;
      const first = height();
      const grow = (s, text) => frame(s, [['text', 'body', 'append', ('\\n\\n' + text).repeat(12)]]);
      grow(2, 'More thought');
      await draw();
      const grew = height() > first;
      const gap = pane.scrollHeight - pane.clientHeight - pane.scrollTop;
      pane.scrollTop = 200;
      pane.dispatchEvent(new Event('scroll'));
      await draw();
      const before = pane.scrollTop;
      grow(3, 'The next thought');
      frame(4, [['set', 'thought', { live: false }], ['add', 'next', 'main', null, { id: 'next', k: 'tool', p: { title: 'Read', status: 'running' } }]]);
      await draw();
      const after = pane.scrollTop, settled = height();
      frame(5, [['set', 'body', { text: '**Compare headers**\\n\\nKeep this text.' }]]);
      await draw();
      const section = root.querySelector('[data-id="thought"]');
      const title = section.querySelector('.cb-section-head').textContent;
      const once = section.textContent.split('Compare headers').length === 2;
      frame(6, [['set', 'thought', { live: true }], ['set', 'body', { text: '**Check**' }]]);
      await draw();
      frame(7, [['text', 'body', 'append', ' the parser']]);
      await draw();
      const lead = section.querySelector('.cb-section-body .md:first-child');
      const visible = lead.getBoundingClientRect().height > 0 && lead.textContent === 'Check the parser';
      return { first, grew, gap, before, after, settled, title, once, visible };
    } finally {
      tsp.dispose(); host.remove();
    }
  })()`);
  assert.ok(result.first > 0 && result.grew && result.settled > result.first, JSON.stringify(result));
  assert.ok(Math.abs(result.gap) < 2 && result.before === 200 && Math.abs(result.before - result.after) < 2, JSON.stringify(result));
  assert.equal(result.title, "Compare headers");
  assert.ok(result.once && result.visible);
  console.log("Chromium: thought chunks grow in place, follow the end and leave the reading position alone");
}

async function verifyFollowNavigation({ evaluate, send, shots, capture }) {
  const out = (verb, body) => ({ dir: "out", verb, body });
  const frame = (s, ops) => out("f", { sf: "follow-nav", s, ops });
  await evaluate(`window.drawKind(${JSON.stringify([out("o", { id: "follow-nav", mode: "inline" }), frame(1, [
    ["add", "main", "follow-nav", null, { id: "main", k: "col", c: [
      { id: "nav-prose", k: "md", p: { text: "## Destination\n\n[First link](https://example.test/)\n\n" +
        "A line of history.\n\n".repeat(90) + "[Jump to heading](#destination)" } },
    ] }],
  ])])}, false, 0, { reader: true })`);
  const tick = () => evaluate(`new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))`);
  await tick();
  const point = await evaluate(`(() => {
    const root = document.querySelector('.tsp-surface').shadowRoot;
    window.navView = root.querySelector('.cb-main-viewport');
    const link = root.querySelector('a[href="#destination"]').getBoundingClientRect();
    return { x: link.left + link.width / 2, y: link.top + link.height / 2 };
  })()`);
  assert.ok(await evaluate("navView.hasAttribute('data-following') && navView.scrollTop > 100"));
  for (const type of ["mousePressed", "mouseReleased"])
    await send("Input.dispatchMouseEvent", { type, ...point, button: "left", clickCount: 1 });
  await tick();
  const visible = selector => evaluate(`(() => {
    const view = navView.getBoundingClientRect();
    const el = navView.querySelector(${JSON.stringify(selector)});
    const box = el.getBoundingClientRect();
    return { visible: box.top >= view.top - 1 && box.bottom <= view.bottom + 1,
      following: navView.hasAttribute('data-following'), focused: navView.getRootNode().activeElement === el };
  })()`);
  const heading = await visible("h2");
  if (shots) await capture("following-heading-jump");

  await evaluate(`window.kind.accept(${JSON.stringify(frame(2, [["scroll", "nav-prose", "end"]]))}); navView.focus({ preventScroll: true })`);
  await tick();
  for (const type of ["keyDown", "keyUp"])
    await send("Input.dispatchKeyEvent", { type, key: "Tab", code: "Tab", windowsVirtualKeyCode: 9 });
  await tick();
  const tab = await visible('a[href="https://example.test/"]');
  if (shots) await capture("following-tab-focus");
  assert.ok(heading.visible && !heading.following && tab.visible && !tab.following && tab.focused, JSON.stringify({ heading, tab }));
  console.log("Chromium: a heading link and Tab keep their destinations in view without following them back down");
}

async function verifyNestedFollowing({ evaluate, send, shots, capture }) {
  const out = (verb, body) => ({ dir: "out", verb, body });
  let s = 0;
  const frame = ops => out("f", { sf: "nested-follow", s: ++s, ops });
  const row = i => ({ id: `log${i}`, k: "text", p: { text: `Panel row ${i}` } });
  await evaluate(`window.drawKind(${JSON.stringify([out("o", { id: "nested-follow", mode: "inline" }), frame([
    ["add", "main", "nested-follow", null, { id: "main", k: "col", c: [
      { id: "log", k: "scroll", p: { stick: "end", max: { h: "6lines" } }, c: Array.from({ length: 100 }, (_, i) => row(i)) },
      { id: "ansi", k: "ansi", p: { follow: true, max: { h: "6lines" }, text: Array.from({ length: 100 }, (_, i) => `Output row ${i}`).join("\n") } },
    ] }],
  ])])}, false)`);
  await evaluate(`(() => {
    const root = document.querySelector('.tsp-surface').shadowRoot;
    window.nestedViews = ['.cb-scroll-view', '[data-id=ansi]'].map(sel => root.querySelector(sel));
  })()`);
  const tick = () => evaluate(`new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))`);
  const positions = () => evaluate(`nestedViews.map(v => ({ top: v.scrollTop, end: v.scrollHeight - v.clientHeight }))`);
  const append = async i => {
    await evaluate(`window.kind.accept(${JSON.stringify(frame([
      ["add", `log${i}`, "log", null, row(i)], ["text", "ansi", "append", `\nOutput row ${i}`],
    ]))})`);
    await tick();
  };
  await tick();
  const before = await positions();
  assert.ok(before.every(({ top, end }) => top > 100 && end - top <= 2));
  const transient = await evaluate(`nestedViews.map(v => {
    const old = v.style.maxHeight;
    v.style.maxHeight = '300px';
    const clamped = v.scrollTop;
    v.style.maxHeight = old;
    return { clamped, end: v.scrollHeight - v.clientHeight };
  })`);
  assert.ok(transient.every(({ clamped, end }, i) => end === before[i].end && end - clamped > 12), JSON.stringify(transient));
  await tick();
  await append(100);
  if (shots) await capture("nested-follow-after-clamp");
  const recovered = await positions();
  assert.ok(recovered.every(({ top, end }) => end - top <= 2), `panel and ANSI follow after a clamp: ${JSON.stringify(recovered)}`);

  const wheel = async (i, deltaY) => {
    const { x, y } = await evaluate(`(() => {
      const rect = nestedViews[${i}].getBoundingClientRect();
      return { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 };
    })()`);
    await send("Input.dispatchMouseEvent", { type: "mouseWheel", x, y, deltaX: 0, deltaY });
    await tick();
  };
  for (const i of [0, 1]) await wheel(i, -72);
  const reading = await positions();
  assert.ok(reading.every(({ top, end }) => end - top > 12), JSON.stringify(reading));
  await append(101);
  assert.deepEqual((await positions()).map(p => p.top), reading.map(p => p.top), "new output keeps both reading positions");
  assert.equal(await evaluate(`nestedViews[0].parentElement.querySelector('.cb-scroll-jump')?.getAttribute('aria-label')`), "Jump to end, 1 new");
  if (shots) await capture("nested-follow-while-reading");
  for (const i of [0, 1]) await wheel(i, 1000);
  await append(102);
  assert.ok((await positions()).every(({ top, end }) => end - top <= 2), "scrolling down resumes both streams");
  for (const i of [0, 1]) await wheel(i, -8);
  const near = await positions();
  assert.ok(near.every(({ top, end }) => end - top > 2 && end - top <= 12), "both wheels move by a short distance");
  await append(103);
  assert.deepEqual((await positions()).map(p => p.top), near.map(p => p.top), "an eight-pixel wheel movement stops both streams from following");
  await evaluate(`window.kind.accept(${JSON.stringify(frame([
    ["scroll", "log0", "start"], ["scroll", "ansi", "start"],
  ]))})`);
  await append(104);
  assert.ok((await positions()).every(({ top }) => top === 0), "an explicit scroll to start keeps both positions while output grows");
  console.log("Chromium: panel and ANSI follow after a clamp, keep the reading position and resume at the end");
}

export async function verifyScrolling({ evaluate, send, shots, capture }) {
  await verifyFollowNavigation({ evaluate, send, shots, capture });
  await verifyNestedFollowing({ evaluate, send, shots, capture });
  await verifySteps({ evaluate, send, shots, capture });
  await verifyScrollJump({ evaluate, send, shots, capture });
  await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
  // Overlay placement, a picker window's `range`, and the `reveal` and `scroll` operations on Chromium's layout.
  {
    const open = { dir: "out", verb: "o", params: {}, body: { id: "s1", mode: "screen" } };
    const frame = (s, ops) => ({ dir: "out", verb: "f", params: {}, body: { sf: "s1", s, ops } });
    const text = (id, t) => ({ id, k: "text", p: { text: t } });
    const lines = (prefix, n) => Array.from({ length: n }, (_, i) => text(`${prefix}.${i}`, `line ${i}`));
    const boxes = `(ids => Object.fromEntries(ids.map(id => {
      const root = document.querySelector('.tsp-surface').shadowRoot;
      const el = /^[.[]/.test(id) ? root.querySelector(id) : [...root.querySelectorAll('[data-id]')].find(e => e.dataset.id === id);
      const r = el.getBoundingClientRect();
      return [id, { top: r.top, bottom: r.bottom, left: r.left, cls: el.className, scroll: el.scrollTop }];
    })))`;
    const card = id => `[data-id="${id}"] > .cb-ov-card`;
    // A popup sits 4 px under its node, 8 px inside the layer, follows the node, and flips over a node at the bottom.
    await evaluate(`window.drawKind(${JSON.stringify([open, frame(1, [
      ["add", "main", "s1", null, { id: "main", k: "col", c: [text("main.target", "target")] }],
      ["add", "dock", "s1", null, { id: "dock", k: "col", c: [text("dock.0", "dock line")] }],
      ["add", "layer", "s1", null, { id: "layer", k: "col", c: [
        { id: "layer.down", k: "overlay", p: { anchor: { node: "main.target" }, head: "Down" }, c: [text("layer.down.0", "below")] },
        { id: "layer.up", k: "overlay", p: { anchor: { node: "dock.0" } }, c: lines("layer.up", 3) },
      ] }],
    ])])}, false)`);
    let at = await evaluate(`${boxes}(["main.target", "dock.0", ".cb-layer", ${JSON.stringify(card("layer.down"))}, ${JSON.stringify(card("layer.up"))}])`);
    const down = at[card("layer.down")], up = at[card("layer.up")];
    assert.equal(down.top, at["main.target"].bottom + 4);
    assert.equal(down.left, at[".cb-layer"].left + 8);
    assert.ok(!down.cls.includes("above"));
    assert.ok(up.cls.includes("above"));
    assert.equal(up.bottom, at["dock.0"].top - 4);
    await evaluate(`window.kind.accept(${JSON.stringify(frame(2, [["add", "main.first", "main", "main.target", text("main.first", "a new first line")]]))})`);
    await new Promise(r => setTimeout(r, 200));
    at = await evaluate(`${boxes}(["main.target", ${JSON.stringify(card("layer.down"))}])`);
    assert.equal(at[card("layer.down")].top, at["main.target"].bottom + 4, "The popup did not follow its node");
    console.log("Chromium: a popup sits under its node, follows it, and flips over a node at the bottom");

    // Tern 0.9.59 sent `range` 66..126 for this window in its 939 px layer; the web's layer is as tall here.
    await evaluate(`document.querySelector('main').style.height = '959px'`);
    const items = Array.from({ length: 20 }, (_, i) => ({ id: `r${i + 100}`, label: `row ${i + 100}` }));
    await evaluate(`window.drawKind(${JSON.stringify([open, frame(1, [["add", "layer", "s1", null, { id: "layer", k: "col", c: [
      { id: "layer.w", k: "picker", p: { title: "Window", noun: "rows", size: "lg", preview: "none", items, order: items.map(item => item.id), window: { at: 100, size: 500 }, selected: "r105" } },
    ] }]])])}, false)`);
    assert.deepEqual(await evaluate("window.kindEvents"), [{ ev: "range", id: "layer.w", from: 66, to: 126, sf: "s1" }]);
    await evaluate(`document.querySelector('main').style.height = '700px'`);
    console.log("Chromium: a picker window asks for the range Tern asked for");

    // `reveal` scrolls main's viewport to a node, and a dock list only within itself; `scroll` pages the nearest scroller.
    await evaluate(`window.drawKind(${JSON.stringify([open, frame(1, [
      ["add", "main", "s1", null, { id: "main", k: "col", c: lines("main", 120) }],
      ["add", "dock", "s1", null, { id: "dock", k: "col", c: [{ id: "dock.list", k: "list", p: { max: { lines: 3 } }, c: Array.from({ length: 20 }, (_, i) => ({ id: `dock.list.${i}`, k: "item", p: { label: `item ${i}` } })) }] }],
    ])])}, false)`);
    const viewport = ".cb-main-viewport", list = ".cb-list-scroll";
    const before = await evaluate(`${boxes}([${JSON.stringify(viewport)}, ${JSON.stringify(list)}])`);
    const settle = () => evaluate("new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))");
    const reveal = targets => targets.map(([s, id]) => frame(s, [["set", "main.0", { text: `Frame ${s} changes the drawn row` }],
      ["reveal", id, "start"]]));
    const reads = await evaluate(`(async () => {
      const reads = [];
      const probes = [[Element.prototype, "getBoundingClientRect"], [Element.prototype, "getClientRects"],
        [Element.prototype, "scrollHeight"], [Element.prototype, "clientHeight"], [HTMLElement.prototype, "offsetHeight"]];
      const saved = probes.map(([proto, name]) => Object.getOwnPropertyDescriptor(proto, name));
      for (const [i, [proto, name]] of probes.entries()) {
        const descriptor = saved[i], member = descriptor.get ? "get" : "value";
        Object.defineProperty(proto, name, { ...descriptor, [member](...args) {
          reads.push([name, this.dataset?.id]); return descriptor[member].apply(this, args);
        } });
      }
      try {
        for (const frame of ${JSON.stringify(reveal([[2, "main.20"], [3, "main.10"]]))}) window.kind.accept(frame);
        const receive = reads.splice(0);
        await new Promise(resolve => requestAnimationFrame(resolve));
        return { receive, measuredTargets: reads.filter(([name, id]) => name === "getBoundingClientRect" && (id === "main.10" || id === "main.20")).map(([, id]) => id) };
      }
      finally { for (const [i, [proto, name]] of probes.entries()) Object.defineProperty(proto, name, saved[i]); }
    })()`);
    assert.deepEqual(reads.receive, [], "receiving two frames does not read the rendered geometry");
    assert.deepEqual(reads.measuredTargets, ["main.10"], "draw measures only the last absolute reveal among siblings");
    await settle();
    at = await evaluate(`${boxes}([${JSON.stringify(viewport)}, "main.10"])`);
    assert.ok(Math.abs(at["main.10"].top - at[viewport].top) < 1, "reveal start did not bring the node to the top");
    const revealed = at[viewport].scroll;
    await evaluate(`for (const frame of ${JSON.stringify([
      frame(4, [["reveal", "main.10", "start"], ["scroll", "main.10", "page-down"]]),
      frame(5, [["reveal", "dock.list.15", "nearest"]]),
    ])}) window.kind.accept(frame)`);
    await settle();
    at = await evaluate(`${boxes}([${JSON.stringify(viewport)}, ${JSON.stringify(list)}, "dock.list.15"])`);
    assert.ok(at[viewport].scroll > revealed + 100, "the relative scroll pages main after the reveal, even with a separate dock reveal");
    assert.ok(at[list].scroll > before[list].scroll && at["dock.list.15"].bottom <= at[list].bottom + 1 && at["dock.list.15"].top >= at[list].top - 1, "reveal did not scroll the dock list to the item");
    await evaluate(`window.kind.accept(${JSON.stringify(frame(6, [["scroll", "dock.list.15", "start"]]))})`);
    await settle();
    at = await evaluate(`${boxes}([${JSON.stringify(list)}])`);
    assert.equal(at[list].scroll, 0);
    // The surface's first frame adds the node and reveals it, in the same call as `o`: the node stays in place
    // after the first draw and after main's viewport settles, which otherwise pins to the bottom.
    await evaluate(`window.drawKind(${JSON.stringify([open, frame(1, [
      ["add", "main", "s1", null, { id: "main", k: "col", c: lines("main", 120) }],
      ["reveal", "main.10", "start"],
    ])])}, false)`);
    await new Promise(r => setTimeout(r, 300));
    at = await evaluate(`${boxes}([${JSON.stringify(viewport)}, "main.10"])`);
    assert.ok(at[viewport].scroll > 0 && Math.abs(at["main.10"].top - at[viewport].top) < 1, "the first frame's reveal did not hold");
    console.log("Chromium: reveal and scroll move main's viewport and a dock list as Tern documents, from the first frame on");
  }

  // A scroll event can arrive after the next frame has already grown the document.
  {
    const follow = async () => {
      const { mountTsp } = await import("/src/tsp/index.tsx");
      const host = document.createElement("main");
      host.style.cssText = "position:fixed;inset:0;background:white";
      document.body.append(host);
      const tsp = mountTsp(host, { send() {} });
      const out = (verb, body) => tsp.accept({ dir: "out", verb, body });
      const wait = ms => new Promise(resolve => setTimeout(resolve, ms));
      const draw = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      const gaps = {};
      try {
        for (const [interval, count] of [[0, 180], [5, 200], [100, 30]]) {
          let s = 0;
          const frame = ops => out("f", { sf: "follow", s: ++s, ops });
          out("o", { id: "follow", mode: "inline", role: "collab.view.session" });
          frame([["add", "main", "follow", null, { id: "main", k: "col", c: [
            { id: "log", k: "scroll", p: { stick: "end", max: { h: "6lines" } }, c: [] },
            { id: "ansi", k: "ansi", p: { follow: true, max: { h: "6lines" }, text: "Start of output" } },
          ] }]]);
          await draw();
          const root = host.querySelector(".tsp-surface").shadowRoot;
          const views = [".cb-main-viewport", ".cb-scroll-view", "[data-id=ansi]"].map(sel => root.querySelector(sel));
          const worst = [0, 0, 0];
          for (let i = 0; i < count; i++) {
            const line = `Message ${i} with some words in it.`;
            frame([
              ["add", `m${i}`, "main", null, { id: `m${i}`, k: "text", p: { text: line } }],
              ["add", `l${i}`, "log", null, { id: `l${i}`, k: "text", p: { text: line } }],
              ["text", "ansi", "append", `\n${line}`],
            ]);
            await wait(interval);
            if (i % 10 === 9) {
              await draw();
              for (const [n, el] of views.entries()) worst[n] = Math.max(worst[n], el.scrollHeight - el.clientHeight - el.scrollTop);
            }
          }
          gaps[interval] = worst;
          out("x", { id: "follow" });
          await draw();
        }
        return gaps;
      } finally { tsp.dispose(); host.remove(); }
    };
    const gaps = await evaluate(`(${follow})()`);
    console.log("Chromium: largest following gaps (main, stick, ansi)", gaps);
    for (const [interval, positions] of Object.entries(gaps)) {
      assert.ok(positions.every(gap => gap <= 2), `${interval} ms frames lost the end: ${positions.join(", ")} px`);
    }
  }

  {
    const out = (verb, body) => ({ dir: "out", verb, body });
    let s = 0;
    const frame = ops => out("f", { sf: "follow", s: ++s, ops });
    const rows = Array.from({ length: 100 }, (_, i) => ({ id: `row${i}`, k: "text", p: { text: `History row ${i}` } }));
    await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 2, mobile: false });
    await evaluate(`window.drawKind(${JSON.stringify([
      out("o", { id: "follow", mode: "inline" }), frame([
        ["add", "main", "follow", null, { id: "main", k: "col", c: rows }],
        ["add", "dock", "follow", null, { id: "dock", k: "col", c: [
          { id: "composer", k: "col", p: { composerPart: "composer" }, c: [
            { id: "draft", k: "editor", p: { text: "Send this", sendable: true, variant: "field" } },
          ] },
        ] }], ["focus", "draft"],
      ]),
    ])}, false, 300, { reader: true })`);
    await evaluate(`void (window.followView = document.querySelector('.tsp-surface').shadowRoot.querySelector('.cb-main-viewport'))`);
    const tick = () => evaluate(`new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))`);
    const settle = async () => { await new Promise(r => setTimeout(r, 300)); await tick(); };
    const apply = async ops => { await evaluate(`window.kind.accept(${JSON.stringify(frame(ops))})`); await tick(); };
    const top = () => evaluate("followView.scrollTop");
    const gap = () => evaluate("followView.scrollHeight - followView.clientHeight - followView.scrollTop");
    const end = async label => {
      const distance = await gap();
      assert.ok(distance <= 2, `${label}: ${distance} px from the end`);
      assert.ok(await evaluate("followView.hasAttribute('data-following')"), `${label}: following is off`);
    };
    const key = async (key, code = key, modifiers = 0) => {
      const windowsVirtualKeyCode = { ArrowUp: 38, Home: 36, End: 35, PageUp: 33, Enter: 13, " ": 32 }[key];
      for (const type of ["keyDown", "keyUp"]) await send("Input.dispatchKeyEvent", { type, key, code, modifiers, windowsVirtualKeyCode,
        text: type === "keyDown" && key === " " ? key : undefined });
    };
    const focus = async target => evaluate(`followView${target === "draft" ? ".getRootNode().querySelector('.cb-ime')" : ""}.focus({ preventScroll: true })`);
    const wheel = async deltaY => {
      await send("Input.dispatchMouseEvent", { type: "mouseWheel", x: 400, y: 400, deltaX: 0, deltaY });
      await settle();
    };
    const preserves = async (label, tail = "row99") => {
      const before = await top();
      assert.ok((await gap()) > 2, `${label} must leave the end`);
      assert.equal(await evaluate("followView.hasAttribute('data-following')"), false, `${label} must stop following`);
      await apply([["text", tail, "append", "\nNew line while reading"]]);
      assert.equal(await top(), before, `${label} must keep the reading position`);
    };

    await end("first frame follows");
    const beforeClamp = await top();
    await evaluate(`followView.style.cssText = 'height:900px;flex:none'`);
    await tick();
    const clamped = { top: await top(), gap: await gap(), following: await evaluate("followView.hasAttribute('data-following')") };
    console.log("Chromium: native clamp without a selection", { beforeClamp, ...clamped });
    assert.ok(clamped.top < beforeClamp && clamped.gap <= 2 && clamped.following, "layout clamps the position without unpinning");
    await evaluate(`followView.style.cssText = ''`);
    await tick();
    await end("the viewport follows again after the clamp");

    // Force layout between two size changes in one task. The native scroll event
    // arrives after the old range has returned, without a ResizeObserver size change.
    const transient = await evaluate(`(() => {
      const last = followView.scrollTop;
      followView.style.cssText = 'height:900px;flex:none';
      const clamped = followView.scrollTop;
      followView.style.cssText = '';
      return { last, clamped, end: followView.scrollHeight - followView.clientHeight };
    })()`);
    assert.ok(transient.last - transient.clamped > 12 && transient.end === transient.last,
      `the browser must clamp and restore the range in one task: ${JSON.stringify(transient)}`);
    await tick();
    await end("the delayed native clamp does not unpin the viewport");
    await apply([["text", "row99", "append", "\nAfter the transient clamp"]]);
    await end("the next line follows after the delayed clamp");

    const selected = await evaluate(`(() => {
      const range = document.createRange();
      range.selectNodeContents(followView.querySelector('[data-id="row98"]'));
      const selection = followView.getRootNode().getSelection();
      selection.removeAllRanges();
      selection.addRange(range);
      return selection.toString();
    })()`);
    assert.equal(selected, "History row 98");
    await apply([["del", "row0"], ["text", "row99", "append", "\n" + "Streamed line\n".repeat(8)]]);
    assert.equal(await evaluate("followView.getRootNode().getSelection().toString()"), selected, "following keeps the text selection");
    const selectionGap = await gap();
    await evaluate("followView.getRootNode().getSelection().removeAllRanges()");
    await apply([["scroll", "row99", "end"]]);

    await apply([["text", "row99", "append", "\nMore lines".repeat(12)]]);
    await end("one expanding message follows");
    await apply([["add", "approval", "dock", "composer", { id: "approval", k: "text", p: { text: "Approval\n".repeat(10) } }]]);
    await end("a growing dock follows");
    assert.ok(await evaluate(`followView.querySelector('[data-id="row99"]').getBoundingClientRect().bottom <=
      followView.getBoundingClientRect().bottom + 1`), "the dock does not cover the final line");
    if (shots) await capture("following-with-approval");
    await apply([["del", "approval"]]);
    await end("a shrinking dock follows");
    const initialHeight = await evaluate("followView.scrollHeight");
    await evaluate(`for (const el of followView.querySelectorAll('.cb-text')) { el.style.fontSize = '20px'; el.style.lineHeight = '30px'; }`);
    await tick();
    assert.ok(await evaluate("followView.scrollHeight") > initialHeight, "font metrics changed");
    await end("font metrics change follows");
    await evaluate(`followView.style.cssText = 'height:500px;flex:none'`);
    await tick();
    await end("viewport resize follows");
    await evaluate(`followView.style.cssText = ''`);
    await tick();

    const { targetId } = await send("Target.createTarget", { url: "about:blank" });
    try {
      await send("Target.activateTarget", { targetId });
      await evaluate("new Promise(r => setTimeout(r, 100))");
      if (await evaluate("document.hidden")) {
        await evaluate(`window.kind.accept(${JSON.stringify(frame([["text", "row99", "append", "\nWhile hidden".repeat(8)]]))})`);
        await send("Page.bringToFront");
        await tick();
        assert.equal(await evaluate("document.hidden"), false);
        await end("messages received in a hidden tab follow on return");
        console.log("Chromium: messages received in a hidden tab follow on return");
      } else {
        console.log("Chromium: this build does not hide background tabs; visibility check skipped");
      }
    } finally {
      await send("Target.closeTarget", { targetId });
    }

    await wheel(-8);
    assert.ok((await gap()) > 2 && (await gap()) <= 12, "the small wheel step moved the viewport");
    await preserves("one small wheel step");
    await wheel(-8);
    await preserves("cumulative wheel movement");
    await wheel(10000);
    await end("a wheel movement to the end restores following");

    await wheel(-400);
    await preserves("wheel");
    if (shots) await capture("following-while-reading");
    // Grow the frame after Chromium reaches the old end, but before the reader handles the arrival.
    await evaluate(`(() => {
      window.followSeq = ${s};
      const view = followView;
      const root = view.getRootNode();
      const listeners = new AbortController();
      const grow = e => {
        if (!e.isTrusted || !e.composedPath().includes(view) || e.type === 'scroll' && e.target !== view ||
          view.scrollHeight - view.clientHeight - view.scrollTop > 2) return;
        listeners.abort();
        window.kind.accept({dir:'out',verb:'f',body:{sf:'follow',s:++window.followSeq,ops:${JSON.stringify([
          ["text", "row99", "append", "\nResumed by wheel".repeat(8)], ["focus", "draft"],
        ])}}}, true);
        window.followStream = setInterval(() => window.kind.accept({dir:'out',verb:'f',body:{sf:'follow',
          s:++window.followSeq,ops:[['text','row99','append','\\nLive line']]}}), 30);
      };
      for (const type of ['wheel', 'scroll']) root.addEventListener(type, grow, {capture:true, signal:listeners.signal});
    })()`);
    await wheel(10000);
    const afterGrowth = await evaluate("clearInterval(window.followStream); window.followSeq");
    assert.ok(afterGrowth > s + 1, "the arrival must race a frame and the stream must grow again");
    s = afterGrowth;
    const arrivalGap = await gap();
    assert.ok(selectionGap <= 2 && arrivalGap <= 2,
      `selection and first wheel arrival at 30 ms must follow: ${selectionGap}, ${arrivalGap} px from the end`);
    await end("the first wheel arrival in a 30 ms stream");

    for (const [button, code, modifiers] of [["PageUp"], ["ArrowUp"], ["Home"], [" ", "Space", 8]]) {
      await focus("main");
      await key(button, code, modifiers);
      await settle();
      await preserves(button === " " ? "Shift+Space" : button);
      await key("End");
      await settle();
      await end(`End resumes after ${button}`);
    }

    const thumb = await evaluate(`(() => {
      const rect = followView.getBoundingClientRect();
      const width = (followView.offsetWidth - followView.clientWidth) / 2;
      const trackEnd = rect.bottom - Number.parseFloat(getComputedStyle(followView).scrollPaddingBottom);
      const trackHeight = trackEnd - rect.top;
      return { x: Math.round(rect.right - width / 2), y: Math.round(trackEnd - trackHeight * followView.clientHeight / followView.scrollHeight / 2), width };
    })()`);
    assert.ok(thumb.width > 0, "the test must have a native scrollbar");
    await send("Input.dispatchMouseEvent", { type: "mousePressed", x: thumb.x, y: thumb.y, button: "left", buttons: 1, clickCount: 1 });
    await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: thumb.x, y: thumb.y - 100, button: "left", buttons: 1 });
    await send("Input.dispatchMouseEvent", { type: "mouseReleased", x: thumb.x, y: thumb.y - 100, button: "left", clickCount: 1 });
    await settle();
    await preserves("scrollbar drag");
    await wheel(10000);

    const selectionRows = Array.from({ length: 30 }, (_, i) => `select${i}`);
    await apply(selectionRows.map(id => ["add", id, "main", null,
      { id, k: "text", p: { text: `Select a few words from row ${id}` } }]));
    await evaluate("followView.style.marginTop = '48px'");
    await tick();
    const selectionDrag = await evaluate(`(() => {
      const view = followView.getBoundingClientRect();
      const line = [...followView.querySelectorAll('.cb-text')].find(el => {
        const rect = el.getBoundingClientRect();
        return rect.top >= view.top + 30 && rect.bottom < view.bottom;
      }).getBoundingClientRect();
      return { x: Math.round(line.left + 35), y: Math.round(line.top + line.height / 2), edge: Math.round(view.top - 12) };
    })()`);
    const { x, y, edge } = selectionDrag;
    await send("Input.dispatchMouseEvent", { type: "mousePressed", x, y, button: "left", buttons: 1, clickCount: 1 });
    try {
      await send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y: y - 20, button: "left", buttons: 1 });
      await send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y: edge, button: "left", buttons: 1 });
      await evaluate(`new Promise((resolve, reject) => {
        const until = performance.now() + 2000;
        const check = () => {
          if (!followView.hasAttribute('data-following')) resolve();
          else if (performance.now() >= until) reject(new Error('selection edge drag did not stop following'));
          else requestAnimationFrame(check);
        };
        check();
      })`);
    } finally {
      await send("Input.dispatchMouseEvent", { type: "mouseReleased", x, y: edge, button: "left", clickCount: 1 });
    }
    await tick();
    assert.ok(await evaluate("followView.getRootNode().getSelection().toString().length"), "edge drag selects text");
    await preserves("selection edge drag", selectionRows.at(-1));
    await evaluate("followView.getRootNode().getSelection().removeAllRanges(); followView.style.marginTop = ''");
    await apply(selectionRows.map(id => ["del", id]));
    await wheel(10000);

    await send("Emulation.setTouchEmulationEnabled", { enabled: true });
    try {
      await send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x: 400, y: 250 }] });
      for (const y of [275, 300, 325, 350]) {
        await send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: [{ x: 400, y }] });
        await tick();
      }
      // Do not let a fling affect the reading-position check.
      await settle();
      await send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
      await settle();
      await preserves("touch scroll");
    } finally { await send("Emulation.setTouchEmulationEnabled", { enabled: false }); }
    await wheel(10000);
    await focus("draft");
    await key("PageUp");
    await settle();
    await preserves("PageUp from composer");
    await apply([["set", "composer", { stay: true }]]);
    await key("Enter");
    await preserves("Return in a stay composer");
    await apply([["set", "composer", { stay: false }]]);
    await key("Enter", "Enter", 8);
    await preserves("Shift+Return from composer");
    await key("Enter");
    await tick();
    await end("plain Return resumes before the submitted message arrives");
    await apply([["text", "row99", "append", "\nSubmitted message"]]);
    await end("plain Return keeps following after the submitted message arrives");
    if (shots) await capture("following-after-return");
    await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
    console.log("Chromium: following survives message, dock and font reflow; wheel, scrollbar, touch and keys preserve Tern behavior");
  }
  // A clamped message preview passes the top edge of a view that follows the end, and the view holds
  // still in every frame. A work line keeps its name on one line beside a long command.
  {
    const out = (verb, body) => ({ dir: "out", verb, body });
    const rows = Array.from({ length: 30 }, (_, i) => ({ id: `row${i}`, k: "text", p: { text: `History row ${i}` } }));
    const tool = (id, title, target) => ({ id, k: "tool", p: { role: "collab.view.tool.bash", name: "bash", frame: "inline", status: "done", title, at: 750, took: 1,
      target, targetKind: "command", access: "execute", collapsible: true, collapsed: true, preview: "children" } });
    const command = `set -eu; d=/tmp/collab/oak3/2065; ffmpeg -hide_banner -loglevel error -y -i "$d/tern/hud-open.png" -i "$d/deferred/task-hud-1000.png" ${"-i /tmp/x.png ".repeat(8)}`;
    await evaluate(`window.drawKind(${JSON.stringify([
      out("o", { id: "edge", mode: "screen" }), out("f", { sf: "edge", s: 1, ops: [
        ["add", "main", "edge", null, { id: "main", k: "col", c: [...rows,
          { id: "note", k: "message", p: { author: "@cedar", chatPart: "reply", side: "start" }, c: [
            { id: "note.fold", k: "card", p: { head: "Closing note", collapsible: true, collapsed: true, preview: { lines: 2 } }, c: [
              { id: "note.fold.t", k: "md", p: { text: "A saved report is compared.\n\nThe generator keeps every header.\n\nThe result matches." } }] }] },
          tool("w1", "@oak3 · Bash", command), tool("w2", "@moss · Bash", "ls"), tool("w3", `@${"long-member-name-".repeat(6)} · Bash`, command),
          { id: "reply", k: "text", p: { text: "The last message." } }] }],
        ["add", "dock", "edge", null, { id: "dock", k: "col", c: [{ id: "draft", k: "editor", p: { text: "", variant: "field" } }] }],
      ] }),
    ])}, false)`);
    const walk = await evaluate(`(async () => {
      const view = document.querySelector('.tsp-surface').shadowRoot.querySelector('.cb-main-viewport');
      const frame = () => new Promise(r => requestAnimationFrame(r));
      const spacer = view.firstElementChild.appendChild(document.createElement('div'));
      const worst = { gap: 0, moved: 0 };
      try {
        for (let h = 0; h <= view.clientHeight; h += 3) {
          spacer.style.height = h + 'px';
          await frame(); await frame();
          const heights = [];
          for (let i = 0; i < 3; i++) { await frame(); heights.push(view.scrollHeight); }
          worst.gap = Math.max(worst.gap, view.scrollHeight - view.clientHeight - view.scrollTop);
          worst.moved = Math.max(worst.moved, Math.max(...heights) - Math.min(...heights));
        }
      } finally { spacer.remove(); }
      return worst;
    })()`);
    assert.ok(walk.gap <= 2 && walk.moved === 0, `a clamped preview at the top edge moved the followed end: ${JSON.stringify(walk)}`);
    for (const width of [360, 1400]) {
      await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
      const lines = await evaluate(`new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r))).then(() => {
        const root = document.querySelector('.tsp-surface').shadowRoot;
        const right = root.querySelector('.cb-main').getBoundingClientRect().right;
        return [...root.querySelectorAll('.cb-work-line')].map(line => ({ text: line.textContent.slice(0, 24),
          height: Math.round(line.getBoundingClientRect().height), over: Math.round(line.getBoundingClientRect().right - right),
          name: Math.round(line.querySelector('.cb-fold-label').getBoundingClientRect().height) }));
      })`);
      assert.equal(lines.length, 3, "three work lines");
      for (const line of lines) {
        assert.ok(line.height === lines[1].height && line.name < 2 * lines[1].name && line.over <= 0, `${width} px: ${JSON.stringify(line)} beside ${JSON.stringify(lines[1])}`);
      }
    }
    await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
    console.log("Chromium: a clamped preview at the top edge keeps the followed end still; work line names stay on one line at 360 and 1400 px");
  }
  // A short pane: the tray's cards shrink to one line, then to dots, and the transcript keeps 200 px.
  {
    const records = readKind("tray");
    const tiers = [];
    // At 260 px no tray leaves 200 px: the dots leave the transcript what the pane has.
    for (const [height, tier, room] of [[400, "full", 200], [300, "row", 200], [260, "dots", 150]]) {
      await evaluate(`document.querySelector('main').style.height = '${height}px'`);
      await evaluate(`window.drawKind(${JSON.stringify(records)}, false)`);
      const drawn = await evaluate(`(() => {
        const root = document.querySelector('main .tsp-surface').shadowRoot;
        const tray = root.querySelector('[data-id="dock.tray"]');
        const strip = tray.querySelector('.cb-tray-cards')?.getBoundingClientRect();
        const back = tray.querySelector('.cb-tray-main.live');
        const label = back?.querySelector('.cb-tray-main-label').getBoundingClientRect();
        const mainVisible = !!(label?.height && label.top >= strip.top && label.bottom <= strip.bottom);
        return { tier: tray.className.match(/tier-(\\w+)/)[1], transcript: root.querySelector('.cb-main-viewport').clientHeight, mainVisible };
      })()`);
      assert.equal(drawn.tier, tier, `tray at ${height} px: ${JSON.stringify(drawn)}`);
      assert.ok(drawn.transcript >= room, `transcript ${drawn.transcript} px at ${height} px`);
      if (tier === "row") assert.ok(drawn.mainVisible, "Main fits inside the one-line tray while viewing a member");
      if (shots) await capture(`kind-tray-${height}`);
      tiers.push(`${height} px: ${tier}, transcript ${drawn.transcript} px`);
    }
    await evaluate(`document.querySelector('main').style.height = '700px'`);
    console.log(`Chromium: a short pane folds the tray (${tiers.join("; ")})`);
  }
}
