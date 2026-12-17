import assert from "node:assert/strict";
import { readKind } from "./kind-browser.mjs";

export async function verifyMessageActions({ evaluate, send }, { clickKind, harness }) {
  const records = readKind("message");
  const frame = records.find(record => record.verb === "f");
  for (const node of frame.body.ops[0][4].c) {
    if (node.id === "main.b1") node.p.actions = [{ act: "copy" }, { act: "edit" }];
    if (node.id === "main.b2") node.p.actions = [{ act: "retry" }, { act: "share" }];
  }
  const viewport = (width, touch) => send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: touch });
  await evaluate(`window.messageAction = (id, act) => document.querySelector('.tsp-surface').shadowRoot
    .querySelector('[data-id="main.' + id + '"] .sf-msg-act[data-act="' + act + '"]');`);
  const inspect = (id, act) => evaluate(`(() => {
    const button = messageAction('${id}', '${act}'), toolbar = button.parentElement;
    const message = button.closest('.sf-message'), body = message.querySelector('.sf-msg-body');
    const style = getComputedStyle(button), icon = button.querySelector('svg');
    const box = button.getBoundingClientRect(), glyph = icon.getBoundingClientRect(), bubble = body.getBoundingClientRect();
    return { width: box.width, height: box.height, icon: glyph.width, border: style.borderTopWidth,
      fill: style.backgroundColor, ink: style.color, shown: getComputedStyle(toolbar).opacity,
      outline: style.outlineStyle, keyboard: button.matches(':focus-visible'), bodyY: bubble.y,
      gap: message.dataset.side === 'end' ? bubble.right - glyph.right : glyph.left - bubble.left };
  })()`);
  // Supply fake clipboard results. No browser or host clipboard is changed.
  await evaluate(`Object.defineProperty(navigator, 'clipboard', { configurable: true, value: {
    writeText: async text => { window.copiedMessage = text; if (window.refuseMessageCopy) throw new Error('Refused'); },
  } });`);
  try {
    for (const touch of [false, true]) {
      await viewport(touch ? 360 : 1000, touch);
      await send("Emulation.setTouchEmulationEnabled", { enabled: touch, maxTouchPoints: 1 });
      assert.equal(await evaluate(`matchMedia('(hover: none)').matches`), touch);
      for (const dark of [false, true]) {
        await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: 2, y: 2 });
        await evaluate(`drawKind(${JSON.stringify(records)}, ${dark})`);
        const rest = await inspect("b1", "copy");
        assert.equal(rest.border, "0px", "the message action has no frame");
        assert.equal(rest.fill, "rgba(0, 0, 0, 0)");
        assert.equal(rest.shown, touch ? "1" : "0");
        assert.ok(touch ? Math.min(rest.width, rest.height) >= 24 : Math.max(rest.width, rest.height) <= 22, JSON.stringify(rest));
        assert.ok(rest.icon > 0 && rest.icon <= 13, JSON.stringify(rest));
        assert.ok(Math.abs(rest.gap) <= 1, "start icon lines up with its bubble");
        const end = await inspect("b2", "share");
        assert.ok(Math.abs(end.gap) <= 1, "end icon lines up with its bubble even with a status");
        assert.equal(await evaluate(`getComputedStyle(document.querySelector('.tsp-surface').shadowRoot.querySelector('.sf-msg-react')).borderTopWidth`), "1px");
        for (const [id, act] of [["b1", "edit"], ["b2", "retry"], ["f1", "copy"]]) {
          const other = await inspect(id, act);
          assert.equal(other.border, rest.border);
          assert.equal(other.icon, rest.icon);
          assert.equal(other.height, rest.height);
        }
        if (!touch) {
          const { x, y } = await evaluate(`centerOf('.sf-message[data-id="main.b1"] .sf-msg-act')`);
          await send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
          const hover = await inspect("b1", "copy");
          assert.equal(hover.shown, "1");
          assert.notEqual(hover.fill, rest.fill);
          assert.notEqual(hover.ink, rest.ink);
          assert.equal(hover.bodyY, rest.bodyY);
        }
        if (dark) continue;
        if (touch) {
          const point = await evaluate(`centerOf('.sf-message[data-id="main.b2"] [data-act="share"]')`);
          await send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [point] });
          await send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
          assert.ok(await evaluate(`(async () => {
            const shared = () => kindEvents.some(event => event.ev === 'action' && event.act === 'share');
            for (let i = 0; i < 45 && !shared(); i++) await new Promise(requestAnimationFrame);
            return shared();
          })()`), "a touch activates Share");
          continue;
        }
        await evaluate(`messageAction('b1', 'edit').focus()`);
        await harness("key", "Shift+Tab");
        const focus = await inspect("b1", "copy");
        assert.ok(focus.keyboard && focus.outline !== "none", "Tab draws a visible focus ring");
        const result = label => evaluate(`(async () => {
          const button = messageAction('b1', 'copy');
          const live = button.closest('.sf-message').querySelector('[role="status"]');
          for (let i = 0; i < 30 && live?.textContent !== ${JSON.stringify(label)}; i++) await new Promise(r => setTimeout(r, 20));
          return { text: live?.textContent, glyph: button.querySelector('svg')?.innerHTML };
        })()`);
        const before = await evaluate(`messageAction('b1', 'copy').querySelector('svg').innerHTML`);
        await harness("key", "Enter");
        const copied = await result("Copied");
        assert.equal(copied.text, "Copied");
        assert.equal(await evaluate(`copiedMessage`), "A start-side bubble.");
        assert.notEqual(copied.glyph, before);
        await evaluate(`window.refuseMessageCopy = true`);
        await harness("key", "Enter");
        const failed = await result("Copy failed");
        assert.equal(failed.text, "Copy failed");
        assert.notEqual(failed.glyph, copied.glyph);
        assert.equal((await inspect("b1", "copy")).width, rest.width);
        await clickKind('.sf-message[data-id="main.b2"] [data-act="retry"]');
        assert.ok(await evaluate(`kindEvents.some(event => event.ev === 'action' && event.act === 'retry')`));
      }
    }
    await send("Emulation.setTouchEmulationEnabled", { enabled: false });
    const rows = frame.body.ops[0][4].c;
    for (let i = 0; i < 40; i++) rows.push({ id: `main.tail${i}`, k: "text", p: { spans: [{ t: "Later message" }] } });
    for (const width of [360, 1000]) {
      await viewport(width, false);
      await evaluate(`(async () => {
        await drawKind(${JSON.stringify(records)}, false);
        const flat = messageAction('f1', 'copy').closest('.sf-message');
        flat.scrollIntoView({ block: 'start' });
        flat.closest('.sf-main-viewport').dispatchEvent(new Event('scroll'));
      })()`);
      for (const [refuse, label] of [[false, "Copied"], [true, "Copy failed"]]) {
        const layout = await evaluate(`(async () => {
          window.refuseMessageCopy = ${refuse};
          const button = messageAction('f1', 'copy');
          const flat = button.closest('.sf-message');
          const live = flat.querySelector('[role="status"]');
          const before = flat.getBoundingClientRect().toJSON();
          const target = button.getBoundingClientRect().toJSON();
          button.click();
          for (let i = 0; i < 30 && live.textContent !== ${JSON.stringify(label)}; i++) await new Promise(r => setTimeout(r, 20));
          return { text: live.textContent, before, flat: flat.getBoundingClientRect().toJSON(),
            target, button: button.getBoundingClientRect().toJSON(), result: live.getBoundingClientRect().toJSON(),
            header: flat.querySelector('.sf-msg-time').getBoundingClientRect().toJSON(),
            port: flat.closest('.sf-main-viewport').getBoundingClientRect().toJSON() };
        })()`);
        assert.equal(layout.text, label);
        assert.ok(Math.abs(layout.flat.top - layout.port.top) <= 1, "the flat message starts at the clipping edge");
        assert.deepEqual(layout.flat, layout.before, "copy feedback does not move or resize the message");
        assert.deepEqual(layout.button, layout.target, "copy feedback does not move the button");
        const { result, port } = layout;
        assert.ok(result.top >= port.top && result.bottom <= port.bottom && result.left >= port.left && result.right <= port.right,
          `${label} fits inside the viewport at ${width}px: ${JSON.stringify({ result, port })}`);
        assert.ok(result.left >= layout.header.right && result.right <= layout.button.left,
          "feedback fits between the time and the action buttons");
      }
    }
  } finally {
    await evaluate(`delete navigator.clipboard; delete window.messageAction; delete window.refuseMessageCopy; delete window.copiedMessage;`);
    await send("Emulation.setTouchEmulationEnabled", { enabled: false });
    await viewport(1000, false);
  }
  console.log("Chromium: message action sizing, alignment, hover, keyboard, touch and clipboard results");
}
