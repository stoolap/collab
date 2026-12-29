import assert from "node:assert/strict";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { withScene } from "./today-browser.mjs";

async function chartTip(reader, mark) {
  assert.equal(await mark.getAttribute("title"), null);
  assert.ok(await mark.getAttribute("aria-label"));
  await mark.hover();
  const tip = reader.locator(".cb-chart-tip:popover-open");
  await tip.waitFor();
  assert.equal(await tip.count(), 1);
  const inside = await tip.evaluate(el => {
    const t = el.getBoundingClientRect();
    const p = el.closest(".cb-usage-window")?.getBoundingClientRect();
    return t.left >= Math.max(0, p?.left ?? 0) && t.right <= Math.min(innerWidth, p?.right ?? Infinity)
      && t.top >= Math.max(0, p?.top ?? 0) && t.bottom <= Math.min(innerHeight, p?.bottom ?? Infinity);
  });
  assert.ok(inside, "the chart card stays in the window and viewport");
  return tip;
}

function editFrame(recording, update) {
  return Buffer.from(recording.toString().replace(/(\x1b_tsp;f;)([^\x1b]+)(\x1b\\)/, (_, start, json, end) => {
    const frame = JSON.parse(json);
    update(frame.ops);
    return start + JSON.stringify(frame) + end;
  }));
}

async function verifyContextTips(base, browser, initial, shots) {
  const three = editFrame(initial, ops => {
    const usage = ops.find(op => op[1] === "layer")[4].c.find(node => node.id === "layer.spend");
    const legend = usage.c.find(node => node.id.endsWith(".context-legend"));
    const plot = usage.c.find(node => node.id.endsWith(".contexts"));
    legend.c = legend.c.slice(0, 3);
    legend.p.attrs["data-filtered"] = true;
    legend.c.forEach((node, i) => { node.p.attrs["aria-pressed"] = i < 2; });
    plot.p.series = plot.p.series.slice(0, 2);
    plot.p.summary = "2 members · context at each turn's end";
  });
  const openChart = async reader => {
    const members = reader.getByRole("tab", { name: "Members" });
    if (await members.count()) await members.click();
    return reader.locator('[data-id="layer.spend.contexts"]');
  };
  for (const scheme of ["dark", "light"]) {
    await withScene(browser, base, three, async (page, reader) => {
      const chart = await openChart(reader);
      const edge = chart.locator(".col").last();
      const tip = await chartTip(reader, edge);
      assert.deepEqual(await tip.locator(".cb-chart-tip-row > span").allTextContents(), ["@cedar", "@finch"]);
      assert.equal(await reader.locator('[data-id="layer.spend.context-legend"]').getByRole("button").count(), 3);
      const point = await edge.locator(".vl").boundingBox();
      const card = await tip.boundingBox();
      assert.ok(card.x + card.width / 2 < point.x, "rightmost tooltip shifts left");
      await page.screenshot({ path: join(shots, `usage-tooltip-context-edge-${scheme}.png`) });
      await chart.evaluate(el => el.closest(".cb-ov-body")?.dispatchEvent(new Event("scroll")));
      await tip.waitFor({ state: "hidden" });
      const line = chart.locator(".mk");
      const limit = await chartTip(reader, line);
      assert.match(await limit.innerText(), /compacted past this/);
    }, scheme);
  }
  await withScene(browser, base, three, async (_page, reader) => {
    const chart = await openChart(reader);
    const point = chart.locator(".col").nth(1);
    await point.tap();
    const tip = reader.locator(".cb-chart-tip:popover-open");
    await tip.waitFor();
    assert.match(await tip.innerText(), /@cedar/);
    await reader.locator(".cb-usage-head .cb-ov-title").tap();
    await tip.waitFor({ state: "hidden" });
  }, "dark", 1, { hasTouch: true });
}

