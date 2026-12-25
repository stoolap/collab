import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { corpusScene } from "./recording-browser.mjs";
import { visibleContrast } from "./theme-browser.mjs";

async function panel({ id, stream, gap, size, task, font, recorded }) {
  const out = (verb, body) => ({ dir: "out", verb, body });
  const overlay = { id, k: "overlay", p: { side: "right", head: "Member activity", size }, c: [
    { id: stream, k: "scroll", p: { stick: "end", gap, max: { h: "8lines" } }, c: Array.from({ length: 12 }, (_, i) =>
      i % 2 === 0 ? { id: `${stream}.${i}`, k: "text", p: { text: "Inspecting the saved report" } }
        : { id: `${stream}.${i}`, k: "tool", p: { name: "bash", title: "Read the report", status: "done" } }) },
  ] };
  if (task) overlay.c.unshift({ id: `${id}.agent`, k: "agent", p: recorded ?? {
    name: "@member", agent: "writer", status: "running", task, badges: [{ text: "loop", tone: "warning" }],
    stats: { context: 0.41, done: 0.64, age: 519000, cost: 0.25 },
  } });
  await window.drawRecording([out("o", { id: "panel", mode: "inline" }),
    out("f", { sf: "panel", s: 1, ops: [["add", "layer", "panel", null, { id: "layer", k: "col", c: [overlay] }]] })], null, false, true);
  const root = document.querySelector(".tsp-surface").shadowRoot;
  const view = root.querySelector(".cb-scroll-view");
  const rect = el => el.getBoundingClientRect();
  if (task) {
    if (font) root.querySelector(".cb-surface").style.setProperty("--tsp-sans", font);
    const row = root.querySelector(".cb-agent-row");
    const stats = row.querySelector(".cb-agent-stats");
    const elapsed = stats.querySelector(".time");
    const title = row.querySelector(".cb-agent-task");
    const critical = [stats.querySelector(".done"), stats.querySelector(".cb-agent-meter"), elapsed];
    const range = document.createRange();
    range.selectNodeContents(elapsed);
    const center = el => (rect(el).top + rect(el).bottom) / 2;
    const taskBox = rect(title), statsBox = rect(stats);
    return {
      width: rect(root.querySelector(".cb-ov-card")).width,
      lines: range.getClientRects().length,
      aligned: critical.every(el => Math.abs(center(el) - center(elapsed)) < 1),
      contained: row.scrollWidth === row.clientWidth && (taskBox.right <= statsBox.left || taskBox.bottom <= statsBox.top),
      truncated: title.clientWidth > 0 && title.scrollWidth > title.clientWidth && getComputedStyle(title).textOverflow === "ellipsis",
      title: title.title,
      boxes: [...row.children].map(el => [el.className, rect(el).width]),
    };
  }
  const jumpButton = () => view.parentElement.querySelector(".cb-scroll-jump");
  const gapBelow = () => view.scrollHeight - view.clientHeight - view.scrollTop;
  const waitFor = async (predicate, expected) => {
    const deadline = performance.now() + 2000;
    while (performance.now() < deadline) {
      const result = predicate();
      if (result) return result;
      await new Promise(resolve => setTimeout(resolve, 16));
    }
    throw new Error(`${stream}: expected ${expected}; top ${view.scrollTop}, gap ${gapBelow()}, jump ${!!jumpButton()}`);
  };
  // Let the first font/layout change reach the pinned panel before moving its scroll position.
  await document.fonts.ready;
  await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  const space = rect(view.children[1]).top - rect(view.children[0]).bottom;
  await waitFor(() => gapBelow() <= 1 && !jumpButton(), "the panel to start at the end");
  view.scrollTop = 0;
  view.dispatchEvent(new Event("scroll"));
  const jump = await waitFor(jumpButton, "the panel jump after scrolling up");
  const clear = rect(jump).top >= rect(view).bottom;
  jump.click();
  await waitFor(() => gapBelow() <= 1 && !jumpButton(), "the panel to return to the end");
  return { space, clear };
}

