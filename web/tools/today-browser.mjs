import assert from "node:assert/strict";
import { mkdir, readFile } from "node:fs/promises";
import { join } from "node:path";
import { DashboardSpeed02Icon, MessagesSquareIcon, PanelLeftCloseIcon, PanelLeftOpenIcon, TapeMeasureIcon } from "@hugeicons/core-free-icons";
import { choiceRing } from "./theme-browser.mjs";

const desktop = { width: 1440, height: 900 };
const segment = (root, key) => root.locator(`[data-id="dock.line.bar.extras.${key}"]`);

export async function captureToday(base, browser, corpus, shots, mode) {
  await mkdir(shots, { recursive: true });
  if (mode === "--panels") return capturePanels(base, browser, corpus, shots);
  if (mode === "--avatars") return captureAvatars(base, browser, corpus, shots);
  if (mode === "--poll") return capturePoll(base, browser, corpus, shots);
  if (mode === "--stream-filter") return captureStreamFilter(base, browser, corpus, shots);
  if (mode === "--member-bar") {
    await captureStreamFilter(base, browser, corpus, shots);
    return captureMemberBar(base, browser, corpus, shots);
  }
  const withRail = mode === "--rail";
  const recording = await readFile(join(corpus, "paper-kite-live.tsp"));
  await withScene(browser, base, recording, async (page, reader) => {
    // Leave room for the permission header and decision band as well as the full sample stream.
    await page.setViewportSize({ ...desktop, height: 924 });
    const rail = reader.locator(".cb-rail");
    const composer = reader.locator('[data-composer-part="composer"]');
    for (const scheme of ["light", "dark"]) {
      await page.emulateMedia({ colorScheme: scheme });
      await reader.and(page.locator(`[data-theme="${scheme}"]`)).waitFor();
      await settle(page);
      const transcript = reader.locator(".cb-main-viewport");
      for (const text of ["Keep the queue comparison separate from deployment.", "I’ll compare the saved report", "The saved report is byte-for-byte unchanged.",
        "I’ll compare the two saved batches"]) {
        await fullyShown(transcript.locator(".cb-message .cb-md").filter({ hasText: text }), text);
      }
      await fullyShown(transcript.locator(".cb-work-head").filter({ hasText: /Work(?:ed|ing)/ }), "work notice group");
      await fullyShown(reader.locator('[data-role="collab.view.working.label"]').filter({ hasText: /1 working.*waits for you/ }), "member activity");
      await fullyShown(reader.locator('.cb-member-capsule[data-member="pebble"][data-status="running"], [data-id="dock.tray.pebble"][data-status="running"]'),
        "working member");
      await fullyShown(reader.locator(".cb-dock .cb-decision-card").filter({ hasText: "fixture-check demo/fixtures/queue.json" }), "permission card");
      await fullyShown(reader.locator('[data-id="dock.line.ed"]'), "composer");
      const chrome = await composer.evaluate(el => {
        const style = getComputedStyle(el);
        return { shadow: style.boxShadow, border: style.borderWidth };
      });
      assert.equal(chrome.border, "1px", "the composer keeps its border");
      assert.notEqual(chrome.shadow, "none", "the composer has depth in both themes");
      assert.equal(chrome.shadow.includes("inset"), scheme === "dark", "only the dark composer uses an inset highlight");
      if (withRail) await railWidth(rail, 48);
      for (const chip of ["folder", "unread", "head", "crew"]) {
        await fullyShown(segment(withRail ? rail : reader, chip), `${chip} chip`);
      }
      const input = reader.locator("textarea.cb-ime");
      if (!withRail) await input.blur();
      if (withRail) await sameDoorInk(rail, `in the closed ${scheme} rail`);
      await capture(page, shots, `paper-kite-today-${scheme}`);
      if (withRail) await captureRailJoin(page, reader, rail, shots, `rail-${scheme}`);
      else {
        const rest = await composer.boundingBox();
        assert.deepEqual([rest.width, rest.height], [768, 91], `empty desktop composer in ${scheme}`);
        await composer.locator(".cb-editor").click();
        await reader.locator("textarea.cb-ime:focus").waitFor({ state: "attached" });
        assert.deepEqual(await composer.boundingBox(), rest, "focus does not move or resize the composer");
        await capture(page, shots, `paper-kite-composer-focused-${scheme}`);
        await input.blur();
      }
    }
    if (!withRail) {
      const dimensions = await composer.evaluate(el => {
        const draft = el.querySelector(".cb-ed-text");
        const scroll = el.querySelector(".cb-ed-scroll");
        const action = el.querySelector('[data-role="collab.view.composer.send"], [data-role="collab.view.composer.stop"]');
        const box = node => node.getBoundingClientRect();
        return [1, 2, 3, 8, 9].map(count => {
          const lines = draft.appendChild(document.createTextNode(Array(count).fill("Draft line").join("\n")));
          const size = [box(el).height, box(action).top - box(scroll).bottom, box(action).height];
          lines.remove();
          return size;
        });
      });
      assert.deepEqual(dimensions, [[91, 6, 36], [115, 6, 36], [139, 6, 36], [259, 6, 36], [259, 6, 36]],
        "the composer fits its draft up to eight lines without moving the action row's gap or button height");
      for (const [name, viewport, height] of [["narrow", { width: 390, height: 844 }, 91], ["short", { ...desktop, height: 480 }, 87]]) {
        await page.setViewportSize(viewport);
        await settle(page);
        const box = await composer.boundingBox();
        assert.ok(box.width <= Math.min(viewport.width, 720) && box.height === height, `compact ${name} composer: ${JSON.stringify(box)}`);
        // The stream's last row, and the scroll button once the reader scrolls up, stay above the dock.
        const clear = () => reader.locator(".cb-main-viewport").evaluate(view => {
          const top = view.getRootNode().querySelector(".cb-dock").getBoundingClientRect().top;
          const jump = view.getRootNode().querySelector(".cb-main-jump:not([hidden])")?.getBoundingClientRect();
          return [view.querySelector(".cb-main > :last-child").getBoundingClientRect().bottom <= top + 2, jump ? jump.bottom <= top : null];
        });
        assert.deepEqual(await clear(), [true, null], `compact ${name} stream end`);
        const stream = await reader.locator(".cb-main-viewport").boundingBox();
        // Above the dock, which covers the middle of a 480 px high window.
        await page.mouse.move(stream.x + stream.width / 2, stream.y + 40);
        await page.mouse.wheel(0, -2000);
        await reader.locator(".cb-main-jump:not([hidden])").waitFor();
        assert.deepEqual((await clear())[1], true, `compact ${name} scroll button`);
        await page.mouse.wheel(0, 4000);
        await reader.locator(".cb-main-jump").waitFor({ state: "hidden" });
        await capture(page, shots, `paper-kite-composer-${name}`);
      }
      return;
    }
    await page.emulateMedia({ colorScheme: "light" });
    await reader.and(page.locator('[data-theme="light"]')).waitFor();
    const brand = rail.locator(".cb-rail-brand");
    const expand = brand.getByRole("button", { name: "Expand toolbar" });
    const closedTip = expand.getByRole("tooltip");
    const logoOpacity = () => brand.locator("i").evaluate(el => getComputedStyle(el).opacity);
    const iconOpacity = () => expand.locator(".ico").evaluate(el => getComputedStyle(el).opacity);
    await checkRailIcons(rail);
    assert.equal(await segment(rail, "unread").locator(".cb-rail-count").count(), 0);
    for (const scheme of ["dark", "light"]) {
      await page.emulateMedia({ colorScheme: scheme });
      await reader.and(page.locator(`[data-theme="${scheme}"]`)).waitFor();
      assert.equal(await logoOpacity(), "1");
      assert.equal(await iconOpacity(), "0");
      assert.equal(await brand.locator(".cb-rail-brand-version").isVisible(), false);
      await capture(page, shots, `paper-kite-rail-closed-${scheme}`);
      await expand.hover();
      await fullyShown(closedTip, "the expand tooltip appears over the closed logo");
      assert.equal(await closedTip.textContent(), "Expand toolbar");
      const tipBox = await closedTip.boundingBox();
      const barBox = await reader.locator(".cb-member-bar").boundingBox();
      assert.ok(tipBox.y >= barBox.y + barBox.height, "the member bar must not cover the expand tooltip");
      assert.equal(await logoOpacity(), "0");
      assert.equal(await iconOpacity(), "1");
      await capture(page, shots, `paper-kite-rail-brand-hover-${scheme}`);
      await page.mouse.move(380, 60);
    }
    assert.equal(await brand.locator(".cb-rail-brand-line").isVisible(), false);
    await expand.focus();
    await page.keyboard.press("Tab");
    assert.equal(await closedTip.isVisible(), false);
    await page.keyboard.press("Shift+Tab");
    await fullyShown(closedTip, "keyboard focus shows the closed logo tooltip");
    await capture(page, shots, "paper-kite-rail-brand-tooltip");
    await page.waitForTimeout(1200);
    assert.equal(await rail.getAttribute("data-peek"), null, "keyboard focus opens no peek");
    await page.keyboard.press("Enter");
    await railWidth(rail, 232);
    await rail.locator(".cb-rail-brand").getByRole("button", { name: "Collapse toolbar" }).press("Space");
    await railWidth(rail, 48);
    await expand.blur();
    await checkPeek(page, reader, shots);
    const folder = segment(rail, "folder");
    const folderIcon = () => folder.locator(".ico").evaluate(icon => icon.innerHTML);
    const folderClosed = await folderIcon();
    // The opening, stopped at a tenth and at half its time (the easing does most of the move early): the rail grows,
    // the words fade in, and the conversation and the dock slide along.
    await page.emulateMedia({ reducedMotion: "no-preference" });
    await rail.getByRole("button", { name: "Expand toolbar" }).click();
    await page.mouse.move(380, 12);
    let half;
    for (const [part, name] of [[10, "start"], [2, "middle"]]) {
      half = await railAt(reader, part);
      assert.ok(half.count >= 3 && half.box === 232 && half.rail > 48 && half.rail < 232,
        `the rail's clip, the conversation and the dock must animate open, with no width to lay out: ${JSON.stringify(half)}`);
      await page.screenshot({ path: join(shots, `paper-kite-rail-opening-${name}.png`) });
    }
    // A second press mid-way turns back from where the rail is.
    await rail.getByRole("button", { name: "Collapse toolbar" }).focus();
    await page.keyboard.press("Enter");
    const back = await rail.evaluate(el => el.getAnimations().map(motion => 232 - parseFloat(/inset\(\S+ ([\d.]+)px/.exec(motion.effect.getKeyframes()[0].clipPath)[1])));
    assert.equal(back.length, 1);
    assert.ok(Math.abs(back[0] - half.rail) < 1, `the closing must start at ${half.rail} px, not ${back[0]} px`);
    await railWidth(rail, 48);
    await page.emulateMedia({ reducedMotion: "reduce" });
    await rail.getByRole("button", { name: "Expand toolbar" }).click();
    assert.deepEqual(await reader.evaluate(el => Array.from(el.querySelectorAll(".cb-rail, .cb-main-area, .cb-dock"), part => part.getAnimations().length)), [0, 0, 0],
      "reduced motion opens the rail at once");
    await railWidth(rail, 232);
    await page.mouse.move(380, 12);
    await checkRailBrand(rail, "paper-kite");
    await checkRailOrder(rail, "paper-kite");
    await checkRailIcons(rail);
    await sameDoorInk(rail, "in the open light rail");
    await capture(page, shots, "paper-kite-rail-expanded");
    const expandedDoor = await checkRailEdge(rail, 0);
    await page.emulateMedia({ colorScheme: "dark" });
    await reader.and(page.locator('[data-theme="dark"]')).waitFor();
    await checkRailBrand(rail, "paper-kite");
    await sameDoorInk(rail, "in the open dark rail");
    await capture(page, shots, "paper-kite-rail-expanded-dark");
    await page.emulateMedia({ colorScheme: "light" });
    await reader.and(page.locator('[data-theme="light"]')).waitFor();

    await page.emulateMedia({ reducedMotion: "no-preference" });
    assert.equal(await folderIcon(), folderClosed, "the closed tree keeps its icon in the expanded rail");
    await folder.click();
    const files = reader.locator(".cb-file-sheet[data-beside]");
    await files.waitFor();
    const folderOpen = await files.locator(".cb-file-card .cb-ov-ic > svg").evaluate(icon => icon.innerHTML);
    assert.notEqual(folderOpen, folderClosed);
    assert.equal(await folderIcon(), folderOpen, "the rail and the listed root use the open icon");
    const dividerTiming = await rail.evaluate(el => {
      const ends = el.getAnimations({ subtree: true }).filter(motion => motion.transitionProperty === "transform");
      return { actual: ends.map(end => end.effect.getTiming().duration),
        expected: 1000 * parseFloat(getComputedStyle(el).getPropertyValue("--theme-motion-sheet-slide")) };
    });
    assert.deepEqual(dividerTiming.actual, [dividerTiming.expected, dividerTiming.expected], "both ends use the sheet slide duration");
    await page.emulateMedia({ reducedMotion: "reduce" });
    await files.locator(".cb-file-card").evaluate(el => Promise.all(el.getAnimations().map(motion => motion.finished)));
    await fullyShown(files.locator('.cb-file-row[title="fixtures"]'), "project folder row");
    const railBox = await rail.boundingBox(), fileBox = await files.locator(".cb-file-card").boundingBox();
    assert.ok(fileBox.x >= railBox.x + railBox.width - 1, "file tree must sit beside the rail");
    assert.deepEqual(await checkRailEdge(rail, 12), expandedDoor, "opening the tree leaves the door in place");
    await page.mouse.move(380, 12);
    await capture(page, shots, "paper-kite-rail-files");
    await page.emulateMedia({ colorScheme: "dark" });
    await reader.and(page.locator('[data-theme="dark"]')).waitFor();
    await checkRailEdge(rail, 12);
    await capture(page, shots, "paper-kite-rail-files-dark");
    // The open file tree slides with the closing rail.
    await page.emulateMedia({ reducedMotion: "no-preference" });
    await rail.getByRole("button", { name: "Collapse toolbar" }).click();
    assert.ok(await reader.locator(".cb-file-sheet").evaluate(el => el.getAnimations().some(motion => motion.effect.getKeyframes()[0].transform?.startsWith("translateX"))),
      "the file tree must slide with the rail");
    await page.mouse.move(380, 12);
    await page.emulateMedia({ reducedMotion: "reduce" });
    await reader.evaluate(el => el.getAnimations({ subtree: true }).forEach(motion => motion.effect.getComputedTiming().endTime !== Infinity && motion.finish()));
    await railWidth(rail, 48);
    await settle(page);
    assert.equal(await folderIcon(), folderOpen, "collapsing the rail does not close the tree or change its icon");
    const closedDoor = await checkRailEdge(rail, 12);
    await checkTreeHover(page, rail, files, folderIcon);
    await capture(page, shots, "paper-kite-rail-files-closed-dark");
    await captureRailJoin(page, reader, files.locator(".cb-file-card"), shots, "tree-dark");
    await page.emulateMedia({ colorScheme: "light" });
    await reader.and(page.locator('[data-theme="light"]')).waitFor();
    await capture(page, shots, "paper-kite-rail-files-closed-light");
    await captureRailJoin(page, reader, files.locator(".cb-file-card"), shots, "tree-light");
    await page.setViewportSize({ ...desktop, height: 260 });
    assert.ok(await rail.locator(".cb-rail-scroll").evaluate(el => { el.scrollTop = el.scrollHeight; return el.scrollTop > 0; }), "the short rail scrolls");
    await checkRailEdge(rail, 12);
    await page.setViewportSize(desktop);

    await files.locator(".cb-file-card").getByRole("button", { name: "Close project files" }).click();
    await reader.locator(".cb-file-sheet").waitFor({ state: "hidden" });
    assert.equal(await folderIcon(), folderClosed, "closing the tree restores the closed icon");
    assert.deepEqual(await checkRailEdge(rail, 0), closedDoor, "closing the tree leaves the door in place");
    // Too narrow to pin the open rail, still wide enough for the closed one: the peek still opens.
    await page.setViewportSize({ width: 900, height: 900 });
    await rail.getByRole("button", { name: "Expand toolbar", disabled: true }).waitFor();
    await segment(rail, "crew").hover();
    await railWidth(rail, 232, false);
    assert.equal(await folderIcon(), folderClosed, "peeking at the rail does not change the closed icon");
    await page.mouse.move(380, 12);
    await railWidth(rail, 48);
    // A stored open rail, narrowed, peeks; a wider window pins it and ends the peek, so narrowing again shows it closed.
    await page.setViewportSize(desktop);
    await rail.getByRole("button", { name: "Expand toolbar" }).click();
    await railWidth(rail, 232);
    await page.mouse.move(380, 12);
    await page.setViewportSize({ width: 900, height: 900 });
    await railWidth(rail, 48);
    await segment(rail, "crew").hover();
    await railWidth(rail, 232, false);
    await page.setViewportSize(desktop);
    await railWidth(rail, 232);
    await page.mouse.move(380, 12);
    await page.setViewportSize({ width: 900, height: 900 });
    await railWidth(rail, 48);
    await page.setViewportSize({ width: 680, height: 900 });
    await rail.waitFor({ state: "hidden" });
    for (const key of ["folder", "unread", "head", "crew"]) {
      await fullyShown(segment(reader.locator(".cb-dock"), key), `${key} fallback chip`);
    }
    await capture(page, shots, "paper-kite-rail-narrow");
    await page.setViewportSize({ width: 390, height: 844 });
    await rail.waitFor({ state: "hidden" });
    await capture(page, shots, "paper-kite-rail-390");
  });
  if (!withRail) return;

  await checkFirstRail(base, browser, corpus, shots);
  await checkRailTasks(base, browser, corpus, recording);
  await checkRailLogo(base, browser, recording, shots);
  const older = (await readFile(join(corpus, "paper-kite-rail-unnamed.tsp"), "utf8")).replace(/,"ver":"[^"]+"/, "");
  const longName = "paper-kite-export-comparison-workspace-x";
  assert.equal(longName.length, 40);
  for (const [name, scene] of [["collab", "collab"], ["paper-kite", "short"], [longName, "long"]]) {
    let named = recording.toString().replaceAll('"project":"paper-kite"', `"project":"${name}"`);
    if (scene === "long") named = named.replace('"text":"main"', `"text":"${longName}-branch"`);
    await withScene(browser, base, Buffer.from(named), async (page, reader) => {
      const rail = reader.locator(".cb-rail"), door = segment(rail, "folder");
      const tip = door.getByRole("tooltip"), label = door.locator(".cb-rail-label");
      const geometry = () => rail.evaluate(el => [el.querySelector(".cb-rail-brand").offsetHeight,
        el.querySelector(".cb-rail-brand i").getBoundingClientRect().x,
        ...Array.from(el.querySelectorAll(".cb-rail-doors > .cb-rail-item"), door => door.getBoundingClientRect().y)]);
      const closed = await geometry();
      for (const scheme of ["light", "dark"]) {
        await page.emulateMedia({ colorScheme: scheme });
        await reader.and(page.locator(`[data-theme="${scheme}"]`)).waitFor();
        await railWidth(rail, 48);
        assert.equal(await door.getAttribute("aria-label"), `Project files: ${name}`);
        await page.keyboard.press("Tab");
        await door.focus();
        await fullyShown(tip, "closed project tooltip on keyboard focus");
        assert.equal(await tip.textContent(), `Project files · ${name}`);
        await capture(page, shots, `paper-kite-rail-project-closed-${scene}-${scheme}`);
        await rail.getByRole("button", { name: "Expand toolbar" }).click();
        await railWidth(rail, 232);
        assert.deepEqual(await geometry(), closed, "the logo and the doors keep their positions");
        await checkRailBrand(rail, name);
        assert.equal(await label.evaluate(el => el.scrollWidth > el.clientWidth), name === longName);
        if (scene === "long") {
          const branch = segment(rail, "head");
          assert.equal(await branch.locator(".cb-rail-label").textContent(), "Branches");
          assert.equal(await branch.locator(".cb-rail-value").textContent(), `${longName}-branch`);
          assert.ok(await branch.locator(".cb-rail-value").evaluate(el => el.scrollWidth > el.clientWidth && getComputedStyle(el).textOverflow === "ellipsis"));
        }
        await page.mouse.move(380, 12);
        await capture(page, shots, `paper-kite-rail-project-open-${scene}-${scheme}`);
        if (name === longName) {
          await label.hover();
          await fullyShown(tip, "long project tooltip on hover");
          await page.mouse.move(380, 12);
          await page.keyboard.press("Tab");
          await door.focus();
          await fullyShown(tip, "long project tooltip on keyboard focus");
          assert.equal(await tip.textContent(), `Project files · ${name}`);
        }
        await rail.getByRole("button", { name: "Collapse toolbar" }).click();
        if (name === longName) {
          await door.hover();
          await railWidth(rail, 232, false);
          assert.deepEqual(await geometry(), closed, "the logo and the doors keep their positions in the peek");
          await fullyShown(tip, "long project tooltip while the rail peeks");
          assert.ok((await tip.boundingBox()).x > (await rail.boundingBox()).width);
          await page.mouse.move(380, 12);
          await railWidth(rail, 48);
        }
      }
    });
  }
  await withScene(browser, base, Buffer.from(older), async (page, reader) => {
    const rail = reader.locator(".cb-rail");
    const brand = rail.locator(".cb-rail-brand");
    const door = segment(rail, "folder");
    const folderTop = (await door.boundingBox()).y;
    await brand.getByRole("button", { name: "Expand toolbar" }).hover();
    assert.equal(await brand.getByRole("tooltip").textContent(), "Expand toolbar");
    await rail.getByRole("button", { name: "Expand toolbar" }).click();
    await railWidth(rail, 232);
    assert.equal(await segment(rail, "keys").locator(".cb-rail-value").count(), 0);
    assert.equal(await brand.locator(".cb-rail-brand-version").count(), 0);
    assert.equal(await brand.locator(".cb-rail-brand-line").textContent(), "collab");
    assert.equal(await door.locator(".cb-rail-label").textContent(), "Project files");
    assert.equal(await door.getAttribute("aria-label"), "Project files");
    assert.equal((await door.boundingBox()).y, folderTop, "missing name must not move the doors");
  });

  const stress = await readFile(join(corpus, "paper-kite-rail-stress.tsp"));
  await withScene(browser, base, stress, async (page, reader) => {
    const rail = reader.locator(".cb-rail");
    await railWidth(rail, 48);
    await fullyShown(segment(rail, "unread").locator('.cb-rail-count').filter({ hasText: /^1$/ }), "one unread badge when closed");
    await checkRailIcons(rail);
    await captureUnreadRail(page, reader, shots, "closed");
    await rail.getByRole("button", { name: "Expand toolbar" }).click();
    await page.mouse.move(380, 12);
    await railWidth(rail, 232);
    await fullyShown(segment(rail, "crew").locator('.cb-rail-count').filter({ hasText: /^7$/ }), "seven members badge when expanded");
    await fullyShown(segment(rail, "unread").locator('.cb-rail-count').filter({ hasText: /^1$/ }), "one unread badge when expanded");
    await checkRailIcons(rail);
    await captureUnreadRail(page, reader, shots, "expanded");
    for (const label of [/^poll \d+ · vote/, /^Paused/, /^New build/]) {
      await fullyShown(rail.getByRole("button", { name: label }), `rail status ${label}`);
    }
    await fullyShown(segment(rail, "keys").filter({ hasText: "Help" }), "Help beside Restart");
    const dock = reader.locator(".cb-dock");
    await fullyShown(dock.locator('[data-id="dock.ballot"]').filter({ hasText: "Which saved batch should we compare first?" }), "poll card");
    await fullyShown(dock.locator('[data-role="collab.view.composer.to"]').filter({ hasText: "@pebble" }), "draft address");
    await fullyShown(dock.locator('[data-id="dock.line.ed"]').filter({ hasText: "compare the checked export" }), "draft editor");
    await fullyShown(segment(dock, "ref.0").filter({ hasText: "task 41" }), "task reference stays in composer");
    await fullyShown(dock.locator('[data-role="collab.view.composer.watch"]').getByText("Group only", { exact: true }), "conversation filter stays in composer");
    await page.mouse.move(380, 12);
    await capture(page, shots, "paper-kite-rail-stress");
  });
}

async function checkRailIcons(rail) {
  for (const [key, drawing] of [["unread", MessagesSquareIcon], ["tape", TapeMeasureIcon], ["spend", DashboardSpeed02Icon]]) {
    const icon = segment(rail, key).locator(".ico");
    const paths = await icon.locator("path").evaluateAll(nodes => nodes.map(node => node.getAttribute("d")));
    assert.deepEqual(paths, drawing.filter(([kind]) => kind === "path").map(([, attrs]) => attrs.d), `${key} icon drawing`);
    const { width, height } = await icon.boundingBox();
    assert.deepEqual([width, height], [16, 16], `${key} icon size`);
  }
}

async function captureUnreadRail(page, reader, shots, state) {
  for (const scheme of ["dark", "light"]) {
    await page.emulateMedia({ colorScheme: scheme });
    await reader.and(page.locator(`[data-theme="${scheme}"]`)).waitFor();
    await capture(page, shots, `paper-kite-rail-unread-${state}-${scheme}`);
  }
}

async function checkRailLogo(base, browser, recording, shots) {
  await withScene(browser, base, recording, async (page, reader) => {
    const rail = reader.locator(".cb-rail"), brand = rail.locator(".cb-rail-brand"), logo = brand.locator("i");
    const worker = reader.locator('.cb-member-capsule[data-member="pebble"][data-status="running"], ' +
      '.cb-dock [data-id="dock.tray.pebble"][data-item="agent"][data-status="running"]');
    const card = await worker.elementHandle();
    const legacy = await worker.getAttribute("data-item") === "agent";
    const job = legacy ? card : await card.evaluateHandle(el => {
      const tray = document.createElement("div");
      tray.className = "cb-tray";
      const job = document.createElement("div");
      job.className = "cb-tray-card";
      Object.assign(job.dataset, { item: "job", status: "running" });
      tray.append(job);
      el.closest(".cb-reader").querySelector(".cb-dock").append(tray);
      return job;
    });
    const motion = () => logo.evaluate(async el => {
      const [turn] = el.getAnimations();
      if (!turn) return;
      await turn.ready;
      return { duration: turn.effect.getTiming().duration, state: turn.playState, time: turn.currentTime };
    });
    for (const [width, state, scheme] of [[48, "closed", "light"], [232, "open", "dark"]]) {
      await page.emulateMedia({ colorScheme: scheme, reducedMotion: "reduce" });
      if (width === 232) await rail.getByRole("button", { name: "Expand toolbar" }).click();
      await page.mouse.move(380, 12);
      await railWidth(rail, width);
      assert.equal(await motion(), undefined, "the logo never turns with reduced motion");
      await page.emulateMedia({ reducedMotion: "no-preference" });
      const start = await motion();
      assert.equal(start.state, "running");
      assert.equal(start.duration, 60_000);
      await settle(page);
      assert.ok((await motion()).time > start.time, "the turn advances while a member works");
      await logo.evaluate(el => { el.getAnimations()[0].currentTime = 7500; });
      // Cedar really waits for permission in this scene. Vary Pebble's rendered status to isolate each case.
      for (const [sample, props] of [[card, { status: "done" }], [job, { status: "running", item: "job" }],
        [card, { status: "running", waiting: "", ...(legacy ? { item: "agent" } : {}) }]]) {
        await sample.evaluate((el, props) => Object.assign(el.dataset, props), props);
        const stopped = await motion();
        assert.equal(stopped.state, "paused", "idle, jobs and members waiting for input do not turn the logo");
        await settle(page);
        assert.deepEqual(await motion(), stopped, "the logo stops at its current angle");
      }
      await brand.screenshot({ path: join(shots, `paper-kite-rail-logo-paused-${state}.png`) });
      await card.evaluate(el => delete el.dataset.waiting);
      assert.equal((await motion()).state, "running", "the turn resumes when a member works again");
      await page.emulateMedia({ reducedMotion: "reduce" });
      await brand.screenshot({ path: join(shots, `paper-kite-rail-logo-still-${state}.png`) });
    }
  });
}

async function checkRailEdge(rail, inset) {
  return rail.evaluate((el, inset) => {
    const brand = el.querySelector(".cb-rail-brand");
    const box = brand.querySelector("i").getBoundingClientRect();
    const icon = el.querySelector(".cb-rail-doors .ico").getBoundingClientRect();
    const word = brand.querySelector("b").getBoundingClientRect();
    for (const pseudo of ["::before", "::after"]) {
      const css = getComputedStyle(el, pseudo);
      const actual = parseFloat(css.height) * (1 - new DOMMatrixReadOnly(css.transform).d);
      if (actual !== inset) throw new Error(`Rail divider ${pseudo}: expected ${inset} px inset, got ${actual}`);
    }
    if (box.width !== 24 || box.height !== 24 || brand.offsetHeight !== 44 || icon.width !== 16 ||
      Math.abs(box.x + box.width / 2 - icon.x - icon.width / 2) > 1 ||
      (word.width && word.x - el.getBoundingClientRect().x !== 44)) {
      throw new Error("The 24 px logo must stay aligned with the doors and the wordmark must stay at 44 px");
    }
    return { x: icon.x, y: icon.y };
  }, inset);
}

async function checkFirstRail(base, browser, corpus, shots) {
  const firstFrame = bytes => JSON.parse(bytes.toString().split("\x1b_tsp;f;")[1].split("\x1b\\")[0]);
  const recording = await readFile(join(corpus, "paper-kite-rail-first.tsp"));
  const { sf, s } = firstFrame(recording);
  const doors = [
    ["unread", "inbox", "Nothing for you yet"], ["tasks", "board", "no open tasks"],
    ["crew", "members", "No members yet"], ["head", "branch-screen", "No branch history yet"],
    ["tape", "tape", "No task moved in this range"], ["spend", "spend", "0 active days · longest streak 0 days"], ["keys", "keys", "Help"],
  ];
  const titleIcons = new Map([
    ["unread", "My messages"], ["tasks", "Tasks"], ["tape", "Work Tape"], ["spend", "Usage"], ["keys", "Help"],
  ]);
  const panels = new Map();
  for (const [key, layer] of doors) {
    const bytes = await readFile(join(corpus, `paper-kite-rail-first-${key}.tsp`));
    const panel = firstFrame(bytes).ops.find(op => op[0] === "add" && op[1] === "layer")?.[4].c.find(node => node.id === `layer.${layer}`);
    assert.ok(panel, `The first-screen recording has ${layer}`);
    panels.set(key, panel);
  }
  for (const scheme of ["light", "dark"]) {
    const page = await browser.newPage({ viewport: desktop, colorScheme: scheme, reducedMotion: "reduce" });
    await page.context().grantPermissions(["notifications"], { origin: base });
    let seq = s, panel;
    const actions = [];
    try {
      await withScene(browser, base, recording, async (page, reader) => {
        await reader.locator('[data-id="main.welcome"]').waitFor();
        const rail = reader.locator(".cb-rail");
        await railWidth(rail, 48);
        await checkRailOrder(rail, "collab");
        assert.equal(await rail.locator(".cb-rail-count").count(), 0);
        assert.equal(await segment(rail, "head").locator(".cb-rail-value").count(), 0);
        assert.equal(await segment(rail, "head").getAttribute("aria-label"), "Branches");
        await capture(page, shots, `paper-kite-rail-first-closed-${scheme}`);
        await rail.getByRole("button", { name: "Expand toolbar" }).click();
        await railWidth(rail, 232);
        await page.mouse.move(380, 12);
        await capture(page, shots, `paper-kite-rail-first-expanded-${scheme}`);

        const folder = rail.getByRole("button", { name: "Project files: collab" });
        await folder.click();
        const files = reader.getByRole("complementary", { name: "Project files" });
        await fullyShown(files.getByText("README.md"), "Project files opens on the first screen");
        await fullyShown(files.locator(".cb-ov-ic .ico"), "Project files keeps its open-folder heading icon");
        await folder.click();
        await files.waitFor({ state: "hidden" });
        const notices = rail.getByRole("switch", { name: "System notifications" });
        assert.equal(await notices.getAttribute("aria-checked"), "false");
        await notices.click();
        await notices.and(page.locator('[aria-checked="true"]')).waitFor();
        assert.deepEqual(actions, [], "Project files and Notifications do not send a program action");

        for (const [key, layer, marker] of doors) {
          const door = segment(rail, key);
          const drawing = await door.locator(".ico").innerHTML();
          await door.click();
          const sheet = reader.locator(`[data-id="layer.${layer}"]`);
          if (key === "spend") {
            // The empty calendar now lives on a separate tab.
            await sheet.getByRole("tab", { name: "Overview", selected: true }).waitFor();
            await sheet.getByRole("tab", { name: "Activity", exact: true }).click();
          }
          await fullyShown(sheet.getByText(marker, { exact: true }).first(), `${key} opens on the first screen`);
          if (key === "spend") await sheet.getByRole("tab", { name: "Overview", exact: true }).click();
          if (key === "unread") await capture(page, shots, `paper-kite-rail-first-inbox-${scheme}`);
          const close = sheet.getByRole("button", { name: /^Close(?: \(Esc\))?$/ });
          const title = titleIcons.get(key);
          if (title) {
            const header = sheet.locator(key === "tasks" ? ".cb-tasks-head" : key === "tape" ? ".cb-task-tape-head" : ".cb-ov-head").first();
            const icon = header.locator(key === "tasks" ? ".cb-task-crumb .ico" : key === "tape" ? "h1 .ico" : ".cb-ov-ic .ico");
            await fullyShown(icon, `${title} heading icon`);
            assert.equal(await icon.innerHTML(), drawing, `${title} uses the toolbar drawing`);
            assert.equal(await icon.getAttribute("aria-hidden"), "true");
            const { width, height } = await icon.boundingBox();
            assert.deepEqual([width, height], [16, 16], `${title} icon size`);
            await capture(page, shots, `paper-kite-heading-${key}-${scheme}`);
            await page.setViewportSize({ width: 390, height: 800 });
            await fullyShown(icon, `${title} icon at 390 px`);
            await fullyShown(header.getByText(title, { exact: true }), `${title} heading at 390 px`);
            await fullyShown(close, `${title} Close at 390 px`);
          } else {
            const icon = sheet.locator(key === "crew" ? ".cb-picker-head .cb-picker-ic .ico" : ".cb-ov-head .cb-ov-ic .ico");
            await fullyShown(icon, `${key} keeps its existing heading icon`);
            assert.equal(await icon.innerHTML(), drawing, `${key} keeps the toolbar drawing`);
          }
          await close.click();
          await sheet.waitFor({ state: "hidden" });
          if (title) await page.setViewportSize(desktop);
        }
        assert.deepEqual(actions, doors.map(([key]) => key));
      }, scheme, 1, { appPage: page, onAction(action, socket) {
        // The empty recording already has the range data. Keep the Tape open.
        if (action.id === "layer.tape.tape" && action.act === "range") return;
        const key = action.id.split(".").at(-1);
        const next = action.act === "click" && action.id === `dock.line.bar.extras.${key}` ? panels.get(key) : undefined;
        const ops = panel ? [["del", panel.id]] : [];
        if (next) {
          actions.push(key);
          ops.push(["add", next.id, "layer", null, next]);
        }
        panel = next;
        if (ops.length) socket.send(Buffer.from(`\x1b_tsp;f;${JSON.stringify({ sf, s: ++seq, ops })}\x1b\\`));
      } });
    } finally {
      await page.close();
    }
  }
}

async function checkRailTasks(base, browser, corpus, recording) {
  const firstFrame = bytes => JSON.parse(bytes.toString().split("\x1b_tsp;f;")[1].split("\x1b\\")[0]);
  const { s, sf } = firstFrame(recording);
  const panel = firstFrame(await readFile(join(corpus, "paper-kite-tasks.tsp"))).ops
    .find(op => op[0] === "add" && op[1] === "layer")?.[4].c.find(node => node.id === "layer.board");
  assert.ok(panel, "the recorded Tasks panel is in the layer");
  let seq = s, opened = false, clicks = 0, shortcuts = 0;
  const toggle = socket => {
    opened = !opened;
    const op = opened ? ["add", panel.id, "layer", null, panel] : ["del", panel.id];
    socket.send(Buffer.from(`\x1b_tsp;f;${JSON.stringify({ sf, s: ++seq, ops: [op] })}\x1b\\`));
  };
  await withScene(browser, base, recording, async (page, reader) => {
    const rail = reader.locator(".cb-rail");
    const tasks = segment(rail, "tasks");
    const sheet = reader.locator('[data-id="layer.board"] .cb-ov-card');
    for (const [key, shortcut] of [["unread", "Ctrl+P"], ["tasks", "Ctrl+T"], ["crew", "Ctrl+O"]]) {
      const door = segment(rail, key);
      await door.hover();
      const badge = door.getByRole("tooltip").locator("kbd");
      await fullyShown(badge, `${key} shortcut tooltip`);
      assert.equal(await badge.textContent(), shortcut);
    }
    const branches = segment(rail, "head");
    await branches.hover();
    await fullyShown(branches.getByRole("tooltip"), "branch tooltip");
    assert.match(await branches.getByRole("tooltip").textContent(), /^Branches · main$/);
    const tape = rail.getByRole("button", { name: "Work Tape" });
    await tape.hover();
    await fullyShown(tape.getByRole("tooltip"), "Work Tape tooltip");
    assert.equal(await tape.getByRole("tooltip").textContent(), "Work Tape");
    await tasks.click();
    await fullyShown(sheet.getByText("Keep the export headers stable", { exact: false }).first(), "the Tasks door opens the Tasks panel");
    await tasks.click();
    await sheet.waitFor({ state: "hidden" });
    await reader.locator('[data-id="dock.line.ed"]').click();
    await page.keyboard.press("Control+t");
    await fullyShown(sheet, "Ctrl+T opens the same panel");
    assert.equal(clicks, 2);
    assert.equal(shortcuts, 1);
  }, "light", 1, { onAction(action, socket) {
    if (action.id !== "dock.line.bar.extras.tasks" || action.act !== "click") return;
    clicks++;
    toggle(socket);
  }, onInput(packet, socket) {
    if (packet !== "\x1b[116;5u" && packet !== "\x14") return;
    shortcuts++;
    toggle(socket);
  } });
}

// The closed rail opens for a moment under a resting pointer, over the conversation, and closes when it leaves.
async function checkPeek(page, reader, shots) {
  const rail = reader.locator(".cb-rail"), door = segment(rail, "crew"), away = () => page.mouse.move(380, 12);
  const mainLeft = () => reader.locator(".cb-main").evaluate(el => el.getBoundingClientRect().left);
  const peeking = async () => await rail.getAttribute("data-peek") !== null;
  async function checkToggleIcon(name, glyph) {
    const icon = rail.getByRole("button", { name, exact: true }).locator("svg");
    assert.deepEqual(await icon.locator("path").evaluateAll(paths => paths.map(path => path.getAttribute("d"))),
      glyph.map(([, path]) => path.d), `${name} icon`);
    const { width, height } = await icon.boundingBox();
    assert.deepEqual([width, height], [16, 16], `${name} icon size`);
  }
  const left = await mainLeft();
  await checkToggleIcon("Expand toolbar", PanelLeftCloseIcon);
  await rail.locator(".cb-rail-toggle").blur();
  await away();
  await door.hover();
  await page.waitForTimeout(300);
  await fullyShown(door.getByRole("tooltip"), "the tooltip shows while the pointer waits");
  await page.waitForTimeout(600);
  assert.equal(await peeking(), false, "no peek at 900 ms: a pointer on its way to click a door opens nothing");
  await away();
  await page.waitForTimeout(500);
  assert.equal(await peeking(), false, "a pass shorter than the delay opens nothing");
  const entered = Date.now();
  await door.hover();
  await rail.and(page.locator("[data-peek]")).waitFor();
  assert.ok(Date.now() - entered >= 1000, `the peek opens after 1000 ms, not ${Date.now() - entered} ms`);
  await railWidth(rail, 232, false);
  await checkToggleIcon("Keep toolbar open", PanelLeftCloseIcon);
  await checkRailBrand(rail, "paper-kite");
  assert.equal(await door.getByRole("tooltip").isVisible(), false, "the labels show, so the tooltip goes");
  assert.equal(await mainLeft(), left, "the conversation keeps its place under a peek");
  await checkCaptionShadow(page, reader);
  await sameDoorInk(rail, "in the light peek");
  await capture(page, shots, "paper-kite-rail-peek");
  await page.emulateMedia({ colorScheme: "dark" });
  await reader.and(page.locator('[data-theme="dark"]')).waitFor();
  await sameDoorInk(rail, "in the dark peek");
  await capture(page, shots, "paper-kite-rail-peek-dark");
  await page.emulateMedia({ colorScheme: "light" });
  await reader.and(page.locator('[data-theme="light"]')).waitFor();
  // Back within the leave delay keeps it open; a longer leave closes it.
  await away();
  await page.waitForTimeout(80);
  await door.hover();
  await page.waitForTimeout(300);
  assert.equal(await peeking(), true, "coming back in time keeps the peek");
  await away();
  await railWidth(rail, 48);
  // A press before the delay, or a held button, opens nothing.
  await door.hover();
  await page.mouse.down();
  await page.waitForTimeout(1200);
  assert.equal(await peeking(), false, "a press before the delay cancels the peek");
  await away();
  await page.mouse.up();
  await page.mouse.down();
  await door.hover();
  await page.waitForTimeout(1200);
  assert.equal(await peeking(), false, "a pass with a button held opens nothing");
  await page.mouse.up();
  await away();
  // With motion, only the rail's clip moves; the toggle then pins the open rail and the conversation moves beside it.
  await page.emulateMedia({ reducedMotion: "no-preference" });
  // Hold each motion at its start: a busy machine can miss all of its 320 ms.
  await rail.evaluate(el => {
    window.held = new MutationObserver(() => {
      if (el.dataset.moving) el.parentElement.getAnimations({ subtree: true })
        .filter(motion => motion.effect.getComputedTiming().endTime !== Infinity).forEach(motion => motion.pause());
    });
    window.held.observe(el, { attributeFilter: ["data-moving"] });
  });
  await door.hover();
  await rail.and(page.locator("[data-peek][data-moving]")).waitFor();
  const moving = () => reader.evaluate(el => Array.from(el.querySelectorAll(".cb-rail-shade, .cb-rail, .cb-main-area, .cb-dock"), part => part.getAnimations().length));
  assert.deepEqual(await moving(), [1, 1, 0, 0], "a peek moves only the rail and its shadow");
  const shadow = () => reader.locator(".cb-rail-shade").evaluate(el => {
    const { visibility, opacity } = getComputedStyle(el);
    return { edge: el.getBoundingClientRect().right, seen: visibility === "visible" && +opacity > 0 };
  });
  const shadowFollows = async way => {
    for (const part of [10, 4, 2]) {
      const { rail: edge } = await railAt(reader, part), shade = await shadow();
      assert.ok(shade.seen && Math.abs(shade.edge - edge) < 1, `the shadow keeps to the rail's edge at ${edge} px as it ${way}: ${JSON.stringify(shade)}`);
    }
    await reader.evaluate(el => el.getAnimations({ subtree: true }).filter(motion => motion.playState === "paused" && motion.effect.getComputedTiming().endTime !== Infinity)
      .forEach(motion => motion.finish()));
  };
  await shadowFollows("opens");
  await railWidth(rail, 232, false);
  assert.deepEqual(await shadow(), { edge: 232, seen: true }, "the open peek has its shadow");
  await away();
  await rail.and(page.locator('[data-moving="close"]')).waitFor();
  await shadowFollows("closes");
  await page.evaluate(() => window.held.disconnect());
  await railWidth(rail, 48);
  assert.equal((await shadow()).seen, false, "the closed rail has no shadow");
  await door.hover();
  await railWidth(rail, 232, false);
  await rail.getByRole("button", { name: "Keep toolbar open" }).click();
  assert.equal((await shadow()).seen, false, "a pinned rail has no shadow");
  await railWidth(rail, 232);
  assert.equal(await peeking(), false);
  await reader.evaluate(el => Promise.all(el.getAnimations({ subtree: true }).filter(motion => motion.effect.getComputedTiming().endTime !== Infinity).map(motion => motion.finished)));
  await checkToggleIcon("Collapse toolbar", PanelLeftOpenIcon);
  assert.ok(await mainLeft() > left, "the pinned rail moves the conversation");
  await rail.getByRole("button", { name: "Collapse toolbar" }).click();
  await away();
  await railWidth(rail, 48);
  await page.emulateMedia({ reducedMotion: "reduce" });
}

// The peek's shadow falls beside the rail and leaves the app window's caption above it clear.
async function checkCaptionShadow(page, reader) {
  await captionRule(reader, true);
  await settle(page);
  const { y } = await reader.locator(".cb-rail").boundingBox();
  assert.ok(y > 0, "the caption is above the rail");
  const shoot = shadow => reader.locator(".cb-rail-shade").evaluate((el, shadow) => { el.style.boxShadow = shadow; }, shadow)
    .then(() => Promise.all([0, y].map(top => page.screenshot({ clip: { x: 232, y: top, width: 40, height: y } }))));
  const [[clearCaption, clearPage], [caption, beside]] = [await shoot("none"), await shoot("")];
  assert.ok(caption.equals(clearCaption), "the peek's shadow leaves the caption clear");
  assert.ok(!beside.equals(clearPage), "the peek has a shadow beside the rail");
  await captionRule(reader, false);
  await settle(page);
}

async function checkTreeHover(page, rail, files, folderIcon) {
  await page.emulateMedia({ reducedMotion: "no-preference" });
  const row = files.locator('.cb-file-row[title="fixtures"]');
  const before = await folderIcon();
  const { x, y, width, height } = await row.boundingBox();
  const middle = y + height / 2;
  // Leave the rail for the tree before the 1 s delay expires. Cross the tree's narrow gutter on the way.
  await page.mouse.move(x - 18, middle);
  await page.waitForTimeout(650);
  await page.mouse.move(x - 5, middle);
  await page.mouse.move(x + 1, middle);
  await page.waitForTimeout(700);
  assert.equal(await rail.getAttribute("data-peek"), null, "a tree row must cancel the rail's pending peek");

  // The same tree receives the pointer when it leaves a deliberate peek.
  await page.mouse.move(x - 18, middle);
  await railWidth(rail, 232, false);
  assert.equal(await folderIcon(), before, "the tree keeps its open icon while the rail peeks");
  await page.mouse.move(x + width - 1, middle, { steps: 6 });
  await railWidth(rail, 48);
  await page.mouse.move(x + 1, middle, { steps: 6 });
  await page.mouse.move(x + width / 2, middle + height, { steps: 6 });
  await page.waitForTimeout(1100);
  assert.equal(await rail.getAttribute("data-peek"), null, "moving across tree rows must not reopen the rail");
  await page.emulateMedia({ reducedMotion: "reduce" });
}

// A theme token's colour in the element's colour scheme.
const themeColor = (page, token, target = page.locator(".cb-member-detail")) => target.evaluate((card, token) => {
  const probe = card.appendChild(document.createElement("i"));
  probe.style.color = `var(${token})`;
  const color = getComputedStyle(probe).color;
  probe.remove();
  return color;
}, token);

// The cache gauge's temperature: a warm one's fill colour, a cold one's share and icon colour.
const cacheLook = detail => detail.locator(".cb-member-detail-meter[data-cache]").evaluate(meter => {
  const cache = meter.dataset.cache;
  if (cache === "warm") return { cache, fill: getComputedStyle(meter.querySelector("i")).backgroundColor };
  const icon = meter.closest(".cb-member-detail-row").querySelector(".cb-member-row-mark");
  return { cache, share: meter.style.getPropertyValue("--cb-member-share"), icon: getComputedStyle(icon).color };
});

async function captureStreamFilter(base, browser, corpus, shots) {
  const frames = Object.fromEntries(await Promise.all(["member", "draft", "escaped-address", "escaped-draft", "clicked-x", "opened-member", "closed-member", "group", "escaped-group"]
    .map(async name => [name, await readFile(join(corpus, `paper-kite-filter-${name}.tsp`))])));
  for (const scheme of ["light", "dark"]) {
    let send, toggled = false;
    const escapes = ["escaped-address", "escaped-draft", ...(scheme === "dark" ? ["clicked-x"] : []), "escaped-group"];
    await withScene(browser, base, frames.member, async (page, reader) => {
      const composer = reader.locator('[data-composer-part="composer"]');
      const pill = composer.locator('[data-role="collab.view.composer.watch"]');
      const draft = composer.locator('[data-role="collab.view.composer.to"]');
      const clear = pill.getByRole("button", { name: "Show everyone", exact: true });
      const bar = reader.locator(".cb-member-bar");
      const watched = bar.locator(".cb-member-capsule[data-watched]");
      const worker = reader.locator('.cb-member-capsule[data-member="pebble"]');
      const watch = reader.getByRole("button", { name: "Show only @pebble in the stream" });
      const layout = () => bar.evaluate(el => [el, ...el.querySelectorAll(".cb-member-capsule")]
        .map(node => node.getBoundingClientRect().toJSON()));
      const clearFrame = async () => {
        await pill.waitFor({ state: "hidden" });
        assert.equal(await watched.count(), 0, "the pill and capsule clear in the same update");
      };
      const shape = locator => locator.evaluate(el => {
        const s = getComputedStyle(el);
        return [Math.round(el.getBoundingClientRect().width), Math.round(el.getBoundingClientRect().height), s.borderTopWidth];
      });
      const shotsAtBothWidths = async (scene, label) => {
        for (const [width, height] of [[1440, 900], [390, 844]]) {
          await page.setViewportSize({ width, height });
          await settle(page);
          await fullyShown(pill.getByText(label, { exact: true }), "the filter label fits");
          assert.deepEqual((await shape(pill)).slice(1), [24, "0px"]);
          assert.deepEqual((await shape(pill.locator(".cb-icon svg"))).slice(0, 2), [14, 14]);
          assert.deepEqual((await shape(clear)).slice(0, 2), [16, 16]);
          assert.equal(await clear.getAttribute("data-tip"), "Show everyone  Esc");
          assert.ok(await composer.evaluate(el => el.scrollWidth <= el.clientWidth), "the composer does not scroll sideways");
          if (scene !== "group") {
            assert.deepEqual((await shape(pill.locator(".cb-avatar"))).slice(0, 2), [16, 16]);
            assert.equal(await pill.getAttribute("data-tip"), "Only @pebble is shown. Your message goes to @pebble.");
          } else assert.equal(await pill.locator(".cb-avatar").count(), 0);
          if (scene === "draft") {
            await fullyShown(draft.getByText("@finch", { exact: true }), "draft recipient stays visible beside the filter");
            const left = await pill.boundingBox(), right = await draft.boundingBox();
            assert.ok(right.x >= left.x + left.width && Math.abs(right.y - left.y) < 3);
          }
          await capture(page, shots, `paper-kite-filter-${scene}-${scheme}-${width}`);
        }
        await page.setViewportSize(desktop);
      };

      await shotsAtBothWidths("member", "@pebble");
      await settle(page);
      const filteredLayout = await layout();
      assert.equal(await watched.count(), 1);
      assert.equal(await watched.getAttribute("data-member"), "pebble");
      assert.match(await worker.getAttribute("aria-label"), /stream shows only this member$/);
      const icon = pill.locator(":scope > .cb-icon");
      const green = await themeColor(page, "--theme-success", icon);
      assert.equal(await icon.evaluate(el => getComputedStyle(el).color), green);
      send(frames.draft);
      await draft.waitFor();
      await shotsAtBothWidths("draft", "@pebble");
      await composer.locator(".cb-editor").click();
      await page.keyboard.press("Escape");
      await draft.waitFor({ state: "hidden" });
      const draftText = composer.locator(".cb-ed-text", { hasText: "Compare the saved batch." });
      await draftText.waitFor();
      await page.keyboard.press("Escape");
      await draftText.waitFor({ state: "hidden" });
      await pill.waitFor();
      if (scheme === "light") await clear.click();
      else await page.keyboard.press("Escape");
      await clearFrame();
      assert.deepEqual(await layout(), filteredLayout, "the filter does not move or resize the bar or any capsule");
      await reader.locator("textarea.cb-ime:focus").waitFor({ state: "attached" });

      await worker.hover();
      await watch.and(page.locator('[aria-pressed="false"]')).click();
      await pill.waitFor();
      await page.mouse.move(0, 180);
      await worker.hover();
      const pressed = watch.and(page.locator('[aria-pressed="true"]'));
      await pressed.waitFor();
      assert.equal(await pressed.evaluate(el => getComputedStyle(el).backgroundColor), await themeColor(page, "--theme-hover-fill"));
      if (scheme === "light") await pressed.click();
      else await worker.dblclick();
      await clearFrame();

      await composer.locator(".cb-editor").click();
      await page.keyboard.press("Control+f");
      await shotsAtBothWidths("group", "Group only");
      assert.equal(await watched.count(), 0);
      assert.equal(await icon.evaluate(el => getComputedStyle(el).color), green);
      await page.keyboard.press("Escape");
      await clearFrame();
    }, scheme, 1, {
      onConnect(socket) { send = packet => socket.send(packet); },
      onAction(action, socket) {
        if (action.id === "dock.line.filters.watch.exit" && action.act === "click") socket.send(frames["clicked-x"]);
        if (action.id === "layer.member-bar" && action.act === "tray.open" && action.value === "pebble") {
          socket.send(frames[toggled ? "closed-member" : "opened-member"]);
          toggled = !toggled;
        }
      },
      onInput(key, socket) {
        if (key === "\x06" || key === "\x1b[102;5u") socket.send(frames.group);
        if (key === "\x1b" || key === "\x1b[27u") socket.send(frames[escapes.shift()]);
      },
    });
    await captureWatchedStates(base, browser, frames.member, shots, scheme);
  }
}

async function captureWatchedStates(base, browser, recording, shots, scheme) {
  const framePrefix = "\x1b_tsp;f;";
  const { sf, s } = JSON.parse(recording.toString().split(framePrefix).at(-1).split("\x1b\\")[0]);
  let socket, seq = s;
  await withScene(browser, base, recording, async (page, reader) => {
    const worker = reader.locator('.cb-member-capsule[data-member="pebble"][data-watched]');
    const pill = reader.locator('[data-role="collab.view.composer.watch"]');
    for (const [scene, status, waiting] of [["idle", "done", false], ["working", "running", false], ["waiting", "running", true]]) {
      const ops = [["set", "layer.member-bar.pebble", { status, waiting }]];
      socket.send(Buffer.from(`${framePrefix}${JSON.stringify({ sf, s: ++seq, ops })}\x1b\\`));
      await worker.and(page.locator(`[data-status="${status}"]${waiting ? "[data-waiting]" : ":not([data-waiting])"}`)).waitFor();
      assert.match(await worker.evaluate(el => getComputedStyle(el, "::after").boxShadow), /1\.5px/);
      for (const [width, height] of [[1440, 900], [390, 844]]) {
        await page.setViewportSize({ width, height });
        await worker.scrollIntoViewIfNeeded();
        await fullyShown(worker, "watched capsule");
        await fullyShown(pill, "filter pill");
        await capture(page, shots, `watched-${scene}-${scheme}-${width}`);
      }
    }
    await worker.press("Shift+Tab");
    await page.keyboard.press("Tab");
    await worker.and(page.locator(":focus-visible")).waitFor();
    const focus = await worker.evaluate(el => {
      const css = getComputedStyle(el);
      return [css.outlineStyle, css.outlineOffset];
    });
    assert.notEqual(focus[0], "none");
    assert.equal(focus[1], "-4px");
    await capture(page, shots, `watched-keyboard-focus-${scheme}-390`);
  }, scheme, 1, { onConnect(connected) { socket = connected; } });
}

async function captureTaskStrip(base, browser, frames, shots, scheme) {
  let send;
  await withScene(browser, base, frames.closed, async (page, reader) => {
    const bar = reader.locator(".cb-member-bar");
    const strip = bar.locator(".cb-member-task");
    const capsule = bar.locator('[data-member="cedar"]');
    const openTasks = bar.getByRole("button", { name: "Open Tasks" });
    const empty = bar.getByRole("group", { name: "Tasks, none" });
    const geometry = () => Promise.all([strip.boundingBox(), capsule.boundingBox()]);
    const columnGeometry = () => Promise.all([bar.locator(".cb-checklist.topbar").boundingBox(), capsule.boundingBox()]);
    const items = [{ id: "first", text: "First task", status: "pending" }];
    const task = bar.getByRole("button", { name: "Tasks, 0/1" });
    const update = (s, items, taskLinks, ...ops) => send(Buffer.from(`\x1b_tsp;f;${JSON.stringify({ sf: "s1", s,
      ops: [["set", "layer.member-bar.tasks.topbar", { phases: [{ id: "tasks", items }], taskLinks }], ...ops] })}\x1b\\`));
    const checkFit = async (label = empty) => {
      const bounds = await label.evaluate(el => {
        const range = el.ownerDocument.createRange();
        range.selectNodeContents(el);
        const { left, right } = range.getBoundingClientRect();
        return { left, right, members: el.closest(".cb-member-bar").querySelector(".cb-member-strip").getBoundingClientRect().right,
          strip: el.getBoundingClientRect().right };
      });
      assert.ok(bounds.left >= bounds.members && bounds.right <= bounds.strip, `No tasks fits: ${JSON.stringify(bounds)}`);
      return bounds.right;
    };
    await bar.getByRole("button", { name: "Tasks, 1/3" }).waitFor();
    const panel = reader.locator('[data-id="layer.board"]');
    send(frames.panel);
    await panelWidth(panel.and(page.locator("[data-beside]")), 400);
    const before = await geometry();
    const columns = await columnGeometry();
    update(10, items, true);
    await task.waitFor();
    const countRight = await task.locator(".n").evaluate(el => el.getBoundingClientRect().right);
    await capture(page, shots, `paper-kite-task-strip-populated-${scheme}`);
    update(11, [], true);
    await openTasks.waitFor();
    assert.equal(await openTasks.innerText(), "No tasks");
    assert.deepEqual(await columnGeometry(), columns, "the empty Tasks button keeps the task column and capsule in place");
    assert.ok(Math.abs(await checkFit(openTasks) - countRight) <= 1, "Open Tasks ends at the same x as the count");
    update(12, [], false);
    await empty.waitFor();
    assert.equal(await empty.innerText(), "No tasks");
    assert.deepEqual(await geometry(), before, "empty tasks keep the strip and capsules in place");
    assert.equal(await empty.evaluate(el => getComputedStyle(el).color), await themeColor(page, "--theme-muted", empty));
    const fill = () => empty.evaluate(el => getComputedStyle(el).backgroundColor);
    const idle = await fill();
    await empty.hover();
    await empty.click();
    assert.equal(await fill(), idle, "an empty task strip has no hover fill");
    assert.equal(await bar.locator(".cb-member-checklist").count(), 0);
    assert.ok(Math.abs(await checkFit() - countRight) <= 1, "No tasks ends at the same x as the count");
    await capture(page, shots, `paper-kite-task-strip-empty-${scheme}`);
    // Close the panel before exercising the mobile task popup.
    update(13, [], false, ["del", "layer.board"]);
    await panel.waitFor({ state: "hidden" });
    await page.setViewportSize({ width: 390, height: 844 });
    await checkFit();
    await capture(page, shots, `paper-kite-task-strip-empty-narrow-${scheme}`);
    await page.mouse.move(200, 400);
    const narrow = await geometry();
    update(14, items, false);
    await task.waitFor();
    assert.deepEqual(await geometry(), narrow, "the first task does not shift the strip or capsules at 390 px");
    await task.press("Enter");
    await bar.locator(".cb-member-checklist").getByText("First task").waitFor();
  }, scheme, 1, { onConnect(socket) { send = packet => socket.send(packet); } });
}

async function captureMemberBar(base, browser, corpus, shots) {
  const frames = Object.fromEntries(await Promise.all(["closed", "detail", "waiting", "failed", "idle", "long", "unpeek", "panel", "unpanel", "sheet", "unsheet", "overflow"].map(async scene =>
    [scene, await readFile(join(corpus, `paper-kite-member-bar-${scene}.tsp`))])));
  for (const scheme of ["light", "dark"]) {
    await captureTaskStrip(base, browser, frames, shots, scheme);
    const actions = [];
    let send, peek = 0, sheet = false;
    await withScene(browser, base, frames.closed, async (page, reader) => {
      const bar = reader.locator(".cb-member-bar");
      const strip = bar.locator(".cb-member-strip");
      const member = name => bar.locator(`.cb-member-capsule[data-member="${name}"]`);
      const worker = member("pebble"), waiting = member("cedar"), failed = member("wren");
      const detail = bar.locator(".cb-member-detail");
      const sheetLabel = "Open @pebble in the side panel";
      const actionsInHead = ["Steer @pebble's current turn", "Show only @pebble in the stream", sheetLabel, "Stop @pebble's current turn"];
      const task = bar.getByRole("button", { name: "Tasks, 1/3" });
      await bar.waitFor();
      const crossPopupGap = async (trigger, popup) => {
        const [anchor, box, frame] = await Promise.all([trigger.boundingBox(), popup.boundingBox(), bar.boundingBox()]);
        assert.ok(Math.abs(box.y - frame.y - frame.height - 6) < 0.5, "popup opens 6 px below the bar line");
        const x = anchor.x + anchor.width / 2;
        await page.mouse.move(x, anchor.y + anchor.height - 1);
        await page.mouse.move(x, box.y + 12, { steps: 8 });
        await page.waitForTimeout(180);
        assert.equal(await trigger.getAttribute("aria-expanded"), "true", "popup stays open while crossing the gap");
      };
      assert.equal(await strip.evaluate(el => getComputedStyle(el).maskImage), "none", "a strip that fits does not fade");
      assert.deepEqual(await bar.locator(".cb-member-capsule").evaluateAll(nodes => nodes.map(el => el.dataset.member)),
        ["cedar", "finch", "moss", "pebble", "juniper", "reed", "wren"], "keep roster order");
      for (const [name, status] of [["pebble", "running"], ["wren", "failed"], ["finch", "done"], ["moss", "queued"]]) {
        assert.equal(await member(name).getAttribute("data-status"), status);
        assert.equal(await member(name).innerText(), name, "capsules have no state or context text");
        assert.equal(await member(name).locator(".av-face.av-pixel").count(), 1);
      }
      assert.equal(await waiting.getAttribute("data-waiting"), "true");
      assert.match(await waiting.getAttribute("aria-label"), /@cedar.*waiting/i);
      assert.match(await failed.getAttribute("aria-label"), /@wren.*failed/i);
      assert.match(await worker.getAttribute("aria-label"), /@pebble.*working.*70%/i);
      assert.equal(await worker.locator(".cb-member-meter").getAttribute("data-warn"), "true", "warn at 70% context");
      for (const [name, percent] of [["finch", 0], ["juniper", 40], ["reed", 75], ["wren", 95]]) {
        const capsule = member(name), meter = capsule.locator(".cb-member-meter");
        const { width, height } = await meter.boundingBox();
        assert.deepEqual([width, height], [36, 6]);
        assert.equal(await meter.getAttribute("data-warn"), percent >= 70 ? "true" : null);
        assert.equal(await meter.getAttribute("data-error"), percent >= 90 ? "true" : null);
        assert.ok(Math.abs((await meter.locator("i").boundingBox()).width - (width - 2) * percent / 100) < 0.1);
        if (percent > 0) assert.match(await capsule.getAttribute("aria-label"), new RegExp(`context ${percent}%$`));
      }
      await fullyShown(task, "top task count includes only task rows that are not dropped");
      assert.deepEqual(await task.locator("[data-state]").evaluateAll(nodes => nodes.map(el => el.dataset.state)),
        ["done", "pending", "pending"]);

      const plan = member("juniper");
      assert.equal(await plan.getAttribute("data-waiting"), "true", "a plan that waits for the user marks its author");
      assert.match(await plan.getAttribute("aria-label"), /^@juniper, waiting for you/);
      const pulse = capsule => capsule.evaluate(el => getComputedStyle(el, "::before").animationName);
      // The layer keeps one 14% fill; only its opacity moves.
      const tint = capsule => capsule.evaluate(el => {
        const { backgroundColor, opacity } = getComputedStyle(el, "::before");
        return Number(backgroundColor.match(/([\d.]+)\)$/)[1]) * Number(opacity);
      });
      for (const urgent of [waiting, plan, failed]) {
        assert.equal(await pulse(urgent), "none");
        assert.ok(Math.abs(await tint(urgent) - .14) < .005, "with reduced motion the tint stays at 14%");
        assert.notEqual(await urgent.locator(".cb-member-avatar").evaluate(el => getComputedStyle(el, "::after").content), "none");
      }
      await page.emulateMedia({ reducedMotion: "no-preference" });
      for (const urgent of [waiting, plan, failed]) assert.notEqual(await pulse(urgent), "none");
      assert.equal(await pulse(worker), "none");
      // Hold the plan's pulse at its high and low points.
      const hold = at => plan.evaluate((el, at) => {
        const [animation] = el.getAnimations({ subtree: true }).filter(a => a.animationName === "cb-member-pulse");
        const timing = animation.effect.getComputedTiming();
        animation.pause();
        animation.currentTime = at * timing.duration;
        return [timing.duration, timing.direction, getComputedStyle(el, "::before").animationTimingFunction];
      }, at);
      const [duration, direction, easing] = await hold(0);
      assert.deepEqual([direction, easing], ["alternate", "ease-in-out"]);
      assert.ok(2 * duration >= 2400, "one full pulse takes at least 2.4 s");
      assert.ok(Math.abs(await tint(plan) - .14) < .005, "the pulse starts at 14%");
      await capture(page, shots, `paper-kite-member-pulse-high-${scheme}`);
      await hold(1);
      assert.ok(Math.abs(await tint(plan) - .07) < .005, "the pulse eases down to 7%, never to no tint");
      await capture(page, shots, `paper-kite-member-pulse-low-${scheme}`);
      await page.emulateMedia({ reducedMotion: "reduce" });

      const dock = reader.locator(".cb-dock");
      const activity = reader.locator('[data-role="collab.view.stream.activity"]');
      await fullyShown(activity.locator('[data-role="collab.view.working.label"]'), "working row ends the stream");
      await fullyShown(dock.locator(".cb-decision-card"), "decision stays in the dock");
      await fullyShown(activity.getByRole("button", { name: "1 background" }), "jobs have a mark at the stream end");
      assert.equal(await dock.locator('[data-item="agent"], [data-item="job"], .cb-ck-pill').count(), 0);
      const tape = segment(reader.locator(".cb-rail"), "tape");
      await fullyShown(tape, "Tape stays in the rail");

      await capture(page, shots, `paper-kite-member-bar-${scheme}`);
      // Hover shows as a fill, not a ring: the hover fill on an idle capsule, a 22% tint on one with a status tint.
      const paint = capsule => capsule.evaluate(el => {
        const probe = el.appendChild(document.createElement("i"));
        probe.style.background = "var(--theme-hover-fill)";
        const hover = getComputedStyle(probe).backgroundColor;
        probe.remove();
        const fill = getComputedStyle(el, "::before").backgroundColor;
        return [getComputedStyle(el).boxShadow, fill === hover ? "hover" : Number(fill.match(/([\d.]+)\)$/)[1])];
      });
      const idle = strip.locator('.cb-member-capsule:not([data-status="running"], [data-status="failed"], [data-waiting])').first();
      await idle.hover();
      assert.deepEqual(await paint(idle), ["none", "hover"], "an idle capsule fills on hover");
      await capture(page, shots, `paper-kite-member-hover-idle-${scheme}`);
      await worker.hover();
      assert.deepEqual(await paint(worker), ["none", .22], "a running capsule's tint grows to 22% on hover");
      await capture(page, shots, `paper-kite-member-hover-running-${scheme}`);
      await fullyShown(detail, "detail opens below its capsule on hover");
      await detail.getByText("headers.csv", { exact: false }).waitFor();
      const box = await detail.boundingBox(), frame = await bar.boundingBox();
      assert.ok(box.y >= frame.y + frame.height && box.x >= frame.x && box.x + box.width <= desktop.width);
      await crossPopupGap(worker, detail);
      assert.ok(await detail.evaluate(el => el.scrollWidth <= el.clientWidth), "detail text and actions do not overflow horizontally");
      const heads = detail.locator(".cb-member-actions button");
      assert.deepEqual(await heads.evaluateAll(buttons => buttons.map(el => el.getAttribute("aria-label"))), actionsInHead,
        "Steer, Message, Side panel, then Stop last");
      const [, , side, stop] = await Promise.all((await heads.all()).map(action => action.boundingBox()));
      assert.equal(Math.round(stop.x - side.x - side.width), 8, "an 8 px gap stands before Stop");
      assert.equal(await heads.nth(2).locator("svg").count(), 1, "the side panel action has an icon");
      for (const label of actionsInHead) {
        const button = detail.locator(".cb-member-detail-head").getByRole("button", { name: label, exact: true });
        const action = await button.boundingBox();
        assert.ok(action.x >= box.x && action.x + action.width <= box.x + box.width, `${label} fits inside the detail card`);
        // The tooltip opens 6 px under its icon, centred on it as far as the card's edge allows, with no border.
        await button.hover();
        const tip = button.getByRole("tooltip", { name: label });
        await fullyShown(tip, `${label} tooltip`);
        const at = await tip.boundingBox(), centred = action.x + action.width / 2 - at.width / 2;
        assert.equal(Math.round(at.y - action.y - action.height), 6, `${label} tooltip opens 6 px under its icon`);
        assert.ok(at.x >= box.x - 0.5 && at.x + at.width <= box.x + box.width + 0.5, `${label} tooltip stays inside the card`);
        assert.ok(Math.abs(at.x - Math.max(box.x, Math.min(centred, box.x + box.width - at.width))) < 1, `${label} tooltip is centred on its icon`);
        assert.equal(await tip.evaluate(el => getComputedStyle(el).borderTopWidth), "0px", `${label} tooltip has no border`);
        if (label === actionsInHead[1]) await capture(page, shots, `paper-kite-member-detail-tooltip-${scheme}`);
      }
      await page.mouse.move(box.x + 40, box.y + 40);
      const fields = await detail.innerText();
      for (const text of ["writer", "· fixture-model", "Compare the saved batches", "Compare the headers", "$0.25 over budget", "STEP 2/3",
        "RECENT ACTIVITY", "headers.csv", "1 CALL", "collab/pebble", "$12.40", "70% · 70k of 100k", "warm", "high"]) assert.ok(fields.includes(text), `detail shows ${text}`);
      assert.equal(await detail.locator(".cb-member-detail-section").count(), 3, "gauges, task and recent activity each have a section");
      assert.ok(await detail.locator(".cb-member-branch .ico").evaluate(icon => {
        const foot = icon.closest(".cb-member-detail-foot"), size = parseFloat(getComputedStyle(foot).fontSize);
        return Math.abs(icon.getBoundingClientRect().height - size) < 1 && getComputedStyle(icon).color === getComputedStyle(foot).color
          && icon.closest("[aria-hidden='true']") !== null;
      }), "a git branch icon at the text's height and in the foot's colour stands before the branch, hidden from screen readers");
      assert.ok(await detail.locator(".cb-member-effort i[data-lit]").first().evaluate(el =>
        getComputedStyle(el).backgroundColor === getComputedStyle(el.closest(".cb-member-detail").querySelector(".cb-member-detail-meter i")).backgroundColor),
      "effort steps are lit in the context bar's colour");
      assert.deepEqual(await cacheLook(detail), { cache: "warm", fill: await themeColor(page, "--theme-cache-warm") }, "a warm cache fills in the warm orange");
      for (const pattern of [/Compare the saved batches/g, /70%/g]) assert.equal(fields.match(pattern)?.length, 1, `${pattern} is drawn once`);
      assert.equal((await detail.locator(".cb-member-detail-avatar .av-face").boundingBox()).width, 40);
      assert.equal(await detail.getByRole("status", { name: "Loading tool history" }).count(), 0);
      await fullyShown(detail.locator('[data-role="collab.view.tray.tail"] .cb-elapsed'), "completed tool step has a duration");
      await capture(page, shots, `paper-kite-member-detail-${scheme}`);
      await page.setViewportSize({ width: 390, height: 844 });
      assert.ok(await detail.evaluate(el => el.getBoundingClientRect().right <= innerWidth && el.scrollWidth <= el.clientWidth), "detail fits at 390 px");
      await capture(page, shots, `paper-kite-member-detail-narrow-${scheme}`);
      await page.setViewportSize(desktop);
      await worker.focus();
      await page.keyboard.press("Escape");
      await detail.waitFor({ state: "hidden" });
      const checkTaskList = async size => {
        const [anchor, frame, capsule] = await Promise.all([task.boundingBox(), bar.boundingBox(), waiting.boundingBox()]);
        assert.equal(anchor.height, capsule.height, "task hover is as tall as a member capsule");
        assert.ok(anchor.y > frame.y && anchor.y + anchor.height < frame.y + frame.height);
        const x = anchor.x + anchor.width / 2;
        await page.mouse.move(x, frame.y + 1);
        assert.equal(await task.getAttribute("aria-expanded"), "false", "space above the pill does not open the checklist");
        await task.hover();
        const list = bar.locator(".cb-member-checklist");
        await fullyShown(list.getByText("Compare the headers", { exact: false }), "checklist opens on hover");
        const openRows = await list.locator(".cb-ck-item:is(.st-active, .st-pending)").count();
        assert.equal(openRows, 3 - 1, "unfinished task rows match the progress counter");
        if (!size) {
          const badge = await segment(reader.locator(".cb-rail"), "tasks").locator(".cb-rail-count").textContent();
          assert.equal(Number(badge), openRows, "unfinished task rows match the rail count");
        }
        const popup = await list.boundingBox();
        assert.ok(Math.abs(popup.x + popup.width - anchor.x - anchor.width) <= 1, "checklist ends at the right edge of the task area");
        assert.ok(popup.x >= 0 && popup.x + popup.width <= page.viewportSize().width, "checklist fits the viewport");
        assert.deepEqual(await task.evaluate(button => {
          const style = getComputedStyle(button);
          return [style.paddingInlineStart, style.paddingInlineEnd, style.whiteSpace];
        }), ["8px", "8px", "nowrap"]);
        await capture(page, shots, `paper-kite-member-checklist${size}-${scheme}`);
        await crossPopupGap(task, list);
      };
      await checkTaskList("");
      const rail = reader.locator(".cb-rail");
      await rail.getByRole("button", { name: "Expand toolbar" }).click();
      await task.hover();
      await fullyShown(segment(rail, "tasks").locator(".cb-rail-count"), "Tasks count in the expanded rail");
      await capture(page, shots, `paper-kite-task-counts-${scheme}`);
      await rail.getByRole("button", { name: "Collapse toolbar" }).click();
      await page.mouse.move(400, 180);

      const geometry = async () => [await bar.boundingBox(), await strip.boundingBox(), await worker.boundingBox(), await task.boundingBox()];
      const before = await geometry();
      assert.equal(before[0].height, 44);
      const columns = await bar.evaluate(el => getComputedStyle(el).gridTemplateColumns.split(" ").map(parseFloat));
      const contentWidth = columns.reduce((sum, width) => sum + width, 0);
      assert.deepEqual(columns.map(width => Math.round(100 * width / contentWidth)), [70, 10, 20]);
      send(frames.panel);
      const panel = reader.locator('[data-id="layer.board"]');
      await panelWidth(panel, 400);
      assert.ok((await panel.locator(".cb-ov-card").boundingBox()).y >= before[0].y + before[0].height);
      assert.deepEqual(await geometry(), before, "opening a panel does not move the bar or capsules");
      await dragPanel(page, panel.getByRole("separator", { name: "Resize panel" }), -120);
      await panelWidth(panel, 520);
      assert.deepEqual(await geometry(), before, "resizing a panel does not move the bar or capsules");
      await capture(page, shots, `paper-kite-member-panel-${scheme}`);
      const panelBox = await panel.locator(".cb-ov-card").boundingBox();
      const abovePanel = async popup => {
        const box = await popup.boundingBox();
        const x = Math.max(box.x, panelBox.x) + 16, y = Math.max(box.y, panelBox.y) + 16;
        assert.ok(x < Math.min(box.x + box.width, panelBox.x + panelBox.width) &&
          y < Math.min(box.y + box.height, panelBox.y + panelBox.height), "the probe lies in each card");
        assert.ok(await popup.evaluate((el, { x, y }) => el.contains(el.getRootNode().elementFromPoint(x, y)), { x, y }),
          "the popup is visible and interactive above the right panel");
      };
      await checkTaskList("-above-panel");
      await abovePanel(bar.locator(".cb-member-checklist"));
      await failed.hover();
      await detail.waitFor();
      await abovePanel(detail);
      await capture(page, shots, `paper-kite-member-detail-above-panel-${scheme}`);
      await page.mouse.move(400, 180);
      await detail.waitFor({ state: "hidden" });
      send(frames.unpanel);
      await panel.waitFor({ state: "hidden" });
      assert.deepEqual(await geometry(), before, "closing a panel does not move the bar or capsules");

      await page.keyboard.press("Tab");
      await worker.focus();
      await detail.waitFor();
      for (const label of actionsInHead.filter(label => label !== sheetLabel)) {
        await worker.press("ArrowDown");
        const action = detail.getByRole("button", { name: label, exact: true });
        await action.hover();
        await fullyShown(action.getByRole("tooltip", { name: label }), "the action explains what it does");
        await action.click();
        await detail.waitFor({ state: "hidden" });
      }
      const sheetButton = detail.getByRole("button", { name: sheetLabel });
      await worker.hover();
      await sheetButton.click();
      await detail.waitFor({ state: "hidden" });
      const memberSheet = reader.locator('[data-id="layer.member"]');
      await panelWidth(memberSheet, 400);
      assert.ok((await memberSheet.locator(".cb-ov-card").boundingBox()).y >= before[0].y + before[0].height);
      await dragPanel(page, memberSheet.getByRole("separator", { name: "Resize panel" }), -120);
      await panelWidth(memberSheet, 520);
      await page.mouse.move(1000, 500);
      await detail.waitFor({ state: "hidden" });
      await capture(page, shots, `paper-kite-member-sheet-${scheme}`);
      if (scheme === "light") {
        await worker.hover();
        await sheetButton.click();
      } else {
        await page.keyboard.press("Tab");
        await worker.press("ArrowDown");
        await page.keyboard.press("Tab");
        await page.keyboard.press("Tab");
        await sheetButton.and(page.locator(":focus")).waitFor();
        await page.keyboard.press("Enter");
      }
      await memberSheet.waitFor({ state: "hidden" });
      await detail.waitFor({ state: "hidden" });
      await (scheme === "light" ? reader.locator("textarea.cb-ime:focus") : worker.and(page.locator(":focus"))).waitFor({ state: "attached" });
      assert.equal(actions.filter(action => action.id === "layer.member-bar" && action.act === "tray.sheet" && action.value === "pebble").length, 2);
      await tape.click();
      await page.setViewportSize({ width: 390, height: 844 });
      assert.equal((await bar.boundingBox()).height, 44);
      await fullyShown(task, "task count fits at 390 px");
      await checkTaskList("-narrow");
      await page.mouse.move(200, 400);
      await bar.locator(".cb-member-checklist").waitFor({ state: "hidden" });
      for (const [act, value, id] of [["agent.steer", "pebble", "layer.member-bar"], ["tray.stop", "pebble", "layer.member-bar"],
        ["tray.open", "pebble", "layer.member-bar"]]) {
        assert.ok(actions.some(action => action.act === act && action.value === value && action.id === id), `${id} sends ${act} ${value}`);
      }
      assert.ok(actions.some(action => action.act === "click" && action.id === "dock.line.bar.extras.tape"), "the rail Tape button activates Tape");
    }, scheme, 1, { onAction(action, socket) {
      actions.push(action);
      if (action.act === "tray.sheet" && action.id === "layer.member-bar") {
        sheet = !sheet;
        socket.send(sheet ? frames.sheet : frames.unsheet);
      }
      if (action.act !== "tray.peek" || action.id !== "layer.member-bar") return;
      if (peek === 0 && action.value === "pebble") { socket.send(frames.detail); peek++; }
      else if (peek === 1 && action.value === "") { socket.send(frames.unpeek); peek++; }
    }, onConnect(socket) { send = packet => socket.send(packet); } });
    for (const [scene, name, status] of [["waiting", "cedar", "waiting for you"], ["failed", "wren", "Could not start"], ["idle", "finch", "idle"]]) {
      await withScene(browser, base, frames[scene], async (page, reader) => {
        const detail = reader.getByRole("group", { name: `@${name} details` });
        await fullyShown(detail.getByText(status, { exact: false }), `${name} shows its state or failure`);
        assert.equal(await detail.locator(".cb-member-history").count(), 0, "no tool history draws no band");
        assert.equal(await detail.getByRole("button").count(), scene === "waiting" ? 4 : 2);
        if (scene === "waiting") {
          await fullyShown(detail.getByText("compacted", { exact: true }), "unknown context retains its compaction state");
          assert.doesNotMatch(await detail.innerText(), /0 of 200k/);
          await fullyShown(detail.getByText("cached 98%", { exact: true }), "an OpenAI member shows its cache read");
          assert.deepEqual(await cacheLook(detail), { cache: "warm", fill: await themeColor(page, "--theme-cache-warm") }, "a cache read is warm");
        } else if (scene === "failed") {
          await fullyShown(detail.getByText("cold · re-sends ~95k", { exact: true }), "a cold cache says what the next wake re-sends");
          assert.deepEqual(await cacheLook(detail), { cache: "cold", share: "0", icon: await themeColor(page, "--theme-cache-cold") },
            "a cold cache has an empty track and a blue icon");
        } else {
          assert.deepEqual(await detail.locator(".cb-member-actions button").evaluateAll(buttons => buttons.map(el => el.getAttribute("aria-label"))),
            ["Show only @finch in the stream", "Open @finch in the side panel"]);
        }
        await capture(page, shots, `paper-kite-member-detail-${scene}-${scheme}`);
      }, scheme, 1);
    }
    // A warm cache turns cold in the browser when its time runs out, with no new frame.
    const clockPage = await browser.newPage({ viewport: desktop, colorScheme: scheme, reducedMotion: "reduce" });
    await clockPage.clock.install();
    await withScene(browser, base, frames.long, async (page, reader) => {
      const detail = reader.getByRole("group", { name: "@pebble details" });
      // The scene was made some time ago: any whole minute left of the hour is warm.
      await fullyShown(detail.getByText(/^warm \d+m left$/), "the cache starts warm");
      await page.clock.fastForward("01:00:30");
      await fullyShown(detail.getByText("cold · re-sends ~70k", { exact: true }), "the expired cache says cold");
      assert.deepEqual(await cacheLook(detail), { cache: "cold", share: "0", icon: await themeColor(page, "--theme-cache-cold") },
        "the expired cache empties its track and turns its icon blue");
      await capture(page, shots, `paper-kite-member-detail-cold-${scheme}`);
    }, scheme, 1, { appPage: clockPage }).finally(() => clockPage.close());
    await withScene(browser, base, frames.long, async (page, reader) => {
      const detail = reader.getByRole("group", { name: "@pebble details" });
      const body = detail.locator(".cb-member-detail-body"), header = detail.locator(".cb-member-detail-head");
      const rows = detail.locator('[data-role="collab.view.tray.ev"]');
      await rows.first().waitFor();
      assert.ok((await detail.boundingBox()).height <= 480, "long history stays inside the desktop height limit");
      const argument = rows.first().locator('[data-role="collab.view.tray.ev.text"]');
      assert.match(await rows.first().getAttribute("title"), /fixtures\/7\/.*headers\.csv$/);
      assert.ok(await argument.evaluate(el => el.scrollWidth > el.clientWidth && getComputedStyle(el).textOverflow === "ellipsis"),
        "a long argument has an ellipsis");
      const area = await body.boundingBox();
      assert.equal(await rows.count(), 8);
      for (const row of await rows.all()) {
        const box = await row.boundingBox();
        assert.equal(box.height, 24, `each tool call takes one row: ${await row.textContent()}`);
        assert.ok(box.y >= area.y && box.y + box.height <= area.y + area.height, "all eight calls fit without scrolling");
        const duration = await row.locator('[data-role="collab.view.tray.time"]').boundingBox();
        assert.ok(duration.width > 0 && duration.x + duration.width <= box.x + box.width + 1, "duration stays inside the row");
      }
      const multiEdit = rows.locator('[data-role="collab.view.tray.ev.tool"]', { hasText: "MultiEdit" }).first();
      assert.ok(await multiEdit.evaluate(el => el.getClientRects().length === 1 && el.scrollWidth <= el.clientWidth
        && el.getBoundingClientRect().height <= parseFloat(getComputedStyle(el).lineHeight) + 1), "MultiEdit stays on one line");
      assert.equal(new Set(await rows.locator('[data-role="collab.view.tray.ev.text"]').evaluateAll(els => els.map(el => Math.round(el.getBoundingClientRect().x)))).size, 1,
        "the arguments start in one column after the longest tool name");
      await capture(page, shots, `paper-kite-member-detail-long-${scheme}`);
      await page.setViewportSize({ width: 390, height: 360 });
      await reader.locator(".cb-rail").waitFor({ state: "hidden" });
      await settle(page);
      assert.ok(await body.evaluate(el => el.scrollHeight > el.clientHeight), "long history scrolls inside the card");
      const top = await header.boundingBox();
      await body.evaluate(el => { el.scrollTop = el.scrollHeight; });
      assert.deepEqual(await header.boundingBox(), top, "scrolling the body leaves header actions in place");
      const narrow = await detail.boundingBox();
      assert.ok(narrow.y + narrow.height <= 360 - 16, `long history leaves 16 px beneath the card: ${JSON.stringify(narrow)}`);
      assert.ok(narrow.x + narrow.width <= 390, `the entire card stays inside the narrow window: ${JSON.stringify(narrow)}`);
      assert.ok(await body.evaluate(el => el.scrollWidth <= el.clientWidth), "no row overflows horizontally in the narrow card");
      const longTool = rows.locator('[data-role="collab.view.tray.ev.tool"]', { hasText: "browser_take" });
      assert.ok(await longTool.evaluate(el => el.scrollWidth > el.clientWidth && getComputedStyle(el).textOverflow === "ellipsis"),
        "a tool name longer than its column ends in an ellipsis");
      assert.ok(await multiEdit.evaluate(el => el.scrollWidth <= el.clientWidth), "MultiEdit stays whole in the narrow card");
      const card = await body.evaluate(el => { const r = el.getBoundingClientRect(); return { left: r.left, right: r.right }; });
      for (const time of await rows.locator('[data-role="collab.view.tray.time"]').all()) {
        const box = await time.evaluate(el => { const r = el.getBoundingClientRect(); return { left: r.left, right: r.right, width: r.width }; });
        assert.ok(box.width > 0 && box.left >= card.left && box.right <= card.right + 1, `the duration stays inside the narrow card: ${JSON.stringify(box)}`);
      }
      await capture(page, shots, `paper-kite-member-detail-long-narrow-${scheme}`);
    }, scheme, 1);
    await withScene(browser, base, frames.overflow, async (page, reader) => {
      const bar = reader.locator(".cb-member-bar");
      const strip = bar.locator(".cb-member-strip");
      const task = bar.getByRole("button", { name: "Tasks, 1/3" });
      const waiting = bar.getByRole("button", { name: "A hidden member waits for you" });
      const failed = bar.getByRole("button", { name: "A hidden member failed" });
      const position = async (left, right) => {
        await bar.locator(`.cb-member-strip${left ? '[data-more-left="true"]' : ':not([data-more-left])'}${right ? '[data-more-right="true"]' : ':not([data-more-right])'}`).waitFor();
        const mask = await strip.evaluate(el => getComputedStyle(el).maskImage);
        assert.equal(mask.startsWith("linear-gradient(to right, rgba(0, 0, 0, 0),"), left);
        assert.equal(mask.endsWith(", rgba(0, 0, 0, 0))"), right);
        assert.equal(mask.match(/40px/g)?.length, Number(left) + Number(right));
      };
      const scroll = async (x, y) => {
        const box = await strip.boundingBox();
        await page.mouse.move(box.x + box.width / 2, box.y + 1);
        await page.mouse.wheel(x, y);
        await page.mouse.move(200, 180);
      };
      const withinStrip = async (member, message) => {
        const [box, viewport] = await Promise.all([member.boundingBox(), strip.boundingBox()]);
        assert.ok(box.x >= viewport.x - 1 && box.x + box.width <= viewport.x + viewport.width + 1, message);
      };
      assert.equal(await strip.locator(".cb-member-capsule").count(), 12);
      assert.equal(await bar.locator(".cb-member-overflow").count(), 0);
      await position(false, true);
      await fullyShown(waiting.and(bar.locator('[data-edge="right"]')), "waiting member signals through the right fade");
      assert.deepEqual(await waiting.locator("i").evaluate(el => [el.offsetWidth, el.offsetHeight, getComputedStyle(el, "::before").animationName]), [6, 6, "none"]);
      await page.emulateMedia({ reducedMotion: "no-preference" });
      assert.equal(await waiting.locator("i").evaluate(el => getComputedStyle(el, "::before").animationName), "cb-member-mark-pulse",
        "the edge mark keeps its own fade, apart from the capsule's gentle pulse");
      await page.emulateMedia({ reducedMotion: "reduce" });
      await capture(page, shots, `paper-kite-member-overflow-start-${scheme}`);
      const stream = reader.locator(".cb-main-viewport");
      const streamScroll = await stream.evaluate(el => el.scrollTop);
      await scroll(0, 160);
      await position(true, true);
      assert.equal(await stream.evaluate(el => el.scrollTop), streamScroll, "the vertical wheel scrolls only the strip");
      await capture(page, shots, `paper-kite-member-overflow-middle-${scheme}`);
      await scroll(2400, 0);
      await position(true, false);
      assert.ok(await strip.evaluate(el => el.dispatchEvent(new WheelEvent("wheel", { deltaY: 100, cancelable: true }))),
        "the strip does not consume a vertical wheel event that would scroll beyond its end");
      await capture(page, shots, `paper-kite-member-overflow-end-${scheme}`);
      await waiting.and(bar.locator('[data-edge="left"]')).click();
      await position(false, true);
      await page.setViewportSize({ width: 390, height: 844 });
      await page.mouse.move(200, 180);
      await fullyShown(task, "the task count remains beside the narrow strip");
      assert.equal((await bar.boundingBox()).height, 44);
      await fullyShown(failed.and(bar.locator('[data-edge="right"]')), "error wins over waiting on the same hidden edge");
      await capture(page, shots, `paper-kite-member-overflow-${scheme}`);
      await failed.click();
      await position(true, true);
      await withinStrip(strip.locator('[data-member="wren"]'), "clicking the error mark reveals the failed member");
      await page.keyboard.press("Tab");
      const last = strip.locator('[data-member="ponderosa"]');
      await last.focus();
      await position(true, false);
      await withinStrip(last, "the focused capsule scrolls into view");
    }, scheme, 1);
  }
  await withScene(browser, base, frames.closed, async (page, reader) => {
    const cedar = reader.locator('.cb-member-capsule[data-member="cedar"]');
    await cedar.tap();
    assert.equal(await cedar.getAttribute("aria-expanded"), "true");
    await reader.getByRole("group", { name: "@cedar details" }).waitFor();
    await cedar.tap();
    assert.equal(await cedar.getAttribute("aria-expanded"), "false");
  }, "light", 1, { hasTouch: true });
  await withScene(browser, base, frames.overflow, async (page, reader) => {
    await page.setViewportSize({ width: 390, height: 844 });
    const strip = reader.locator(".cb-member-strip");
    const box = await strip.boundingBox();
    const session = await page.context().newCDPSession(page);
    const y = box.y + box.height / 2;
    const touch = (type, x) => session.send("Input.dispatchTouchEvent", { type, touchPoints: x === undefined ? [] : [{ x, y }] });
    const start = box.x + box.width - 40;
    await touch("touchStart", start);
    for (let dx = 20; dx <= 160; dx += 20) await touch("touchMove", start - dx);
    await touch("touchEnd");
    await reader.locator('.cb-member-strip[data-more-left="true"]').waitFor();
    assert.ok(await strip.evaluate(el => el.scrollLeft > 0), "touch drag scrolls the capsules");
  }, "light", 1, { hasTouch: true });
}

