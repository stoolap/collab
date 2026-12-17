import assert from "node:assert/strict";

export async function verifyBranchSplit({ evaluate, send }, { harness, makeGesture }) {
  const list = { id: "branch.list", k: "picker", p: { size: "screen", preview: "none", title: "History", selected: "r0",
    items: Array.from({ length: 30 }, (_, i) => ({ id: `r${i}`, label: `Commit ${i}` })) } };
  const detail = id => ({ id, k: "scroll", p: { grow: 1 }, c: [{ id: `${id}.diff`, k: "diff", p: {
    hunks: [{ lines: Array.from({ length: 60 }, (_, i) => `+A line of changed code at ${i}`) }],
  } }] });
  const split = { id: "branch.split", k: "split", p: { dir: "row", grow: 1, sizes: [0.4, 0.6], min: ["42ch", "60ch"] },
    c: [list, detail("branch.diff")] };
  const overlay = content => ({ id: "branch", k: "overlay", p: { size: "full", modal: true, head: "main", meta: "202 ahead · 30 rows",
    actions: { close: "close", outside: "close" } }, c: [content] });
  const frame = (s, ops) => ({ dir: "out", verb: "f", body: { sf: "s1", s, ops } });
  const draw = content => evaluate(`window.drawKind(${JSON.stringify([
    { dir: "out", verb: "o", body: { id: "s1", mode: "inline" } },
    frame(1, [["add", "layer", "s1", null, { id: "layer", k: "col", c: [overlay(content)] }]]),
  ])}, false, 0, {height: 700, reader: true})`);
  const apply = (s, ...ops) => evaluate(`(async () => {
    window.kind.accept(${JSON.stringify(frame(s, ops))});
    await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
  })()`);
  const resize = width => send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
  const inspect = code => evaluate(`(() => {
    const root = document.querySelector('.tsp-surface').shadowRoot;
    const get = selector => root.querySelector(selector);
    const box = selector => get(selector).getBoundingClientRect().toJSON();
    ${code}
  })()`);
  const bounds = () => inspect(`return { list: box('.sf-picker'), detail: box('.sf-scroll-view'), split: box('.sf-split-box') };`);
  await resize(1400);
  await draw(list);
  const alone = await inspect(`return { list: box('.sf-picker'), overlay: box('.sf-ov-card') };`);
  assert.equal(alone.list.width, alone.overlay.width, "a standalone screen picker still fills the overlay");

  await draw(split);
  const wide = await bounds();
  assert.ok(wide.list.right <= wide.detail.left && wide.list.width < wide.detail.width && wide.detail.width > 700,
    `list and diff share the available width: ${JSON.stringify(wide)}`);
  const { x, y } = await evaluate("window.centerOf('.sf-split-handle')");
  await send("Input.dispatchMouseEvent", { type: "mousePressed", x, y, button: "left", buttons: 1, clickCount: 1 });
  await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: x - 85, y, button: "left", buttons: 1 });
  await send("Input.dispatchMouseEvent", { type: "mouseReleased", x: x - 85, y, button: "left", clickCount: 1 });
  const dragged = (await bounds()).list.width;
  assert.ok(dragged < wide.list.width - 40, "drag makes the code wider");
  await inspect(`get('.sf-scroll-view').scrollTop = 120;`);
  await apply(2, ["set", "branch.list", { selected: "r1" }], ["del", "branch.diff"], ["add", "branch.new", "branch.split", null, detail("branch.new")]);
  assert.equal((await bounds()).list.width, dragged, "new selection does not resize the split");
  assert.equal(await inspect(`return get('.sf-scroll-view').scrollTop;`), 0, "new selection starts at the top");
  await makeGesture("dblclick .sf-split-handle");
  assert.ok(Math.abs((await bounds()).list.width - wide.list.width) < 2, "double click restores 40/60");

  // Let the pointer release return the keys before setting keyboard focus.
  await evaluate("new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))");
  const pickerState = () => inspect(`return { same: get('.pk-scroll') === window.branchRows, top: get('.pk-scroll').scrollTop,
    focus: root.activeElement?.className };`);
  await inspect(`window.branchRows = get('.pk-scroll'); window.branchRows.scrollTop = 90; get('.pk-esc').focus({preventScroll:true});`);
  const beforeResize = await pickerState();
  assert.ok(beforeResize.top > 0 && beforeResize.focus?.includes("pk-esc"), JSON.stringify(beforeResize));
  await resize(390);
  await apply(3, ["set", "branch.split", { dir: "col", min: ["5lines", "3lines"] }]);
  const narrow = await bounds();
  assert.ok(narrow.list.bottom <= narrow.detail.top && Math.abs(narrow.detail.width - narrow.list.width) <= 2 && narrow.detail.width > narrow.split.width * 0.9,
    `narrow layout puts the diff below at full width: ${JSON.stringify(narrow)}`);
  assert.equal(await inspect(`return get('.pk-row.sel').textContent;`), "Commit 1");
  assert.deepEqual(await pickerState(), beforeResize,
    "the same picker keeps its scroll and focus when the split changes direction");
  await inspect(`window.kindEvents.length = 0;`);
  await harness("key", "PageDown");
  assert.ok(await evaluate(`window.kindEvents.some(event => event.k)`), "Collab gets PageDown from the Branch panel");
  await apply(4, ["scroll", "branch.new.diff", "page-down"]);
  assert.ok(await inspect(`return new Promise(resolve => setTimeout(() => resolve(get('.sf-scroll-view').scrollTop), 250));`),
    "the diff pages down from the keyboard");
  await makeGesture("click .pk-row[data-v='r5']");
  await makeGesture("click .pk-esc");
  await send("Input.dispatchMouseEvent", { type: "mousePressed", x: 2, y: 2, button: "left", buttons: 1, clickCount: 1 });
  await send("Input.dispatchMouseEvent", { type: "mouseReleased", x: 2, y: 2, button: "left", clickCount: 1 });
  const events = await evaluate("window.kindEvents");
  assert.ok(events.some(event => event.ev === "select" && event.item === "r5"), "click selects a row inside the pane");
  assert.ok(events.some(event => event.ev === "action" && event.id === "branch.list" && event.act === "close"), "the Esc button closes");
  assert.ok(events.some(event => event.ev === "action" && event.id === "branch" && event.act === "close"), "the backdrop closes");
  await evaluate("window.drawKind([], false, 0, {height: 700})");
  console.log("Chromium: screen picker containment, Branch split, drag, reset, row selection and keyboard scrolling passed");
}