export async function verifyPanelStreams(evaluate) {
  for (const [id, key, gap, space] of [["member", "stream", "sm", 6], ["inbox", "thread", "sm", 6],
    ["other", "stream", undefined, 0], ["member", "stream", "xs", 2]]) {
    const args = { id: `layer.${id}`, stream: `layer.${id}.${key}`, gap };
    assert.deepEqual(await evaluate(`(${panel})(${JSON.stringify(args)})`), { space, clear: true }, args.stream);
  }
}

export async function verifyMemberHeader(evaluate) {
  const task = "task 2113 — A long task title must leave the context bar and elapsed time on the same row";
  for (const font of [undefined, "DejaVu Sans Mono, monospace"]) for (const [size, width] of [["sm", 320], ["md", 400], ["lg", 560]]) {
    const args = { id: "layer.member", stream: "layer.member.stream", gap: "sm", size, font, task };
    const { boxes, ...actual } = await evaluate(`(${panel})(${JSON.stringify(args)})`);
    assert.deepEqual(actual, { width, lines: 1, aligned: true, contained: true, truncated: true, title: task },
      `${width}px, ${font ?? "default font"}: ${JSON.stringify(boxes)}`);
  }
  const fixture = readFileSync(new URL("../fixtures/kinds/agent.jsonl", import.meta.url), "utf8").trim().split("\n").map(JSON.parse);
  const recorded = fixture.flatMap(record => record.body?.ops ?? []).find(op => op[0] === "add" && op[1] === "main")[4].c
    .find(node => node.id === "main.running").p;
  const args = { id: "layer.member", stream: "layer.member.stream", gap: "sm", size: "sm", task: recorded.task, recorded };
  const { boxes, ...actual } = await evaluate(`(${panel})(${JSON.stringify(args)})`);
  assert.deepEqual(actual, { width: 320, lines: 1, aligned: true, contained: true, truncated: true, title: recorded.task },
    `320px, complete agent fixture: ${JSON.stringify(boxes)}`);
}

// The recorded panel has collab's own sheet and every effort step, `auto` too. 1060 px is close to the
// narrowest window that keeps the preview beside the list, 720 px and a phone show it below.
// Rewind keeps the shared preview width.
export async function verifyMemberEfforts({ capture, corpus, evaluate, send, shots }) {
  if (!corpus) return;
  const records = corpusScene(corpus, "members");
  for (const [width, place] of [[1440, "beside"], [1060, "beside"], [720, "below"], [390, "below"]]) for (const dark of [false, true]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
    await evaluate(`window.drawRecording(${JSON.stringify(records)}, null, ${dark}, true)`);
    const got = await evaluate(`(() => {
      const get = s => document.querySelector('main .tsp-surface').shadowRoot.querySelector(s);
      const preview = get('.cb-picker-pv'), buttons = [...get('.cb-picker-pv [aria-label="Effort"]').children];
      const range = document.createRange(), box = el => el.getBoundingClientRect();
      const sides = buttons.flatMap(button => {
        range.selectNodeContents(button);
        return [box(range).left - box(button).left, box(button).right - box(range).right];
      });
      return { steps: buttons.map(button => button.textContent), side: Math.min(...sides),
        gaps: [box(buttons[0]).left - box(get('.cb-picker-pv-slot')).left, box(get('.cb-picker-pv-slot')).right - box(buttons.at(-1)).right],
        place: box(preview).left >= box(get('.cb-picker-main')).right - 1 ? 'beside' : 'below',
        spill: Math.max(...[preview, get('.cb-picker-sheet'), get('.cb-picker-scroll')].map(el => el.scrollWidth - el.clientWidth)),
        cut: [...get('.cb-picker-rows').querySelectorAll('.cb-picker-label')].filter(el => el.scrollWidth > el.clientWidth).length };
    })()`);
    const where = `Members efforts ${width}px ${dark ? "dark" : "light"}: ${JSON.stringify(got)}`;
    assert.deepEqual(got.steps, ["auto", "default", "low", "medium", "high", "xhigh", "max"], where);
    assert.ok(got.place === place && got.spill === 0 && got.cut === 0, where);
    assert.ok(got.side >= 7.9 && Math.abs(got.gaps[0]) <= 1, where);
    if (place === "beside") assert.ok(Math.abs(got.gaps[1]) <= 1, where);
    // On a phone the steps wrap inside the preview.
    if (place === "below") assert.ok(got.gaps[1] >= (width < 640 ? 0 : 16), where);
    if (shots) await capture(`members-efforts-${width}-${dark ? "dark" : "light"}`);
  }
  await send("Emulation.setDeviceMetricsOverride", { width: 1440, height: 700, deviceScaleFactor: 1, mobile: false });
  await evaluate(`window.drawRecording(${JSON.stringify(corpusScene(corpus, "browser-picker-rewind"))}, null, false, true)`);
  assert.equal(await evaluate(`document.querySelector('main .tsp-surface').shadowRoot.querySelector('.cb-picker-pv').getBoundingClientRect().width`),
    340, "Rewind keeps the shared preview width");
  await evaluate("window.recording.dispose()");
}