async function capturePanels(base, browser, corpus, shots) {
  const inbox = await readFile(join(corpus, "paper-kite-inbox.tsp"));
  const tasks = await readFile(join(corpus, "paper-kite-tasks.tsp"));
  for (const scheme of ["light", "dark"]) {
    await captureDockedHeadings(base, browser, inbox, shots, scheme);
    await withScene(browser, base, inbox, async (page, reader) => {
      const rail = reader.locator(".cb-rail");
      const panel = reader.locator('[data-id="layer.inbox"]');
      const card = panel.locator(".cb-ov-card");
      const handle = card.getByRole("separator", { name: "Resize panel" });
      await railWidth(rail, 48);
      await panelWidth(panel, 400);
      const cedar = panel.getByRole("option", { selected: true }).filter({ hasText: "@cedar" });
      const face = cedar.locator(".av-pixel-mark");
      await fullyShown(face, "My messages row avatar");
      assert.equal((await face.boundingBox()).width, 28, await cedar.getAttribute("class"));
      assert.equal(await face.getAttribute("data-avatar-palette"), "0");
      assert.equal(await face.getAttribute("aria-hidden"), "true");
      assert.equal(await cedar.locator(".cb-inbox-item-time").innerText(), "09:16:00");
      const checkDot = row => row.locator(".cb-inbox-item-time").evaluate(time => {
        const line = time.getBoundingClientRect();
        const dot = time.querySelector('[role="img"][aria-label="Unread"]').getBoundingClientRect();
        return [dot.width, dot.height, line.height, dot.top - line.top];
      });
      assert.deepEqual(await checkDot(cedar), [9, 9, 20, 5.5]);
      assert.equal(await cedar.locator(".cb-inbox-item-name").evaluate(el => getComputedStyle(el).fontWeight), "600");
      const answer = panel.getByRole("option").filter({ hasText: "The morning and afternoon exports agree." });
      assert.equal(await answer.locator(".cb-inbox-item-name").evaluate(el => getComputedStyle(el).fontWeight), "400");
      assert.equal(await answer.locator(".cb-inbox-item-unread, .cb-inbox-item-count").count(), 0);
      assert.equal(await panel.locator(".cb-inbox-item-failed .cb-inbox-item-kind").innerText(), "turn failed");
      const plan = panel.getByRole("option").filter({ hasText: "Needs approval" });
      const question = panel.getByRole("option").filter({ hasText: "Needs answer" });
      assert.equal(await panel.locator(".cb-inbox-item-tag[data-state=review]").innerText(), "Needs review");
      assert.equal(await plan.locator(".cb-inbox-item-count").innerText(), "2");
      const checkHead = async () => {
        for (const row of [plan, question]) {
          const head = row.locator(".cb-inbox-item-head");
          const coords = await head.evaluate(el => {
            const box = selector => el.querySelector(selector).getBoundingClientRect();
            const time = box(".cb-inbox-item-time"), tag = box(".cb-inbox-item-tag");
            return { overflow: el.scrollWidth - el.clientWidth, align: Math.abs((time.top + time.bottom - tag.top - tag.bottom) / 2) };
          });
          assert.equal(coords.overflow, 0, "the time and the tag fit on the first line");
          assert.ok(coords.align < 1, "the tag and time have the same center line");
          assert.deepEqual(await checkDot(row), [9, 9, 20, 5.5]);
        }
      };
      // every row is as tall as a two-line preview, whatever its text fills
      // Make sure the 320 px scene has a one-line preview.
      const checkRows = async short => {
        if (short) await panel.locator(".cb-inbox-item-preview").last().evaluate(el => { el.textContent = "Done."; });
        const rows = await panel.locator(".cb-inbox-item").evaluateAll(items => items.map(item => {
          const preview = item.querySelector(".cb-inbox-item-preview");
          const range = document.createRange();
          range.selectNodeContents(preview);
          const lines = Math.round(range.getBoundingClientRect().height / 18);
          return { height: item.getBoundingClientRect().height, lines, top: range.getBoundingClientRect().top - preview.getBoundingClientRect().top };
        }));
        const lines = new Set(rows.map(row => row.lines));
        assert.ok(lines.has(1) && lines.has(2), `one-line and two-line previews: ${JSON.stringify(rows)}`);
        const heights = rows.map(row => row.height);
        assert.ok(Math.max(...heights) - Math.min(...heights) <= 1, `rows of one height: ${heights}`);
        const tops = rows.map(row => row.top);
        assert.ok(Math.max(...tops) - Math.min(...tops) < 1 && tops[0] < 18, `the preview text stays at the top: ${tops}`);
      };
      await checkRows();
      await checkHead();
      await capture(page, shots, `paper-kite-inbox-default-${scheme}`);
      await capturePanelSeam(page, reader, panel, handle, shots, scheme);

      const max = Number(await handle.getAttribute("aria-valuemax"));
      assert.ok(max > 400 + 184, "the wide panel must fit beside the expanded rail");
      await dragPanel(page, handle, 400 - max);
      await panelWidth(panel, max);
      await checkHead();
      await capture(page, shots, `paper-kite-inbox-wide-${scheme}`);

      await rail.getByRole("button", { name: "Expand toolbar" }).press("Enter");
      await railWidth(rail, 232);
      await panelWidth(panel, max - 184);
      await capture(page, shots, `paper-kite-inbox-expanded-rail-${scheme}`);

      await page.setViewportSize({ width: 680, height: 900 });
      await rail.waitFor({ state: "hidden" });
      await panel.and(page.locator(":not([data-beside])")).waitFor();
      await handle.waitFor({ state: "hidden" });
      assert.equal((await card.boundingBox()).width, 400);
      await capture(page, shots, `paper-kite-inbox-narrow-${scheme}`);

      await page.setViewportSize(desktop);
      await railWidth(rail, 232);
      await rail.getByRole("button", { name: "Collapse toolbar" }).press("Enter");
      await railWidth(rail, 48);
      await panelWidth(panel, max);
      const search = panel.locator('[data-role="collab.view.inbox.search"]');
      await search.waitFor();
      const checkFill = async width => {
        const field = await search.boundingBox();
        const rows = await panel.locator(".cb-inbox-item").evaluateAll(items => items.map(row => {
          const fill = row.getBoundingClientRect();
          const avatar = row.querySelector(".av-pixel-mark").getBoundingClientRect();
          const time = row.querySelector(".cb-inbox-item-time").getBoundingClientRect();
          return { left: fill.left, right: fill.right, avatar: avatar.left, time: time.right };
        }));
        assert.ok(field && rows.length > 0, "the current inbox recording has a search field and rows");
        const inset = width < 399 ? 6 : 8;
        for (const row of rows) {
          assert.ok(Math.abs(row.left - field.x) <= 0.5 && Math.abs(row.right - field.x - field.width) <= 0.5, "row fill follows the search field");
          assert.ok(Math.abs(row.avatar - row.left - inset) <= 0.5 && Math.abs(row.right - row.time - inset) <= 0.5,
            `at ${width} px the avatar and time use ${inset} px insets, got ${row.avatar - row.left}/${row.right - row.time}`);
        }
      };
      await dragPanel(page, handle, max - 300);
      await panelWidth(panel, 320);
      await checkFill(320);
      await checkHead();
      await checkRows(true);
      assert.equal(await panel.getByRole("option", { name: /@finch question Needs answer/ }).count(), 1);
      assert.equal(await panel.getByRole("option", { name: /@paper-kite-report-reviewer plan Needs approval/ }).count(), 1);
      const widths = (row, sample) => row.locator(".cb-inbox-item-name").evaluate((el, sample) => {
        const original = el.textContent;
        if (sample) el.textContent = sample;
        const width = { content: el.scrollWidth, visible: el.clientWidth };
        if (sample) el.textContent = original;
        return width;
      }, sample);
      const checkNames = async width => {
        // At the minimum width an unread plan also has to fit its tag and the full time with seconds.
        const samples = [[question, "@cobalt2"], [plan, "@cobalt2"]];
        if (width > 320) samples.push([plan, "@paper-kite"]);
        for (const [row, name] of samples) {
          const { content, visible } = await widths(row, name);
          assert.ok(visible >= content, `${name} fits before the tag at ${width} px (${visible}/${content})`);
        }
      };
      await checkNames(320);
      const longName = await widths(plan);
      assert.ok(longName.visible < longName.content, "a name that cannot fit alone still truncates");
      assert.equal((await plan.locator(".cb-inbox-item-kind").boundingBox()).width, 0, "the kind gives up its space first");
      assert.equal((await plan.locator(".cb-inbox-item-preview").boundingBox()).height, 36);
      await page.mouse.move(12, 108);
      await capture(page, shots, `paper-kite-inbox-minimum-${scheme}`);
      let previous = 320;
      for (const width of [341, 360, 399]) {
        await dragPanel(page, handle, previous - width);
        await panelWidth(panel, width);
        await checkHead();
        await checkFill(width);
        await checkNames(width);
        previous = width;
      }
    }, scheme);
    await withScene(browser, base, inbox, async (page, reader) => {
      await page.setViewportSize({ ...desktop, width: 1680 });
      const panel = reader.locator('[data-id="layer.inbox"]');
      const handle = panel.getByRole("separator", { name: "Resize panel" });
      let previous = 400;
      for (const width of [420, 700]) {
        await panelWidth(panel, previous);
        await dragPanel(page, handle, previous - width);
        await panelWidth(panel, width);
        await capture(page, shots, `paper-kite-inbox-unread-${width}-${scheme}`);
        previous = width;
      }
    }, scheme);
    if (scheme === "light") await verifyInboxKeys(base, browser, corpus, shots);

    await withScene(browser, base, tasks, async (page, reader) => {
      const panel = reader.locator('[data-id="layer.board"][data-beside]');
      const handle = panel.getByRole("separator", { name: "Resize panel" });
      await panelWidth(panel, 400);
      await headingRule(panel, ".cb-tasks-head");
      await dragPanel(page, handle, -120);
      await panelWidth(panel, 520);
      await capture(page, shots, `paper-kite-tasks-wide-${scheme}`);
    }, scheme);
  }
}

