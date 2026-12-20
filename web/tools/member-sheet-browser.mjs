import assert from "node:assert/strict";
import { corpusScene } from "./recording-browser.mjs";

export async function verifyMemberSheet({ corpus, evaluate, send, shots, capture }) {
  if (!corpus) return;
  const root = "document.querySelector('main .tsp-surface').shadowRoot";
  const panel = `${root}.querySelector('.cb-member-sheet')`;
  const inspect = `(() => {
    const panel = ${panel}, lead = panel.querySelector('.cb-member-sheet-lead'), view = panel.querySelector('.cb-scroll-view');
    const head = lead.querySelector('.cb-member-detail-head');
    const inside = view.contains(lead), height = view.clientHeight;
    view.scrollTop = 0;
    const first = view.querySelector(':scope > :not(.cb-member-sheet-lead)').getBoundingClientRect();
    const viewTop = view.getBoundingClientRect().top;
    const start = head.getBoundingClientRect().top;
    view.scrollTop = Math.min(80, view.scrollHeight - view.clientHeight);
    const moved = start - head.getBoundingClientRect().top;
    view.scrollTop = 0;
    return { first: first.top - viewTop, inside, moved, height,
      overflow: Math.max(panel.scrollWidth - panel.clientWidth, view.scrollWidth - view.clientWidth),
      name: head.querySelector('strong').textContent, avatar: head.querySelector('.cb-avatar').getBoundingClientRect().width,
      titleHeight: head.querySelector('.cb-member-detail-title').getBoundingClientRect().height,
      status: head.querySelector('.cb-member-detail-status').textContent, state: panel.dataset.status,
      actions: Array.from(head.querySelectorAll('button'), button => button.getAttribute('aria-label')),
      sections: Array.from(lead.querySelectorAll('.cb-member-row-label > strong, .cb-member-detail-heading'), el => el.textContent),
      lines: lead.querySelector('.cb-member-task-title')?.getBoundingClientRect().height ?? 0 };
  })()`;
  async function show(state, width, dark, height) {
    await send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
    await evaluate(`window.drawRecording(${JSON.stringify(corpusScene(corpus, `browser-member-sheet-${state}-${width}`))}, null, ${dark}, true, { liveMemberBar: true })`);
    await evaluate("new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))");
    return evaluate(inspect);
  }
  async function scrollBy(deltaY) {
    const { x, y } = await evaluate(`(() => { const rect = ${panel}.querySelector('.cb-scroll-view').getBoundingClientRect();
      return { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 }; })()`);
    await send("Input.dispatchMouseEvent", { type: "mouseWheel", x, y, deltaX: 0, deltaY });
    await evaluate("new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))");
  }
  async function captureTop(label) {
    if (!shots) return;
    await scrollBy(-2000);
    assert.equal(await evaluate(`${panel}.querySelector('.cb-scroll-view').scrollTop`), 0, label);
    await capture(label);
  }
  async function checkEnd(width, label) {
    const measure = `(() => {
      const panel = ${panel}, view = panel.querySelector('.cb-scroll-view');
      const bottom = panel.closest('.cb-ov-card').getBoundingClientRect().bottom;
      const row = view.lastElementChild.getBoundingClientRect();
      return { gap: bottom - row.bottom, top: bottom - row.top, viewportGap: bottom - view.getBoundingClientRect().bottom,
        remaining: view.scrollHeight - view.scrollTop - view.clientHeight };
    })()`;
    const atEnd = async () => {
      const { gap, viewportGap, remaining } = await evaluate(measure);
      assert.ok(Math.abs(gap - 16) <= 1 && Math.abs(viewportGap) <= 1 && remaining <= 1, `${label}: ${gap}px after last row, ${viewportGap}px after viewport, ${remaining}px left to scroll`);
    };
    await scrollBy(2000);
    await atEnd();
    await scrollBy(-32);
    const { gap, top } = await evaluate(measure);
    assert.ok(gap < 0 && top > 0, `${label}: a partially scrolled row crosses the panel edge`);
    await scrollBy(2000);
    await atEnd();

    const { body: { sf, s } } = corpusScene(corpus, `browser-member-sheet-working-${width}`).findLast(record => record.verb === "f");
    const stream = "layer.member.details.stream", id = `${stream}.new-tool`;
    const tool = { id, k: "tool", p: { name: "read", title: "@pebble · Read", target: "exports/headers.csv", targetKind: "path", status: "done", frame: "inline" } };
    await evaluate(`window.recording.accept(${JSON.stringify({ dir: "out", verb: "f", body: { sf, s: s + 1, ops: [["add", id, stream, null, tool]] } })})`);
    await evaluate("new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))");
    assert.equal(await evaluate(`${panel}.querySelector('.cb-scroll-view').lastElementChild.dataset.id`), id, label);
    await atEnd();
    if (shots) await capture(`${label}-end`);
  }
  for (const width of [1440, 390]) for (const dark of [false, true]) for (const state of ["working", "waiting", "idle"]) {
    const label = `member-sheet-${state}-${width}-${dark ? "dark" : "light"}`;
    const got = await show(state, width, dark, 840);
    assert.equal(got.name, "@pebble", label);
    assert.equal(got.avatar, 32, label);
    assert.equal(got.state, state === "idle" ? "done" : "running", label);
    assert.match(got.status, new RegExp(state === "waiting" ? "waiting for you" : state === "working" ? "thinking|working|No progress" : "idle"), label);
    assert.deepEqual(got.actions, state === "idle" ? ["Close"] : ["Steer @pebble's current turn", "Stop @pebble's current turn", "Close"], label);
    assert.deepEqual(got.sections, state === "idle" ? ["Activity"] : ["Context", "Cache", "Effort", "Session", "Task", "Activity"], label);
    assert.ok(got.titleHeight <= 22 && got.lines < 50 && got.overflow <= 1 && got.first >= 0 && !got.inside && got.moved === 0 && got.height >= 160,
      `${label}: ${JSON.stringify(got)}`);
    if (state === "working" && width === 390) {
      const session = await evaluate(`(() => {
        const session = ${panel}.querySelector('.cb-member-session');
        const row = session.closest('.cb-member-detail-row');
        const mark = row.querySelector('.cb-member-row-mark');
        const name = session.previousElementSibling;
        const [version, servers] = session.children;
        const box = el => el.getBoundingClientRect();
        const center = el => box(el).top + box(el).height / 2;
        const offset = center(mark.firstElementChild) - center(name);
        const chips = [...servers.children];
        const wrapped = box(servers).top >= box(version).bottom;
        const rows = [...row.parentElement.children];
        const positions = () => rows.flatMap(el => [...el.children].map(cell => box(cell.firstElementChild ?? cell).toJSON()));
        function checkSingleLine(count) {
          chips.forEach((chip, i) => { chip.style.display = i < count ? '' : 'none'; });
          servers.style.display = count ? '' : 'none';
          const current = positions();
          mark.style.containerType = 'normal';
          mark.style.alignSelf = 'center';
          const old = positions();
          mark.removeAttribute('style');
          return { singleLine: count === 0 || box(servers).top < box(version).bottom,
            unchanged: JSON.stringify(current) === JSON.stringify(old) };
        }
        const oneChip = checkSingleLine(1), noChips = checkSingleLine(0);
        chips.forEach(chip => chip.removeAttribute('style'));
        servers.removeAttribute('style');
        return { chips: chips.length, wrapped, offset, oneChip, noChips };
      })()`);
      assert.ok(session.chips === 3 && session.wrapped, `${label}: all three MCP chips wrap below the version`);
      assert.ok(Math.abs(session.offset) <= 1, `${label}: the Session icon lines up with the label (${session.offset}px)`);
      const unchanged = { singleLine: true, unchanged: true };
      assert.deepEqual(session.oneChip, unchanged, `${label}: one MCP chip leaves the rows in place`);
      assert.deepEqual(session.noChips, unchanged, `${label}: no MCP chips leave the rows in place`);
    }
    await captureTop(label);
    if (state === "working") await checkEnd(width, label);
  }
  const short = await show("working", 390, true, 520);
  assert.ok(short.inside && short.moved > 0 && short.height >= 160 && short.overflow <= 1, JSON.stringify(short));
  await captureTop("member-sheet-working-390-short-dark");
  await checkEnd(390, "member-sheet-working-390-short-dark");
  await show("working", 390, true, 520);
  const from = await evaluate(`(${panel}.querySelector('button[aria-label="Close"]').focus(), window.recordingSent.length)`);
  await send("Input.dispatchKeyEvent", { type: "rawKeyDown", code: "Escape", key: "Escape", windowsVirtualKeyCode: 27 });
  await send("Input.dispatchKeyEvent", { type: "keyUp", code: "Escape", key: "Escape", windowsVirtualKeyCode: 27 });
  assert.ok((await evaluate(`window.recordingSent.slice(${from})`)).some(message => message.verb === "k" || message.body.act === "close"));
  const frames = corpusScene(corpus, "browser-member-sheet-working-390").filter(record => record.verb === "f");
  const { sf, s } = frames.at(-1).body;
  await evaluate(`window.recording.accept(${JSON.stringify({ dir: "out", verb: "f", body: { sf, s: s + 1, ops: [["del", "layer.member"]] } })})`);
  await evaluate("new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))");
  assert.ok(await evaluate(`${root}.activeElement?.matches('textarea.cb-ime')`), "Escape returns the member sheet's focus to the composer");
  await evaluate("window.recording.dispose()");
  console.log("Chromium: member sheet states, panel actions, scroll threshold, 160 px floor and 16 px end space passed");
}
