import assert from "node:assert/strict";
import { EventEmitter, once } from "node:events";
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
      const stream = reader.locator(".cb-main-viewport");
      const dock = reader.locator(".cb-dock"), composer = reader.locator('[data-composer-part="composer"]');
      const geometry = async () => ({ dock: (await dock.boundingBox()).height, composer: await composer.boundingBox() });
      const spaces = () => reader.evaluate(el => {
        // The dock has 1 px of room above the composer for a card's outline.
        const dock = el.querySelector(".cb-dock").getBoundingClientRect();
        const row = el.querySelector('.cb-main').lastElementChild;
        const box = row.getBoundingClientRect();
        return { above: box.top - row.previousElementSibling.getBoundingClientRect().bottom, below: dock.top - box.bottom };
      });
      await composer.waitFor();
      const rest = await geometry();
      assert.equal(await footer.count(), 0);
      assert.equal((await spaces()).below, 20, "the idle transcript keeps its original space above the composer");
      send(frames.working);
      await footer.locator('[data-role="collab.view.working"]').waitFor();
      await footer.locator('[data-role="collab.checks"]').waitFor();
      assert.deepEqual(await geometry(), rest, "starting work leaves the dock and composer in place");
      send(frames.live);
      const oneJob = footer.getByRole("button", { name: "1 background", exact: true });
      await oneJob.waitFor();
      const live = await geometry();
      assert.deepEqual(live, rest, "one job leaves the dock and composer in place");
      console.log(`Chromium: ${width}px dock, idle → working + one job: ${rest.dock}px → ${live.dock}px`);
      // The footer keeps the work run's inset when a step uses a smaller trail glyph.
      const linesUp = async where => {
        const edges = await footer.evaluate(el => {
          const head = el.previousElementSibling.querySelector(".cb-tool-head");
          const trail = head.matches('.cb-step-head[data-trail]') && head.closest('.cb-work-run');
          const box = (trail || head).getBoundingClientRect();
          const inset = parseFloat(getComputedStyle(head).getPropertyValue('--theme-space-4'));
          const row = trail ? [box.left + inset, box.right - inset]
            : [head.querySelector("svg").getBoundingClientRect().left, box.right - parseFloat(getComputedStyle(head).paddingRight)];
          const spin = el.querySelector('[data-role="collab.view.working.mark"] svg').getBoundingClientRect();
          const time = document.createRange();
          time.selectNodeContents(el.querySelector('[data-role="collab.checks"] .cb-elapsed'));
          const type = el.querySelector('[data-role="collab.view.working"]');
          const label = type.querySelector('[data-role="collab.view.working.label"]');
          const sizes = selectors => selectors.map(selector => {
            const { fontSize, lineHeight } = getComputedStyle(el.querySelector(selector));
            return `${fontSize}/${lineHeight}`;
          });
          const spans = [...el.children].map(child => [child.dataset.role, child.getBoundingClientRect().width, child.scrollWidth]);
          return { row, spin: spin.left, spinSize: spin.width,
            end: time.getBoundingClientRect().right, streamRight: el.getBoundingClientRect().right, fits: label.clientWidth === label.scrollWidth,
            label: [label.clientWidth, label.scrollWidth], spans,
            labels: sizes(['[data-role="collab.view.working.label"]', '[data-role="collab.checks"] .cb-text', '.cb-background-mark > span:last-child']),
            times: sizes(['[data-role="collab.view.working"] .cb-elapsed', '[data-role="collab.checks"] .cb-elapsed']) };
        });
        assert.ok(edges.fits, `the full working count fits ${where}: ${JSON.stringify(edges)}`);
        assert.ok(Math.abs(edges.spin - edges.row[0]) <= 0.5, `the spinner aligns with the work row inset ${where}: ${edges.spin} vs ${edges.row[0]}`);
        assert.ok(Math.abs(edges.end - edges.streamRight) <= 0.5, `the check timer ends at the transcript's right edge ${where}: ${edges.end} vs ${edges.streamRight}`);
        assert.equal(edges.spinSize, width === 390 ? 20 : 22, `the working mark keeps its size ${where}`);
        assert.deepEqual(edges.labels, Array(3).fill(width === 390 ? "14px/20px" : "15px/22px"), `activity label type ${where}`);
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
      const failedMark = footer.getByRole("button", { name: "2 background · 1 failed", exact: true });
      await failedMark.waitFor();
      await page.waitForFunction(el => el.scrollHeight - el.clientHeight - el.scrollTop <= 1, await stream.elementHandle());
      await inbox.waitFor({ state: "detached" });
      await linesUp(`at ${width}px`);
      const label = failedMark.locator(":scope > span:last-child");
      assert.ok(await label.evaluate(el => el.getBoundingClientRect().height <= parseFloat(getComputedStyle(el).lineHeight) + 0.5),
        `the combined background and failure count fits one line at ${width}px (${scheme})`);
      const segments = await failedMark.locator(".cb-member-task-bars").evaluate(bar => {
        const edge = bar.getBoundingClientRect();
        return [...bar.children].map(part => {
          const box = part.getBoundingClientRect();
          return [part.dataset.state, box.width >= 1 && box.left >= edge.left && box.right <= edge.right];
        });
      });
      assert.deepEqual(segments, ["done", "done", "active", "active", "failed"].map(state => [state, true]));
      const markSpace = () => button.evaluate(el => {
        const row = el.closest('[data-role="collab.view.stream.activity"]');
        const working = row.querySelector('[data-role="collab.view.working"]');
        const label = working.querySelector('[data-role="collab.view.working.label"]');
        const end = () => [...working.children].findLast(node => node.getClientRects().length).getBoundingClientRect().right;
        const checkParts = [...row.querySelectorAll('[data-role="collab.checks"], [data-role="collab.checks"] :is(.track, .cb-text, .cb-elapsed)')];
        const read = () => {
          const style = getComputedStyle(el);
          const icon = el.querySelector('svg');
          return { padding: [style.paddingInlineStart, style.paddingInlineEnd, style.paddingBlockStart, style.paddingBlockEnd],
            gap: el.getBoundingClientRect().left - end(), iconGap: icon.getBoundingClientRect().left - end(),
            checks: checkParts.map(node => node.getBoundingClientRect().toJSON()) };
        };
        const actual = read();
        if (innerWidth <= 480) return { actual };
        // Restore the old margin in the same frame, so the elapsed text cannot change between readings.
        el.style.marginInlineStart = 'calc(var(--theme-space-6) - var(--theme-space-12))';
        const before = read();
        el.style.removeProperty('margin-inline-start');
        const sep = working.querySelector('[data-role="collab.view.working.sep"]');
        label.hidden = sep.hidden = true;
        try { return { actual, before, elapsedGap: read().gap }; }
        finally {
          label.hidden = sep.hidden = false;
        }
      });
      const { actual, before, elapsedGap } = await markSpace();
      const pad = width > 480 ? "12px" : "4px";
      assert.deepEqual(actual.padding, [pad, pad, "4px", "4px"], `mark padding at ${width}px`);
      if (before) {
        assert.equal(actual.gap, 8, "fill starts 8 px after the working text");
        assert.equal(elapsedGap, 8, "fill starts 8 px after elapsed time when it is last");
        assert.ok(actual.iconGap <= 20, "the icon stays within 20 px of the text at rest");
        assert.deepEqual(actual.checks, before.checks, "right-hand check and progress geometry stays put");
        console.log(`Chromium: background mark fill gap ${before.gap}px → ${actual.gap}px (${scheme}); check and progress rects unchanged`);
      } else {
        await page.setViewportSize({ width: 360, height: 844 });
        const narrow = (await markSpace()).actual;
        assert.ok(narrow.gap >= 4, `the working count clears the fill at 360 px: ${narrow.gap}px`);
        await page.setViewportSize({ width, height: 844 });
      }
      assert.ok(await footer.evaluate(el => el.scrollWidth <= el.clientWidth), `whole activity line fits at ${width}px`);
      const checkSpaces = async at => {
        const measured = await spaces();
        assert.deepEqual(measured, { above: 20, below: at > 480 ? 32 : 20 }, `activity spacing at ${at}px (${scheme})`);
        console.log(`Chromium: ${at}px activity space above/below: ${measured.above}/${measured.below}px`);
      };
      const checkShortStream = async at => {
        const [before, after] = await footer.evaluate(row => {
          const previous = row.previousElementSibling;
          const earlier = Array.from(row.parentElement.children).slice(0, -2);
          const viewport = row.closest('.cb-main-viewport');
          const dock = row.closest('.cb-reader').querySelector(".cb-dock");
          const measure = () => {
            const box = row.getBoundingClientRect();
            const last = previous.getBoundingClientRect();
            return { above: box.top - last.bottom, below: dock.getBoundingClientRect().top - box.bottom,
              lastTop: last.top, scroll: viewport.scrollHeight - viewport.clientHeight };
          };
          const displays = earlier.map(el => el.style.display);
          const margin = row.style.marginBlockEnd;
          try {
            earlier.forEach(el => { el.style.display = 'none'; });
            row.style.marginBlockEnd = '0px';
            const before = measure();
            row.style.marginBlockEnd = margin;
            return [before, measure()];
          } finally {
            row.style.marginBlockEnd = margin;
            earlier.forEach((el, i) => { el.style.display = displays[i]; });
          }
        });
        const added = at > 480 ? 12 : 0;
        assert.equal(before.below, 20);
        assert.ok(after.above >= 20);
        assert.deepEqual(after, { above: before.above - added, below: 20 + added, lastTop: before.lastTop, scroll: 0 },
          `the short stream gives up only flexible space at ${at}px (${scheme})`);
        assert.equal(before.scroll, 0);
        console.log(`Chromium: ${at}px short stream above/below: ${before.above}/${before.below}px → ${after.above}/${after.below}px`);
      };
      await checkSpaces(width);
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
      if (width > 390) await footer.screenshot({ path: join(shots, `background-rest-${scheme}.png`) });
      assert.deepEqual(await geometry(), rest, "another job does not move the composer");
      assert.equal(await popup.count(), 0, "no popup opens by itself");
      if (width > 390) {
        const rail = reader.locator(".cb-rail");
        await rail.getByRole("button", { name: "Expand toolbar" }).click();
        await rail.getByRole("button", { name: "Collapse toolbar" }).waitFor();
        await linesUp("with the rail open");
        await rail.getByRole("button", { name: "Collapse toolbar" }).click();
        await rail.getByRole("button", { name: "Expand toolbar" }).waitFor();
        await page.setViewportSize({ width: 1024, height: 900 });
        await linesUp("at 1024px");
        await checkSpaces(1024);
        await page.screenshot({ path: join(shots, `paper-kite-activity-1024-${suffix}.png`) });
        await page.setViewportSize({ width, height: 900 });
      }

      const jump = reader.getByRole("button", { name: "Jump to end" });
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

      if (width === 390) {
        await page.keyboard.press("Tab");
        await button.focus();
        assert.ok(await button.evaluate(el => {
          const { outlineStyle, outlineWidth, outlineOffset } = getComputedStyle(el);
          const box = el.getBoundingClientRect(), view = el.closest('.cb-main-viewport').getBoundingClientRect();
          const edge = parseFloat(outlineWidth) + parseFloat(outlineOffset);
          return el.matches(':focus-visible') && outlineStyle === 'solid' && outlineWidth === '2px' && outlineOffset === '2px' &&
            box.left - edge >= view.left && box.right + edge <= view.right && box.top - edge >= view.top && box.bottom + edge <= view.bottom;
        }), `the narrow mark's focus ring fits inside the stream (${scheme})`);
        await page.screenshot({ path: join(shots, `paper-kite-activity-focus-${suffix}.png`) });
        await button.blur();
      }
      await button.hover();
      if (width === 390) {
        const [left, right] = await button.evaluate(el => {
          const box = el.getBoundingClientRect(), bar = el.querySelector('.cb-member-task-bars i').getBoundingClientRect();
          const label = el.lastElementChild.getBoundingClientRect();
          return [bar.left - box.left, box.right - label.right];
        });
        assert.ok(Math.min(left, right) >= 4 && Math.abs(left - right) <= 2,
          `the narrow hover fill has even side gaps (${scheme}): ${left}, ${right}`);
      }
      const failed = popup.getByRole("button", { name: /Audit the headers/ });
      await failed.waitFor();
      assert.match(await failed.textContent(), /12\/40 · 2 failed/);
      const rows = popup.locator('[data-role="collab.view.background.row"]');
      assert.equal(await rows.count(), 5);
      for (const label of ["Check export paths", "Count exported rows"]) {
        assert.equal(await rows.filter({ hasText: label }).getAttribute("data-status"), "passed");
      }
      await failedMark.waitFor();
      const popupBox = await popup.boundingBox(), buttonBox = await button.boundingBox();
      assert.ok(Math.abs(buttonBox.y - popupBox.y - popupBox.height - 8) <= 0.5, "the card opens 8 px above its mark");
      assert.ok(popupBox.x >= 0 && popupBox.x + popupBox.width <= width, "the popup stays within the window");
      const edge = await button.evaluate(el => {
        const anchor = el.getBoundingClientRect();
        const surface = el.closest('.cb-surface').getBoundingClientRect();
        const card = el.getRootNode().getElementById(el.getAttribute('aria-controls')).getBoundingClientRect();
        return Math.min(Math.max(surface.left + 8, anchor.left), surface.right - card.width - 8);
      });
      assert.ok(Math.abs(popupBox.x - edge) <= 0.5, "the card aligns to the capsule within the surface inset");
      const openGap = (await markSpace()).actual.gap;
      assert.ok(width > 480 ? openGap === 8 : openGap >= 4, "the open fill clears the working count");
      if (width > 390) await footer.screenshot({ path: join(shots, `background-hover-${scheme}.png`) });
      await page.screenshot({ path: join(shots, `paper-kite-activity-open-${suffix}.png`) });
      await failed.click();
      await popup.getByText("Audit failed: missing header").waitFor();
      await page.keyboard.press("Escape");
      await popup.waitFor({ state: "hidden" });
      await footer.getByRole("button", { name: "2 background", exact: true }).waitFor();
      await checkShortStream(width);
      if (width === 1440) {
        await page.setViewportSize({ width: 1024, height: 900 });
        await checkShortStream(1024);
        await page.setViewportSize({ width, height: 900 });
      }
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
  await verifyBackgroundFrames(base, browser, corpus, shots);
  await verifyBackgroundOwners(base, browser, corpus, shots);
  const before = await readFile(join(corpus, "paper-kite-stream-before-expiry.tsp"));
  const after = await readFile(join(corpus, "paper-kite-stream-after-expiry.tsp"));
  for (const scheme of ["light", "dark"]) {
    let socket;
    await withScene(browser, base, before, async (page, reader) => {
      const mark = reader.getByRole("button", { name: "1 failed", exact: true });
      await mark.waitFor();
      await page.screenshot({ path: join(shots, `background-expiry-before-${scheme}.png`) });
      socket.send(after);
      await mark.waitFor({ state: "detached" });
      await page.screenshot({ path: join(shots, `background-expiry-after-${scheme}.png`) });
    }, scheme, 1, { onConnect: connection => { socket = connection; } });
  }
}