async function headingRule(panel, selector = ".cb-ov-head") {
  const line = await panel.locator(selector).evaluate(head => {
    const edge = head.closest(".cb-overlay").matches(".side-left") ? "borderRightColor" : "borderLeftColor";
    const style = getComputedStyle(head);
    const color = getComputedStyle(head.closest(".cb-ov-card"))[edge];
    const headBox = head.getBoundingClientRect();
    const y = headBox.bottom - 1;
    return { actual: [style.boxShadow, style.borderBottomWidth, style.backgroundImage, style.backgroundPosition, style.backgroundSize],
      color, y, bodyTop: head.nextElementSibling.getBoundingClientRect().top,
      buttonBottom: Math.max(...Array.from(head.querySelectorAll("button"), button => button.getBoundingClientRect().bottom)) };
  });
  assert.deepEqual(line.actual, ["none", "0px", `linear-gradient(${line.color}, ${line.color})`, "50% 100%", "calc(100% - 28px) 1px"],
    "one 1 px separator inset 14 px on both sides, in the seam color");
  assert.equal(line.bodyTop, line.y + 1, "the separator sits below the entire heading");
  assert.ok(line.buttonBottom <= line.y - 4, "head button hover fills stop at least 4 px before the separator");
  return line.y;
}

// Headless Chromium cannot supply a native caption. Apply the real media rule with a sample safe area.
async function captionRule(reader, on) {
  await reader.evaluate((el, on) => {
    const query = "(display-mode: window-controls-overlay)";
    const rules = el.getRootNode().querySelector("style").sheet.cssRules;
    const caption = Array.from(rules).find(rule => rule.cssText.includes("--cb-title-width") && rule.conditionText === (on ? query : "all"));
    caption.media.mediaText = on ? "all" : query;
    el.style.setProperty("--cb-title-x", on ? "80px" : "");
    el.style.setProperty("--cb-title-width", on ? "calc(100% - 220px)" : "");
  }, on);
}