async function verifyStreamTips(base, browser, initial) {
  const title = "This recorded measurement has a longer description. ".repeat(7).trim();
  const fixture = editFrame(initial, ops => {
    const layer = ops.find(op => op[1] === "layer")[4];
    layer.c = layer.c.filter(node => node.id !== "layer.spend");
    ops.find(op => op[1] === "main")[4].c = [
      { id: "main.metric.check", k: "chart", p: { kind: "line", size: "sm", unit: "ms", series: [{ value: 12, title }, { value: 9 }] } },
      { id: "main.donut", k: "chart", p: { kind: "donut", unit: "%", series: [{ label: "One", value: 50 }, { label: "Two", value: 50 }] } },
    ];
  });
  await withScene(browser, base, fixture, async (page, reader) => {
    const metric = reader.locator('[data-id="main.metric.check"]');
    const column = metric.locator(".col").first();
    const tip = await chartTip(reader, column);
    assert.equal(await tip.locator(".cb-chart-tip-label").innerText(), title);
    assert.equal(await tip.locator("strong").innerText(), "12 ms");
    const card = await tip.boundingBox(), plot = await column.boundingBox();
    assert.ok(card.width <= 280 && card.height > 100, "a long producer title wraps");
    assert.ok(card.y >= plot.y + plot.height, "the card opens below the plot when there is no room above it");
    await chartTip(reader, metric.locator(".col").last());
    assert.equal(await tip.locator("strong").innerText(), "9 ms");
    const donut = reader.locator('[data-id="main.donut"] .dv');
    const ring = await donut.boundingBox();
    await page.mouse.move(ring.x + ring.width * .94, ring.y + ring.height / 2);
    await tip.waitFor();
    assert.match(await tip.innerText(), /One/);
    assert.ok((await tip.boundingBox()).x >= ring.x + ring.width, "the ring card opens outside the slice");
  });
}

