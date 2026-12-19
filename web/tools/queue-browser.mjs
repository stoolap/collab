import assert from "node:assert/strict";
import { EventEmitter, once } from "node:events";
import { mkdir, readFile } from "node:fs/promises";
import { join } from "node:path";
import { withScene } from "./today-browser.mjs";

async function narrow(page) {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.evaluate(async () => {
    await document.fonts.ready;
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  });
}

export async function verifyQueue(base, browser, corpus, shots) {
  await mkdir(shots, { recursive: true });
  const recording = await readFile(join(corpus, "paper-kite-queued.tsp"));
  const member = await readFile(join(corpus, "paper-kite-queued-member.tsp"));
  let wheel;
  for (const scheme of ["light", "dark"]) {
    const actions = [], input = new EventEmitter();
    await withScene(browser, base, recording, async (page, reader) => {
      const rows = reader.locator('[data-role="collab.view.queue.item"]');
      const older = rows.first(), latest = rows.last();
      await latest.waitFor();
      assert.equal(await rows.count(), 2);
      const edit = older.getByRole("button", { name: "Edit" });
      const steer = latest.getByRole("button", { name: "Steer" });
      assert.equal(await edit.getAttribute("title"), "Edit: take it back to the composer");
      assert.equal(await latest.getByRole("button", { name: "Edit" }).getAttribute("title"), "Edit: take it back to the composer (Alt+Up)");
      assert.match(await steer.getAttribute("title"), /^Steer: .+running command/i);
      const paths = [older.locator(".cb-icon svg"), edit.locator("svg"), steer.locator("svg")];
      const glyphs = await Promise.all(paths.map(icon => icon.innerHTML()));
      assert.ok(glyphs.every(Boolean) && new Set(glyphs).size === 3, "clock, pencil and steering wheel are distinct drawings");
      wheel = glyphs[2];

      await page.screenshot({ path: join(shots, `paper-kite-queue-${scheme}.png`) });
      await narrow(page);
      const boxes = await older.evaluate(row => [...row.children].map(element => {
        const { top, right, height, width } = element.getBoundingClientRect();
        const { clientWidth, scrollWidth } = element;
        return { center: top + height / 2, right, height, width, clientWidth, scrollWidth };
      }));
      assert.equal(boxes.length, 5, "clock, text, wait label, Edit, Steer");
      assert.ok(boxes[1].scrollWidth > boxes[1].clientWidth, "long message truncates");
      assert.equal(boxes[2].scrollWidth, boxes[2].clientWidth, `wait label is whole: ${JSON.stringify(boxes)}`);
      assert.ok(boxes[4].right <= 390 && Math.abs(boxes[4].center - boxes[3].center) <= 1);
      assert.deepEqual(boxes.slice(3).map(({ width, height }) => [width, height]), [[24, 24], [24, 24]]);
      const icon = await steer.locator("svg").boundingBox();
      assert.deepEqual([icon.width, icon.height], [16, 16]);
      await page.screenshot({ path: join(shots, `paper-kite-queue-narrow-${scheme}.png`) });

      await edit.focus();
      await page.keyboard.press("Enter");
      await steer.click();
      await reader.locator('[data-id="dock.line.ed"]').click();
      const shortcut = once(input, "alt-up", { signal: AbortSignal.timeout(5000) });
      await page.keyboard.press("Alt+ArrowUp");
      await shortcut;
      assert.deepEqual(actions, [["dock.queue.q1.edit", "click"], ["dock.queue.q2.steer", "click"]]);
    }, scheme, 1, { onAction: ({ id, act }) => actions.push([id, act]), onInput: key => {
      if (key === "\x1b[1;3A") input.emit("alt-up");
    } });

    await withScene(browser, base, member, async (page, reader) => {
      const steer = reader.getByRole("button", { name: "Steer @pebble's current turn" });
      assert.equal(await steer.locator("svg").innerHTML(), wheel);
      await page.screenshot({ path: join(shots, `paper-kite-queue-member-${scheme}.png`) });
    }, scheme);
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
    assert.ok((await row.locator('.cb-text').first().boundingBox()).width > 0, "the message keeps a visible prefix");
    await page.screenshot({ path: join(shots, "paper-kite-queue-long-wait-narrow.png") });
  });
  console.log("Chromium: queued controls, shortcuts and 390 px layout checked");
}