async function captureDockedHeadings(base, browser, inbox, shots, scheme) {
  await withScene(browser, base, inbox, async (page, reader) => {
    await segment(reader, "folder").click();
    const tree = reader.locator(".cb-file-sheet[data-beside]");
    const panel = reader.locator('[data-id="layer.inbox"][data-beside]');
    await tree.getByRole("treeitem", { name: "README.md" }).waitFor();
    await panel.waitFor();
    await page.mouse.move(600, 120);
    const bar = reader.locator(".cb-member-bar");
    for (const [side, row] of [[tree, tree.getByRole("treeitem").first()], [panel, panel.getByRole("option").first()]]) {
      const y = await headingRule(side);
      await row.hover();
      assert.ok((await row.boundingBox()).y >= y + 5, "the first row's hover fill starts at least 4 px below the separator");
    }
    await capture(page, shots, `paper-kite-panel-heading-tab-${scheme}`);

    await captionRule(reader, true);
    await settle(page);
    const { height, y } = await bar.boundingBox();
    for (const side of [tree, panel]) {
      assert.equal((await side.locator(".cb-ov-head").boundingBox()).y, y + height);
      await headingRule(side);
    }
    await capture(page, shots, `paper-kite-panel-heading-pwa-${scheme}`);
  }, scheme);
}

