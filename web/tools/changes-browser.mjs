import assert from "node:assert/strict";
import { readJsonl } from "./kind-browser.mjs";

const scene = () => readJsonl(new URL("../fixtures/recorded-changes.jsonl", import.meta.url));
const root = "document.querySelector('.tsp-surface').shadowRoot";

export function multiFileRecording(files = 2, lines = 2) {
  const records = longRecording(lines);
  const tool = records.at(-1).body.ops[0][4].c[1];
  const text = `@@ -1,${lines / 2} +1,${lines / 2} @@\n${tool.c[0].p.hunks[0].lines.join("\n")}\n`;
  tool.p.target = "src/file-1.ts";
  tool.p.meta = [`+${files * lines / 2} −${files * lines / 2}`];
  tool.c = [{ id: "edit.patch", k: "col", c: Array.from({ length: files }, (_, i) => {
    const id = `edit.patch.${i}`, path = `src/file-${i + 1}.ts`;
    return { id, k: "col", c: [{ id: `${id}.path`, k: "text", p: { text: path } }, { id: `${id}.diff`, k: "diff", p: { path, text } }] };
  }) }];
  return records;
}

export function moveRecording() {
  const records = multiFileRecording();
  const tool = records.at(-1).body.ops[0][4].c[1];
  const [heading, diff] = tool.c[0].c[1].c;
  heading.p.text = "src/before.ts → src/file-2.ts";
  diff.p.text = "rename from src/before.ts\nrename to src/file-2.ts\n";
  tool.p.meta = ["+1 −1"];
  return records;
}

/** A run of one edit with a diff of `rows` changed lines. */
export function longRecording(rows) {
  const lines = Array.from({ length: rows / 2 }, (_, i) => [`-  const value${i} = old(${i});`, `+  const value${i} = next(${i}, opts);`]).flat();
  const records = scene().slice(0, 2);
  const message = (id, part, text, at) => ({ id, k: "message", p: { author: part === "prompt" ? "@robin" : "@cedar", chatPart: part, at },
    c: [{ id: `${id}.t`, k: "md", p: { text } }] });
  records.push({ t: 0, dir: "out", verb: "f", params: {}, body: { sf: "s1", s: 1, ops: [["add", "main", "s1", null, { id: "main", k: "col", c: [
    message("ask", "prompt", "Rename every value.", 1000),
    { id: "edit", k: "tool", p: { name: "edit", title: "@cedar · Edit", target: "src/big.ts", targetKind: "path", meta: [`+${rows / 2} −${rows / 2}`],
      status: "done", at: 2000, took: 900, collapsible: true, collapsed: true },
    c: [{ id: "edit.diff", k: "diff", p: { path: "src/big.ts", key: "diff", hunks: [{ oldStart: 1, newStart: 1, lines }] } }] },
    message("done", "reply", "Renamed.", 4000),
  ] }]] } });
  return records;
}

