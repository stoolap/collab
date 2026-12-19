import assert from "node:assert/strict";
import { mkdir, readFile } from "node:fs/promises";
import { join } from "node:path";
import { withScene } from "./today-browser.mjs";

export async function verifyActivity(base, browser, corpus, shots) {
  await mkdir(shots, { recursive: true });
  const frames = Object.fromEntries(await Promise.all(["rest", "working", "live", "jobs", "panel", "open", "detail", "closed", "idle"].map(async name =>
    [name, await readFile(join(corpus, `paper-kite-stream-${name}.tsp`))])));
  for (const [scheme, width] of [["light", 1440], ["dark", 1440], ["light", 390], ["dark", 390]]) {
    const suffix = width === 390 ? `narrow-${scheme}` : scheme;
    let send;
    await withScene(browser, base, frames.rest, async (page, reader) => {
      if (width === 390) await page.setViewportSize({ width, height: 844 });
      const footer = reader.locator('[data-role="collab.view.stream.activity"]');
      const button = footer.locator(".cb-background-mark");
      const popup = reader.getByRole("group", { name: "Background jobs" });
      const dock = reader.locator(".cb-dock"), composer = reader.locator('[data-composer-part="composer"]');
      const geometry = async () => ({ dock: (await dock.boundingBox()).height, composer: await composer.boundingBox() });
      await composer.waitFor();
      const rest = await geometry();
      assert.equal(await footer.count(), 0);
      send(frames.working);
      await footer.locator('[data-role="collab.view.working"]').waitFor();
      await footer.locator('[data-role="collab.checks"]').waitFor();
      assert.deepEqual(await geometry(), rest, "starting work leaves the dock and composer in place");
      send(frames.live);
      await button.filter({ hasText: "1 background" }).waitFor();
      const live = await geometry();
      assert.deepEqual(live, rest, "one job leaves the dock and composer in place");
      console.log(`Chromium: ${width}px dock, idle → working + one job: ${rest.dock}px → ${live.dock}px`);
      // The footer lines up with the `Worked` tool row above it and keeps its 18 px spinner.
      const linesUp = async where => {
        const edges = await footer.evaluate(el => {
          const head = el.previousElementSibling.querySelector(".cb-tool-head"), box = head.getBoundingClientRect();
          const row = [head.querySelector("svg").getBoundingClientRect().left, box.right - parseFloat(getComputedStyle(head).paddingRight)];
          const spin = el.querySelector('[data-role="collab.spin"]');
          const last = el.lastElementChild.getBoundingClientRect(), type = el.querySelector('[data-role="collab.view.working"]');
          const label = type.querySelector('[data-role="collab.view.working.label"]');
          const sizes = selectors => selectors.map(selector => {
            const { fontSize, lineHeight } = getComputedStyle(el.querySelector(selector));
            return `${fontSize}/${lineHeight}`;
          });
          return { row, spin: spin.getBoundingClientRect().left, spinSize: spin.getBoundingClientRect().width,
            end: last.right, fits: label.clientWidth === label.scrollWidth,
            labels: sizes(['[data-role="collab.view.working.label"]', '[data-role="collab.view.working.sep"]', '[data-role="collab.checks"] .cb-text', '.cb-background-mark > span:last-child']),
            times: sizes(['[data-role="collab.view.working"] .cb-elapsed', '[data-role="collab.checks"] .cb-elapsed']) };
        });
        assert.ok(edges.fits, `the full working count fits ${where}`);
        assert.ok(Math.abs(edges.spin - edges.row[0]) <= 0.5, `the spinner starts at the stream rows' left edge ${where}: ${edges.spin} vs ${edges.row[0]}`);
        assert.ok(Math.abs(edges.end - edges.row[1]) <= 0.5, `the footer ends at the stream rows' right edge ${where}: ${edges.end} vs ${edges.row[1]}`);
        assert.equal(edges.spinSize, 18, `the spinner keeps its size ${where}`);
        assert.deepEqual(edges.labels, Array(4).fill(width === 390 ? "14px/20px" : "15px/22px"), `activity label type ${where}`);
        assert.deepEqual(edges.times, Array(2).fill(width === 390 ? "13px/18px" : "14px/22px"), `activity elapsed type ${where}`);
        console.log(`Chromium: the stream footer spans ${edges.row[0]}–${edges.row[1]} px ${where}`);
      };
      const inbox = reader.locator('[data-id="layer.inbox"]');
      if (width > 390) {
        send(frames.panel);
        await inbox.waitFor();
        await linesUp("with My messages open");
        await page.screenshot({ path: join(shots, `paper-kite-activity-panel-${suffix}.png`) });
      }
      send(frames.jobs);
      await button.filter({ hasText: "2 background" }).waitFor();
      await inbox.waitFor({ state: "detached" });
      await linesUp(`at ${width}px`);
      const checks = footer.locator('[data-role="collab.checks"]');
      assert.match(await checks.textContent(), /2 failed/);
      if (width === 1440) {
        assert.ok(await checks.locator('.cb-text').evaluate(el => el.scrollWidth <= el.clientWidth),
          "the full failed check label fits on desktop");
      }
      const checkBar = await checks.locator('.track').boundingBox();
      assert.ok(checkBar.width > 0 && checkBar.x + checkBar.width <= width, "check progress fits on the right");
      assert.ok(await footer.evaluate(el => el === el.parentElement.lastElementChild && el.parentElement.classList.contains("cb-main")),
        "the footer is the last stream row");
      assert.equal(await dock.locator('[data-role="collab.view.working"], [data-role="collab.checks"], [data-item="job"]').count(), 0);
      await page.screenshot({ path: join(shots, `paper-kite-activity-closed-${suffix}.png`) });
      assert.deepEqual(await geometry(), rest, "another job does not move the composer");
      assert.equal(await popup.count(), 0, "no popup opens by itself");
      assert.equal(await button.locator('i[data-state="failed"]').count(), 1);
      if (width > 390) {
        const rail = reader.locator(".cb-rail");
        await rail.getByRole("button", { name: "Expand toolbar" }).click();
        await rail.getByRole("button", { name: "Collapse toolbar" }).waitFor();
        await linesUp("with the rail open");
        await rail.getByRole("button", { name: "Collapse toolbar" }).click();
        await rail.getByRole("button", { name: "Expand toolbar" }).waitFor();
        await page.setViewportSize({ width: 1024, height: 900 });
        await linesUp("at 1024px");
        await page.setViewportSize({ width, height: 900 });
      }

      const stream = reader.locator(".cb-main-viewport"), jump = reader.getByRole("button", { name: "Jump to end" });
      const footerInView = () => footer.evaluate(el => {
        const box = el.getBoundingClientRect(), view = el.closest(".cb-main-viewport").getBoundingClientRect();
        return box.top >= view.top && box.bottom <= view.bottom;
      });
      assert.ok(await footerInView(), "the footer is in view at the end");
      const view = await stream.boundingBox();
      await page.mouse.move(view.x + view.width / 2, view.y + view.height / 2);
      await page.mouse.wheel(0, -2000);
      await jump.waitFor();
      assert.ok((await footer.boundingBox()).y >= (await stream.boundingBox()).y + (await stream.boundingBox()).height,
        "scrolling away takes the footer below the viewport");
      await reader.locator('.cb-member-capsule[data-member="pebble"][data-status="running"]').waitFor();
      if (width > 390) {
        await page.emulateMedia({ reducedMotion: "no-preference" });
        const logo = reader.locator(".cb-rail-brand i");
        assert.equal(await logo.evaluate(el => getComputedStyle(el).animationPlayState), "running", "the rail logo works while the footer is offscreen");
        await page.emulateMedia({ reducedMotion: "reduce" });
      }
      await page.screenshot({ path: join(shots, `paper-kite-activity-scrolled-${suffix}.png`) });
      await jump.click();
      await jump.waitFor({ state: "hidden" });
      assert.ok(await footerInView(), "Jump to end restores the footer");

      await button.hover();
      const failed = popup.getByRole("button", { name: /Audit the headers/ });
      await failed.waitFor();
      assert.match(await failed.textContent(), /12\/40 · 2 failed/);
      const popupBox = await popup.boundingBox(), buttonBox = await button.boundingBox();
      assert.ok(popupBox.y + popupBox.height < buttonBox.y, "the card opens above its mark");
      assert.ok(popupBox.x >= 0 && popupBox.x + popupBox.width <= width, "the popup stays within the window");
      await page.screenshot({ path: join(shots, `paper-kite-activity-open-${suffix}.png`) });
      await failed.click();
      await popup.getByText("Audit failed: missing header").waitFor();
      await page.keyboard.press("Escape");
      await popup.waitFor({ state: "hidden" });
      await button.filter({ hasText: "1 background" }).waitFor();
      send(frames.idle);
      await footer.waitFor({ state: "detached" });
      assert.deepEqual(await geometry(), rest, "going idle leaves the dock and composer in place");
      await page.screenshot({ path: join(shots, `paper-kite-activity-idle-${suffix}.png`) });
    }, scheme, 1, { onConnect(socket) { send = frame => socket.send(frame); }, onAction(action) {
      if (action.act === "background.open") send(action.value ? frames.open : frames.closed);
      if (action.act === "click" && action.id.endsWith(".pebble/audit")) send(frames.detail);
    } });
    console.log(`Chromium: stream activity and background popup (${suffix})`);
  }
}