// The keys go from the focused composer to collab, which answers each with the frame it drew for that key.
async function verifyInboxKeys(base, browser, corpus, shots) {
  const frames = Object.fromEntries(await Promise.all(["", "-down", "-read", "-back"].map(async scene =>
    [scene, await readFile(join(corpus, `paper-kite-inbox-keys${scene}.tsp`))])));
  const replies = { "\x1b[B": frames["-down"], "\r": frames["-read"], "\x1b[27u": frames["-back"] };
  const keys = [];
  await withScene(browser, base, frames[""], async (page, reader) => {
    const panel = reader.locator('[data-id="layer.inbox"]');
    const rows = panel.getByRole("option");
    await rows.nth(1).waitFor();
    const handle = panel.getByRole("separator", { name: "Resize panel" });
    await panelWidth(panel, 400);
    await dragPanel(page, handle, 100);
    await panelWidth(panel, 320);
    const second = await rows.nth(1).getAttribute("data-id");
    assert.equal(await rows.first().getAttribute("aria-selected"), "true", "the list opens on its first row");
    await reader.locator('[data-id="dock.line.ed"]').click();
    await page.keyboard.press("ArrowDown");
    await panel.locator(`[data-id="${second}"][aria-selected="true"]`).waitFor();
    await page.keyboard.press("Enter");
    const thread = panel.locator('[data-id="layer.inbox.thread"]');
    await thread.waitFor();
    await thread.locator('.cb-message[data-side="start"][data-variant="bubble"]').first().waitFor();
    await panelWidth(panel, 320);
    assert.equal(await thread.locator('.cb-scroll-view').evaluate(el => el.scrollWidth - el.clientWidth), 0);
    assert.equal(await panel.getByRole("option").count(), 0, "Enter opens the picked message in place of the list");
    await headingRule(panel);
    await fullyShown(panel.locator(".cb-ov-start .cb-avatar"), "Message thread keeps its portrait");
    assert.equal(await panel.locator(".cb-ov-ic .ico").count(), 0, "The message thread does not add a toolbar icon beside the portrait");
    await capture(page, shots, "paper-kite-panel-heading-thread");
    await page.setViewportSize({ width: 390, height: 844 });
    await panel.and(page.locator(":not([data-beside])")).waitFor();
    await capture(page, shots, "paper-kite-panel-heading-thread-390");
    await page.setViewportSize(desktop);
    await panelWidth(panel, 320);
    await page.keyboard.press("Escape");
    await panel.locator(`[data-id="${second}"][aria-selected="true"]`).waitFor();
    assert.deepEqual(keys, Object.keys(replies), "the composer sends ↓, Enter and Esc to collab");
  }, "light", 1, { onInput(packet, socket) {
    if (packet.startsWith("\x1b_tsp;")) return;
    keys.push(packet);
    if (replies[packet]) socket.send(replies[packet]);
  } });
}