// On a phone each picker shows its preview under the list. A long preview scrolls and leaves the list its rows.
export async function verifyPickerPreviews({ capture, corpus, evaluate, send, shots }) {
  if (!corpus) return;
  const draw = (scene, dark = false) => evaluate(`window.drawRecording(${JSON.stringify(corpusScene(corpus, `browser-picker-${scene}`))}, null, ${dark}, true)`);
  const read = () => evaluate(`(() => {
    const root = document.querySelector('main .tsp-surface').shadowRoot, get = s => root.querySelector(s);
    const box = el => el.getBoundingClientRect(), list = box(get('.cb-picker-scroll')), sheet = box(get('.cb-picker-sheet'));
    const preview = get('.cb-picker-pv'), pv = preview && box(preview), bar = get('.cb-picker-bar');
    const button = bar?.checkVisibility() ? bar.querySelector('.cb-picker-btn') : undefined;
    const notice = get('.cb-picker-notice');
    const over = get('.cb-tasks-head'), under = over && box(over);
    return { sheet: [sheet.left, sheet.top, sheet.right, sheet.bottom], under: under?.bottom,
      covered: under && !!root.elementFromPoint(under.left + under.width / 2, under.top + under.height / 2)?.closest('.cb-picker-dim'), head: box(get('.cb-picker-head')).top,
      bar: bar?.checkVisibility() ? box(bar).bottom : undefined, sub: get('.cb-picker-title .sub')?.textContent,
      count: get('.cb-picker-count')?.checkVisibility() ? get('.cb-picker-count').textContent : undefined,
      titleCut:[...root.querySelectorAll('.cb-picker-title > *')].some(el => el.scrollWidth > el.clientWidth),
      rows: [...root.querySelectorAll('.cb-picker-row')].filter(el => box(el).top >= list.top - 1 && box(el).bottom <= list.bottom + 1).length,
      preview: pv && { top: pv.top, bottom: pv.bottom, height: pv.height, text: preview.innerText, scrolls: preview.scrollHeight > preview.clientHeight + 1,
        left: pv.left, spill: preview.scrollWidth - preview.clientWidth },
      list: list.bottom, button: button && { text: button.textContent, bottom: box(button).bottom },
      notice: notice && { text: notice.innerText, above: box(notice).bottom <= list.top + 1, spill: notice.scrollWidth - notice.clientWidth },
      empty: get('.cb-picker-empty')?.innerText };
  })()`);
  for (const [scene, count, texts, long] of [["members", undefined, ["Effort", "xhigh", "Role", "reviewer"]], ["context", "5 members", ["Memory files", "Free space"], true],
    ["rewind", "12 messages", ["Keep the saved report as it is."]], ["copy", "9 rows", ["Row 1 of the saved report"], true]]) {
    await send("Emulation.setDeviceMetricsOverride", { width: 390, height: 700, deviceScaleFactor: 1, mobile: false });
    await draw(scene);
    const got = await read(), where = `${scene} at 390 px: ${JSON.stringify(got)}`;
    assert.ok(got.preview.top >= got.list - 1 && got.preview.bottom <= got.sheet[3] + 1 && got.sheet[3] <= 700 && got.preview.spill <= 0, where);
    assert.ok(got.preview.height > 40 && got.preview.height <= 280, where);
    // Members has its member button in the place of the count.
    assert.ok(got.count === count && !got.titleCut, where);
    for (const text of texts) assert.ok(got.preview.text.includes(text), `${text}: ${where}`);
    if (long) assert.ok(got.rows >= 4, where);
    if (scene === "copy") assert.ok(got.preview.scrolls && got.button.text === "Copy" && got.button.bottom <= got.sheet[3], where);
    else assert.equal(got.button, undefined, where);
    if (shots) await capture(`picker-${scene}-390`);
    await send("Emulation.setDeviceMetricsOverride", { width: 1100, height: 700, deviceScaleFactor: 1, mobile: false });
    await draw(scene);
    const wide = await read();
    assert.ok(!wide.button && !wide.titleCut, `${scene} at 1100 px: ${JSON.stringify(wide)}`);
  }
  // Each picker opens at the same height, and its head and action bar stay in a small window. Assign opens in the task panel:
  // it starts under the panel's head bar, and the bar stays under its dim.
  for (const [width, height] of [[1000, 700], [1000, 600], [390, 844], [390, 700]])
    for (const scene of ["members", "context", "copy", "rewind", "sessions", "model", "effort", "assign"]) {
      await send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
      const small = ["model", "effort", "assign"].includes(scene);
      for (const dark of small && shots && height !== 600 ? [true, false] : [false]) {
        await draw(scene, dark);
        if (small && shots) await capture(`picker-${scene}-${width}x${height}-${dark ? "dark" : "light"}`);
      }
      const got = await read(), where = `${scene} at ${width}x${height}: ${JSON.stringify(got)}`;
      if (scene === "assign") {
        assert.ok(Math.abs(got.sheet[1] - got.under) < 1 && got.covered, where);
        assert.ok(got.count === "5 members" && !got.preview, where);
      } else assert.equal(got.sheet[1], 28, where);
      assert.ok(got.head >= 28 && got.sheet[3] <= height - 28 && got.rows >= 1, where);
      assert.ok(got.bar === undefined || got.bar <= got.sheet[3], where);
      if (small) assert.ok(got.sheet[3] - got.sheet[1] <= 540, where);
    }
  for (const [scene, sentence] of [["copy-empty", "Nothing to copy yet"], ["sessions-empty", "No sessions yet"]]) {
    await draw(scene);
    const got = await read(), where = `${scene}: ${JSON.stringify(got)}`;
    assert.ok(got.empty === sentence && !got.preview && !got.button && !got.count, where);
    if (scene === "copy-empty") assert.equal(got.sub, undefined, where);
  }
  for (const [scene, line, preview] of [["model-failed", "model query · timed out", false], ["members-failed", "model query · no model list", true]])
    for (const width of [1100, 390]) {
      await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
      await draw(scene);
      const got = await read(), where = `${scene} at ${width} px: ${JSON.stringify(got)}`;
      assert.ok(got.notice.text.includes("Collab could not read Antigravity's models") && got.notice.text.includes(line), where);
      assert.ok(got.notice.above && got.notice.spill <= 0 && got.rows >= 1 && !!got.preview === preview, where);
      assert.ok(!got.preview?.text.includes("model query"), where);
    }
  await evaluate("window.recording.dispose()");
}

