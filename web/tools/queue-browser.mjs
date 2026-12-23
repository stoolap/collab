import assert from "node:assert/strict";
import { EventEmitter, once } from "node:events";
import { mkdir, readFile } from "node:fs/promises";
import { join } from "node:path";
import { withScene } from "./today-browser.mjs";

const steerText = "Steer: deliver this now. A running command continues in the background.";
const openTip = page => page.locator(".cb-tip:popover-open");

async function checkSteerTip(page, steer, expected) {
  assert.equal(await steer.getAttribute("title"), "", "suppress even an inherited browser tooltip");
  assert.equal(await steer.evaluate(el => el.getRootNode().getElementById(el.getAttribute("aria-describedby"))?.textContent), expected);
  await steer.hover();
  assert.equal(await openTip(page).textContent(), expected);
}

async function checkTipInput(page, steer, shots, scheme) {
  await page.mouse.move(0, 0);
  await steer.evaluate(button => {
    button.addEventListener("pointerover", event => {
      requestAnimationFrame(now => {
        button.dataset.tipDelay = String(button.getRootNode().querySelector(".cb-tip:popover-open") ? now - event.timeStamp : Infinity);
      });
    }, { once: true });
  });
  await checkSteerTip(page, steer, steerText);
  await page.locator('[data-tip-delay]').waitFor();
  const delay = Number(await steer.getAttribute("data-tip-delay"));
  assert.ok(Number.isFinite(delay) && delay <= 100, `tip takes ${delay} ms to draw`);
  const tip = openTip(page);
  assert.ok(await tip.evaluate(el => {
    const box = el.getBoundingClientRect(), viewport = document.documentElement;
    return getComputedStyle(el).pointerEvents === "none" && box.left > 0 && box.top > 0 &&
      box.right < viewport.clientWidth && box.bottom < viewport.clientHeight;
  }), "tip stays inside the window and does not catch the pointer");
  const ax = await page.context().newCDPSession(page);
  try {
    const { nodes } = await ax.send("Accessibility.getFullAXTree");
    assert.ok(nodes.some(node => node.role?.value === "button" && node.name?.value === "Steer" && node.description?.value === steerText),
      "Chromium exposes the Steer label and its separate description");
  } finally { await ax.detach(); }
  await page.screenshot({ path: join(shots, `paper-kite-steer-tip-${scheme}.png`) });
  await page.keyboard.press("Escape");
  assert.equal(await tip.count(), 0, "Esc dismisses a pointer tip");
  await page.mouse.move(0, 0);
  await checkSteerTip(page, steer, steerText);
  await page.mouse.move(0, 0);
  assert.equal(await tip.count(), 0, "leaving dismisses a pointer tip");

  await page.keyboard.press("Tab");
  await steer.focus();
  assert.equal(await tip.textContent(), steerText, "keyboard focus opens the same tip");
  await steer.evaluate(el => el.blur());
  assert.equal(await tip.count(), 0, "blur dismisses a keyboard tip");
}

async function narrow(page) {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.evaluate(async () => {
    await document.fonts.ready;
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  });
}

async function checkQueueRow(row, names) {
  const layout = await row.evaluate(el => {
    const [clock, wait, message, steer, edit] = el.children;
    const font = node => [getComputedStyle(node).fontSize, getComputedStyle(node).lineHeight];
    const range = node => {
      const text = document.createRange();
      text.selectNodeContents(document.createTreeWalker(node, NodeFilter.SHOW_TEXT).nextNode());
      return text.getBoundingClientRect();
    };
    const a = range(wait), b = range(message);
    return { order: [clock.classList.contains("cb-icon"), wait.dataset.role, message.dataset.id, steer.getAttribute("aria-label"), edit.getAttribute("aria-label")],
      label: wait.textContent, fonts: [font(wait), font(message)], alignment: [a.top - b.top, a.bottom - b.bottom],
      ink: [getComputedStyle(wait.querySelector(".cb-t-muted")).color, getComputedStyle(wait).color, getComputedStyle(message).color] };
  });
  assert.deepEqual([layout.order[0], layout.order[1], ...layout.order.slice(3)], [true, "collab.view.queue.count", "Steer", "Edit"]);
  assert.match(layout.order[2], /\.text$/);
  assert.equal(layout.label, `Waits for ${names}`);
  assert.deepEqual(layout.fonts[0], layout.fonts[1]);
  assert.ok(layout.alignment.every(offset => Math.abs(offset) <= 0.5), JSON.stringify(layout));
  assert.notEqual(layout.ink[0], layout.ink[1]);
  assert.equal(layout.ink[1], layout.ink[2]);
}

