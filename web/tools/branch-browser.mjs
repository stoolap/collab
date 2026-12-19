import assert from "node:assert/strict";

export async function verifyBranchSplit({ evaluate, send }, { harness, makeGesture }) {
  // As collab sends it: the list draws no head row; the panel's head has the one close button.
  const list = { id: "branch.list", k: "picker", p: { size: "screen", preview: "none", search: "list", title: "History", selected: "r0", query: "abcd", cursor: 2,
    items: Array.from({ length: 30 }, (_, i) => ({ id: `r${i}`, label: `Commit ${i}` })) } };
  const detail = id => ({ id, k: "scroll", p: { grow: 1 }, c: [{ id: `${id}.diff`, k: "diff", p: {
    hunks: [{ lines: Array.from({ length: 60 }, (_, i) => `+A line of changed code at ${i}`) }],
  } }] });
  const split = { id: "branch.split", k: "split", p: { dir: "row", grow: 1, sizes: [0.4, 0.6], min: ["42ch", "60ch"] },
    c: [list, detail("branch.diff")] };
  const overlay = content => ({ id: "branch", k: "overlay", p: { size: "full", modal: true, head: "main", meta: "202 ahead · 30 rows",
    actions: { close: "close", outside: "close" }, end: "branch.close" },
    c: [{ id: "branch.close", k: "button", p: { key: "close", text: "esc", size: "sm", title: "Close", aria: "Close" } }, content] });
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
  const bounds = () => inspect(`return { list: box('.cb-picker'), detail: box('.cb-scroll-view'), split: box('.cb-split-box') };`);
  await resize(1400);
  await draw(list);
  const alone = await inspect(`return { list: box('.cb-picker'), overlay: box('.cb-ov-card') };`);
  assert.equal(alone.list.width, alone.overlay.width, "a standalone screen picker still fills the overlay");

  await draw(split);
  const wide = await bounds();
  assert.ok(wide.list.right <= wide.detail.left && wide.list.width < wide.detail.width && wide.detail.width > 700,
    `list and diff share the available width: ${JSON.stringify(wide)}`);
  // One close X, at the right end of the panel's head; one line under the head, one between the panes, no frame around them.
  const edges = () => inspect(`
    const head = box('.cb-ov-head'), esc = [...root.querySelectorAll('.cb-ov-card button[aria-label="Close (Esc)"]')];
    const edge = getComputedStyle(get('.cb-split-box'));
    const x = esc[0].getBoundingClientRect();
    return { escs: esc.length, inHead: !!esc[0]?.closest('.cb-ov-head'), gap: Math.round(head.right - x.right), size: [Math.round(x.width), Math.round(x.height)],
      listHead: !!get('.cb-picker-head'), frame: edge.borderTopWidth + ' ' + edge.borderLeftWidth, grips: root.querySelectorAll('.cb-split-grip').length };`);
  // The query row: the caret sits between "ab" and "cd" with no gap; only the magnifier keeps its space.
  const queryRow = await inspect(`
    const [ab, cd] = root.querySelectorAll('.cb-picker-main > .cb-picker-search .q'), caret = box('.cb-picker-main > .cb-picker-search .caret'), ic = box('.cb-picker-main > .cb-picker-search .cb-picker-ic');
    const a = ab.getBoundingClientRect(), c = cd.getBoundingClientRect();
    return { text: ab.textContent + '|' + cd.textContent, before: Math.round(caret.left - a.right + caret.width / 2), after: Math.round(c.left - caret.right + caret.width / 2),
      icon: Math.round(a.left - ic.right), height: Math.round(box('.cb-picker-main > .cb-picker-search').height) };`);
  assert.deepEqual(queryRow, { text: "ab|cd", before: 0, after: 0, icon: 10, height: 44 }, `query row: ${JSON.stringify(queryRow)}`);
  const wideEdges = await edges();
  // The X takes the normal button size, 28 px square, not the 22 px of a small icon button.
  assert.ok(wideEdges.escs === 1 && wideEdges.inHead && wideEdges.gap < 40 && wideEdges.size.join() === "28,28" && !wideEdges.listHead && wideEdges.frame === "0px 0px" && wideEdges.grips === 1,
    `one close X at the head's end and no frame or list head: ${JSON.stringify(wideEdges)}`);
  const { x, y } = await evaluate("window.centerOf('.cb-split-handle')");
  await send("Input.dispatchMouseEvent", { type: "mousePressed", x, y, button: "left", buttons: 1, clickCount: 1 });
  await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: x - 85, y, button: "left", buttons: 1 });
  await send("Input.dispatchMouseEvent", { type: "mouseReleased", x: x - 85, y, button: "left", clickCount: 1 });
  const dragged = (await bounds()).list.width;
  assert.ok(dragged < wide.list.width - 40, "drag makes the code wider");
  await inspect(`get('.cb-scroll-view').scrollTop = 120;`);
  await apply(2, ["set", "branch.list", { selected: "r1" }], ["del", "branch.diff"], ["add", "branch.new", "branch.split", null, detail("branch.new")]);
  assert.equal((await bounds()).list.width, dragged, "new selection does not resize the split");
  assert.equal(await inspect(`return get('.cb-scroll-view').scrollTop;`), 0, "new selection starts at the top");
  await makeGesture("dblclick .cb-split-handle");
  assert.ok(Math.abs((await bounds()).list.width - wide.list.width) < 2, "double click restores 40/60");

  // Let the pointer release return the keys before setting keyboard focus.
  await evaluate("new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))");
  const pickerState = () => inspect(`return { same: get('.cb-picker-scroll') === window.branchRows, top: get('.cb-picker-scroll').scrollTop,
    focus: root.activeElement?.className };`);
  await inspect(`window.branchRows = get('.cb-picker-scroll'); window.branchRows.scrollTop = 90; window.branchRows.tabIndex = -1; window.branchRows.focus({preventScroll:true});`);
  const beforeResize = await pickerState();
  assert.ok(beforeResize.top > 0 && beforeResize.focus?.includes("cb-picker-scroll"), JSON.stringify(beforeResize));
  await resize(390);
  await apply(3, ["set", "branch.split", { dir: "col", min: ["5lines", "3lines"] }]);
  const narrow = await bounds();
  assert.ok(narrow.list.bottom <= narrow.detail.top && Math.abs(narrow.detail.width - narrow.list.width) <= 2 && narrow.detail.width > narrow.split.width * 0.9,
    `narrow layout puts the diff below at full width: ${JSON.stringify(narrow)}`);
  const narrowEdges = await edges();
  assert.ok(narrowEdges.escs === 1 && narrowEdges.inHead && narrowEdges.frame === "0px 0px" && narrowEdges.grips === 1,
    `stacked panes keep one esc and one divider: ${JSON.stringify(narrowEdges)}`);
  assert.equal(await inspect(`return get('.cb-picker-row.sel').textContent;`), "Commit 1");
  assert.deepEqual(await pickerState(), beforeResize,
    "the same picker keeps its scroll and focus when the split changes direction");
  await inspect(`window.kindEvents.length = 0;`);
  await harness("key", "PageDown");
  assert.ok(await evaluate(`window.kindEvents.some(event => event.k)`), "Collab gets PageDown from the Branch panel");
  await apply(4, ["scroll", "branch.new.diff", "page-down"]);
  assert.ok(await inspect(`return new Promise(resolve => setTimeout(() => resolve(get('.cb-scroll-view').scrollTop), 250));`),
    "the diff pages down from the keyboard");
  await makeGesture("click .cb-picker-row[data-v='r5']");
  await makeGesture("click .cb-ov-end .cb-button");
  await send("Input.dispatchMouseEvent", { type: "mousePressed", x: 2, y: 2, button: "left", buttons: 1, clickCount: 1 });
  await send("Input.dispatchMouseEvent", { type: "mouseReleased", x: 2, y: 2, button: "left", clickCount: 1 });
  const events = await evaluate("window.kindEvents");
  assert.ok(events.some(event => event.ev === "select" && event.item === "r5"), "click selects a row inside the pane");
  assert.ok(events.some(event => event.ev === "action" && event.id === "branch.close"), "the head's esc button closes");
  assert.ok(events.some(event => event.ev === "action" && event.id === "branch" && event.act === "close"), "the backdrop closes");
  await evaluate("window.drawKind([], false, 0, {height: 700})");
  console.log("Chromium: screen picker containment, Branch split, drag, reset, row selection and keyboard scrolling passed");
}
