import assert from "node:assert/strict";
import { join } from "node:path";
import { installKindPage } from "./kind-browser.mjs";

const node = (id, k, p = {}, c = []) => ({ id, k, p, c });
const names = ["cedar", "maple", "birch", "aspen", "hazel", "rowan", "alder", "linden", "willow", "juniper"];
const bar = node("layer.member-bar", "col", { role: "collab.member-bar" }, names.map((ref, i) =>
  node(`layer.member-bar.${ref}`, "col", { role: "collab.view.tray.card", ref, item: "agent", status: i % 3 ? "done" : "running" }, [
    node(`layer.member-bar.${ref}.avatar`, "avatar", { variant: "pixel", text: ref, seed: ref, palette: i % 4 })])));
const draw = bar => [{ dir: "out", verb: "o", body: { id: "s1", role: "demo.chat" } }, { dir: "out", verb: "f", body: { sf: "s1", s: 1, ops: [
  ["add", "main", "s1", null, node("main", "col", {}, Array.from({ length: 40 }, (_, i) => node(`main.${i}`, "md", { text: `Transcript line ${i + 1}` })))],
  ["add", "dock", "s1", null, node("dock", "col", {}, [node("dock.line", "col", { composerPart: "composer" },
    [node("dock.line.ed", "editor", { placeholder: "Message the group" })])])],
  ["add", "layer", "s1", null, node("layer", "col", {}, [bar])]] } }];
const records = draw(bar);
/** Tasks for the bar. Many of them are drawn as groups. */
const withTasks = (done, active) => draw({ ...bar, c: [...bar.c, node("layer.member-bar.tasks", "checklist", { mode: "topbar", taskLinks: true,
  phases: [{ id: "tasks", items: Array.from({ length: done + active }, (_, i) => ({ id: String(i + 1), text: `Task ${i + 1}`, status: i < active ? "active" : "done" })) }] })] });

/** The Windows window with its tab row hidden: the app draws the window's three buttons over the last 138 px of the bar. */
async function verifyRightButtons(page, engine, shots) {
  const right = 138, region = (reader, part) => reader.evaluate((reader, part) =>
    [...new Set([...reader.querySelectorAll(part)].map(el => getComputedStyle(el).getPropertyValue("app-region")))], part);
  for (const dark of [false, true]) for (const width of [1100, 390]) for (const [kind, done, active] of [["empty", 0, 0], ["full", 4, 0], ["grouped", 298, 2]]) {
    const label = `${engine}-right-${dark ? "dark" : "light"}-${width}-${kind}`;
    await page.setViewportSize({ width, height: 720 });
    await page.evaluate(({ records, dark }) => {
      localStorage.setItem("fixture tab row", "closed");
      return window.drawKind(records, dark, 300, { reader: true, height: 720, liveMemberBar: true,
        rail: { extras: "extras", name: "paper-kite", logo: "/assets/favicon.svg", storageKey: "fixture tab row" } });
    }, { records: withTasks(done, active), dark });
    const reader = page.locator(".cb-reader"), task = reader.locator(".cb-member-task");
    const bar = reader.locator(".cb-member-bar"), strip = reader.locator(".cb-member-strip");
    const picture = () => page.screenshot({ clip: { x: 0, y: 0, width, height: 44 } });
    const before = await picture();
    await page.evaluate(() => window.setTabs(true, "0px", "138px"));
    const edge = async part => { const { x, width } = await part.boundingBox(); return x + width; };
    assert.equal(await edge(bar), width - right, `${label}: the bar ends before the window's buttons`);
    assert.ok(await edge(task) <= width - right, `${label}: the task button ends before them`);
    assert.ok(await edge(strip) <= (await task.boundingBox()).x, `${label}: the names end before the tasks`);
    const inside = await task.evaluate(task => Math.max(...[...task.querySelectorAll("*")].map(part => part.getBoundingClientRect().right)));
    assert.ok(inside <= width - right, `${label}: the count and the marks are not under them`);
    if (engine !== "webkit") {
      for (const part of [".cb-member-bar", ".cb-member-strip-wrap"]) assert.deepEqual(await region(reader, part), ["drag"], `${label}: ${part} moves the window`);
      for (const part of [".cb-member-capsule", ".cb-show-tabs", ".cb-member-bar > .cb-checklist"]) {
        assert.deepEqual(await region(reader, part), ["no-drag"], `${label}: ${part} takes the pointer`);
      }
    }
    if (kind !== "empty") {
      await task.click();
      const list = reader.locator(".cb-member-checklist");
      await list.waitFor();
      const box = await list.boundingBox();
      assert.ok(box.x >= 0 && box.x + box.width <= width - right && box.y >= 44, `${label}: the open list is in the window, below the bar`);
    }
    if (shots) await page.screenshot({ path: join(shots, `tab-row-${label}.png`), clip: { x: 0, y: 0, width, height: 200 } });
    if (kind !== "empty") {
      await page.keyboard.press("Escape");
      await reader.locator(".cb-member-checklist").waitFor({ state: "detached" });
    }
    await page.mouse.move(width / 2, 400);
    await page.evaluate(() => window.setTabs(false, "0px"));
    assert.ok(before.equals(await picture()), `${label}: the bar goes back`);
  }
}