async function verifyBackgroundOwners(base, browser, corpus, shots) {
  const frame = await readFile(join(corpus, "paper-kite-job-rows.tsp"));
  const narrow = await readFile(join(corpus, "paper-kite-job-rows-narrow.tsp"));
  for (const [scheme, width, forcedColors] of [["light", 1440], ["dark", 1440], ["light", 390], ["dark", 390], ["light", 1440, "active"]]) {
    const where = `${width}-${forcedColors ? "forced" : scheme}`;
    let jobStart;
    await withScene(browser, base, frame, async (page, reader) => {
      if (forcedColors) await page.emulateMedia({ forcedColors });
      if (width === 390) await page.setViewportSize({ width, height: 844 });
      await reader.locator(".cb-background-mark").click();
      const popup = reader.getByRole("group", { name: "Background jobs" });
      const rows = popup.locator('[data-role="collab.view.background.row"]');
      await rows.nth(3).waitFor();
      const box = await popup.boundingBox();
      assert.equal(box.width, Math.min(480, width - 16), `the jobs card is 480 px wide where the page allows (${where})`);
      assert.ok(box.x >= 0 && box.x + box.width <= width, `the jobs card stays in the window (${where})`);
      // One read for each row: its member's name, whether that name is cut, and where its job starts.
      const read = () => rows.evaluateAll(rows => rows.map(row => {
        const owner = row.querySelector('[data-role="collab.view.background.owner"]'), job = owner.nextElementSibling;
        return { owner: owner.textContent, cut: owner.scrollWidth > owner.clientWidth, x: job.getBoundingClientRect().x,
          room: job.clientWidth, fits: row.scrollWidth <= row.clientWidth };
      }));
      const seen = await read();
      assert.deepEqual(seen.map(({ owner, cut, fits }) => [owner, cut, fits]),
        ["moss", "moss", "strawberry", "strawberry"].map(owner => [owner, false, true]), where);
      assert.equal(new Set(seen.map(row => row.x)).size, 1, `each job starts at the same place (${where}): ${JSON.stringify(seen)}`);
      // The avatar gives the name to a screen reader, so the text after it does not repeat it.
      const spoken = (await rows.nth(2).ariaSnapshot()).split("\n")[0];
      assert.equal(spoken, '- button "strawberry Audit the headers":', `the row's accessible name has the member once (${where})`);
      const styles = await rows.first().evaluate(row => {
        const capsule = row.getRootNode().querySelector(".cb-member-capsule .cb-member-name");
        const owner = row.querySelector('[data-role="collab.view.background.owner"]');
        return [capsule, owner].map(el => getComputedStyle(el).fontWeight);
      });
      assert.equal(styles[0], styles[1], `the name has the member bar's weight (${where})`);
      console.log(`Chromium: background rows (${where}): job at ${seen[0].x - box.x}px, ${Math.min(...seen.map(row => row.room))}px for the shortest`);
      await page.screenshot({ path: join(shots, `paper-kite-job-rows-${where}.png`) });
      jobStart = seen[0].x;
    }, scheme);
    // Eleven narrow letters fit the column, but a name of more than ten is cut all the same.
    await withScene(browser, base, narrow, async (page, reader) => {
      if (forcedColors) await page.emulateMedia({ forcedColors });
      if (width === 390) await page.setViewportSize({ width, height: 844 });
      await reader.locator(".cb-background-mark").click();
      const row = reader.locator('.cb-background-pop [data-role="collab.view.background.row"]').first();
      await row.waitFor();
      const owner = row.locator('[data-role="collab.view.background.owner"]');
      assert.equal(await owner.textContent(), "illiillii…", where);
      assert.equal(await owner.evaluate(el => el.nextElementSibling.getBoundingClientRect().x), jobStart, `a longer name moves no job (${where})`);
      assert.match(await row.getAttribute("title"), / · @illiilliill · /, `the title keeps the whole name (${where})`);
      assert.match(await row.ariaSnapshot(), /^- button "illiilliill /, `a screen reader gets the whole name (${where})`);
      await page.screenshot({ path: join(shots, `paper-kite-job-rows-narrow-${where}.png`) });
    }, scheme);
  }
}

async function verifyBackgroundFrames(base, browser, corpus, shots) {
  const names = ["running", "failed", "passed", "ci"];
  for (const name of names) {
    const frame = await readFile(join(corpus, `paper-kite-job-${name}.tsp`));
    for (const [theme, width] of [["light", 1440], ["dark", 1440], ["dark", 390]]) {
      const actions = [];
      const events = new EventEmitter();
      await withScene(browser, base, frame, async (page, reader) => {
        if (width === 390) await page.setViewportSize({ width, height: 844 });
        const mark = reader.locator(".cb-background-mark");
        if (name === "running" && width === 1440) {
          assert.equal(await mark.textContent(), "2 background");
          await mark.hover();
          await page.screenshot({ path: join(shots, `paper-kite-background-hover-${theme}.png`) });
        }
        await mark.click();
        const popup = reader.getByRole("group", { name: "Background jobs" });
        const head = popup.locator(".cb-background-head");
        const body = popup.getByRole("region", { name: "Job output" });
        await head.waitFor();
        assert.equal(await head.locator(".cb-background-label").getAttribute("title"), "/logs/check.log");
        const command = popup.locator(".cb-background-command");
        assert.match(await command.getAttribute("title"), /--features report,export,verify,fixture$/);
        assert.ok(await command.evaluate(el => Math.abs(el.getBoundingClientRect().height - 2 * parseFloat(getComputedStyle(el).lineHeight)) < 1),
          "the long command keeps two visible lines even when the log scrolls");
        const back = head.getByRole("button", { name: "Back to jobs" });
        assert.deepEqual(await back.evaluate(el => {
          const style = getComputedStyle(el);
          return [style.borderTopWidth, style.backgroundColor];
        }), ["0px", "rgba(0, 0, 0, 0)"], "icon actions have no resting border or fill");
        assert.ok(await head.evaluate(el => el.scrollWidth <= el.clientWidth), "the head fits on one line");
        const box = await popup.boundingBox();
        assert.ok(box.x >= 0 && box.x + box.width <= width && box.y >= 16, "the popup stays within the viewport");
        const stop = head.getByRole("button", { name: "Stop job" });
        assert.equal(await stop.count(), name === "running" || name === "ci" ? 1 : 0);
        assert.equal(await head.getByText("exit 3", { exact: true }).count(), name === "failed" ? 1 : 0);
        const atEnd = () => body.evaluate(el => el.scrollHeight - el.scrollTop - el.clientHeight < 2);
        if (name === "ci") {
          await body.evaluate(el => { el.scrollTop = el.scrollHeight; });
          await body.getByText(/Build job 40/).waitFor();
        } else {
          assert.match(await body.textContent(), /Step 100: checked/);
        }
        assert.ok(await atEnd(), "the final output is visible");
        const y = (await head.boundingBox()).y;
        await page.screenshot({ path: join(shots, `paper-kite-job-${name}-${width}-${theme}.png`) });
        await body.evaluate(el => { el.scrollTop = 0; });
        assert.equal((await head.boundingBox()).y, y, "the head stays put while the output scrolls");
        if (name === "running") await stop.press("Enter");
        await Promise.all([
          once(events, "background.back", { signal: AbortSignal.timeout(5000) }),
          back.click(),
        ]);
        assert.deepEqual(actions.filter(act => act !== "background.open"), name === "running" ? ["background.stop", "background.back"] : ["background.back"]);
      }, theme, 1, { onAction(event) { actions.push(event.act); events.emit(event.act); } });
    }
  }
  console.log("Chromium: actual Rust background details fit, scroll and emit actions in both themes and at 390px");
}