/** A running edit keeps the last eight lines visible inside a closed work step. */
export async function verifyLiveDiffTail({ evaluate, send, capture, shots }) {
  const records = longRecording(280);
  const main = records.at(-1).body.ops[0][4];
  main.c.pop();
  const edit = main.c[1];
  Object.assign(edit.p, { title: "Edit", status: "running", age: 3000,
    actor: { text: "cedar", seed: "cedar", variant: "pixel" }, preview: { tail: 8 } });
  const history = Array.from({ length: 30 }, (_, i) => ({ id: `history.${i}`, k: "message", p: { author: "@robin", chatPart: "prompt" },
    c: [{ id: `history.${i}.text`, k: "md", p: { text: `Earlier request ${i + 1}` } }] }));
  main.c.unshift(...history);
  const hunk = edit.c[0].p.hunks[0];
  const growth = { ...hunk, lines: [...hunk.lines, "-  type Previous = Unknown;", "+  type Next = Known;"] };
  const frame = (s, hunk) => ({ t: 0, dir: "out", verb: "f", params: {}, body: { sf: "s1", s, ops: [["set", "edit.diff", { hunks: [hunk] }]] } });
  const sample = () => evaluate(`(async () => {
    const root = ${root};
    const body = root.querySelector('[data-id="edit"] > .cb-tool-body');
    const view = body.closest('.cb-main-viewport');
    const output = [];
    for (let i = 0; i < 24; i++) {
      await new Promise(requestAnimationFrame);
      const line = body.querySelector('.cb-dgrp:last-child .cb-dl:last-child');
      const rect = line.getBoundingClientRect(), clip = body.getBoundingClientRect();
      output.push({ height: body.clientHeight, top: body.scrollTop, tailGap: body.scrollHeight - body.scrollTop - body.clientHeight,
        streamTop: view.scrollTop, streamGap: view.scrollHeight - view.scrollTop - view.clientHeight, y: rect.y, text: line.querySelector('.cb-dt').textContent,
        line: rect.height > 0 && rect.top >= clip.top && rect.bottom <= clip.bottom + 1, following: view.hasAttribute('data-following') });
    }
    return output;
  })()`);
  const stable = async (width, phase) => {
    const samples = await sample();
    if (shots && phase === "initial") await capture(`live-diff-tail-${width}-dark`);
    const settled = samples.slice(6);
    assert.ok(settled.every(row => row.height > 0 && row.top > 0 && row.tailGap <= 1 && row.line && row.following && row.streamTop > 0 && row.streamGap <= 1),
      `${width}px ${phase}: the closed live diff shows its last line and follows: ${JSON.stringify(samples)}`);
    for (const field of ["height", "streamTop", "y"]) {
      assert.equal(new Set(settled.map(row => row[field])).size, 1, `${width}px ${phase}: ${field} stops moving`);
    }
    return settled.at(-1);
  };
  for (const width of [1440, 390]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height: 760, deviceScaleFactor: 1, mobile: false });
    await evaluate(`window.drawKind(${JSON.stringify(records)}, true, 0, { height: 760, reader: true })`);
    const initial = await stable(width, "initial");
    const head = `${root}.querySelector('[data-id="edit"] :is(.cb-work-line, .cb-tool-head[role="button"])')`;
    await evaluate(`${head}.click()`);
    assert.equal(await evaluate(`${head}.getAttribute('aria-expanded')`), "true");
    await evaluate(`${head}.click(); window.kind.accept(${JSON.stringify(frame(2, growth))})`);
    const grown = await stable(width, "closed while growing");
    assert.equal(grown.text, "  type Next = Known;", "the newly streamed last line is visible");
    assert.equal(grown.height, initial.height, "growth does not resize a full preview");
    await send("Input.dispatchMouseEvent", { type: "mouseWheel", x: width / 2, y: 320, deltaX: 0, deltaY: -550 });
    const read = () => evaluate(`(async () => {
      await new Promise(requestAnimationFrame);
      await new Promise(requestAnimationFrame);
      const root = ${root};
      const view = root.querySelector('.cb-main-viewport');
      return { following: view.hasAttribute('data-following'), top: view.scrollTop,
        y: root.querySelector('[data-id="history.20"]').getBoundingClientRect().y };
    })()`);
    const reading = await read();
    assert.equal(reading.following, false, "scrolling up pauses following");
    await evaluate(`window.kind.accept(${JSON.stringify(frame(3, { ...growth, lines: [...growth.lines, "+  type Last = Done;"] }))})`);
    assert.deepEqual(await read(), reading, "the reading position is unchanged while the diff grows offscreen");
  }
  console.log("Chromium: a closed live diff keeps its height, tail and stream still before and after growth");
}