export async function verifyMembersPicker({ capture, evaluate, send, shots }, { clickKind, harness }) {
  const node = (id, k, p, c) => ({ id, k, p, c });
  const options = (name, choices) => node(name, "buttons", { label: name, size: "sm" }, choices.map(([text, tone, on]) =>
    node(text, "button", { text, tone, on, variant: "quiet", ...(tone ? { role: "collab.effort-step" } : {}) })));
  const task = "Task 2264 · A very long member task that must not displace the context, spend or time";
  const agent = node("agent", "agent", { name: "@claude", agent: "writer", status: "running", task, stats: { context: .48, cost: 12.56, age: 530000 } });
  const member = (id, dot) => ({ id, label: `@${id}`, dot, mark: { text: id } });
  const models = [{ id: "default", label: "default", icon: "settings" }, ...Array.from({ length: 23 }, (_, i) => ({
    id: `model-${i}`, label: i < 3 ? `GPT model ${i + 1}` : `Model ${i + 1}`, icon: "cpu",
  }))];
  const members = node("members", "picker", { title: "Members", noun: "models", scope: "w1", scopes: [member("w1", "success"), member("w2", "muted")],
    items: models, current: ["default"], selected: "default" }, [node("preview", "col", {}, [
    options("Effort", [["high", "warning", false], ["xhigh", "pending", true]]), options("Role", [["writer", undefined, true], ["reviewer"]]), agent,
  ])]);
  const records = [{ dir: "out", verb: "o", body: { id: "s" } },
    { dir: "out", verb: "s", body: { sf: "s", name: "collab", css: "[data-role='collab.effort-step'] { color: var(--tc) !important; }" } },
    { dir: "out", verb: "f", body: { sf: "s", s: 1, ops: [
    ["add", "main", "s", null, node("main", "col", {}, [node("other", "agent", agent.p)])],
    ["add", "layer", "s", null, node("layer", "col", {}, [members])],
  ] } }];
  const root = "document.querySelector('main .tsp-surface').shadowRoot";
  const measure = `(() => {
    const root = ${root}, get = s => root.querySelector(s), css = s => getComputedStyle(get(s));
    const rect = s => get(s).getBoundingClientRect(), style = get('.cb-picker-sheet');
    const scope = get('.cb-picker-scope.on'), name = css('.cb-picker-scope.on .lbl').color;
    const fits = s => get(s).scrollWidth <= get(s).clientWidth + 1;
    const selectors = ['.cb-agent-name', '.cb-agent-role', '.cb-agent-meter', '.cost', '.time'];
    const boxes = selectors.map(s => rect('.cb-picker-pv ' + s));
    const center = r => r.top + r.height / 2;
    const task = get('.cb-picker-pv .cb-agent-task');
    return { title: get('.cb-picker').title, label: style.getAttribute('aria-label'),
      spill: !fits('.cb-picker-head') || !fits('.cb-picker-scroll') || !fits('.cb-picker-sheet'),
      mark: css('.cb-picker-scope .cb-picker-mark').fontSize, selected: name === css('.cb-picker-sheet').color,
      secondary: css('.cb-picker-scope:not(.on) .lbl').color !== name, edge: getComputedStyle(scope).boxShadow !== 'none',
      ring: css('.cb-picker-dot[data-tone="muted"]').borderTopWidth === '1px' && css('.cb-picker-dot[data-tone="muted"]').backgroundColor === 'rgba(0, 0, 0, 0)',
      dot: css('.cb-picker-dot[data-tone="success"]').backgroundColor !== 'rgba(0, 0, 0, 0)',
      esc: [rect('.cb-picker-esc').width, rect('.cb-picker-esc').height, !!get('.cb-picker-esc svg'), get('.cb-picker-esc').dataset.tip], preview: rect('.cb-picker-pv').width, current: css('.cb-picker-row.cur .cb-picker-cur svg').color,
      contrast: (${visibleContrast})(root, '.cb-picker-sheet *, .cb-picker-scopemenu *'),
      effort: css('[data-id="high"]').color !== css('[data-id="xhigh"]').color,
      groups: [...root.querySelectorAll('.cb-picker-pv .cb-buttons')].every(el => getComputedStyle(el).boxShadow === 'none'),
      fit: boxes.every((r, i) => r.width > 0 && Math.abs(center(r) - center(boxes[0])) <= 1 && (i === 0 || boxes[i - 1].right < r.left))
        && fits('.cb-picker-pv .cb-agent-row') && fits('.cb-picker-pv .cb-agent-name') && task.scrollWidth > task.clientWidth && !!task.title,
      other: css('[data-id="other"] .cb-agent-row').flexWrap };
  })()`;
  const move = (x, y) => send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
  const fill = () => evaluate(`(() => {
    const button = ${root}.querySelector('.cb-picker-esc');
    const swatch = document.createElement('span');
    swatch.style.backgroundColor = 'var(--theme-hover-fill)';
    button.append(swatch);
    const result = [getComputedStyle(button).backgroundColor, getComputedStyle(swatch).backgroundColor];
    swatch.remove();
    return result;
  })()`);
  const count = () => evaluate(`${root}.querySelector('.cb-picker-count').textContent`);
  const draw = (dark = false) => evaluate(`window.drawKind(${JSON.stringify(records)}, ${dark}, 0, { height: 700, reader: true })`);
  const topGap = () => evaluate(`(() => {
    const root = ${root}, rect = s => root.querySelector(s).getBoundingClientRect();
    return rect('.cb-picker-row').top - rect('.cb-picker-head').bottom;
  })()`);
  for (const width of [1440, 390, 360]) for (const dark of [false, true]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
    await move(0, 0);
    await draw(dark);
    const scheme = dark ? "dark" : "light";
    assert.equal(await topGap(), 8, `Members ${width}px ${scheme}: gap below the head`);
    assert.equal(await evaluate(`(() => {
      const root = ${root}, scroller = root.querySelector('.cb-picker-scroll');
      scroller.scrollTop = scroller.scrollHeight;
      const gap = scroller.getBoundingClientRect().bottom - root.querySelector('.cb-picker-row:last-child').getBoundingClientRect().bottom;
      scroller.scrollTop = 0;
      return gap;
    })()`), 8, `Members ${width}px ${scheme}: gap after the last row at the end of the list`);
    if (width === 1440) {
      assert.equal(await count(), "24 models");
      assert.equal((await fill())[0], "rgba(0, 0, 0, 0)", "Close has no fill at rest");
      if (shots) await capture(`members-head-${scheme}`);
      const { x, y } = await evaluate(`window.centerOf(".cb-picker-esc")`);
      await move(x, y);
      const [actual, expected] = await fill();
      assert.equal(actual, expected, "Close uses the theme hover fill");
      assert.notEqual(actual, "rgba(0, 0, 0, 0)");
      if (shots) await capture(`members-head-hover-${scheme}`);
      await move(0, 0);
    } else {
      assert.ok(await evaluate(`(() => {
        const root = ${root}, title = root.querySelector('.cb-picker-title .t');
        const close = root.querySelector('.cb-picker-esc').getBoundingClientRect();
        const sheet = root.querySelector('.cb-picker-sheet').getBoundingClientRect();
        return getComputedStyle(root.querySelector('.cb-picker-count')).display === 'none'
          && title.scrollWidth <= title.clientWidth && close.right <= sheet.right;
      })()`), "the narrow picker hides the count before cutting the title or Close");
      if (shots && width === 390) await capture(`members-head-390-${scheme}`);
      await clickKind(".cb-picker-scopebtn");
    }
    const got = await evaluate(measure);
    const where = `Members ${width}px ${dark ? "dark" : "light"}: ${JSON.stringify(got)}`;
    assert.deepEqual([got.title, got.label, got.spill, got.mark, got.esc, got.other], ["", "Members", false, "11px", [28, 28, true, "Close  Esc"], "wrap"], where);
    assert.equal(got.current, dark ? "rgb(0, 180, 255)" : "rgb(0, 113, 115)", where);
    assert.ok(got.selected && got.secondary && got.edge && got.ring && got.dot && got.effort && got.groups, where);
    assert.ok(got.contrast.checked >= 5 && !got.contrast.low.length, where);
    if (width === 1440) assert.ok(got.preview === 340 && got.fit, where);
    if (width === 1440) {
      // Focus stays in the wide rail after choosing a member, while the narrow menu closes.
      await clickKind('.cb-picker-scopes [data-v="w2"]');
      await harness("key", "Escape");
      assert.deepEqual((await evaluate("window.kindEvents")).at(-1), { k: "\u001b[27u" }, where);
    } else {
      await clickKind('.cb-picker-scopemenu [data-v="w2"]');
    }
    await clickKind(".cb-picker-esc");
    assert.deepEqual((await evaluate("window.kindEvents")).filter(event => event.ev === "action"), [
      { ev: "action", id: "members", act: "scope", value: "w2", sf: "s" },
      { ev: "action", id: "members", act: "close", sf: "s" },
    ], where);
  }
  const geometry = () => evaluate(`(() => {
    const root = ${root}, get = s => root.querySelector(s), rect = s => get(s).getBoundingClientRect();
    const sheet = rect('.cb-picker-sheet'), list = get('.cb-picker-scroll');
    return { top: sheet.top, height: sheet.height, head: rect('.cb-picker-head').top, search: rect('.cb-picker-search').top,
      count: rect('.cb-picker-count').top, listHeight: list.clientHeight, contents: list.scrollHeight,
      rows: rect('.cb-picker-rows').height };
  })()`);
  for (const width of [1100, 360]) for (const dark of [false, true]) {
    const name = `${width}-${dark ? "dark" : "light"}`;
    const shot = async scene => { if (shots) await capture(`${scene}-${name}`); };
    await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
    Object.assign(members.p, { title: "Model", noun: "models", query: "", total: models.length, items: models, scopes: [], size: "md", preview: "none" });
    await draw(dark);
    const full = await geometry();
    assert.equal(full.height, 540, name);
    assert.ok(full.contents > full.listHeight, name);
    await shot("model-head-full");

    await evaluate(`${root}.querySelector('textarea.cb-ime').focus()`);
    await harness("key", "Tab");
    assert.deepEqual(await evaluate("window.kindEvents.slice(-1)"), [{ k: "\t" }], "a picker with search leaves Tab with the program");

    await harness("type", "GPT");
    const filtered = { query: "GPT", items: models.slice(1, 4) };
    await evaluate(`(async () => {
      window.kind.accept({dir: 'out', verb: 'f', body: {sf: 's', s: 2, ops: [['set', 'members', ${JSON.stringify(filtered)}]]}});
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    })()`);
    const short = await geometry();
    assert.equal(await count(), "3 of 24 models");
    assert.equal(await topGap(), 2, "Model with search keeps its gap");
    assert.deepEqual([short.top, short.head, short.search, short.count], [full.top, full.head, full.search, full.count], name);
    assert.equal(short.listHeight, short.rows + 10, name);
    assert.equal(short.contents, short.listHeight, name);
    assert.ok(short.height < full.height, name);
    await shot("model-head-filtered");

    Object.assign(members.p, { title: "Branches", noun: "branches", query: undefined, total: undefined, items: [{ id: "main", label: "main" }] });
    await draw(dark);
    assert.equal(await count(), "1 branch");
    assert.equal(await topGap(), 8, "Branches without search has the same gap as Members");
    assert.deepEqual(await evaluate(`(() => {
      const root = ${root}, list = root.querySelector('.cb-picker-scroll');
      return [list.clientHeight, list.scrollHeight];
    })()`), [52, 52], name);
    await shot("branches-head-singular");
  }
  Object.assign(members.p, { query: undefined, total: undefined, items: models.slice(1, 2) });
  for (const [noun, singular] of [["models", "model"], ["levels", "level"], ["messages", "message"], ["members", "member"],
    ["rows", "row"], ["branches", "branch"], ["files", "file"], [undefined, "item"]]) {
    members.p.noun = noun;
    await draw();
    assert.equal(await count(), `1 ${singular}`);
  }
  members.p.state = "loading";
  await draw();
  assert.equal(await count(), "…");
  console.log("Chromium: picker spacing, counts, Close hover, narrow layout, rail and preview; picker actions unchanged");

  await send("Emulation.setDeviceMetricsOverride", { width: 390, height: 844, deviceScaleFactor: 1, mobile: false });
  for (const [role, title] of [["rewind", "Rewind @cedar"], ["context", "Context"]]) for (const dark of [false, true]) {
    const label = `${title} at 390 px (${dark ? "dark" : "light"})`;
    members.p = { role: `collab.${role}`, title, items: [{ id: "one", label: "One result" }] };
    members.c = [];
    await draw(dark);
    const close = `${root}.querySelector('.cb-picker-esc')`;
    const geometry = await evaluate(`(() => {
      const root = ${root}, el = ${close}, head = el.parentElement;
      const title = head.querySelector('.cb-picker-title .t'), list = root.querySelector('.cb-picker-scroll');
      const gap = head.getBoundingClientRect().right - el.getBoundingClientRect().right;
      return { titleFits: title.scrollWidth === title.clientWidth, gap, listFits: list.clientWidth > 0 && list.scrollWidth <= list.clientWidth };
    })()`);
    assert.deepEqual(geometry, { titleFits: true, gap: 14, listFits: true }, label);
    await evaluate(`${root}.querySelector('textarea.cb-ime').focus()`);
    await harness("key", "Tab");
    assert.ok(await evaluate(`${close}.matches(':focus-visible') && ${root}.activeElement === ${close}`), `${label}: Tab focuses Close`);
    await harness("key", "Enter");
    assert.deepEqual(await evaluate("window.kindEvents.slice(-1)"), [{ ev: "action", id: "members", act: "close", sf: "s" }], label);
  }

  members.p.actions = [{ id: "cycle", keys: ["tab"], label: "Cycle" }];
  await draw();
  await evaluate(`${root}.querySelector('textarea.cb-ime').focus()`);
  await harness("key", "Tab");
  assert.deepEqual(await evaluate("window.kindEvents.slice(-1)"), [{ k: "\t" }], "a picker with a Tab action leaves Tab with the program");

  const question = "Take @cedar back to before this message? It forgets 3 messages: this one and the 2 after it.";
  members.p = { role: "collab.rewind", title: "Rewind @cedar", noun: "messages", preview: "side", selected: "one",
    items: ["Three", "Two", "One"].map(label => ({ id: label.toLowerCase(), label: `Draft ${label.toLowerCase()}`, icon: "history" })),
    confirm: { text: question, act: "rewind", label: "Rewind" } };
  for (const [width, height] of [[1000, 700], [390, 844]]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
    await move(0, 0);
    await evaluate(`window.drawKind(${JSON.stringify(records)}, false, 0, { height: ${height}, reader: true, programStyle: true })`);
    const got = await evaluate(`(() => {
      const root = ${root}, confirm = root.querySelector('.cb-picker-confirm'), text = confirm.querySelector('.cb-picker-ct');
      const scroll = root.querySelector('.cb-picker-scroll'), range = document.createRange();
      range.selectNodeContents(text);
      return { text: text.textContent, fits: text.scrollWidth === text.clientWidth && text.scrollHeight === text.clientHeight,
        wraps: range.getClientRects().length > 1, rowHeight: confirm.parentElement.getBoundingClientRect().height,
        spill: scroll.scrollWidth - scroll.clientWidth, buttons: [...confirm.querySelectorAll('button')].map(button => button.textContent) };
    })()`);
    assert.deepEqual([got.text, got.fits, got.wraps, got.spill, got.buttons],
      [question, true, width === 390, 0, ["Rewind", "Keep"]], `Rewind confirmation at ${width}px: ${JSON.stringify(got)}`);
    if (width === 1000) assert.equal(got.rowHeight, 36, "Rewind confirmation stays on one row at 1000px");
    if (shots) await capture(`rewind-confirmation-${width}-light`);
    await clickKind(".cb-picker-confirm .danger");
    await clickKind(".cb-picker-confirm button:not(.danger)");
    assert.deepEqual(await evaluate("window.kindEvents.slice(-2)"), [
      { ev: "action", id: "members", act: "rewind", sf: "s" }, { ev: "action", id: "members", act: "cancel", sf: "s" },
    ], `Rewind actions at ${width}px`);
  }
}