export async function verifyQueue(base, browser, corpus, shots) {
  await mkdir(shots, { recursive: true });
  const recording = await readFile(join(corpus, "paper-kite-queued.tsp"));
  const one = await readFile(join(corpus, "paper-kite-queued-one.tsp"));
  const member = await readFile(join(corpus, "paper-kite-queued-member.tsp"));
  let arrow;
  for (const scheme of ["light", "dark"]) {
    const actions = [], input = new EventEmitter();
    await withScene(browser, base, recording, async (page, reader) => {
      const rows = reader.locator('[data-role="collab.view.queue.item"]');
      const older = rows.first(), latest = rows.last();
      await latest.waitFor();
      assert.equal(await rows.count(), 2);
      await checkQueueRow(older, "@cedar @pebble");
      const edit = older.getByRole("button", { name: "Edit" });
      const steer = latest.getByRole("button", { name: "Steer" });
      assert.equal(await edit.getAttribute("data-tip"), "Edit: take it back to the composer");
      assert.equal(await latest.getByRole("button", { name: "Edit" }).getAttribute("data-tip"), "Edit: take it back to the composer (Alt+Up)");
      const paths = [older.locator(".cb-icon svg"), edit.locator("svg"), steer.locator("svg")];
      const glyphs = await Promise.all(paths.map(icon => icon.innerHTML()));
      assert.ok(glyphs.every(Boolean) && new Set(glyphs).size === 3, "clock, pencil and turn arrow are distinct drawings");
      arrow = glyphs[2];

      await page.screenshot({ path: join(shots, `paper-kite-queue-${scheme}.png`) });
      await narrow(page);
      await checkTipInput(page, steer, shots, scheme);
      await checkQueueRow(older, "@cedar @pebble");
      const boxes = await older.evaluate(row => [...row.children].map(element => {
        const { top, right, height, width } = element.getBoundingClientRect();
        const { clientWidth, scrollWidth } = element;
        return { center: top + height / 2, right, height, width, clientWidth, scrollWidth, textOverflow: getComputedStyle(element).textOverflow };
      }));
      assert.equal(boxes.length, 5, "clock, wait label, text, Steer, Edit");
      assert.ok(boxes[2].scrollWidth > boxes[2].clientWidth, "long message truncates");
      assert.ok(boxes[1].width <= (await older.boundingBox()).width / 2, "the wait label uses at most half the row");
      assert.deepEqual(boxes.slice(1, 3).map(box => box.textOverflow), ["ellipsis", "ellipsis"]);
      assert.ok(boxes[4].right <= 390 && Math.abs(boxes[4].center - boxes[3].center) <= 1);
      assert.deepEqual(boxes.slice(3).map(({ width, height }) => [width, height]), [[24, 24], [24, 24]]);
      const icon = await steer.locator("svg").boundingBox();
      assert.deepEqual([icon.width, icon.height], [16, 16]);
      await page.screenshot({ path: join(shots, `paper-kite-queue-narrow-${scheme}.png`) });

      await edit.focus();
      assert.equal(await openTip(page).textContent(), "Edit: take it back to the composer");
      await page.keyboard.press("Enter");
      assert.ok(await edit.evaluate(el => el === el.getRootNode().activeElement));
      assert.equal(await openTip(page).count(), 0, "keyboard activation dismisses the tip without moving focus");
      await checkSteerTip(page, steer, steerText);
      await page.mouse.down();
      assert.equal(await openTip(page).count(), 0, "a press dismisses the tip");
      await page.mouse.up();
      await reader.locator('[data-id="dock.line.ed"]').click();
      const shortcut = once(input, "alt-up", { signal: AbortSignal.timeout(5000) });
      await page.keyboard.press("Alt+ArrowUp");
      await shortcut;
      assert.deepEqual(actions, [["dock.queue.q1.edit", "click"], ["dock.queue.q2.steer", "click"]]);
    }, scheme, 1, { onAction: ({ id, act }) => actions.push([id, act]), onInput: key => {
      if (key === "\x1b[1;3A") input.emit("alt-up");
    } });

    await withScene(browser, base, one, async (page, reader) => {
      const row = reader.locator('[data-role="collab.view.queue.item"]').last();
      await checkQueueRow(row, "@cedar");
      assert.equal(await row.locator('[data-id$=".text"]').textContent(), "Check the report totals before exporting the file.");
      await page.screenshot({ path: join(shots, `paper-kite-queue-one-${scheme}.png`) });
      await narrow(page);
      await checkQueueRow(row, "@cedar");
      await page.screenshot({ path: join(shots, `paper-kite-queue-one-narrow-${scheme}.png`) });
    }, scheme);

    await withScene(browser, base, member, async (page, reader) => {
      const steer = reader.getByRole("button", { name: "Steer @pebble's current turn" });
      assert.equal(await steer.locator("svg").innerHTML(), arrow);
      await page.screenshot({ path: join(shots, `paper-kite-queue-member-${scheme}.png`) });
    }, scheme);
  }

  // The Rust dock tests cover production of these two forms. Feed the same text over the live link.
  for (const expected of ["Steer: interrupt the turn and deliver this now. A running command stops.",
    "Steer: deliver this now. A running command stops for @bob."]) {
    const input = Buffer.from(recording.toString().replaceAll(steerText, expected));
    await withScene(browser, base, input, async (page, reader) => {
      const steer = reader.getByRole("button", { name: "Steer", exact: true }).last();
      await checkSteerTip(page, steer, expected);
      await steer.evaluate((button, text) => { button.dataset.tip = text; }, steerText);
      assert.equal(await openTip(page).textContent(), steerText, "the same open target can get a new description");
      await steer.evaluate(button => { delete button.dataset.tip; });
      assert.equal(await openTip(page).count(), 0, "removing the description dismisses the tip");
      await page.mouse.move(0, 0);
      await steer.evaluate((button, text) => { button.dataset.tip = text; }, expected);
      await checkSteerTip(page, steer, expected);
      await steer.evaluate(button => button.remove());
      assert.equal(await openTip(page).count(), 0, "removing the target dismisses the tip");
    });
  }

  const crowd = await readFile(join(corpus, "paper-kite-queued-crowd.tsp"));
  await withScene(browser, base, crowd, async (page, reader) => {
    await narrow(page);
    const row = reader.locator('[data-role="collab.view.queue.item"]').last();
    const steer = row.getByRole("button", { name: "Steer" });
    const edit = row.getByRole("button", { name: "Edit" });
    await steer.waitFor();
    const rowBox = await row.boundingBox();
    const edge = rowBox.x + rowBox.width;
    for (const button of [edit, steer]) {
      const box = await button.boundingBox();
      assert.ok(box.x + box.width <= edge, "an unusually long wait list cannot push either action past the row");
      await button.click({ trial: true });
    }
    const label = row.locator('[data-role="collab.view.queue.count"]');
    assert.ok(await label.evaluate(el => el.scrollWidth > el.clientWidth && getComputedStyle(el).textOverflow === "ellipsis"));
    assert.ok((await label.boundingBox()).width <= rowBox.width / 2, "the wait label uses at most half the row");
    assert.ok((await row.locator('[data-id$=".text"]').boundingBox()).width > 0, "the message keeps a visible prefix");
    await page.screenshot({ path: join(shots, "paper-kite-queue-long-wait-narrow.png") });
  });
  console.log("Chromium: queue order, reply preview, text alignment, buttons and 390 px ellipses checked");
}