async function captureAvatars(base, browser, corpus, shots) {
  const identities = new Map();
  for (const scene of ["conversation", "thread", "members", "mention"]) {
    const name = `paper-kite-avatars-${scene}`;
    const recording = await readFile(join(corpus, `${name}.tsp`));
    for (const scheme of ["light", "dark"]) {
      await withScene(browser, base, recording, async (page, reader) => {
        await page.setViewportSize({ ...desktop, height: 1000 });
        await settle(page);
        let cedar;
        if (scene === "conversation") {
          const transcript = reader.locator(".cb-main-viewport");
          for (const member of ["cedar", "finch", "moss", "pebble", "juniper", "reed"]) {
            const avatar = transcript.locator(`.cb-avatar[aria-label="${member}"]`);
            await fullyShown(avatar.locator(".av-pixel-grid"), member);
            assert.equal(await avatar.getAttribute("title"), member);
            if (member === "cedar") cedar = avatar;
          }
        } else if (scene === "thread") {
          cedar = reader.locator('[data-id="layer.inbox"] .cb-ov-head .cb-avatar[aria-label="cedar"]');
        } else if (scene === "members") {
          const scopes = reader.locator('[data-id="layer.members"] .cb-picker-scopes');
          await pixelPalette(scopes.locator(".av-pixel[data-avatar-palette]"));
          cedar = scopes.locator('.cb-picker-scope[data-v="cedar"]');
          const finch = scopes.locator('.cb-picker-scope[data-v="finch"]');
          assert.notEqual(await cedar.locator(".av-pixel-grid path").getAttribute("d"),
            await finch.locator(".av-pixel-grid path").getAttribute("d"), "two distinct 16 px faces");
        } else {
          cedar = reader.locator('[data-id="layer.ac"] .cb-item').filter({ has: page.getByText("@cedar", { exact: true }) });
        }
        const face = cedar.locator(".av-pixel[data-avatar-palette]");
        await fullyShown(face, `${scene} cedar face`);
        const identity = [await face.getAttribute("data-avatar-palette"), await face.locator(".av-pixel-grid path").getAttribute("d")];
        if (scene === "conversation") identities.set(scheme, identity);
        else assert.deepEqual(identity, identities.get(scheme), `cedar has one identity: ${scene} ${scheme}`);
        await capture(page, shots, `${name}-${scheme}`);
      }, scheme);
      if (scene === "conversation") {
        for (const scale of [1, 2]) await pixelSharpness(base, browser, recording, shots, scheme, scale);
      }
    }
  }
}

