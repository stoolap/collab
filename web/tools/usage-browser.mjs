import assert from "node:assert/strict";
import { mkdir, readFile } from "node:fs/promises";
import { join } from "node:path";
import { withScene } from "./today-browser.mjs";

export async function verifyContextLegend(base, browser, corpus, shots) {
  await mkdir(shots, { recursive: true });
  const [initial, ...updates] = await Promise.all(["all", "one", "two", "last", "reset"].map(scene => readFile(join(corpus, `paper-kite-usage-${scene}.tsp`))));
  for (const scheme of ["light", "dark"]) {
    const clicks = [];
    await withScene(browser, base, initial, async (page, reader) => {
      const panel = reader.locator('[data-id="layer.spend"]');
      const legend = panel.getByRole("group", { name: "Members in the chart" });
      const chips = legend.getByRole("button");
      const cedar = chips.filter({ hasText: "@cedar" });
      const finch = chips.filter({ hasText: "@finch" });
      const chart = reader.locator('[data-role="collab.context-chart"]');
      const passive = chart.locator(".lg");
      const paths = chart.locator(".st");
      const summary = chart.locator(".sum");
      const strokeColors = () => paths.evaluateAll(nodes => nodes.map(node => getComputedStyle(node).stroke));
      const dotColors = () => chips.evaluateAll(nodes => nodes.map(node => getComputedStyle(node, "::before").backgroundColor));
      const measure = async () => (await legend.boundingBox()).height;
      const drawn = async (count) => {
        await paths.nth(count - 1).waitFor({ state: "attached" });
        await paths.nth(count).waitFor({ state: "detached" });
        assert.equal(await paths.count(), count);
        assert.equal(await chips.count(), 10);
        assert.ok((await summary.textContent()).startsWith(`${count} ${count === 1 ? "member" : "members"} ·`));
      };

      await legend.scrollIntoViewIfNeeded();
      await page.evaluate(() => document.fonts.ready);
      assert.equal(await panel.getByRole("button", { name: "Members", exact: true }).count(), 0);
      assert.equal(await panel.getByRole("checkbox").count(), 0);
      assert.ok(!(await passive.isVisible()), "only the interactive legend is visible");
      assert.equal(await cedar.getAttribute("title"), "Show only @cedar");
      assert.equal(await cedar.getAttribute("aria-pressed"), "false");
      const colors = await dotColors();
      const height = await measure();
      await drawn(10);
      assert.equal(new Set(colors).size, 10);
      assert.deepEqual(await strokeColors(), colors);
      await page.screenshot({ path: join(shots, `usage-all-${scheme}.png`) });

      await cedar.click();
      await drawn(1);
      assert.deepEqual(await strokeColors(), [colors[0]]);
      assert.equal(await cedar.getAttribute("aria-pressed"), "true");
      assert.equal(await cedar.getAttribute("title"), "Remove @cedar");
      assert.equal(await finch.getAttribute("title"), "Add @finch");
      assert.match(await summary.textContent(), /a merge compacts/);
      const firstPoint = chart.locator(".ov .col").first();
      assert.match(await firstPoint.getAttribute("title"), /^@cedar .* K$/);
      assert.doesNotMatch(await firstPoint.getAttribute("title"), /@finch/);
      const chipStyle = () => finch.evaluate(node => [getComputedStyle(node).backgroundColor, getComputedStyle(node, "::before").backgroundColor]);
      const resting = await chipStyle();
      assert.equal(resting[0], "rgba(0, 0, 0, 0)");
      assert.match(resting[1], /\/ 0\.45\)$/);
      assert.notEqual(await finch.evaluate(node => getComputedStyle(node).color), await cedar.evaluate(node => getComputedStyle(node).color));
      await finch.hover();
      assert.notEqual((await chipStyle())[0], resting[0], "unpicked chips have a hover fill too");

      await cedar.focus();
      await page.keyboard.press("Tab");
      assert.ok(await finch.evaluate(node => node.matches(":focus-visible") && getComputedStyle(node).outlineStyle === "solid"));
      await page.keyboard.press("Enter");
      await drawn(2);
      assert.deepEqual(await strokeColors(), colors.slice(0, 2));
      assert.deepEqual((await dotColors()).slice(0, 2), colors.slice(0, 2));
      assert.equal(await measure(), height);
      assert.match(await summary.textContent(), /a merge compacts/);
      await page.mouse.move(0, 0);
      await page.screenshot({ path: join(shots, `usage-picked-${scheme}.png`) });

      await cedar.click();
      await drawn(1);
      assert.deepEqual(await strokeColors(), [colors[1]]);
      assert.match(await firstPoint.getAttribute("title"), /^@finch .* K$/);
      assert.doesNotMatch(await firstPoint.getAttribute("title"), /@cedar/);
      await finch.click();
      await drawn(10);
      assert.deepEqual(await strokeColors(), colors);
      assert.deepEqual(await dotColors(), colors);
      assert.equal(await measure(), height);
      assert.equal(await finch.getAttribute("title"), "Show only @finch");

      await page.setViewportSize({ width: 390, height: 844 });
      await legend.scrollIntoViewIfNeeded();
      const narrow = await legend.evaluate(node => {
        const box = node.getBoundingClientRect();
        const chips = [...node.children].map(chip => chip.getBoundingClientRect());
        return { wrapped: new Set(chips.map(chip => chip.top)).size > 1, fits: box.right <= 390 && chips.every(chip => chip.right <= box.right),
          scrolls: node.scrollWidth > node.clientWidth };
      });
      assert.deepEqual(narrow, { wrapped: true, fits: true, scrolls: false });
      await page.screenshot({ path: join(shots, `usage-narrow-${scheme}.png`) });

      // Recordings without an interactive legend still show the chart's passive legend.
      await legend.evaluate(node => node.remove());
      await passive.waitFor();
      const size = await passive.locator(".t").first().evaluate(node => {
        const s = getComputedStyle(node);
        return [s.fontSize, s.lineHeight, s.fontWeight];
      });
      assert.deepEqual(size, ["13px", "18px", "400"]);
      assert.deepEqual(clicks, [0, 1, 0, 1].map(i => [`layer.spend.context-legend.${i}`, "click"]));
    }, scheme, 1, { onAction({ id, act }, socket) {
      socket.send(updates[clicks.length]);
      clicks.push([id, act]);
    } });
  }
  console.log("Chromium: Usage legend filters, colors, keyboard focus and 390 px wrapping checked");
}