/** Chromium: the run head's count opens Recorded changes by mouse and keys, and the head's toggle is unaffected. */
export async function verifyRecordedChanges({ evaluate, send, capture, shots }, { harness }) {
  const viewport = width => send("Emulation.setDeviceMetricsOverride", { width, height: 760, deviceScaleFactor: 1, mobile: false });
  const draw = (records, dark = false) => evaluate(`window.drawKind(${JSON.stringify(records)}, ${dark}, 100, { height: 760, reader: true })`);
  const mouse = async (selector, click = true) => {
    const { x, y } = await evaluate(`window.centerOf(${JSON.stringify(selector)})`);
    await send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
    if (!click) return;
    await send("Input.dispatchMouseEvent", { type: "mousePressed", x, y, button: "left", buttons: 1, clickCount: 1 });
    await send("Input.dispatchMouseEvent", { type: "mouseReleased", x, y, button: "left", buttons: 0, clickCount: 1 });
  };
  const settle = () => evaluate("new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))");
  const state = () => evaluate(`(() => {
    const root = ${root}, dialog = root.querySelector('dialog.cb-changes');
    const tip = root.querySelector('.cb-changes-tip');
    return {
      expanded: root.querySelector('.cb-work-toggle').getAttribute('aria-expanded'),
      lines: root.querySelectorAll('.cb-work-line').length,
      tip: tip ? [...tip.querySelectorAll('.cb-changes-tip-file')].map(row => row.textContent) : null,
      open: !!dialog?.open, focus: root.activeElement?.getAttribute('aria-label') ?? root.activeElement?.className ?? null,
      file: dialog?.querySelector('.cb-changes-path')?.textContent ?? null,
      count: dialog?.querySelector('.cb-changes-count')?.textContent ?? null,
      split: !!dialog?.querySelector('.cb-diff.split'),
    };
  })()`);
  const key = name => harness("key", name);

  await viewport(1100);
  await draw(scene());
  const closed = await state();
  assert.deepEqual([closed.expanded, closed.tip, closed.open], ["false", null, false], "nothing opens before a hover or a click");
  await mouse(".cb-changes-stat", false);
  await new Promise(r => setTimeout(r, 450));
  assert.deepEqual((await state()).tip, ["preview.ts+4", "report.test.ts+1 −1", "report.ts+6 −2"], "a hover lists the recorded files");
  await mouse(".cb-changes-stat");
  await settle();
  let now = await state();
  assert.deepEqual([now.open, now.focus, now.file, now.count, now.expanded, now.lines],
    [true, "Close recorded changes", "demo/preview.ts", "1/1", "false", closed.lines], "a click opens the window and leaves the steps alone");
  await evaluate(`${root}.querySelectorAll('.cb-changes-file')[2].focus()`);
  await key("Enter");
  await settle();
  assert.deepEqual([(await state()).file, (await state()).count], ["demo/report.ts", "1/3"], "Enter picks a file");
  await mouse("[aria-label='Next change']");
  await mouse("[aria-label='Next change']");
  now = await state();
  assert.equal(now.count, "3/3");
  await mouse("[aria-label='Previous change']");
  assert.equal((await state()).count, "2/3");
  await mouse("[aria-label='Two columns']");
  assert.equal((await state()).split, true, "two columns");
  // Tab stays in the window.
  await evaluate(`${root}.querySelector('.cb-changes-close').focus()`);
  await key("Shift+Tab");
  assert.notEqual((await state()).focus, null);
  for (let i = 0; i < 12; i++) await key("Tab");
  assert.equal(await evaluate(`${root}.querySelector('dialog.cb-changes').contains(${root}.activeElement)`), true, "Tab stays in the window");
  // The stream goes on: a conversation read above its end keeps its place and the window its file.
  await key("Escape");
  await settle();
  now = await state();
  assert.deepEqual([now.open, now.focus], [false, "Program keys"], "Esc closes a window a mouse press opened and gives the keys to the composer");
  await send("Input.dispatchMouseEvent", { type: "mouseWheel", x: 500, y: 300, deltaX: 0, deltaY: -60 });
  await new Promise(r => setTimeout(r, 300));
  await evaluate(`(() => { ${root}.querySelector('.cb-changes-stat').click(); })()`);
  await settle();
  await evaluate(`${root}.querySelectorAll('.cb-changes-file')[2].click()`);
  await settle();
  const reader = await evaluate(`${root}.querySelector('.cb-main-viewport').scrollTop`);
  assert.equal(await evaluate(`${root}.querySelector('.cb-main-viewport').hasAttribute('data-following')`), false);
  const stream = s => evaluate(`window.kind.accept(${JSON.stringify({ t: 0, dir: "out", verb: "f", params: {}, body: { sf: "s1", s, ops: [
    ["add", `more.${s}`, "main", null, { id: `more.${s}`, k: "tool", p: { name: "read", title: "@cedar · Read", target: "README.md", status: "running", at: 19000 + s } }],
  ] } })})`);
  await evaluate(`window.kind.accept(${JSON.stringify({ t: 0, dir: "out", verb: "f", params: {}, body: { sf: "s1", s: 2, ops: [
    ["set", "main.15", { status: "done", took: 900 }]] } })})`);
  await stream(3);
  await settle();
  now = await state();
  assert.deepEqual([now.open, now.file], [true, "demo/report.ts"], "the stream keeps the window's file");
  assert.equal(await evaluate(`${root}.querySelector('.cb-main-viewport').scrollTop`), reader, "the conversation keeps its place");
  await key("Escape");
  await settle();
  now = await state();
  assert.deepEqual([now.open, now.focus], [false, "Program keys"], "Esc closes a window a pointer opened and gives the keys to the composer");
  // A window the keyboard opened gives the focus back to its opener.
  await evaluate(`${root}.querySelector('.cb-changes-stat').focus()`);
  await key("Enter");
  await settle();
  assert.equal((await state()).open, true, "Enter on the count opens the window");
  await key("Escape");
  await settle();
  now = await state();
  assert.deepEqual([now.open, now.focus], [false, "Recorded changes: 16 added, 5 removed"], "Esc closes a window the keyboard opened and focuses its opener");
  await key("Shift+Tab");
  await key("Tab");
  now = await state();
  assert.deepEqual([now.focus, now.tip?.length], ["Recorded changes: 16 added, 5 removed", 3], "keyboard focus on the count lists the files");
  // A press outside the window closes it.
  await mouse(".cb-changes-stat");
  await settle();
  await send("Input.dispatchMouseEvent", { type: "mousePressed", x: 4, y: 4, button: "left", buttons: 1, clickCount: 1 });
  await send("Input.dispatchMouseEvent", { type: "mouseReleased", x: 4, y: 4, button: "left", buttons: 0, clickCount: 1 });
  await settle();
  assert.equal((await state()).open, false, "a click outside closes");
  // The head's toggle still opens the steps.
  await mouse(".cb-work-toggle");
  assert.equal((await state()).expanded, "true");
  // A long diff keeps its scroll while the stream adds a step.
  await draw(longRecording(400));
  await mouse(".cb-changes-stat");
  await settle();
  await evaluate(`${root}.querySelector('.cb-changes-diff').scrollTop = 500`);
  await evaluate(`window.kind.accept(${JSON.stringify({ t: 0, dir: "out", verb: "f", params: {}, body: { sf: "s1", s: 2, ops: [
    ["add", "late", "main", null, { id: "late", k: "tool", p: { name: "read", title: "@cedar · Read", target: "README.md", status: "running", at: 5000 } }],
  ] } })})`);
  await settle();
  assert.equal(await evaluate(`${root}.querySelector('.cb-changes-diff').scrollTop`), 500, "the stream keeps the window's scroll");
  await key("Escape");

  // Narrow, with a 100-character folder: the files over the diff; only the diff scrolls sideways.
  await viewport(360);
  await draw(JSON.parse(JSON.stringify(scene()).replaceAll('"path":"demo/', `"path":"${"d".repeat(100)}/`)), true);
  await evaluate(`(() => {
    const view = ${root}.querySelector('.cb-main-viewport');
    view.scrollTop = 0;
    view.dispatchEvent(new Event('scroll'));
  })()`);
  await settle();
  await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: 1, y: 1 });
  await mouse(".cb-changes-stat", false);
  await new Promise(r => setTimeout(r, 450));
  assert.equal(await evaluate(`(() => {
    const view = ${root}.querySelector('.cb-main-viewport'), tip = ${root}.querySelector('.cb-changes-tip').getBoundingClientRect();
    const el = ${root}.querySelector('.cb-changes-tip');
    return tip.right <= view.getBoundingClientRect().left + view.clientWidth && tip.left >= 0 && el.scrollWidth <= el.clientWidth;
  })()`), true, "360 px: the hover list with a long folder stays inside the conversation");
  await mouse(".cb-changes-stat");
  await settle();
  await evaluate(`${root}.querySelectorAll('.cb-changes-file')[2].click()`);
  await mouse("[aria-label='Two columns']");
  const narrow = await evaluate(`(() => {
    const d = ${root}.querySelector('dialog.cb-changes');
    const files = d.querySelector('.cb-changes-files').getBoundingClientRect(), diff = d.querySelector('.cb-changes-diff').getBoundingClientRect();
    const list = d.querySelector('.cb-changes-files');
    return { stacked: files.bottom <= diff.top + 1, fits: d.scrollWidth <= d.clientWidth && d.querySelector('.cb-changes-view').scrollWidth <= d.clientWidth &&
      list.scrollWidth <= list.clientWidth };
  })()`);
  assert.deepEqual(narrow, { stacked: true, fits: true }, "360 px: the files sit over the diff and only the diff scrolls sideways");
  await key("Escape");

  await viewport(390);
  const wrapped = longRecording(2);
  const inlineEdit = wrapped.at(-1).body.ops[0][4].c[1];
  const [inlineDiff] = inlineEdit.c;
  Object.assign(inlineEdit.p, { title: "Edit", actor: { text: "cedar", seed: "cedar", variant: "pixel", palette: 4 } });
  const changed = ["  const old = " + "previous".repeat(9) + ";", "  const next = " + "updated".repeat(10) + ";"];
  Object.assign(inlineDiff.p, { wrap: false, hunks: [{ oldStart: 12, newStart: 31, lines: ["-" + changed[0], "+" + changed[1]] }] });
  await draw(wrapped, true);
  await mouse('[data-id="edit"] .cb-work-line');
  await settle();
  const inline = await evaluate(`(() => {
    const body = ${root}.querySelector('[data-id="edit"] .cb-diff-body');
    const lines = [...body.querySelectorAll('.cb-dl')];
    return { rows: lines.map(row => [row.querySelector('.cb-dg').textContent, row.querySelector('.cb-dt').textContent,
      row.clientHeight > parseFloat(getComputedStyle(row).lineHeight)]), fits: body.scrollWidth <= body.clientWidth };
  })()`);
  assert.deepEqual(inline, { rows: [["12", changed[0], true], ["31", changed[1], true]], fits: true },
    "390 px: inline changes wrap completely and keep their two source line numbers");
  if (shots) await capture("a2-inline-diff-390-dark");
  await mouse(".cb-changes-stat");
  await settle();
  assert.ok(await evaluate(`${root}.querySelector('dialog.cb-changes').open`));
  assert.equal(await evaluate(`${root}.querySelector('[data-id="edit"] .cb-work-line').getAttribute('aria-expanded')`), "true");
  await key("Escape");

  await viewport(1100);
  for (const dark of [false, true]) {
    await draw(moveRecording(), dark);
    await settle();
    const theme = dark ? "dark" : "light";
    assert.equal(await evaluate(`${root}.querySelectorAll('[data-id="edit"] .cb-dl').length`), 0);
    await mouse('[data-id="edit"] .cb-work-line');
    await settle();
    assert.equal(await evaluate(`${root}.querySelectorAll('[data-id="edit"] .cb-dl').length`), 2);
    assert.equal(await evaluate(`${root}.querySelector('[data-id="edit.patch.1.path"]').textContent`), "src/before.ts → src/file-2.ts");
    if (shots) await capture(`patch-card-${theme}`);
    await mouse(".cb-changes-stat");
    await settle();
    assert.equal(await evaluate(`${root}.querySelector('.cb-changes-files-head').textContent`), "Files 2+1 −1");
    assert.deepEqual(await evaluate(`[...${root}.querySelectorAll('.cb-changes-file')].map(b => b.title)`), ["src/file-1.ts", "src/before.ts → src/file-2.ts"]);
    await evaluate(`${root}.querySelectorAll('.cb-changes-file')[1].click()`);
    assert.equal(await evaluate(`${root}.querySelector('.cb-changes-diff').textContent`), "Moved from src/before.ts. No line changes.");
    if (shots) await capture(`patch-recorded-${theme}`);
    await key("Escape");
  }
  const moved = moveRecording();
  const tool = moved.at(-1).body.ops[0][4].c[1];
  tool.p.meta = [];
  const [heading, diff] = tool.c[0].c[0].c;
  heading.p.text = "src/old.ts → src/file-1.ts";
  diff.p.text = "rename from src/old.ts\nrename to src/file-1.ts\n";
  await draw(moved);
  await settle();
  assert.equal(await evaluate(`${root}.querySelector('.cb-changes-stat').textContent`), "+0 −0");
  if (shots) await capture("moves-only-count");
  await mouse(".cb-changes-stat");
  await settle();
  assert.deepEqual(await evaluate(`[...${root}.querySelectorAll('.cb-changes-file')].map(b => [b.title, b.textContent])`), [
    ["src/old.ts → src/file-1.ts", "src/old.ts → file-1.ts+0 −0"], ["src/before.ts → src/file-2.ts", "src/before.ts → file-2.ts+0 −0"],
  ]);
  assert.equal(await evaluate(`${root}.querySelector('.cb-changes-files-head').textContent`), "Files 2+0 −0");
  if (shots) await capture("moves-only-recorded");
  await key("Escape");
  tool.c = [];
  await draw(moved);
  await settle();
  assert.equal(await evaluate(`${root}.querySelector('.cb-changes-stat') === null`), true, "a run with no edits or moves needs no button");
  await viewport(1000);
  console.log("Chromium: Recorded changes opens from a run's count by mouse and keys, keeps its file under a stream and fits 360 px");
}

/** Milliseconds from the click to the drawn window, and the slowest frame while its diff scrolls. */
export async function measureLongDiff({ evaluate, send }, rows = 2000) {
  await send("Emulation.setDeviceMetricsOverride", { width: 1100, height: 760, deviceScaleFactor: 1, mobile: false });
  await evaluate(`window.drawKind(${JSON.stringify(longRecording(rows))}, false, 100, { height: 760, reader: true })`);
  return evaluate(`(async () => {
    const root = ${root};
    const frame = () => new Promise(r => requestAnimationFrame(r));
    const start = performance.now();
    root.querySelector('.cb-changes-stat').click();
    await frame();
    await frame();
    const open = performance.now() - start;
    const pane = root.querySelector('.cb-changes-diff');
    const lines = pane.querySelectorAll('.cb-dl').length;
    let last = performance.now(), worst = 0;
    for (let i = 0; i < 120; i++) {
      pane.scrollTop += pane.scrollHeight / 120;
      await frame();
      const t = performance.now();
      worst = Math.max(worst, t - last);
      last = t;
    }
    root.querySelector('.cb-changes-close').click();
    return { open, worst, lines };
  })()`);
}