export async function verifyContextLegend(base, browser, corpus, shots) {
  await mkdir(shots, { recursive: true });
  const [initial, ...updates] = await Promise.all(["all", "one", "two", "last", "reset"].map(scene => readFile(join(corpus, `paper-kite-usage-${scene}.tsp`))));
  for (const scheme of ["light", "dark"]) {
    const clicks = [];
    await withScene(browser, base, initial, async (page, reader) => {
      const panel = reader.locator('[data-id="layer.spend"]');
      await panel.waitFor();
      const members = panel.getByRole("tab", { name: "Members" });
      if (await members.count()) await members.click();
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
      assert.match(await firstPoint.getAttribute("aria-label"), /^@cedar .* K$/);
      assert.doesNotMatch(await firstPoint.getAttribute("aria-label"), /@finch/);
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
      const tip = await chartTip(reader, firstPoint);
      assert.deepEqual(await tip.locator(".cb-chart-tip-row > span").allTextContents(), ["@cedar", "@finch"]);
      assert.equal(await tip.locator(".cb-chart-tip-label").count(), 0);
      const text = await tip.innerText();
      const next = chart.locator(".ov .col").nth(1);
      await chartTip(reader, next);
      assert.notEqual(await tip.innerText(), text);
      await page.mouse.move(0, 0);
      await tip.waitFor({ state: "hidden" });
      await page.screenshot({ path: join(shots, `usage-picked-${scheme}.png`) });

      await cedar.click();
      await drawn(1);
      assert.deepEqual(await strokeColors(), [colors[1]]);
      assert.match(await firstPoint.getAttribute("aria-label"), /^@finch .* K$/);
      assert.doesNotMatch(await firstPoint.getAttribute("aria-label"), /@cedar/);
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
  await verifyContextTips(base, browser, initial, shots);
  await verifyStreamTips(base, browser, initial);
  console.log("Chromium: Usage legend filters, colors, keyboard focus and 390 px wrapping checked");
}

async function traceIdle(page, shots) {
  await page.evaluate(async () => {
    await document.fonts.ready;
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  });
  const client = await page.context().newCDPSession(page);
  const events = [];
  client.on("Tracing.dataCollected", ({ value }) => events.push(...value));
  const complete = new Promise(resolve => client.once("Tracing.tracingComplete", resolve));
  await client.send("Tracing.start", { categories: "devtools.timeline,disabled-by-default-devtools.timeline,blink.user_timing" });
  await page.evaluate(() => performance.mark("usage-idle-start"));
  await delay(10_000);
  await page.evaluate(() => performance.mark("usage-idle-end"));
  await client.send("Tracing.end");
  await complete;
  await client.detach();
  await writeFile(join(shots, "usage-idle-trace.json"), JSON.stringify({ traceEvents: events }));
  const start = events.find(e => e.name === "usage-idle-start");
  const end = events.find(e => e.name === "usage-idle-end");
  assert.ok(start && end && end.ts - start.ts >= 10_000_000);
  const counts = events.filter(e => e.pid === start.pid && e.ts >= start.ts && e.ts < end.ts && e.name === "BeginMainThreadFrame").length;
  console.log(`Chromium: ${counts} Usage main-thread frames in ${((end.ts - start.ts) / 1e6).toFixed(3)} s`);
  assert.equal(counts, 0);
}

function costScene(recording, barsOnly) {
  return editFrame(recording, ops => {
    const layer = ops.find(op => op[0] === "add" && op[1] === "layer")[4];
    const usage = layer.c.find(node => node.id === "layer.spend");
    const days = usage.c.find(node => node.id === "layer.spend.days");
    const values = [8.50, 5.25, 12, 9, 11, 0, 21, 50, 54, 51, 37, 18, 6, 0.47];
    days.p.series = values.map((value, i) => ({ value, title: `Dec ${i + 1}: $${value.toFixed(2)}` }));
    days.p.summary = "Reported USD by day · today $0.47";
    if (barsOnly) usage.c = usage.c.filter(node => node.id !== "layer.spend.merges");
  });
}

async function verifyCostPlots(base, browser, initial, shots, scheme, barsOnly) {
  await withScene(browser, base, costScene(initial, barsOnly), async (page, reader) => {
    const charts = reader.locator(".cb-usage-cost");
    const near = (a, b, label) => assert.ok(Math.abs(a - b) <= 1, `${label}: ${a} vs ${b}`);
    await charts.waitFor();
    for (const width of barsOnly ? [1100] : [1100, 390]) {
      await page.setViewportSize({ width, height: 960 });
      await page.evaluate(() => document.fonts.ready);
      const geometry = await charts.evaluate(el => {
        const card = el.querySelector('[data-kind="bars"]');
        const rect = node => node.getBoundingClientRect();
        const style = getComputedStyle(card);
        const bars = [...card.querySelectorAll(".b")];
        const baseline = rect(card.querySelector(".bars")).bottom;
        const line = el.querySelector(".plot");
        return {
          baseline, peak: Math.min(...bars.map(bar => rect(bar).top)), height: rect(card.querySelector(".bars")).height,
          plotHeight: parseFloat(style.getPropertyValue("--ph")), gutter: rect(card).bottom - baseline - parseFloat(style.borderBottomWidth),
          padding: parseFloat(style.paddingBottom), bottoms: bars.map(bar => rect(bar).bottom),
          zero: rect(bars[5]).height, small: rect(bars.at(-1)).height, tip: bars.at(-1).getAttribute("aria-label"),
          lineBottom: line && rect(line.querySelector(".g:first-child")).bottom,
          lineTop: line && rect(line.querySelector(".g:last-child")).bottom,
        };
      });
      const { baseline, peak, height, plotHeight, gutter, padding, bottoms, zero, small, tip, lineBottom, lineTop } = geometry;
      near(height, plotHeight, "daily plot height");
      near(gutter, padding, "space below bars");
      assert.equal(bottoms.length, 14);
      assert.ok(bottoms.every(bottom => Math.abs(bottom - baseline) <= 1));
      assert.equal(zero, 1);
      assert.ok(small <= 2);
      assert.equal(tip, "Dec 14: $0.47");
      if (barsOnly) assert.equal(lineBottom, null);
      else if (width === 1100) {
        near(baseline, lineBottom, "baseline");
        near(peak, lineTop, "top grid line");
        console.log(`Chromium: Usage ${scheme} 1100 px · baseline bars ${baseline}, line ${lineBottom} · peak ${peak}, line top ${lineTop}`);
      } else assert.ok(baseline < lineTop, "charts stack at 390 px");
      await charts.screenshot({ path: join(shots, `usage-cost-${barsOnly ? "daily-" : ""}${scheme}-${width}.png`) });
      if (width === 1100 && !barsOnly) {
        const bar = charts.locator(".b").last();
        const tip = await chartTip(reader, bar);
        assert.equal(await tip.innerText(), "Dec 14: $0.47");
        assert.ok((await tip.boundingBox()).y + (await tip.boundingBox()).height <= (await bar.boundingBox()).y);
        await page.screenshot({ path: join(shots, `usage-tooltip-days-${scheme}.png`) });
        const column = charts.locator(".col").nth(1);
        await chartTip(reader, column);
        const box = await tip.boundingBox();
        assert.ok(box.y + box.height <= (await column.boundingBox()).y, "line card sits above the plot");
        const point = await column.locator(".vl").boundingBox();
        near(box.x + box.width / 2, point.x, "line card centers on the point");
        await column.hover({ position: { x: 2, y: 45 } });
        assert.deepEqual(await tip.boundingBox(), box, "vertical motion does not move the card");
      }
      if (!barsOnly) {
        const line = charts.locator('[data-id="layer.spend.merges"]');
        const before = (await line.boundingBox()).height;
        assert.equal(await line.locator(".xl").count(), 0, "task numbers do not add a tick row");
        assert.equal(await line.locator(".lv").innerText(), "$2.80");
        for (const [index, task, amount] of [[1, 11, "$3.20"], [3, 13, "$2.80"]]) {
          const column = line.locator(".col").nth(index);
          const card = await chartTip(reader, column);
          assert.equal(await card.locator(".cb-chart-tip-label").innerText(), `Task ${task}`);
          assert.equal(await card.locator("strong").innerText(), amount);
          assert.equal(await column.getAttribute("aria-label"), `Task ${task} · ${amount}`);
          assert.equal(await card.getByRole("link").count(), 0);
          assert.doesNotMatch(await card.innerText(), /Value/);
          assert.equal((await line.boundingBox()).height, before);
          await page.screenshot({ path: join(shots, `usage-tooltip-merge-${task}-${scheme}-${width}.png`) });
        }
      }
    }
  }, scheme);
}

export async function verifyUsageTabs(base, browser, corpus, shots) {
  const [initial, detail, medium, phone, close] = await Promise.all(
    ["open", "detail", "768", "390", "close"].map(scene => readFile(join(corpus, `paper-kite-usage-tabs-${scene}.tsp`))));
  for (const scheme of ["light", "dark"]) {
    const appPage = await browser.newPage({ viewport: { width: 1440, height: 960 }, colorScheme: scheme, reducedMotion: "no-preference" });
    const events = [];
    let connection;
    try {
      await withScene(browser, base, initial, async (page, reader) => {
        const dialog = reader.getByRole("dialog", { name: "Usage" });
        const limits = dialog.getByRole("group", { name: "Provider limits" });
        const tab = name => dialog.getByRole("tab", { name });
        const visible = name => dialog.getByRole("tabpanel", { name });
        const shot = async (name, width = 1440) => {
          await dialog.evaluate(async el => {
            await new Promise(resolve => requestAnimationFrame(resolve));
            await Promise.allSettled(el.getAnimations({ subtree: true }).filter(a => a.effect.getComputedTiming().endTime < Infinity).map(a => a.finished));
          });
          await page.screenshot({ path: join(shots, `usage-${name}-${scheme}-${width}.png`) });
        };
        await visible("Overview").waitFor();
        assert.equal(await limits.locator('[role="meter"][data-level="warn"]').count(), 1);
        assert.equal(await limits.locator('[role="meter"][data-level="bad"]').count(), 1);
        assert.match(await limits.locator('[data-role="collab.stale"]').innerText(), /94%/);
        assert.equal(await dialog.locator(".cb-usage-cost .cb-chart").count(), 2);
        assert.equal(await dialog.locator('[data-id$=".contexts"], [data-id$=".activity-calendar"]').count(), 0);
        const chatgpt = dialog.getByRole("link", { name: "Manage ChatGPT usage" });
        const claude = dialog.getByRole("link", { name: "Manage Claude usage" });
        await chatgpt.waitFor();
        assert.equal(await claude.getAttribute("href"), "https://claude.ai/settings/usage");
        assert.equal(await claude.getAttribute("target"), "_blank");
        await shot("overview");
        if (scheme === "light") await traceIdle(page, shots);

        await tab("Overview").focus();
        await page.keyboard.press("ArrowRight");
        await visible("Members").waitFor();
        await page.keyboard.press("Tab");
        assert.ok(await visible("Members").evaluate(el => el.getRootNode().activeElement === el));
        assert.equal(await dialog.locator('.cb-usage-cost, [data-id$=".activity-calendar"]').count(), 0);
        await dialog.getByRole("group", { name: "Members in the chart" }).waitFor();
        await dialog.getByRole("table").getByRole("button", { name: "@alice" }).click();
        await dialog.locator('button[aria-expanded="true"]').waitFor();
        assert.match(await dialog.locator(".cb-usage-member-counts").innerText(), /225 requests/);
        await shot("members-open");

        await tab("Activity").click();
        assert.match(await visible("Activity").innerText(), /active days · longest streak/);
        assert.equal(await dialog.locator('.cb-usage-cost, [data-id$=".contexts"]').count(), 0);
        assert.equal(await limits.getByRole("meter").count(), 2);
        const calendar = visible("Activity").locator('[data-id$=".activity-calendar"]');
        const chart = calendar.locator('[data-id$=".calendar"]');
        const checkGrid = async weeks => {
          const last = chart.locator(`.wk:nth-last-child(1):nth-child(${weeks + 1}) .c`).first();
          const { x, width, height } = await last.boundingBox();
          const date = await calendar.locator('[data-role="collab.view.usage.section.meta"]').boundingBox();
          assert.ok(width >= 11 && width <= 16 && width === height, `${weeks} weeks: ${width}×${height} px`);
          assert.ok(Math.abs(x + width - (date.x + date.width)) <= 2, "last week lines up with the dates");
          assert.equal(await calendar.locator('[data-id$=".scale"] .c').first().evaluate(el => el.getBoundingClientRect().width), 11);
          assert.ok(await calendar.evaluate(el => el.scrollWidth <= el.clientWidth), "calendar has no horizontal scroll");
          assert.equal(await chart.locator(".grid").evaluate(el => getComputedStyle(el).columnGap), "3px");
          return last.getAttribute("aria-label");
        };
        const newest = await checkGrid(53);
        await shot("activity");

        for (const [width, weeks, frame] of [[768, 43, medium], [390, 20, phone]]) {
          await page.setViewportSize({ width, height: 844 });
          connection.send(frame);
          assert.equal(await checkGrid(weeks), newest);
          await shot("activity", width);
        }
        for (const name of ["Overview", "Members", "Activity"]) {
          await tab(name).click();
          assert.ok(await dialog.evaluate(el => el.getBoundingClientRect().right <= innerWidth && el.scrollWidth <= el.clientWidth));
          for (const link of [chatgpt, claude]) await link.click({ trial: true });
          assert.equal(await limits.evaluate(el => getComputedStyle(el).gridTemplateColumns.split(" ").length), 1);
          if (name !== "Activity") await shot(name.toLowerCase(), 390);
        }
        const cell = chart.locator(".wk:last-child [data-chart-tip]").first();
        const tip = await chartTip(reader, cell);
        assert.equal(await tip.innerText(), await cell.getAttribute("aria-label"));
        await shot("tooltip-activity-edge", 390);
        await page.keyboard.press("Escape");
        await dialog.waitFor({ state: "detached" });
        await tip.waitFor({ state: "detached" });
        assert.deepEqual(events, ["member", "close"]);
      }, scheme, 1, { appPage, onConnect(socket) { connection = socket; }, onSelect(event, socket) {
        assert.deepEqual([event.id, event.item], ["layer.spend.members", "layer.spend.members.1"]);
        events.push("member");
        socket.send(detail);
      }, onAction(event, socket) {
        assert.deepEqual([event.id, event.act], ["layer.spend", "close"]);
        events.push("close");
        socket.send(close);
      } });
    } finally { await appPage.close(); }
    await verifyCostPlots(base, browser, initial, shots, scheme, false);
  }
  await verifyCostPlots(base, browser, initial, shots, "light", true);
  await verifyUsagePerformance(base, browser, initial, shots);
}

const awardPaint = star => star.evaluate(el => {
  const { fill, stroke } = getComputedStyle(el);
  return { fill, stroke };
});

function awardContrast(star, surface) {
  return star.evaluate((el, surface) => {
    const canvas = document.createElement("canvas");
    canvas.width = canvas.height = 1;
    const ctx = canvas.getContext("2d");
    const paint = color => {
      ctx.fillStyle = color;
      ctx.fillRect(0, 0, 1, 1);
    };
    const luminance = () => {
      const rgb = ctx.getImageData(0, 0, 1, 1).data;
      return [0.2126, 0.7152, 0.0722].reduce((sum, weight, i) => {
        const c = rgb[i] / 255;
        return sum + weight * (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4);
      }, 0);
    };
    const base = el.closest(surface);
    const layers = [];
    for (let element = base; element; element = element.parentElement) layers.push(getComputedStyle(element).backgroundColor);
    paint("white");
    layers.reverse().forEach(paint);
    if (surface === ".cb-member-capsule") paint(getComputedStyle(base, "::before").backgroundColor);
    const background = luminance();
    paint(getComputedStyle(el).stroke);
    const edge = luminance();
    return (Math.max(background, edge) + 0.05) / (Math.min(background, edge) + 0.05);
  }, surface);
}

async function verifyUsagePerformance(base, browser, initial, shots) {
  const id = "layer.spend", data = `${id}.performance`, bar = "layer.member-bar";
  const mark = seed => ({ seed, variant: "pixel" });
  const members = [
    { name: "cedar", role: "writer", mark: mark("cedar"), work: { merged: 38, finished: 40, firstPass: 28, sentBack: 12, checkBack: 3,
      days: [3, 4, 6, 5, 10, 4, 6], medianMs: 840000, longestMs: 11520000, dropped: 2, givenBack: 1, reviews: 4 },
    usage: { input: 251000000, cached: 231000000, output: 4680000, requests: 1862, turns: 192, reportedUsd: 38.5, meanRequestMs: 2700 } },
    { name: "maple", role: "writer", mark: mark("maple"), work: { merged: 25, finished: 25, firstPass: 12, sentBack: 3,
      days: [0, 2, 5, 4, 4, 4, 6], medianMs: 1190000 }, usage: { input: 231000000, output: 3770000, reportedUsd: null, priceUnknown: true } },
    { name: "birch", role: "writer", mark: mark("birch"), left: true, work: { merged: 12, finished: 12, firstPass: 6, sentBack: 4,
      days: [3, 3, 1, 0, 0, 5, 0], medianMs: 2460000 }, usage: { retained: true, reportedUsd: 26 } },
    { name: "ash", role: "reviewer", mark: mark("ash"), work: { merged: 0, firstPass: 0, reviews: 74, reviewsBack: 0 }, usage: null },
  ];
  const memberOfDay = { today: { name: "cedar", merged: 6, firstPass: 5 }, yesterday: { name: "maple", merged: 8, firstPass: 7 } };
  for (const colorScheme of ["light", "dark"]) {
    const appPage = await browser.newPage({ viewport: { width: 1100, height: 940 }, colorScheme, reducedMotion: "reduce", locale: "en-US", timezoneId: "America/New_York" });
    let sequence = 1, link;
    const asked = [];
    const send = (socket, ops) => socket.send(Buffer.from(`\x1b_tsp;f;${JSON.stringify({ sf: "s1", s: ++sequence, ops })}\x1b\\`));
    try {
      await appPage.clock.setFixedTime(new Date("2026-03-08T18:00:00Z"));
      await withScene(browser, base, initial, async (page, reader) => {
        const dialog = reader.getByRole("dialog", { name: "Usage" });
        await dialog.getByRole("tab", { name: "Performance" }).click();
        const section = dialog.getByRole("tabpanel", { name: "Performance" });
        const limits = dialog.getByRole("group", { name: "Provider limits" });
        const first = section.locator(".cb-perf-member").first();
        const selectPeriod = async text => {
          await section.getByRole("button", { name: text, exact: true }).click();
          await first.waitFor();
        };
        await first.waitFor();
        assert.match(await first.innerText(), /cedar/);
        assert.match(await section.innerText(), /leaves out @maple: price not known/);
        const bandStar = section.locator(".cb-perf-winner .cb-award-star .ico");
        const rowStar = first.getByRole("img", { name: "Member of the day" }).locator(".ico");
        assert.deepEqual(await awardPaint(rowStar), await awardPaint(bandStar));
        if (colorScheme === "light") {
          const contrast = await awardContrast(bandStar, ".cb-perf-winner");
          assert.ok(contrast >= 3, `Performance band outline: ${contrast.toFixed(2)}:1`);
          console.log(`Chromium: Performance band star outline ${contrast.toFixed(2)}:1`);
        }
        const band = section.locator(".cb-perf-winner"), heights = [];
        for (const [width, height] of [[1440, 900], [390, 844]]) {
          await page.setViewportSize({ width, height });
          for (const state of ["open", "won"]) {
            send(link, [["set", bar, { memberOfDay: state === "open" ? { ...memberOfDay, today: null } : memberOfDay }]]);
            await band.getByText(state === "open" ? "No member of the day yet" : /^Member of the day/).waitFor();
            heights.push((await band.boundingBox()).height);
            assert.ok(await section.evaluate(el => el.scrollWidth === el.clientWidth));
            await page.screenshot({ path: join(shots, `usage-performance-day-${state}-${colorScheme}-${width}.png`) });
          }
        }
        assert.equal(heights[0], heights[1], "the row keeps its height when the day gets a winner");
        await page.setViewportSize({ width: 1100, height: 940 });
        const passColor = name => section.locator(".cb-perf-member").filter({ hasText: name }).locator(".cb-perf-pass")
          .evaluate(el => getComputedStyle(el).getPropertyValue("--pass-color").trim());
        assert.equal(await passColor("birch"), "", "50% keeps the default color");
        assert.notEqual(await passColor("maple"), "", "48% uses the low color");
        for (const label of ["Tokens per finished task", "USD per finished task"]) {
          const button = section.getByRole("columnheader", { name: label }).getByRole("button");
          await button.hover();
          const help = page.locator(".cb-tip:popover-open");
          assert.match(await help.textContent(), /^Period .* divided by finished tasks\.$/);
          assert.equal(await button.evaluate(el => el.getRootNode().getElementById(el.getAttribute("aria-describedby"))?.textContent), await help.textContent());
        }
        assert.equal(asked[0].period, 7);
        assert.equal(asked[0].days.length, 7);
        const teamStats = section.locator(".cb-perf-stats").first();
        const teamValue = label => teamStats.locator("div").filter({ has: page.getByText(label, { exact: true }) }).locator("dd").innerText();
        assert.match(await teamValue("Tokens per task"), /^12\.6M\s*Finished tasks · 92% cached$/);
        assert.match(await teamValue("USD per task"), /^\$1\.57\s*Finished tasks · leaves out @maple: price not known$/);
        for (const [width, tilesInRow] of [[1440, 5], [390, 2]]) {
          await page.setViewportSize({ width, height: 940 });
          const tiles = await teamStats.locator("div").evaluateAll(all => all.map(tile => {
            const heading = document.createRange();
            heading.selectNodeContents(tile.querySelector("dt"));
            return { lines: heading.getClientRects().length, value: tile.querySelector("dd").getBoundingClientRect().top };
          }));
          assert.equal(tiles.length, 5);
          tiles.forEach(({ lines, value }, i) => {
            assert.equal(lines, 1, `team heading ${i + 1} takes one line at ${width} px`);
            assert.equal(value, tiles[i - i % tilesInRow].value, `team value ${i + 1} is level with its row at ${width} px`);
          });
        }
        await page.setViewportSize({ width: 1100, height: 940 });
        await selectPeriod("Today");
        assert.equal(asked[1].until - asked[1].from, 23 * 3600000, "the local DST day is not 24 hours");
        for (const [label, cell] of [["Tokens per task", 4], ["USD per task", 5]]) {
          assert.match(await teamValue(label), /^—/, `the old server's team ${label} uses merges, not finishes`);
          assert.match(await first.locator("td").nth(cell).innerText(), /—/);
        }
        await selectPeriod("30 days");
        assert.equal(asked[2].days.length, 7, "sparklines request at most seven days");
        await selectPeriod("7 days");
        const merged = section.getByRole("columnheader", { name: "Merged" }).getByRole("button");
        for (const width of [1100, 800]) {
          await page.setViewportSize({ width, height: 940 });
          const layouts = [];
          for (const heading of await section.getByRole("columnheader").all()) for (const _ of ["first", "reverse"]) {
            await heading.getByRole("button").click();
            const sorted = await heading.evaluate(th => {
              const arrow = th.querySelector("[aria-hidden]"), title = document.createRange();
              title.selectNodeContents(arrow.parentElement.firstChild);
              const words = title.getClientRects(), box = arrow.getBoundingClientRect();
              return { label: th.ariaLabel, lines: words.length, level: words[0].top === box.top, beside: box.left >= words[0].right - 1,
                inside: box.right <= th.getBoundingClientRect().right };
            });
            assert.deepEqual(sorted, { label: sorted.label, lines: 1, level: true, beside: true, inside: true }, `sort arrow at ${width} px`);
            layouts.push(await heading.evaluate(th => [th.parentElement.getBoundingClientRect().height,
              ...[...th.parentElement.cells].map(cell => cell.getBoundingClientRect().width)].map(Math.round).join(" ")));
            if (sorted.label === "Tokens per finished task") {
              await page.screenshot({ path: join(shots, `usage-performance-sort-long-${colorScheme}-${width}.png`) });
            }
          }
          console.log(`Performance head and columns at ${width} px: ${[...new Set(layouts)].join(" | ")}`);
          await merged.click();
          await page.screenshot({ path: join(shots, `usage-performance-sort-merged-${colorScheme}-${width}.png`) });
        }
        await page.setViewportSize({ width: 1100, height: 940 });
        await merged.click();
        assert.match(await first.innerText(), /birch/);
        await merged.click();
        const cedar = section.getByRole("button", { name: /cedar/ });
        await cedar.focus();
        await page.keyboard.press("Enter");
        assert.equal(await cedar.getAttribute("aria-expanded"), "true");
        assert.match(await section.locator(".cb-perf-details").innerText(), /\$38\.50\s*\$0\.96 per finished task/);
        for (const width of [1100, 390]) {
          await page.setViewportSize({ width, height: 940 });
          await page.evaluate(() => document.fonts.ready);
          assert.ok(await section.evaluate(el => el.scrollWidth === el.clientWidth));
          assert.ok(await dialog.getByRole("tab").evaluateAll(tabs => tabs.every(tab => tab.scrollWidth <= tab.clientWidth)));
          assert.ok(await limits.isVisible());
          assert.equal(await first.evaluate(el => getComputedStyle(el).display), width === 390 ? "grid" : "table-row");
          await page.screenshot({ path: join(shots, `usage-performance-${colorScheme}-${width}.png`) });
        }
        await section.getByRole("heading", { name: "Tokens and cost" }).scrollIntoViewIfNeeded();
        assert.ok(await limits.isVisible(), "the limit strip does not scroll away with the expanded member");
        await page.screenshot({ path: join(shots, `usage-performance-detail-${colorScheme}-390.png`) });
        await section.getByRole("combobox", { name: "Sort by" }).selectOption("7");
        assert.match(await first.innerText(), /ash/);
        await page.clock.setFixedTime(new Date("2026-03-09T18:00:00Z"));
        await page.evaluate(() => window.dispatchEvent(new Event("performance-day")));
        await section.getByText(/Mar 3.*9 · from task/).waitFor();
        await first.waitFor();
        await dialog.getByRole("tab", { name: "Members" }).click();
        await dialog.getByRole("tabpanel", { name: "Members" }).waitFor();
        await page.clock.setFixedTime(new Date("2026-03-10T18:00:00Z"));
        await page.evaluate(() => window.dispatchEvent(new Event("performance-day")));
        assert.deepEqual(asked.map(value => value?.period ?? null), [7, 1, 30, 7, 7, null]);
        assert.equal(asked[4].until - asked[3].until, 24 * 3600000);
      }, colorScheme, 1, { appPage, onConnect(socket) {
        link = socket;
        send(socket, [["add", data, id, null, { id: data, k: "col", p: { performance: { state: "idle" } } }],
          ["set", bar, { memberOfDay }]]);
      }, onAction(event, socket) {
        if (event.act === "performance-day") { assert.equal(event.id, bar); return; }
        assert.deepEqual([event.id, event.act], [id, "usage-performance"]);
        asked.push(event.value);
        if (event.value === null) return;
        const rows = event.value.period === 1 ? members.map(member => ({ ...member, work: { ...member.work, finished: undefined } })) : members;
        const performance = { ...event.value, state: "ready", team: { merged: 75, firstPass: 46, medianMs: 1360000,
          tokensPerTask: 12600000, cachedShare: 0.92, usdPerTask: 1.57 }, members: rows };
        send(socket, [["set", data, { performance }]]);
      } });
    } finally { await appPage.close(); }
  }
}

export async function verifyMemberDay(base, browser, corpus, shots) {
  const [initial, award, usage] = await Promise.all(["initial", "award", "usage"].map(name => readFile(join(corpus, `paper-kite-member-day-${name}.tsp`))));
  for (const scheme of ["light", "dark"]) {
    let respond;
    const received = new Promise(resolve => { respond = resolve; });
    await withScene(browser, base, initial, async (page, reader) => {
      const plain = reader.getByRole("button", { name: /^@cedar, (?!.*member of the day)/ });
      const before = await plain.boundingBox();
      (await received).send(award);
      const capsule = reader.getByRole("button", { name: /@cedar, .*member of the day/ });
      const card = reader.getByRole("group", { name: "@cedar details" });
      await capsule.waitFor();
      assert.deepEqual(await capsule.boundingBox(), before, "the star does not move or resize the member capsule");
      const star = capsule.locator(".cb-member-star .ico");
      const paint = await awardPaint(star);
      assert.deepEqual(paint, scheme === "light" ? { fill: "rgb(239, 184, 0)", stroke: "rgb(125, 83, 0)" }
        : { fill: "rgb(210, 153, 34)", stroke: "rgb(210, 153, 34)" });
      for (const state of ["resting", "yellow", "red"]) {
        await capsule.evaluate((el, state) => {
          el.toggleAttribute("data-waiting", state === "yellow");
          el.setAttribute("data-status", state === "red" ? "failed" : "idle");
        }, state);
        const bounds = await capsule.boundingBox();
        assert.deepEqual(bounds, before);
        if (scheme === "light") {
          const contrast = await awardContrast(star, ".cb-member-capsule");
          assert.ok(contrast >= 3, `${state} capsule outline: ${contrast.toFixed(2)}:1`);
          console.log(`Chromium: ${state} capsule star outline ${contrast.toFixed(2)}:1`);
        }
        await page.screenshot({ path: join(shots, `usage-member-star-${scheme}-${state}.png`),
          clip: { x: bounds.x - 4, y: bounds.y - 4, width: bounds.width + 8, height: bounds.height + 8 } });
      }
      await capsule.evaluate(el => { el.setAttribute("data-status", "idle"); });
      await capsule.click();
      await card.getByText("3 of 3 merges passed their first review today.").waitFor();
      assert.equal(await reader.locator(".cb-member-star").count(), 1);
      assert.deepEqual(await awardPaint(card.locator(".cb-award-star .ico")), paint, "the card uses the same filled star");
      await page.screenshot({ path: join(shots, `usage-member-star-${scheme}.png`) });
      await card.getByRole("button", { name: "Open Performance" }).click();
      await reader.getByRole("dialog", { name: "Usage" }).getByRole("tab", { name: "Performance", selected: true }).waitFor();
    }, scheme, 1, { onAction(event, socket) {
      if (event.act === "performance-day") {
        assert.equal(event.id, "layer.member-bar");
        assert.ok(event.value.yesterday < event.value.today && event.value.today < event.value.tomorrow);
        respond(socket);
      } else if (event.act === "open-performance") socket.send(usage);
    } });
  }
}
