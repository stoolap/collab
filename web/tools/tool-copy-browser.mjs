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

const longCommand = `cargo nextest run ${Array.from({ length: 12 }, (_, i) => `--package example-${i}`).join(" ")}`;
function trailCopyRecords() {
  const records = structuredClone(toolCopyRecords);
  const main = records[1].body.ops[0][4];
  const [call] = main.c[0].c;
  Object.assign(call.p, { target: longCommand, actor: { text: "cedar", seed: "cedar", variant: "pixel", palette: 4 } });
  main.c = [call, { id: "reply", k: "text", p: { text: "The check finished." } }];
  return records;
}

export async function verifyToolCopy({ evaluate, send, capture, shots }, { harness }) {
  const dimensions = (width, touch = false) => send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 2, mobile: touch });
  const move = (x, y) => send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
  const click = async ({ x, y }) => {
    await move(x, y);
    await send("Input.dispatchMouseEvent", { type: "mousePressed", x, y, button: "left", buttons: 1, clickCount: 1 });
    await send("Input.dispatchMouseEvent", { type: "mouseReleased", x, y, button: "left", clickCount: 1 });
  };
  const draw = (dark, records = toolCopyRecords) => evaluate(`drawKind(${JSON.stringify(records)}, ${dark}, 300, { reader: true })`);
  await evaluate(`window.toolHead = id => document.querySelector('.tsp-surface').shadowRoot.querySelector('[data-id="' + id + '"] .cb-tool-head');
    Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText: async text => {
      if (window.refuseToolCopy) throw new Error('Refused'); window.copiedTool = text;
    } } });`);
  const inspect = id => evaluate(`(() => {
    const head = toolHead('${id}'), button = head.querySelector('.cb-tool-copy'), target = head.querySelector('.cb-tool-target');
    const box = el => el.getBoundingClientRect().toJSON();
    const style = getComputedStyle(button), rect = box(button), area = box(head), label = box(head.querySelector('.cb-tool-title'));
    const glyph = box(button.querySelector('svg'));
    return { row: { area, label, target: box(target), time: head.querySelector('.cb-tool-time') && box(head.querySelector('.cb-tool-time')), rect },
      point: { x: rect.x + rect.width / 2, y: rect.y + rect.height / 2 },
      offset: [(glyph.left + glyph.right - rect.left - rect.right) / 2, (glyph.top + glyph.bottom - rect.top - rect.bottom) / 2],
      border: style.borderTopWidth, fill: style.backgroundColor, opacity: style.opacity, pointer: style.pointerEvents,
      icon: button.querySelector('svg')?.innerHTML, tip: button.dataset.tip, name: button.getAttribute('aria-label'),
      focus: button.matches(':focus-visible') && style.outlineStyle !== 'none', commandTip: target.title,
      truncated: target.scrollWidth > target.clientWidth, expanded: (head.querySelector('.cb-work-line') ?? head).getAttribute('aria-expanded') };
  })()`);
  const centered = ({ offset }) => assert.ok(offset.every(delta => Math.abs(delta) <= 0.5), `command Copy icon offset: ${offset}`);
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
          centered(rest);
          centered(hover);
          await move(hover.point.x, hover.point.y);
          centered(await inspect(id));
          assert.deepEqual(hover.row, rest.row, `${width}px ${id}: hovering does not move the row or its controls`);
          assert.equal(rest.row.rect.width, 22);
          assert.equal(rest.row.rect.height, 22);
          assert.equal(rest.border, "0px");
          assert.equal(rest.fill, "rgba(0, 0, 0, 0)");
          assert.equal(rest.opacity, "0");
          assert.equal(rest.pointer, "none");
          assert.equal(hover.opacity, "1");
          assert.equal(hover.tip, "Copy command");
          assert.equal(hover.name, "Copy command");
          assert.ok(Math.abs(rest.point.y - (rest.row.label.y + rest.row.label.height / 2)) <= 1,
            `${width}px ${id}: the copy button fits on the first line`);
          if (shots && ["done", "running"].includes(id)) await capture(`tool-copy-${width}-${id}-hover${dark ? "-dark" : ""}`);
        }
        assert.equal(await evaluate(`!!toolHead('actions').querySelector('.cb-tool-copy')`), false);
      }
    }
    await draw(false);
    const rest = await inspect("done");
    await click(rest.point);
    assert.equal(await result("Copied"), "Copied");
    centered(await inspect("done"));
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

    const trail = trailCopyRecords();
    await dimensions(390);
    await evaluate(`window.refuseToolCopy = false;`);
    await draw(true, trail);
    const clipped = await inspect("done");
    assert.equal(clipped.truncated, true);
    assert.equal(clipped.commandTip, longCommand);
    assert.deepEqual([clipped.row.rect.width, clipped.row.rect.height], [24, 24]);
    await click(clipped.point);
    assert.equal(await result("Copied"), "Copied");
    assert.equal(await evaluate(`copiedTool`), longCommand);
    assert.deepEqual((await inspect("done")).row, clipped.row);
    if (shots) await capture("a2-command-copy-390-dark");
    await evaluate(`window.refuseToolCopy = true; toolHead('done').querySelector('.cb-work-line').focus()`);
    await harness("key", "Tab");
    assert.ok((await inspect("done")).focus);
    await harness("key", "Enter");
    assert.equal(await result("Copy failed"), "Copy failed");
    assert.deepEqual((await inspect("done")).row, clipped.row);
    assert.equal((await inspect("done")).expanded, "false");

    await dimensions(390, true);
    await send("Emulation.setTouchEmulationEnabled", { enabled: true });
    await evaluate(`window.refuseToolCopy = false; window.copiedTool = null;`);
    await draw(false, trail);
    const touch = await inspect("done");
    assert.equal(touch.truncated, true);
    assert.equal(touch.opacity, "1");
    assert.equal(touch.row.rect.width, 24);
    await send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [touch.point] });
    await send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
    assert.equal(await result("Copied"), "Copied");
    assert.equal(await evaluate(`copiedTool`), longCommand);
    assert.equal((await inspect("done")).expanded, touch.expanded);
  } finally {
    await evaluate(`delete navigator.clipboard`);
    await send("Emulation.setTouchEmulationEnabled", { enabled: false });
    await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
  }
  console.log("Chromium: command copy stays put, shows its result, and does not open the card");
}
