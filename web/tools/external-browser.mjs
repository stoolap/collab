import assert from "node:assert/strict";
import { mkdir, readFile } from "node:fs/promises";
import { join } from "node:path";
import { withScene } from "./today-browser.mjs";

const writer = "@kite (Paper Kite)";
const longPath = `/projects/trial-home/${"a-folder-with-a-long-name/".repeat(7)}green-fern`;

// A message from another project has a neutral folder mark, beside the face of the member with the same name.
export async function verifyExternal(base, browser, corpus, shots) {
  await mkdir(shots, { recursive: true });
  const load = name => readFile(join(corpus, `external-${name}.tsp`));
  const shot = (page, name) => page.screenshot({ path: join(shots, `external-${name}.png`) });
  for (const scheme of ["dark", "light"]) {
    await withScene(browser, base, await load("stream"), async (page, reader) => {
      await page.setViewportSize({ width: 1280, height: 800 });
      const row = reader.locator(".cb-message").filter({ hasText: writer }).first();
      await row.waitFor();
      assert.equal(await row.locator(".av-pixel").count(), 0);
      await shot(page, `stream-${scheme}`);
      await page.setViewportSize({ width: 390, height: 844 });
      await shot(page, `stream-phone-${scheme}`);
    }, scheme);
    await withScene(browser, base, await load("inbox"), async (page, reader) => {
      await page.setViewportSize({ width: 1280, height: 800 });
      const mark = name => reader.locator(".cb-inbox-item").filter({ has: page.getByText(name, { exact: true }) }).locator(".av-pixel-mark");
      await mark(writer).waitFor();
      const parts = await mark(writer).evaluate(el => {
        const box = node => node.getBoundingClientRect();
        const icon = box(el.querySelector("svg"));
        return { mark: box(el).width, icon: icon.width, left: icon.left - box(el).left, right: box(el).right - icon.right };
      });
      assert.equal(parts.mark, 28);
      assert.ok(parts.icon >= 14 && parts.icon <= 18 && Math.abs(parts.left - parts.right) <= 1, JSON.stringify(parts));
      assert.equal(await mark("@kite").locator(".av-pixel-grid").count(), 1);
      await shot(page, `inbox-${scheme}`);
    }, scheme);
    for (const name of ["card", "card-site", "card-long", "card-long-path"]) {
      const long = name.startsWith("card-long");
      const target = name === "card-long-path" ? longPath : "/projects/green-fern";
      let recording = await load(name === "card-long-path" ? "card-long" : name);
      if (name === "card-long-path") recording = Buffer.from(recording.toString().replaceAll("/projects/green-fern", longPath));
      await withScene(browser, base, recording, async (page, reader) => {
        const card = reader.locator(".cb-dock .cb-decision-card");
        const answers = name === "card-site" ? ["Deny", "Always allow", "Allow once"] : ["Deny", "Allow once"];
        const reachable = async (viewport, where) => {
          for (const answer of answers) {
            const button = card.locator(".cb-decision-actions .cb-button").filter({ hasText: answer });
            const box = await button.boundingBox();
            assert.ok(box.x >= 0 && box.y >= 0 && box.x + box.width <= viewport.width && box.y + box.height <= viewport.height, `${where} ${answer}: ${JSON.stringify(box)}`);
            await button.click({ trial: true });
          }
          await page.mouse.move(0, 0);
        };
        for (const [size, viewport] of [["", { width: 1280, height: 800 }], ["-phone", { width: 390, height: 844 }]]) {
          await page.setViewportSize(viewport);
          await card.waitFor();
          assert.deepEqual(await card.locator(".cb-decision-actions .cb-button").allTextContents(), answers);
          await reachable(viewport, `${name}${size}`);
          await shot(page, `${name}${size}-${scheme}`);
          const text = card.locator(".cb-decision-literal").last();
          if (name !== "card-site") {
            const folder = card.locator(".cb-decision-target");
            assert.equal(await folder.textContent(), target);
            assert.ok(!(await text.textContent()).includes(target));
            const [above, below] = [await folder.boundingBox(), await text.boundingBox()];
            assert.ok(above.y + above.height < below.y, `${name}${size}: ${JSON.stringify([above, below])}`);
            assert.ok(await folder.evaluate(el => el.scrollWidth <= el.clientWidth), `${name}${size}: the folder is wider than its box`);
          }
          if (!long) continue;
          // The whole text scrolls in the card, and the answers stay in view.
          const end = await text.evaluate(el => {
            let pane = el;
            while (pane && !(pane.scrollHeight > pane.clientHeight + 1 && /auto|scroll/.test(getComputedStyle(pane).overflowY))) pane = pane.parentElement;
            if (!pane) return "nothing scrolls";
            pane.scrollTop = pane.scrollHeight;
            const range = document.createRange();
            range.setStart(el.firstChild, el.textContent.length - 14);
            range.setEnd(el.firstChild, el.textContent.length);
            const [line, box] = [range.getBoundingClientRect(), pane.getBoundingClientRect()];
            return range.toString() === "The last line." && line.top >= box.top && line.bottom <= box.bottom + 1 ? "" : `${range} at ${line.bottom} of ${box.bottom}`;
          });
          assert.equal(end, "");
          await reachable(viewport, `${name}${size} at its end`);
          await shot(page, `${name}-end${size}-${scheme}`);
          await card.locator(".cb-decision-body").evaluate(el => { el.scrollTop = 0; });
        }
      }, scheme);
    }
    await withScene(browser, base, await load("sent"), async (page, reader) => {
      await page.setViewportSize({ width: 1280, height: 800 });
      const row = reader.getByText("posted #12 to the group of /projects/green-fern").first();
      await row.waitFor();
      await shot(page, `sent-${scheme}`);
      await row.click();
      await reader.getByText("Please check that the importer reads the columns by name.").waitFor();
      await shot(page, `sent-open-${scheme}`);
    }, scheme);
  }
}
