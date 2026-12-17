import assert from "node:assert/strict";

export async function verifyWorkRows({ evaluate, send }) {
  const dimensions = width => send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
  const tool = (id, props, children = []) => ({ id, k: "tool", p: props, c: children });
  const edit = tool("edit", { name: "edit", title: "Edit", status: "done", target: "demo/report.ts", targetKind: "path", meta: ["+1"] });
  const read = tool("read", { name: "read", title: "Read", status: "done", target: "demo/queue.ts", targetKind: "path", meta: ["26 lines"] });
  const command = tool("command", { name: "bash", title: "Bash", status: "running", age: 900, collapsible: true, collapsed: true, target: "cargo check --all-targets", targetKind: "command" }, [
    { id: "output", k: "text", p: { text: "Checking the report" } },
  ]);
  const out = (verb, body) => ({ dir: "out", verb, body });
  const frame = (s, ops) => out("f", { sf: "work", s, ops });
  const records = [out("o", { id: "work", mode: "inline" }), frame(1, [["add", "main", "work", null, { id: "main", k: "col", c: [edit, read, command] }]])];
  const inspect = () => {
    const root = document.querySelector('.tsp-surface').shadowRoot;
    const rows = [...root.querySelectorAll('.sf-work-line, .sf-work-now > .sf-tool-head')];
    const box = el => {
      const r = el.getBoundingClientRect();
      return { x: r.x, y: r.y, right: r.right, bottom: r.bottom, height: r.height };
    };
    const icon = row => box(row.querySelector('svg'));
    const card = root.querySelector('[data-id="command"]');
    const head = card.querySelector('.sf-tool-head');
    const style = getComputedStyle(card);
    const visible = el => !!el?.getBoundingClientRect().height;
    return {
      rail: style.borderInlineStartWidth, fill: style.backgroundColor,
      rows: rows.map(row => ({ box: box(row), icon: icon(row), label: box(row.querySelector('.sf-fold-label, .sf-tool-title')),
        color: getComputedStyle(row).color })),
      running: box(head), clock: visible(head.querySelector('.sf-tool-time')), output: visible(card.querySelector('.sf-tool-body')),
      exit: visible(head.querySelector('.sf-tool-exit')), heading: root.querySelector('.sf-work-head').textContent,
      cmdTone: getComputedStyle(head.querySelector('.cmd')).color, flagsTone: getComputedStyle(head.querySelector('.flag')).color,
    };
  };
  const snapshot = () => evaluate(`(${inspect})()`);
  const apply = value => evaluate(`(async () => { window.kind.accept(${JSON.stringify(value)}); await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r))); })()`);
  for (const width of [360, 1100]) {
    await dimensions(width);
    await evaluate(`window.drawKind(${JSON.stringify(records)}, false, 200, { reader: true, height: 700 })`);
    const active = await snapshot();
    assert.equal(active.rail, "0px", `${width}px: the active command has no rail`);
    assert.equal(active.fill, "rgba(0, 0, 0, 0)");
    assert.ok(active.output && active.clock);
    assert.notEqual(active.cmdTone, active.rows[2].color);
    assert.notEqual(active.flagsTone, active.rows[2].color);
    assert.notEqual(active.rows[0].color, active.rows[2].color);
    for (const [i, row] of active.rows.entries()) {
      assert.equal(row.icon.x, active.rows[0].icon.x);
      assert.equal(row.label.x, active.rows[0].label.x);
      assert.ok(row.box.height >= 26 && row.box.height <= 28, `${width}px row ${i}: ${JSON.stringify(row)}`);
      if (i) assert.ok(Math.abs(active.rows[i - 1].box.bottom - row.box.y) < 1);
    }
    await apply(frame(2, [["set", "command", { status: "error", took: 1800, exit: 101 }]]));
    const failure = await snapshot();
    assert.equal(failure.heading, "Working+1");
    assert.ok(failure.exit && failure.output);
    assert.deepEqual(failure.running, active.running);
    await apply(frame(3, [["add", "reply", "main", null, { id: "reply", k: "col", p: { chatPart: "reply" }, c: [{ id: "answer", k: "md", p: { text: "The report failed." } }] }]]));
    const settled = await snapshot();
    assert.ok(!settled.output && !settled.exit);
    assert.equal(settled.rows[2].icon.x, active.rows[2].icon.x);
    assert.equal(settled.rows[2].label.x, active.rows[2].label.x);
    assert.equal(settled.rows[2].box.y, active.rows[2].box.y);
    const last = settled.rows[2].box;
    const at = { x: last.right - 5, y: last.y + last.height / 2 };
    await send("Input.dispatchMouseEvent", { type: "mousePressed", ...at, button: "left", buttons: 1, clickCount: 1 });
    await send("Input.dispatchMouseEvent", { type: "mouseReleased", ...at, button: "left", clickCount: 1 });
    assert.equal(await evaluate(`document.querySelector('.tsp-surface').shadowRoot.querySelectorAll('.sf-work-line')[2].getAttribute('aria-expanded')`), "true");
  }
  await dimensions(1000);
  console.log("Chromium: work rows align; the failed last step keeps its output and exit code until the reply");
}