async function capturePoll(base, browser, corpus, shots) {
  for (const [scene, selected, enabled] of [["empty", null, false], ["picked", "Every open task, parents too", true],
    ["none", "None of these", false], ["reason", "None of these", true]]) {
    const recording = await readFile(join(corpus, `paper-kite-poll-${scene}.tsp`));
    for (const scheme of ["light", "dark"]) {
      await withScene(browser, base, recording, async (page, reader) => {
        const card = reader.locator('[data-role="collab.view.poll"]');
        const vote = card.getByRole("button", { name: "Vote", exact: true });
        const band = card.locator(".cb-decision-band");
        await card.getByText("1 of 4 voted").waitFor();
        assert.equal(await vote.isEnabled(), enabled, scene);
        assert.deepEqual(await card.getByRole("radio", { checked: true }).locator(".q-label").allTextContents(), selected ? [selected] : []);
        assert.equal(await card.getByRole("radio").last().locator(".q-label").textContent(), "None of these");
        for (const viewport of [desktop, { width: 390, height: 844 }]) {
          await page.setViewportSize(viewport);
          await settle(page);
          await fullyShown(card, `${scene} poll at ${viewport.width} px`);
          const layout = await card.evaluate(el => {
            const status = el.querySelector(".cb-decision-status").getBoundingClientRect();
            const actions = el.querySelector(".cb-decision-actions").getBoundingClientRect();
            return { avatar: el.querySelector(".cb-avatar").getBoundingClientRect().width,
              overflow: [el, ...el.querySelectorAll(".cb-decision-head, .cb-decision-body, .cb-decision-band")].some(n => n.scrollWidth > n.clientWidth),
              rows: new Set([...el.querySelectorAll(".cb-decision-actions button")].map(b => b.getBoundingClientRect().top)).size,
              wrapped: actions.top >= status.bottom };
          });
          assert.deepEqual(layout, { avatar: 20, overflow: false, rows: 1, wrapped: viewport.width === 390 });
          await pollContrast(band);
          if (scene === "picked") {
            const row = card.getByRole("radio", { checked: false }).first();
            for (const hover of [false, true]) {
              if (hover) await row.hover();
              const ring = await row.evaluate(choiceRing);
              assert.ok(ring.hover === hover && ring.width && ring.contrast >= 3, JSON.stringify({ scheme, viewport, ring }));
            }
            await page.mouse.move(0, 0);
          }
          if (scene !== "reason") await capture(page, shots, `paper-kite-poll-${scene}-${scheme}-${viewport.width}`);
        }
      }, scheme);
    }
  }
}

async function pollContrast(band) {
  const results = await band.evaluate(el => {
    const canvas = document.createElement("canvas");
    canvas.width = canvas.height = 1;
    const ctx = canvas.getContext("2d", { willReadFrequently: true });
    const light = (ink, ...fills) => {
      ctx.clearRect(0, 0, 1, 1);
      for (const color of [...fills, ink]) {
        ctx.fillStyle = color;
        ctx.fillRect(0, 0, 1, 1);
      }
      const rgb = ctx.getImageData(0, 0, 1, 1).data;
      return [.2126, .7152, .0722].reduce((sum, weight, i) => {
        const s = rgb[i] / 255;
        return sum + weight * (s <= .04045 ? s / 12.92 : ((s + .055) / 1.055) ** 2.4);
      }, .05);
    };
    const background = getComputedStyle(el).backgroundColor;
    return [...el.querySelectorAll(".cb-decision-status, .cb-button")].map(part => {
      const style = getComputedStyle(part);
      const fills = [background, style.backgroundColor];
      const ink = light(style.color, ...fills), fill = light("transparent", ...fills);
      return [part.textContent, Math.max(ink, fill) / Math.min(ink, fill)];
    });
  });
  for (const [text, contrast] of results) assert.ok(contrast >= 4.5, `${text} band contrast: ${contrast.toFixed(2)}:1`);
}

async function pixelPalette(faces) {
  const tones = await faces.evaluateAll(faces => {
    const canvas = document.createElement("canvas");
    canvas.width = canvas.height = 1;
    const ctx = canvas.getContext("2d", { willReadFrequently: true });
    const light = color => {
      ctx.fillStyle = color;
      ctx.fillRect(0, 0, 1, 1);
      const weights = [.2126, .7152, .0722];
      return [...ctx.getImageData(0, 0, 1, 1).data].slice(0, 3).reduce((sum, byte, i) => {
        const s = byte / 255;
        return sum + weights[i] * (s <= .04045 ? s / 12.92 : ((s + .055) / 1.055) ** 2.4);
      }, 0) + .05;
    };
    return faces.map(face => {
      const style = getComputedStyle(face);
      const ink = light(style.color), fill = light(style.backgroundColor);
      return [Number(face.dataset.avatarPalette), Math.max(ink, fill) / Math.min(ink, fill)];
    });
  });
  assert.deepEqual(tones.map(([slot]) => slot).sort((a, b) => a - b), Array.from({ length: 10 }, (_, i) => i));
  for (const [slot, contrast] of tones) assert.ok(contrast >= 3, `palette ${slot}: ${contrast.toFixed(2)}:1`);
}

