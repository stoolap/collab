import assert from "node:assert/strict";

const statuses = ["done", "running", "error", "ask"];
export const toolCopyRecords = [
  { dir: "out", verb: "o", body: { id: "copy", mode: "inline" } },
  { dir: "out", verb: "f", body: { sf: "copy", s: 1, ops: [["add", "main", "copy", null, {
    id: "main", k: "col", c: [{ id: "commands", k: "col", c: [...statuses, "actions"].map(id => ({ id, k: "tool", p: {
      name: "bash", title: "Bash", targetKind: "command", target: "cargo check", status: id === "actions" ? "done" : id,
      collapsible: true, collapsed: true, ...(id === "done" ? { took: 182 } : {}), ...(id === "running" ? { age: 488 } : {}),
      ...(id === "error" ? { took: 2400, exit: 1 } : {}), ...(id === "ask" ? { ask: { text: "Run this command?" } } : {}),
      ...(id === "actions" ? { tools: [{ id: "copy", label: "Copy output" }] } : {}),
    }, c: [{ id: `${id}.body`, k: "text", p: { text: "Command output" } }] })) }],
  }]] } },
];

export async function verifyToolCopy({ evaluate, send, capture, shots }, { harness }) {
  const dimensions = (width, touch = false) => send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 2, mobile: touch });
  const move = (x, y) => send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
  const click = async ({ x, y }) => {
    await move(x, y);
    await send("Input.dispatchMouseEvent", { type: "mousePressed", x, y, button: "left", buttons: 1, clickCount: 1 });
    await send("Input.dispatchMouseEvent", { type: "mouseReleased", x, y, button: "left", clickCount: 1 });
  };
  const draw = dark => evaluate(`drawKind(${JSON.stringify(toolCopyRecords)}, ${dark}, 300, { reader: true })`);
  await evaluate(`window.toolHead = id => document.querySelector('.tsp-surface').shadowRoot.querySelector('[data-id="' + id + '"] .sf-tool-head');
    Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText: async text => {
      if (window.refuseToolCopy) throw new Error('Refused'); window.copiedTool = text;
    } } });`);
  const inspect = id => evaluate(`(() => {
    const head = toolHead('${id}'), button = head.querySelector('.sf-tool-copy'), target = head.querySelector('.sf-tool-target');
    const box = el => el.getBoundingClientRect().toJSON();
    const style = getComputedStyle(button), rect = box(button), area = box(head), label = box(head.querySelector('.sf-tool-title'));
    return { row: { area, label, target: box(target), time: head.querySelector('.sf-tool-time') && box(head.querySelector('.sf-tool-time')), rect },
      point: { x: rect.x + rect.width / 2, y: rect.y + rect.height / 2 },
      border: style.borderTopWidth, fill: style.backgroundColor, opacity: style.opacity, pointer: style.pointerEvents,
      icon: button.querySelector('svg')?.innerHTML, title: button.title, name: button.getAttribute('aria-label'),
      focus: button.matches(':focus-visible') && style.outlineStyle !== 'none', expanded: head.getAttribute('aria-expanded') };
  })()`);
  const result = label => evaluate(`(async () => {
    const status = toolHead('done').querySelector('[role="status"]');
    for (let i = 0; i < 30 && status?.textContent !== ${JSON.stringify(label)}; i++) await new Promise(requestAnimationFrame);
    return status?.textContent;
  })()`);
  try {
    for (const width of [360, 1100]) {
      await dimensions(width);
      for (const dark of [false, true]) {
        await move(2, 699);
        await draw(dark);
        if (shots) await capture(`tool-copy-${width}-rest${dark ? "-dark" : ""}`);
        for (const id of statuses) {
          await move(2, 699);
          const rest = await inspect(id);
          await move(rest.row.label.x + 2, rest.row.label.y + 2);
          const hover = await inspect(id);
          assert.deepEqual(hover.row, rest.row, `${width}px ${id}: hovering does not move the row or its controls`);
          assert.equal(rest.row.rect.width, 22);
          assert.equal(rest.row.rect.height, 22);
          assert.equal(rest.border, "0px");
          assert.equal(rest.fill, "rgba(0, 0, 0, 0)");
          assert.equal(rest.opacity, "0");
          assert.equal(rest.pointer, "none");
          assert.equal(hover.opacity, "1");
          assert.equal(hover.title, "Copy command");
          assert.equal(hover.name, "Copy command");
          if (id === "ask") assert.ok(Math.abs(rest.point.y - (rest.row.label.y + rest.row.label.height / 2)) <= 1,
            `${width}px: the copy button fits on the permission card's first line`);
          if (shots && ["done", "running"].includes(id)) await capture(`tool-copy-${width}-${id}-hover${dark ? "-dark" : ""}`);
        }
        assert.equal(await evaluate(`!!toolHead('actions').querySelector('.sf-tool-copy')`), false);
      }
    }
    await draw(false);
    const rest = await inspect("done");
    await click(rest.point);
    assert.equal(await result("Copied"), "Copied");
    assert.equal(await evaluate(`copiedTool`), "cargo check");
    assert.deepEqual((await inspect("done")).row, rest.row, "feedback does not move the row");
    assert.notEqual((await inspect("done")).icon, rest.icon);
    assert.equal((await inspect("done")).expanded, rest.expanded);
    assert.equal(await evaluate(`kindEvents.some(e => e.ev === 'toggle')`), false);
    await move(2, 699);
    await evaluate(`window.refuseToolCopy = true; toolHead('done').focus();`);
    await harness("key", "Tab");
    assert.ok((await inspect("done")).focus, "Tab reveals the button and its focus outline");
    await harness("key", "Enter");
    assert.equal(await result("Copy failed"), "Copy failed");
    assert.equal((await inspect("done")).expanded, rest.expanded);

    await dimensions(360, true);
    await send("Emulation.setTouchEmulationEnabled", { enabled: true });
    await evaluate(`window.refuseToolCopy = false; window.copiedTool = null;`);
    await draw(false);
    const touch = await inspect("done");
    assert.equal(touch.opacity, "1");
    assert.equal(touch.row.rect.width, 24);
    await send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [touch.point] });
    await send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
    assert.equal(await result("Copied"), "Copied");
    assert.equal(await evaluate(`copiedTool`), "cargo check");
    assert.equal((await inspect("done")).expanded, touch.expanded);
  } finally {
    await evaluate(`delete navigator.clipboard`);
    await send("Emulation.setTouchEmulationEnabled", { enabled: false });
    await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
  }
  console.log("Chromium: command copy stays put, shows its result, and does not open the card");
}