/** The page of a desktop window whose tab row is hidden: `controls` is the room for the macOS window's buttons. */
export async function verifyTabRow(base, engine, browser, shots) {
  const page = await browser.newPage({ viewport: { width: 1100, height: 720 }, reducedMotion: "reduce" });
  try {
    await page.goto(`${base}/framework.html`);
    await installKindPage({ evaluate: expression => page.evaluate(expression) });
    await page.evaluate(() => {
      window.told = [];
      for (const name of ["show-tabs", "window-drag", "window-zoom"]) window.addEventListener(name, () => window.told.push(name));
      window.setTabs = async (hidden, controls, right = "0px") => {
        const root = document.documentElement;
        root.toggleAttribute("data-tabs-hidden", hidden);
        root.style.setProperty("--cb-window-controls", controls);
        root.style.setProperty("--cb-window-controls-right", right);
        await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      };
    });
    const told = () => page.evaluate(() => window.told.splice(0));
    const surface = page.locator(".cb-reader"), button = page.getByRole("button", { name: "Show tabs" });
    const layout = () => surface.evaluate(reader => {
      const box = el => { const { left, right, top, bottom } = el.getBoundingClientRect(); return { left, right, top, bottom }; };
      const bar = reader.querySelector(".cb-member-bar"), button = bar.querySelector(".cb-show-tabs");
      return { bar: box(bar), strip: box(bar.querySelector(".cb-member-strip")), first: box(bar.querySelector(".cb-member-capsule")),
        task: box(bar.querySelector(".cb-member-task")), main: box(reader.querySelector(".cb-main-area")), button: button && box(button),
        cut: bar.querySelector(".cb-member-strip").hasAttribute("data-more-right"), region: getComputedStyle(bar).getPropertyValue("app-region"),
        rail: reader.querySelector(".cb-rail")?.getBoundingClientRect().top };
    });

    // A narrow page has no toolbar.
    for (const dark of [false, true]) for (const [width, toolbar] of [[1100, "closed"], [1100, "open"], [390, "none"]]) {
      const label = `${engine}-${dark ? "dark" : "light"}-${width}-${toolbar}`;
      await page.setViewportSize({ width, height: 720 });
      await page.evaluate(({ records, dark, toolbar }) => {
        localStorage.setItem("fixture tab row", toolbar);
        return window.drawKind(records, dark, 300, { reader: true, height: 720, liveMemberBar: true,
          rail: { extras: "extras", name: "paper-kite", logo: "/assets/favicon.svg", storageKey: "fixture tab row" } });
      }, { records, dark, toolbar });
      const picture = () => page.screenshot({ clip: { x: 0, y: 0, width, height: 44 } });
      const before = await layout(), pixels = await picture();
      const toolbarPixels = before.bar.left && await page.screenshot({ clip: { x: 0, y: 0, width: before.bar.left, height: 720 } });
      assert.equal(before.button, null, `${label}: a page with its tab row has no button`);
      assert.equal(before.rail, toolbar === "none" ? undefined : 0, `${label}: the toolbar starts at the top`);
      // 88 to 0 is also the change to fullscreen.
      for (const controls of [88, 0]) {
        await page.evaluate(controls => window.setTabs(true, `${controls}px`), controls);
        const now = await layout(), left = controls || before.bar.left;
        assert.deepEqual([now.bar.left, now.bar.right, now.bar.top, now.bar.bottom], [left, width, 0, 44], `${label}-${controls}: the bar`);
        // The window's buttons are wider than the closed toolbar. Without them the toolbar stays as it is.
        assert.equal(now.rail, controls && before.rail !== undefined ? 44 : before.rail, `${label}-${controls}: the toolbar`);
        if (!controls && toolbar !== "none") {
          const rail = await page.screenshot({ clip: { x: 0, y: 0, width: left, height: 720 } });
          assert.ok(rail.equals(toolbarPixels), `${label}: the toolbar has the pixels that it had`);
        }
        assert.deepEqual([now.button.left, now.button.right - now.button.left], [left + 12, 24], `${label}-${controls}: the button`);
        assert.equal(now.button.top + now.button.bottom, now.first.top + now.first.bottom, `${label}-${controls}: the button is in line with the names`);
        assert.ok(now.strip.left >= now.button.right && now.first.left >= now.button.right, `${label}-${controls}: the names are after the button`);
        assert.ok(now.strip.right <= now.task.left && now.task.right <= width, `${label}-${controls}: the names end before the tasks`);
        assert.ok(width > 390 || now.cut, `${label}-${controls}: the names that have no room are cut`);
        assert.equal(now.main.top, before.main.top, `${label}-${controls}: the transcript stays`);
        assert.ok(controls || now.region !== "drag", `${label}: WebView2 does not move the window from the bar`);
        if (shots) await page.screenshot({ path: join(shots, `tab-row-${label}-${controls}.png`), clip: { x: 0, y: 0, width, height: 200 } });
      }
      await page.evaluate(() => window.setTabs(false, "0px"));
      assert.deepEqual(await layout(), before, `${label}: the bar goes back`);
      assert.ok(pixels.equals(await picture()), `${label}: the bar has the pixels that it had`);
    }

    // Beside the macOS window's buttons a narrow bar's names keep their share, `share`, until only the smallest gap is left before
    // the tasks. Then they end at that gap.
    for (const [width, done, active, share] of [[390, 0, 0, 294], [390, 4, 0, 294], [390, 298, 2, 294], [500, 0, 0, 383], [500, 298, 2, 383], [640, 298, 2, 481]]) {
      const label = `${engine}-left-${width}-${done + active}`;
      await page.setViewportSize({ width, height: 720 });
      await page.evaluate(records => window.drawKind(records, false, 300, { reader: true, height: 720, liveMemberBar: true }), withTasks(done, active));
      await page.evaluate(() => window.setTabs(true, "88px"));
      if (shots) await page.screenshot({ path: join(shots, `tab-row-${label}.png`), clip: { x: 0, y: 0, width, height: 44 } });
      const { strip, task } = await layout(), end = Math.min(share, task.left - 16);
      assert.ok(Math.abs(strip.right - end) < 1, `${label}: the names end at ${strip.right}, not at ${end}`);
      await page.evaluate(() => window.setTabs(false, "0px"));
    }

    await page.setViewportSize({ width: 1100, height: 720 });
    await page.evaluate(({ records }) => {
      localStorage.setItem("fixture tab row", "closed");
      return window.drawKind(records, false, 300, { reader: true, height: 720, liveMemberBar: true,
        rail: { extras: "extras", name: "paper-kite", logo: "/assets/favicon.svg", storageKey: "fixture tab row" } });
    }, { records });
    await page.evaluate(() => window.setTabs(true, "0px"));
    // The page finds the pointer that hid the row on the toolbar. An open toolbar would cover the button, so it stays closed
    // until the pointer has left it.
    const peek = page.locator(".cb-rail[data-peek]");
    await page.mouse.move(24, 18);
    await page.mouse.move(26, 60);
    await page.waitForTimeout(1200);
    assert.equal(await peek.count(), 0, `${engine}: the toolbar opened under the pointer that hid the row`);
    await button.click();
    assert.deepEqual(await told(), ["show-tabs"], `${engine}: the button is free`);
    // After the button the page takes no pointer before a move on the screen or a press. Here WebKit's events have no place on the screen.
    await page.mouse.click(600, 300);
    await page.mouse.move(24, 300);
    await peek.waitFor();
    await page.mouse.move(600, 300);
    await peek.waitFor({ state: "detached" });

    // The keys stay in the message box while the person uses the bar with the mouse.
    await page.evaluate(() => window.setTabs(true, "88px"));
    const focus = () => surface.evaluate(reader => reader.getRootNode().activeElement?.className ?? "");
    await page.locator('[data-id="dock.line.ed"]').click();
    await page.waitForTimeout(50); // The page gives the key box the focus after the release.
    const composer = await focus();
    assert.ok(composer, `${engine}: the message box has the focus`);
    await button.click();
    assert.deepEqual(await told(), ["show-tabs"]);
    const { task } = await layout();
    await page.mouse.click(task.left - 20, 30);
    assert.deepEqual(await told(), ["window-drag"], `${engine}: the empty space before the tasks moves the window`);
    await page.mouse.dblclick(task.left - 20, 30);
    assert.deepEqual(await told(), ["window-drag", "window-zoom"]);
    await page.mouse.click(task.left - 20, 60);
    assert.deepEqual(await told(), [], `${engine}: below the bar nothing moves the window`);
    await page.locator('[data-id="dock.line.ed"]').click();
    await page.waitForTimeout(50);
    await page.mouse.click(task.left - 20, 30);
    assert.equal(await focus(), composer, `${engine}: the message box keeps the focus`);
    await told();

    // A key press first: the browser then draws a script focus as a keyboard one, as after Tab.
    await page.keyboard.press("Shift");
    await button.focus();
    await page.keyboard.press("Enter");
    assert.deepEqual(await told(), ["show-tabs"], `${engine}: the button works with the keyboard`);
    // The app shows the row, and the button goes with the focus. The next letter is for the group.
    await page.evaluate(() => { window.kindEvents.length = 0; return window.setTabs(false, "0px"); });
    await page.keyboard.press("e");
    await page.waitForFunction(() => window.kindEvents.length > 0);
    assert.match(JSON.stringify(await page.evaluate(() => window.kindEvents)), /"k":"e"/, `${engine}: a letter reaches the message box`);
    // The last check, because it moves the pointer.
    await verifyRightButtons(page, engine, shots);
  } finally {
    await page.close();
  }
}
