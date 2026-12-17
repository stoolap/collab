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