// The task list as Tern draws it (#28765): a title on one line with its count at the end, the items under the
// title, each mark centred on its text; no list scrolls sideways, in the Tasks panel or in the open pill.
export async function verifyTaskList({ evaluate, send }) {
  const item = (id, status, text, note) => ({ id, status, text, ...(note ? { note } : {}) });
  const phases = [
    { id: "a", title: "task 2183 · @sol · Two tests that fail under load stop the merge: `a_side_question_running_at_close_ends_with_its_processes`", collapsed: false, items: [
      item("p", "pending", "2190 · Reproduce the timing race in the OpenAI same-turn notice test on its own (from #28458)"),
      item("r", "active", "2188 · Run the joint project check of both fixes and record the counts"),
      item("d", "done", "2186 · Order the notice test by end events, not times", "requests 63 · tokens_cached 7607042 · tokens_input 7711038")] },
    { id: "b", title: "task 1948 · open · Web", collapsed: false, items: [
      item("b1", "blocked", "2214 · Branch panel", "waits on 2063"),
      item("x", "dropped", "2213 · a_side_question_running_at_close_ends_with_its_processes_and_more_words")] }];
  const out = (verb, body) => ({ dir: "out", verb, body });
  const records = [out("o", { id: "tasks", mode: "inline" }), out("f", { sf: "tasks", s: 1, ops: [
    ["add", "main", "tasks", null, { id: "main", k: "col", c: [{ id: "full", k: "checklist", p: { mode: "full", phases } }] }],
    ["add", "dock", "tasks", null, { id: "dock", k: "col", c: [{ id: "hud", k: "checklist", p: { mode: "hud", phases } }] }]] })];
  const inspect = async () => {
    const root = document.querySelector('.tsp-surface').shadowRoot;
    root.querySelector('.sf-ck-pill').click();
    await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
    const box = el => el.getBoundingClientRect();
    return [root.querySelector('[data-id="full"]'), root.querySelector('.sf-ck-pop')].map(list => {
      const frame = box(list);
      return {
        sideways: list.scrollWidth - list.clientWidth,
        heads: [...list.querySelectorAll('.sf-ck-ph')].map(head => {
          const title = head.querySelector('.t'), count = box(head.querySelector('.n')), ring = box(head.querySelector('.sf-ring'));
          return { height: Math.round(box(head).height), oneLine: Math.round(box(title).height) <= parseFloat(getComputedStyle(title).lineHeight),
            count: count.width > 0 && count.right <= frame.right, ring: Math.abs(ring.y + ring.height / 2 - (box(head).y + box(head).height / 2)) < 1,
            text: box(title).x };
        }),
        items: [...list.querySelectorAll('.sf-ck-item')].map(row => {
          const mark = box(row.querySelector('.sf-ck-g')), text = box(row.querySelector('.sf-ck-t')), note = row.querySelector('.sf-ck-note');
          return { state: row.className.split(' st-')[1], mark: mark.x, width: Math.round(mark.width), text: Math.round(text.x),
            note: note ? Math.round(box(note).x) : Math.round(text.x), high: box(row).height >= 24,
            centred: Math.abs(mark.y + mark.height / 2 - (text.y + text.height / 2)) < 1, inside: box(row).right <= frame.right + 0.5,
            filled: getComputedStyle(row.querySelector('.sf-ck-g')).backgroundColor !== 'rgba(0, 0, 0, 0)',
            icon: !!row.querySelector('.sf-ck-g svg, .sf-ck-g .dot') || /pending/.test(row.className) };
        }),
      };
    });
  };
  for (const width of [360, 1100]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
    await evaluate(`window.drawKind(${JSON.stringify(records)}, false, 0, { reader: true, height: 700 })`);
    for (const [i, list] of (await evaluate(`(${inspect})()`)).entries()) {
      const where = `${width}px ${i ? "open pill" : "Tasks panel"}`;
      assert.equal(list.sideways, 0, `${where}: the list scrolls sideways`);
      for (const head of list.heads) assert.deepEqual({ ...head, text: 0 }, { height: 26, oneLine: true, count: true, ring: true, text: 0 }, `${where}: ${JSON.stringify(head)}`);
      for (const row of list.items) {
        assert.ok(Math.abs(row.mark - list.heads[0].text) < 1, `${where} ${row.state}: the mark starts under the title (${row.mark}, ${list.heads[0].text})`);
        assert.equal(row.width, 14, `${where} ${row.state}: the mark column`);
        assert.equal(row.note, row.text, `${where} ${row.state}: the note starts with the text`);
        assert.deepEqual([row.high, row.centred, row.inside, row.icon, row.filled], [true, true, true, true, row.state === "done"], `${where}: ${JSON.stringify(row)}`);
      }
    }
  }
  await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
  console.log("Chromium: task lists keep one-line titles with counts, marks under the title and no sideways scroll");
}