async function pixelSharpness(base, browser, recording, shots, scheme, scale) {
  await withScene(browser, base, recording, async (page, reader) => {
    const avatar = reader.locator('.cb-main-viewport .cb-avatar[aria-label="cedar"]');
    await avatar.locator(".av-pixel-grid").waitFor();
    const sizeStrip = await avatar.evaluate((avatar, sizes) => {
      const strip = document.createElement("div");
      strip.style.cssText = "position:fixed;top:0;left:0;z-index:100;display:flex;align-items:center;gap:8px;padding:8px;background:var(--page)";
      for (const size of sizes) {
        const clone = avatar.cloneNode(true);
        clone.classList.remove("s-xs", "s-sm", "s-md", "s-lg");
        clone.classList.add(`s-${size}`);
        strip.append(clone);
      }
      avatar.closest(".cb-reader").append(strip);
      const { x, y, width, height } = strip.getBoundingClientRect();
      const grids = [...strip.children].map(face => {
        const svg = face.querySelector(".av-pixel-grid");
        const rect = svg.getBoundingClientRect();
        return { face: face.getBoundingClientRect().width, x: rect.x - x, y: rect.y - y, edge: rect.width };
      });
      return { clip: { x, y, width, height }, grids };
    }, ["xs", "sm", "md", "lg"]);
    const { clip, grids } = sizeStrip;
    assert.deepEqual(grids.map(grid => grid.face), [16, 20, 28, 36]);
    const png = await page.screenshot({ clip, path: join(shots, `paper-kite-avatars-pixels-${scheme}-${scale}x.png`) });
    const paints = await page.evaluate(async ({ png, grids, scale }) => {
      const image = new Image();
      image.src = `data:image/png;base64,${png}`;
      await image.decode();
      const canvas = document.createElement("canvas");
      canvas.width = image.width;
      canvas.height = image.height;
      const ctx = canvas.getContext("2d", { willReadFrequently: true });
      ctx.drawImage(image, 0, 0);
      return grids.map(({ x, y, edge }) => {
        const side = edge * scale;
        const bytes = ctx.getImageData(Math.round(x * scale), Math.round(y * scale), side, side).data;
        const colors = new Set();
        for (let i = 0; i < bytes.length; i += 4) colors.add((bytes[i] << 16) | (bytes[i + 1] << 8) | bytes[i + 2]);
        return { cell: side / 5, colors: colors.size };
      });
    }, { png: png.toString("base64"), grids, scale });
    for (const { cell, colors } of paints) {
      assert.ok(Number.isInteger(cell) && cell >= scale, `whole device pixels per cell at ${scale}×`);
      assert.equal(colors, 2, `only cell and face colors inside the grid at ${scale}×`);
    }
  }, scheme, scale);
}

async function capturePanelSeam(page, reader, panel, handle, shots, scheme) {
  const card = panel.locator(".cb-ov-card");
  const { x, y } = await card.boundingBox();
  const edge = 24;
  const clip = { x: x - edge, y, width: 144, height: 96 };
  assert.equal((await handle.boundingBox()).width, 6);
  assert.equal(await handle.evaluate(el => getComputedStyle(el).cursor), "col-resize");
  const colors = await card.evaluate(el => {
    const style = getComputedStyle(el);
    const swatch = document.createElement("span");
    swatch.style.color = "var(--cb-c-accent)";
    el.append(swatch);
    const accent = getComputedStyle(swatch).color;
    swatch.remove();
    const ctx = document.createElement("canvas").getContext("2d");
    return [style.borderLeftColor, accent, style.backgroundColor].map(color => {
      ctx.fillStyle = color;
      ctx.fillRect(0, 0, 1, 1);
      return [...ctx.getImageData(0, 0, 1, 1).data];
    });
  });
  const [divider, accent, fill] = colors;
  const strips = async (path) => {
    const png = await page.screenshot({ clip, path });
    return page.evaluate(async ({ png, edge }) => {
      const image = new Image();
      image.src = `data:image/png;base64,${png}`;
      await image.decode();
      const ctx = document.createElement("canvas").getContext("2d");
      ctx.drawImage(image, 0, 0);
      return [2, 32].map(y => [...ctx.getImageData(edge - 2, y, 5, 1).data]);
    }, { png: png.toString("base64"), edge });
  };
  for (const trim of [false, true]) {
    await reader.evaluate((el, trim) => {
      if (trim) el.style.setProperty("--cb-reader-window-trim", '""');
      else el.style.removeProperty("--cb-reader-window-trim");
    }, trim);
    await page.mouse.move(380, 12);
    const shot = state => trim ? join(shots, `paper-kite-inbox-seam-${scheme}-${state}.png`) : undefined;
    const [corner, rest] = await strips(shot("rest"));
    assert.deepEqual(rest.slice(8), [...divider, ...fill, ...fill], "only the card border shows at rest");
    assert.deepEqual(rest.slice(0, 4), rest.slice(4, 8), "no line on the conversation side of the border");
    assert.deepEqual(corner.slice(8), rest.slice(8), "the straight border reaches the top of the card");
    const active = [...rest.slice(0, 8), ...accent, ...rest.slice(12)];
    const checkActive = async state => {
      const [top, seam] = await strips(shot(state));
      assert.deepEqual(seam, active, `${state} draws the accent on the border and nowhere else`);
      assert.deepEqual(top, active, `${state} reaches the top without adding a second line`);
    };
    await handle.hover();
    await checkActive("hover");
    await page.mouse.down();
    try {
      assert.ok(await handle.evaluate(el => el.classList.contains("held")));
      await checkActive("drag");
    } finally {
      await page.mouse.up();
    }
    await page.mouse.move(380, 12);
    await page.keyboard.press("Tab");
    await handle.focus();
    assert.ok(await handle.evaluate(el => el.matches(":focus-visible")));
    await checkActive("focus");
    await handle.blur();
  }
  await reader.evaluate(el => el.style.removeProperty("--cb-reader-window-trim"));
  await handle.press("ArrowLeft");
  await panelWidth(panel, 408);
  await handle.press("ArrowRight");
  await panelWidth(panel, 400);
  await handle.blur();
}

async function captureRailJoin(page, reader, edge, shots, name) {
  const bounds = await edge.boundingBox();
  const divider = bounds.x + bounds.width - 1;
  const geometry = () => reader.locator(":is(.cb-main-area, .cb-dock, .cb-rail-brand, .cb-ov-head, .cb-member-bar)").evaluateAll(nodes =>
    nodes.map(el => el.getBoundingClientRect().toJSON()));
  const tab = await geometry();
  await reader.evaluate(el => el.style.setProperty("--cb-reader-window-trim", '""'));
  try {
    await settle(page);
    assert.deepEqual(await geometry(), tab, `${name}: the top line does not change layout`);
    const image = await page.screenshot({ clip: { x: divider - 16, y: 0, width: 32, height: 16 },
      path: join(shots, `paper-kite-join-${name}.png`) });
    const rows = await reader.evaluate(async (el, png) => {
      const image = new Image();
      image.src = `data:image/png;base64,${png}`;
      await image.decode();
      const canvas = new OffscreenCanvas(image.width, image.height);
      const ctx = canvas.getContext("2d", { willReadFrequently: true });
      ctx.drawImage(image, 0, 0);
      return [0, 1].map(y => [...ctx.getImageData(15, y, 3, 1).data]);
    }, image.toString("base64"));
    const [top, below] = rows;
    const [panel, line, body] = [below.slice(0, 4), below.slice(4, 8), below.slice(8)];
    assert.notDeepEqual(line, panel, `${name}: the line is visible against the panel`);
    assert.notDeepEqual(line, body, `${name}: the line is visible against the conversation`);
    assert.deepEqual(top, [...panel, ...line, ...line], `${name}: the top line meets the 1 px seam`);
  } finally {
    await reader.evaluate(el => el.style.removeProperty("--cb-reader-window-trim"));
  }
}

async function panelWidth(panel, width) {
  const beside = panel.and(panel.page().locator("[data-beside]"));
  await beside.locator(`.cb-panel-resize[aria-valuenow="${width}"]:not([hidden])`).waitFor();
  assert.equal((await beside.locator(".cb-ov-card").boundingBox()).width, width);
}

async function dragPanel(page, handle, delta) {
  const { x, y, width, height } = await handle.boundingBox();
  await page.mouse.move(x + width / 2, y + height / 2);
  await page.mouse.down();
  await page.mouse.move(x + width / 2 + delta, y + height / 2, { steps: 8 });
  await page.mouse.up();
  await page.mouse.move(380, 12);
}

export async function withScene(browser, base, recording, run, colorScheme = "light", deviceScaleFactor = 1,
  { hasTouch = false, onAction, onConnect, onInput, onSelect, appPage } = {}) {
  const page = appPage ?? await browser.newPage({ viewport: desktop, colorScheme, deviceScaleFactor, reducedMotion: "reduce", hasTouch });
  try {
    page.setDefaultTimeout(5000);
    const faults = [];
    page.on("pageerror", error => faults.push(error.message));
    const key = "a".repeat(64);
    await page.route("**/files", async route => {
      assert.deepEqual(route.request().postDataJSON(), { path: "" });
      await route.fulfill({ json: { entries: [{ name: "fixtures", dir: true }, { name: "README.md" }], more: 0 } });
    });
    await page.routeWebSocket("**/live", socket => {
      socket.onMessage(message => {
        if (message === '{"t":"code","code":"123456","files":true}') {
          socket.send(JSON.stringify({ t: "open", key, files: { token: key, max_bytes: 4096 } }));
          socket.send(recording);
          onConnect?.(socket);
        } else if (Buffer.isBuffer(message)) {
          // An input the page numbers comes in one packet with its `typing` and `typed` events.
          const keys = message.toString().replace(/\x1b_tsp;e;([^\x1b]*)\x1b\\/g, (_, body) => {
            const event = JSON.parse(body);
            if (event.ev === "action") onAction?.(event, socket);
            if (event.ev === "select") onSelect?.(event, socket);
            return "";
          });
          if (keys) onInput?.(keys, socket);
        }
      });
      socket.send(JSON.stringify({ t: "hello", page: key, files: true }));
    });
    await page.goto(`${base}/live.html`);
    await page.locator("#code").fill("123456");
    const reader = page.locator('.cb-reader[data-mode="inline"]');
    await reader.waitFor();
    await run(page, reader);
    assert.deepEqual(faults, []);
  } finally {
    if (!appPage) await page.close();
  }
}

async function settle(page) {
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
}

async function capture(page, shots, scene) {
  await settle(page);
  const path = join(shots, `${scene}.png`);
  await page.screenshot({ path });
  const { width, height } = page.viewportSize();
  console.log(`Chromium: ${path} (live inline, ${width}×${height})`);
}

// Holds every finite motion under the reader at 1/part of its time.
async function railAt(reader, part) {
  return reader.evaluate((el, part) => {
    const moving = el.getAnimations({ subtree: true }).filter(motion => motion.effect.getComputedTiming().endTime !== Infinity);
    for (const motion of moving) {
      motion.pause();
      motion.currentTime = motion.effect.getTiming().duration / part;
    }
    // The rail keeps its open box and a clip shows the part the eye sees.
    const rail = el.querySelector(".cb-rail"), clip = /^inset\(\S+ ([\d.]+)px/.exec(getComputedStyle(rail).clipPath);
    return { count: moving.length, box: rail.getBoundingClientRect().width, rail: rail.getBoundingClientRect().width - (clip ? parseFloat(clip[1]) : 0) };
  }, part);
}

// Usage is a quiet seg in Tern's bar; in the rail it draws in the same ink as the other doors.
async function sameDoorInk(rail, where) {
  const ink = key => segment(rail, key).evaluate(el => [el, el.querySelector(".ico"), el.querySelector(".cb-rail-label")].map(part => getComputedStyle(part).color));
  assert.deepEqual(await ink("spend"), await ink("folder"), `Usage must draw in the ink of Project files ${where}`);
}

async function checkRailOrder(rail, project) {
  assert.deepEqual(await rail.locator(":is(.cb-rail-doors, .cb-rail-bottom) > .cb-rail-item > .cb-rail-label").allTextContents(),
    [project, "Messages", "Tasks", "Members", "Branches", "Work Tape", "Usage", "Notifications", "Theme", "Help"]);
}

async function checkRailBrand(rail, project) {
  const brand = rail.locator(".cb-rail-brand"), door = segment(rail, "folder"), label = door.locator(".cb-rail-label");
  const parts = await brand.evaluate(el => Array.from(el.querySelectorAll("i, b, .cb-rail-toggle"), part => {
    const { x, y, width, height } = part.getBoundingClientRect();
    return { x, center: y + height / 2, width, height };
  }));
  assert.equal(parts.length, 3);
  const [logo, wordmark, control] = parts;
  assert.equal(logo.width, 24);
  assert.equal(logo.height, 24);
  assert.ok(logo.x < wordmark.x && wordmark.x < control.x && parts.every(part => Math.abs(part.center - logo.center) <= 1),
    "logo, wordmark and control sit on the same line");
  assert.equal((await brand.boundingBox()).height, 44);
  assert.equal(await segment(rail, "keys").locator(".cb-rail-value").count(), 0, "Help has no value");
  const version = brand.locator(".cb-rail-brand-version");
  await fullyShown(version, "the version sits by the wordmark");
  assert.match(await version.textContent(), /^v\S+$/);
  assert.deepEqual(await version.evaluate(el => {
    const style = getComputedStyle(el);
    return [style.fontSize, style.fontWeight, style.fontVariantNumeric];
  }), ["12px", "400", "tabular-nums"]);
  const versionBox = await version.boundingBox();
  const gap = versionBox.x - (wordmark.x + wordmark.width);
  assert.ok(gap >= 6 && gap <= 8 && versionBox.x + versionBox.width < control.x, "the version fits between the wordmark and toggle");
  assert.ok(await brand.evaluate(el => {
    const name = el.querySelector("b"), version = el.querySelector(".cb-rail-brand-version"), toggle = el.querySelector("button");
    const text = name.firstChild, original = text.data;
    const width = version.getBoundingClientRect().width, right = toggle.getBoundingClientRect().right;
    text.data = original.repeat(20);
    const fits = name.scrollWidth > name.clientWidth && getComputedStyle(name).textOverflow === "ellipsis" &&
      version.getBoundingClientRect().width === width && toggle.getBoundingClientRect().right === right;
    text.data = original;
    return fits;
  }), "a long wordmark truncates without moving the toggle or shrinking the version");
  await fullyShown(label, "project door label");
  assert.equal(await label.textContent(), project);
  assert.equal(await door.getAttribute("aria-label"), `Project files: ${project}`);
  assert.deepEqual(await label.evaluate(el => {
    const style = getComputedStyle(el), wordmark = getComputedStyle(el.closest("nav").querySelector(".cb-rail-brand b"));
    return [style.whiteSpace, style.textOverflow, style.color === wordmark.color, style.fontWeight === wordmark.fontWeight];
  }), ["nowrap", "ellipsis", true, true]);
}

async function railWidth(rail, width, pinned = width === 232) {
  const state = pinned ? "[data-expanded]" : width === 232 ? "[data-peek]:not([data-expanded])" : ":not([data-expanded], [data-peek])";
  await rail.and(rail.page().locator(state)).and(rail.page().locator(":not([data-moving])")).waitFor();
  await rail.evaluate(el => Promise.all(el.getAnimations().map(motion => motion.finished)));
  assert.equal((await rail.boundingBox()).width, width);
}

async function fullyShown(locator, detail) {
  await locator.waitFor({ timeout: 5000 });
  assert.equal(await locator.count(), 1, detail);
  const geometry = await locator.evaluate(node => {
    const box = node.getBoundingClientRect();
    const viewport = node.closest(".cb-main-viewport")?.getBoundingClientRect();
    return { box: box.toJSON(), bounds: [0, viewport?.top ?? 0, innerWidth, viewport?.bottom ?? innerHeight],
      shown: getComputedStyle(node).visibility === "visible" };
  });
  const { box, bounds: [left, top, right, bottom], shown } = geometry;
  assert.ok(shown && box.width > 0 && box.height > 0 && box.left >= left && box.right <= right && box.top >= top - 1 && box.bottom <= bottom + 1,
    `${detail} must fit in the captured frame: ${JSON.stringify(geometry)}`);
}
