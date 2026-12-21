// Run against a production Web build: vite build && node tools/stream-profile.mjs
// Compare without offscreen containment: node tools/stream-profile.mjs --no-contain
// Check distant reveals and reader anchoring: node tools/stream-profile.mjs --check-reveals [--webkit]
// Compare the same 1414 × 742 stream with --inbox-open and --inbox-closed; add --work-history for dense tool history.
// Isolate updates with --text-only, --checks-only, --work-only or --thought-only. Add --instructions on Linux.
// Refresh live clocks with each frame: node tools/stream-profile.mjs --clocks
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { readFile } from "node:fs/promises";
import { hostname } from "node:os";
import { setTimeout as delay } from "node:timers/promises";
import { chromium, webkit } from "playwright-core";
import { preview } from "vite";

const key = "a".repeat(64);
const rate = 11;
const packet = (verb, body) => `\x1b_tsp;${verb};${JSON.stringify(body)}\x1b\\`;
const frame = (s, ops) => packet("f", { sf: "stream-profile", s, ops });
const paragraph = "The field team checked the sample report before the next round. ";
const label = i => `Update ${i}. `;
const author = i => ["Reader", "Editor", "Reviewer"][i % 3];
const noContainCss = ".cb-main > .cb-message { content-visibility: visible; contain-intrinsic-size: none; }";
const clocks = process.argv.includes("--clocks");
const thoughtOnly = process.argv.includes("--thought-only");
const workOnly = thoughtOnly || process.argv.includes("--work-only");
const workHistory = process.argv.includes("--work-history");
const clockNodes = Array.from({ length: 5 }, (_, i) => ({ id: `profile.clock.${i}`, k: "tool",
  p: { name: "Read", title: `Run ${i + 1}`, status: "running", age: 1000 } }));

function message(i) {
  const id = `sample.${i}`;
  const kind = i % 7 === 0 ? "review" : i % 3 === 0 ? "note" : "reply";
  const text = kind === "review" ? `${paragraph.repeat(3)}\n\n- First check\n- Second check\n- Third check\n\n**Result:** ready for the next round.`
    : kind === "note" ? `${paragraph.repeat(4)}\n\n${paragraph.repeat(2)}` : paragraph.repeat(2);
  return { id, k: "message", p: { variant: i % 4 === 0 ? "bubble" : "flat", author: author(i), time: "12:30", role: `fixture.${kind}`,
    actions: [{ act: "copy", title: "Copy" }, { act: "reply", title: "Reply" }] },
  c: [{ id: `${id}.body`, k: "md", p: { text: label(i) + text } }] };
}

function inbox() {
  const id = "layer.inbox";
  return { id, k: "overlay", p: { head: "My messages", side: "right", size: "md", role: "collab.inbox" }, c: [
    { id: `${id}.search`, k: "input", p: { role: "collab.view.inbox.search", variant: "field",
      placeholder: "Search messages", icon: "search", clear: true } },
    { id: `${id}.posts`, k: "list", p: { selected: `${id}.posts.0` }, c: Array.from({ length: 120 }, (_, i) => ({
      id: `${id}.posts.${i}`, k: "item", p: { detail: `Message ${i + 1}. ${paragraph}`,
        inboxRow: { name: author(i), kind: "reply", count: i % 5 + 1, time: "12:30", unread: i % 3 === 0 } },
    })) },
  ] };
}

async function fixture(count, panel) {
  const dock = (await readFile(new URL("../fixtures/dock.jsonl", import.meta.url), "utf8")).trim().split("\n")
    .map(line => JSON.parse(line)).filter(record => record.verb === "f")
    .flatMap(record => record.body.ops).find(op => op[0] === "add" && op[1] === "dock")[4];
  const main = { id: "main", k: "col" };
  const layer = { id: "layer", k: "col" };
  if (panel === "open") layer.c = [inbox()];
  const tool = (workHistory || workOnly) ? (await readFile(new URL("../fixtures/kinds/tool.jsonl", import.meta.url), "utf8")).trim().split("\n")
    .map(line => JSON.parse(line)).flatMap(record => record.body?.ops ?? [])
    .find(op => op[0] === "add" && op[1] === "main")[4].c.find(node => node.id === "main.bash") : undefined;
  const parts = [packet("o", { id: "stream-profile", mode: "inline", role: "omp.session" }),
    frame(1, [main, dock, layer].map(node => ["add", node.id, "stream-profile", null, node]))];
  for (let first = 0; first < count; first += 100) {
    const ops = Array.from({ length: Math.min(count - first, 100) }, (_, i) => {
      const node = message(first + i);
      const add = node => ["add", node.id, "main", null, node];
      if (!workHistory || !tool || i % 10 !== 0) return [add(node)];
      const id = `history.${first + i}`;
      const history = { ...tool, id, c: tool.c.map(child => ({ ...child, id: `${id}.out` })) };
      node.c[0].p.text += "\n\n```js\nconst result = check(report);\nconsole.log(result);\n```";
      return [add(history), add(node)];
    }).flat();
    parts.push(frame(parts.length, ops));
  }
  if (workOnly) {
    const ops = Array.from({ length: 8 }, (_, i) => {
      const id = `profile.work.${i}`;
      const name = i % 3 ? "Bash" : "Read";
      const actor = { text: author(i), seed: author(i), variant: "pixel", palette: i % 3 };
      const target = name === "Read" ? { targetKind: "path", target: `reports/sample-${i}.txt` } : {};
      return ["add", id, "main", null, { ...tool, id, p: { ...tool.p, ...target, name, title: name, actor },
        c: tool.c.map(child => ({ ...child, id: `${id}.out` })) }];
    });
    if (thoughtOnly) ops.push(["add", "profile.work.thought", "main", null, { id: "profile.work.thought", k: "col", p: { chatPart: "reply" }, c: [
      { id: "profile.work.thought.section", k: "section", p: { chatPart: "thought", collapsible: true, live: true,
        actor: { text: "Reader", seed: "Reader", variant: "pixel", palette: 0 } }, c: [
        { id: "profile.work.thought.body", k: "md", p: { text: `**Checking the report**\n\n${paragraph}` } },
      ] },
    ] }]);
    else ops.push(["add", "profile.work.reply", "main", null, { id: "profile.work.reply", k: "message", p: { chatPart: "reply" },
      c: [{ id: "profile.work.reply.body", k: "md", p: { text: "The report is ready for review." } }] }]);
    parts.push(frame(parts.length, ops));
  }
  if (clocks) parts.push(frame(parts.length, [
    ...clockNodes.map(node => ["add", node.id, "main", null, node]),
    ["add", "profile.elapsed", "main", null, { id: "profile.elapsed", k: "elapsed", p: { age: 90000 } }],
  ]));
  return { initial: Buffer.from(parts.join("")), nextSequence: parts.length };
}

function reportTrace(events) {
  const marks = name => events.find(event => event.name === `stream-profile:${name}` && event.cat === "blink.user_timing");
  const start = marks("start"), end = marks("end");
  assert.ok(start && end && end.ts > start.ts, "Chromium recorded both profile marks");
  const window = end.ts - start.ts;
  const intervals = events.filter(e => e.ph === "X" && e.pid === start.pid && e.tid === start.tid && e.dur > 0 &&
    e.ts < end.ts && e.ts + e.dur > start.ts);
  const duration = e => Math.min(e.ts + e.dur, end.ts) - Math.max(e.ts, start.ts);
  const sum = set => set.reduce((total, event) => total + duration(event), 0) / 1000;
  const named = name => intervals.filter(e => e.name === name);
  const layouts = named("Layout");
  const percentile = (values, p) => values.sort((a, b) => a - b)[Math.ceil(p * values.length) - 1] ?? null;
  const layoutTimes = layouts.map(event => duration(event) / 1000);
  const layoutObjects = layouts.map(event => event.args?.beginData?.totalObjects).filter(Number.isFinite);
  const updates = events.filter(e => e.name === "stream-profile:update" && e.cat === "blink.user_timing" &&
    e.pid === start.pid && e.tid === start.tid && e.ts >= start.ts && e.ts < end.ts).sort((a, b) => a.ts - b.ts);
  const layoutRoots = {};
  for (const event of layouts) {
    const depths = event.args?.endData?.layoutRoots?.map(root => root.depth).sort((a, b) => a - b);
    const key = depths?.length ? depths.join(",") : "unknown";
    layoutRoots[key] = (layoutRoots[key] ?? 0) + 1;
  }
  const forced = layouts.filter(e => (e.args?.beginData?.stackTrace ?? e.args?.data?.stackTrace)?.length);
  layouts.sort((a, b) => a.ts - b.ts);
  // Sum the layout in each update's time window. Other page activity can contribute to that sum.
  const updateLayout = updates.map(() => 0);
  let current = -1;
  for (const event of layouts) {
    while (updates[current + 1]?.ts <= event.ts) current++;
    if (current >= 0) updateLayout[current] += duration(event) / 1000;
  }
  const inside = calls => {
    calls.sort((a, b) => a.ts - b.ts);
    let next = 0, active = [];
    return layouts.filter(layout => {
      while (next < calls.length && calls[next].ts <= layout.ts) active.push(calls[next++]);
      active = active.filter(call => call.ts + call.dur > layout.ts);
      return active.some(call => call.ts + call.dur >= layout.ts + layout.dur);
    });
  };
  const nested = inside(named("FunctionCall"));
  const tasks = named("RunTask");
  assert.ok(tasks.length, "Chromium traced renderer main-thread tasks");
  const union = list => {
    let last = start.ts, busy = 0;
    for (const task of list.sort((a, b) => a.ts - b.ts)) {
      const until = Math.min(task.ts + task.dur, end.ts);
      busy += Math.max(0, until - Math.max(last, task.ts));
      last = Math.max(last, until);
    }
    return busy;
  };
  const count = name => events.filter(e => e.name === name && e.pid === start.pid && e.tid === start.tid && e.ts >= start.ts && e.ts < end.ts).length;
  return { seconds: window / 1e6, layouts: layouts.length, layoutMs: sum(layouts),
    layoutMedianMs: percentile(layoutTimes, .5), layoutP90Ms: percentile(layoutTimes, .9),
    layoutObjectsMedian: percentile(layoutObjects, .5), layoutRoots,
    ...(updates.length ? { observedUpdates: updates.length, updateLayoutMedianMs: percentile(updateLayout, .5),
      updateLayoutP95Ms: percentile(updateLayout, .95) } : {}),
    layoutsWithStacks: forced.length, layoutWithStackMs: sum(forced),
    layoutsInsideFunctionCall: nested.length, layoutInsideFunctionCallMs: sum(nested),
    styleMs: sum(named("UpdateLayoutTree")), paintMs: sum(named("Paint")), mainBusyPercent: 100 * union(tasks) / window,
    mainScriptMs: union(intervals.filter(e => ["FunctionCall", "EvaluateScript", "RunMicrotasks"].includes(e.name))) / 1000,
    timerInstalls: count("TimerInstall"), timerRemoves: count("TimerRemove") };
}

async function verifyReveals(page, peer, faults, send, count, contain) {
  const viewport = page.locator(".cb-main-viewport");
  const row = i => viewport.locator(`[data-id="sample.${i}"]`);
  const editor = page.locator('[data-id="dock.line.ed"]');
  const inbox = page.locator('[data-id="layer.inbox"]');
  const older = Math.floor(count / 4), reading = Math.floor(count / 2);
  const reveal = i => ["reveal", `sample.${i}.body`, "start"];
  const settle = () => page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  const position = i => row(i).locator(".cb-md").evaluate(body => {
    const view = body.closest(".cb-main-viewport");
    return body.getBoundingClientRect().top - view.getBoundingClientRect().top;
  });
  // Stub the server replies. The Web UI emits the actual key and Messages action.
  let inboxOpen = false;
  let seenKeys = 0;
  peer.onMessage(message => {
    if (!Buffer.isBuffer(message)) return;
    const input = message.toString();
    if (input === "\x07" || input === "\x1b[103;5u") {
      seenKeys++;
      send(inboxOpen ? [["del", "layer.inbox"], reveal(reading), ["focus", "dock.line.ed"]] : [reveal(older)]);
      inboxOpen = false;
    } else if (input.startsWith("\x1b_tsp;e;") && input.endsWith("\x1b\\")) {
      const event = JSON.parse(input.slice(8, -2));
      if (event.ev !== "action" || event.id !== "dock.line.bar.extras.unread") return;
      inboxOpen = true;
      send([["add", "layer.inbox", "layer", null, { id: "layer.inbox", k: "overlay", p: { head: "My messages", side: "right" }, c: [
        { id: "layer.inbox.summary", k: "text", p: { text: "Ctrl+G to show the selected message in the stream" } },
      ] }]]);
    }
  });
  const top = () => viewport.evaluate(view => view.scrollTop);
  const waitForScroll = async before => {
    await page.waitForFunction(top => Math.abs(document.querySelector(".tsp-surface").shadowRoot.querySelector(".cb-main-viewport").scrollTop - top) > 1000, before);
    await settle();
  };
  await editor.click();
  const initial = await top();
  await page.keyboard.press("Control+g");
  await waitForScroll(initial);
  const groupOffset = await position(older);
  const height = () => row(older).evaluate(node => node.getBoundingClientRect().height);
  const beforeHeight = await height();
  const group = await top();

  await page.locator('.cb-rail [data-id="dock.line.bar.extras.unread"]').click();
  await inbox.waitFor();
  await page.keyboard.press("Control+g");
  await inbox.waitFor({ state: "detached" });
  await waitForScroll(group);
  const inboxOffset = await position(reading);
  assert.ok(await row(older).evaluate(node => node.getBoundingClientRect().bottom <
    node.closest(".cb-main-viewport").getBoundingClientRect().top), "the changed row is above the viewport");
  const updated = `Changed above the viewport. ${paragraph.repeat(90)}`;
  send([["set", `sample.${older}.body`, { text: updated }]]);
  await page.waitForFunction(expected => document.querySelector(".tsp-surface").shadowRoot.querySelector(`[data-id="${expected.id}"]`).textContent.startsWith(expected.text),
    { id: `sample.${older}.body`, text: "Changed above" });
  await settle();
  const afterOffset = await position(reading);
  const offsetStable = Math.abs(afterOffset - inboxOffset) <= 2;
  const readingTop = await top();
  send([reveal(older)]);
  await waitForScroll(readingTop);
  const grownHeight = await height();
  assert.ok(grownHeight > beforeHeight, "the changed row grew when rendered");
  assert.equal(seenKeys, 2);
  assert.deepEqual(faults, []);
  const passed = Math.abs(groupOffset) <= 2 && Math.abs(inboxOffset) <= 2 && offsetStable;
  console.log(JSON.stringify({ contain, groupOffset, inboxOffset, afterOffset, beforeHeight, grownHeight, offsetStable, passed }));
  assert.ok(passed, "distant reveals and growth above the viewport preserve the intended reading point");
}

async function rendererCounter(page) {
  const session = await page.context().browser().newBrowserCDPSession();
  const { processInfo } = await session.send("SystemInfo.getProcessInfo");
  await session.detach();
  const pids = processInfo.filter(proc => proc.type === "renderer").map(proc => proc.id);
  assert.ok(pids.length, "Chromium has a renderer process");
  const perf = spawn("perf", ["stat", "-x", ";", "-D", "-1", "--control=fd:0,1", "-e", "instructions:u", "-p", pids.join(",")]);
  let stats = "";
  perf.stderr.setEncoding("utf8").on("data", chunk => { stats += chunk; });
  const closed = once(perf, "close");
  const control = async command => {
    const reply = once(perf.stdout, "data");
    perf.stdin.write(`${command}\n`);
    const ack = await Promise.race([reply, closed.then(() => [])]);
    assert.match(ack[0]?.toString() ?? "", /^ack\n\0?$/, stats);
  };
  return { start: () => control("enable"), async finish() {
    await control("disable");
    perf.kill("SIGINT");
    await closed;
    const counts = stats.trim().split("\n").map(line => line.split(";"))
      .filter(([value, , event]) => /^\d+$/.test(value) && event.includes("instructions"));
    assert.ok(counts.length, stats);
    return counts.reduce((sum, [value]) => sum + Number(value), 0);
  }, stop: () => perf.kill("SIGINT") };
}

async function profile(page, base, count, seconds, { placement, heap, contain, checkReveals, panel, update, instructions }) {
  const { initial, nextSequence } = await fixture(count, panel);
  let peer;
  const faults = [];
  page.on("pageerror", error => faults.push(error.message));
  await page.routeWebSocket("**/live", socket => {
    peer = socket;
    socket.onMessage(message => {
      if (message !== '{"t":"code","code":"123456"}') return;
      socket.send(JSON.stringify({ t: "open", key }));
      socket.send(initial);
    });
    socket.send(JSON.stringify({ t: "hello", page: key }));
  });
  await page.goto(`${base}/live.html`);
  await page.locator("#code").fill("123456");
  const lastId = `sample.${count - 1}.body`;
  const lastRow = page.locator(`[data-id="${lastId}"]`);
  await lastRow.waitFor({ state: "attached" });
  const visibility = await lastRow.evaluate((node, css) => {
    if (css) {
      const style = document.createElement("style");
      style.textContent = css;
      node.getRootNode().append(style);
    }
    return getComputedStyle(node.closest(".cb-message")).contentVisibility;
  }, contain ? null : noContainCss);
  assert.equal(visibility, contain ? "auto" : "visible");
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  if (panel === "open") {
    const inbox = page.locator('[data-id="layer.inbox"]');
    await inbox.locator(".cb-inbox-item").first().waitFor();
    assert.equal(await inbox.locator(".cb-inbox-item").count(), 120);
    assert.ok(await inbox.getAttribute("data-beside") !== null, "My messages opens beside the stream");
  }
  if (checkReveals) {
    assert.ok(count >= 100, "the reveal checks need distant rows");
    let sequence = nextSequence;
    await verifyReveals(page, peer, faults, ops => peer.send(Buffer.from(frame(sequence++, ops))), count, contain);
    return;
  }
  const client = await page.context().newCDPSession(page);
  const toolId = thoughtOnly ? "profile.work.thought.body" : "profile.work.6";
  const toolRow = page.locator(`[data-id="${toolId}"]`);
  if (workOnly) {
    await toolRow.evaluate(row => {
      row.scrollIntoView({ block: "center", behavior: "instant" });
      row.closest(".cb-main-viewport").dispatchEvent(new Event("scroll"));
    });
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  }
  const { nodes: chromiumNodes } = await client.send("Memory.getDOMCounters");
  const dom = await lastRow.evaluate(node => {
    const shadow = node.getRootNode();
    function countNodes(root) {
      const walker = document.createTreeWalker(root, NodeFilter.SHOW_ALL);
      let count = 1;
      while (walker.nextNode()) count++;
      return count;
    }
    const totals = {};
    for (const row of shadow.querySelectorAll(".cb-main-content [data-role^='fixture.']")) {
      const group = totals[row.dataset.role] ??= { messages: 0, nodes: 0 };
      group.messages++;
      group.nodes += countNodes(row);
    }
    const byKind = Object.entries(totals).sort((a, b) => b[1].nodes - a[1].nodes);
    const messages = byKind.reduce((sum, [, row]) => sum + row.messages, 0);
    const messageNodes = byKind.reduce((sum, [, row]) => sum + row.nodes, 0);
    const work = [...shadow.querySelectorAll(".cb-main .cb-work")];
    const view = shadow.querySelector(".cb-main-viewport").getBoundingClientRect();
    const visible = work.filter(row => {
      const box = row.getBoundingClientRect();
      return box.height > 0 && box.bottom > view.top && box.top < view.bottom;
    });
    return { liveNodes: countNodes(document) + countNodes(shadow), messages, meanNodes: messageNodes / messages, byKind,
      workRows: { total: work.length, visible: visible.length,
        auto: work.filter(row => getComputedStyle(row).contentVisibility === "auto").length } };
  });
  assert.equal(dom.messages, count);
  console.log(JSON.stringify({ host: hostname(), chromiumNodes, ...dom }));
  if (workOnly) {
    const position = await toolRow.evaluate(row => {
      const box = row.getBoundingClientRect();
      const view = row.closest(".cb-main-viewport");
      const viewport = view.getBoundingClientRect();
      return { top: box.top, bottom: box.bottom, viewTop: viewport.top, viewBottom: viewport.bottom, scrollTop: view.scrollTop, scrollHeight: view.scrollHeight };
    });
    assert.ok(position.bottom > position.viewTop && position.top < position.viewBottom,
      `the changed row is on screen: ${JSON.stringify(position)}`);
  }
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  const interval = 16384;
  if (heap) await client.send("HeapProfiler.startSampling", { samplingInterval: interval,
    includeObjectsCollectedByMajorGC: true, includeObjectsCollectedByMinorGC: true });
  const events = [];
  client.on("Tracing.dataCollected", ({ value }) => events.push(...value));
  const complete = new Promise(resolve => client.once("Tracing.tracingComplete", resolve));
  if (update !== "mixed") {
    const changed = workOnly ? toolRow : update === "checks" ? page.locator('[data-id="dock.checks.c2066.bar"]') : lastRow;
    await changed.evaluate((node, update) => {
      const observer = new MutationObserver(() => performance.mark("stream-profile:update"));
      observer.observe(node, update === "checks" ? { attributeFilter: ["aria-valuenow"] } :
        { subtree: true, childList: true, characterData: true });
    }, update);
  }
  await client.send("Tracing.start", { categories: ["devtools.timeline", "blink.user_timing",
    "disabled-by-default-devtools.timeline", "disabled-by-default-devtools.timeline.stack"].join(",") });
  const counter = instructions ? await rendererCounter(page) : undefined;
  const frames = Math.round(seconds * rate);
  let latestText, latestProgress, latestTool, instructionCount;
  try {
    await counter?.start();
    await page.evaluate(() => { performance.mark("stream-profile:start"); });
    const start = performance.now();
    for (let i = 0; i < frames; i++) {
      let op;
      if (thoughtOnly) {
        latestTool = `Thought update ${i}.`;
        op = ["set", toolId, { text: `**Checking the report**\n\n${latestTool} ${paragraph.repeat(2 + i % 4)}` }];
      } else if (workOnly) {
        latestTool = `reports/report-${i}${"-details".repeat(i % 5)}.txt`;
        op = ["set", toolId, { target: latestTool }];
      } else if (update === "checks" || update === "mixed" && i % 2 === 1) {
        // A progress frame does not add prose or change the pane's dimensions.
        // Keep the historical mixed input. Vary the actual drawn fill in the isolated check case.
        latestProgress = update === "checks" ? (i % 100) / 100 : i % 100;
        op = ["set", "dock.checks.c2066.bar", { value: latestProgress }];
      } else {
        latestText = `Stream frame ${i}.`;
        op = ["set", lastId, { text: `${latestText} ${paragraph.repeat(3 + i % 5)}` }];
      }
      const ops = [op];
      if (clocks) {
        const age = Math.floor((i + 1) * 1000 / rate);
        for (const node of clockNodes) ops.push(["set", node.id, { age: 1000 + age }]);
        ops.push(["set", "profile.elapsed", { age: 90000 + age }]);
      }
      if (placement && i % 2 === 0) ops.push(["reveal", `sample.${Math.max(0, count - 1 - (i % 4) * 20)}`, "start"]);
      peer.send(Buffer.from(frame(nextSequence + i, ops)));
      await delay(Math.max(0, start + (i + 1) * 1000 / rate - performance.now()));
    }
    await page.evaluate(() => { performance.mark("stream-profile:end"); });
    instructionCount = await counter?.finish();
  } finally { counter?.stop(); }
  await client.send("Tracing.end");
  await complete;
  if (latestTool !== undefined) assert.ok((await toolRow.textContent()).includes(latestTool), "the live page drew the last work update");
  if (latestText !== undefined) assert.ok((await lastRow.textContent()).startsWith(latestText), "the live page drew the last prose update");
  if (latestProgress !== undefined) assert.equal(await page.locator('[data-id="dock.checks.c2066.bar"]').getAttribute("aria-valuenow"),
    String(Math.round(Math.min(1, latestProgress) * 100)), "the live page drew the last progress update");
  assert.deepEqual(faults, []);
  if (clocks) assert.equal(await page.locator('[data-id^="profile.clock."] [role="timer"]').count(), clockNodes.length);
  const result = reportTrace(events);
  console.log(JSON.stringify({ placement, contain, panel, update, clocks, workHistory, frames, ...result,
    layoutsPerFrame: result.layouts / frames, rendererMainBusyMsPerFrame: result.mainBusyPercent * 10 * result.seconds / frames,
    ...(instructionCount === undefined ? {} : { rendererInstructionsPerFrame: instructionCount / frames }) }));
  if (clocks && process.env.COLLAB_CLOCK_SHOT) await page.screenshot({ path: process.env.COLLAB_CLOCK_SHOT, animations: "disabled" });
  if (heap) {
    const { profile: { samples } } = await client.send("HeapProfiler.stopSampling");
    // V8 reports size times its scaled allocation count, not the original object size.
    const bytes = samples.reduce((sum, sample) => sum + sample.size, 0);
    console.log(JSON.stringify({ samples: samples.length, sampledJsAllocationsPerFrame: samples.length / frames, estimatedJsHeapBytesPerFrame: bytes / frames }));
  }
}

const placement = process.argv.includes("--placement");
const heap = process.argv.includes("--heap");
const contain = !process.argv.includes("--no-contain");
const checkReveals = process.argv.includes("--check-reveals");
const safari = process.argv.includes("--webkit");
const panel = process.argv.includes("--inbox-open") ? "open" : process.argv.includes("--inbox-closed") ? "closed" : undefined;
const update = thoughtOnly ? "thought" : workOnly ? "work" : process.argv.includes("--text-only") ? "text" : process.argv.includes("--checks-only") ? "checks" : "mixed";
const [seconds = 60, messages = 600] = process.argv.slice(2).filter(arg => !arg.startsWith("--")).map(Number);
assert.ok(Number.isFinite(seconds) && seconds >= 1 && Number.isSafeInteger(messages) && messages > 0);
assert.ok(!safari || checkReveals, "the timeline profiler requires Chromium");
const server = await preview({ preview: { host: "127.0.0.1", port: 0 } });
try {
  const base = `http://127.0.0.1:${server.httpServer.address().port}`;
  const browser = safari ? await webkit.launch() : await chromium.launch({ executablePath: process.env.CHROMIUM, chromiumSandbox: process.env.CHROMIUM_NO_SANDBOX !== "1" });
  try {
    console.log(`${safari ? "WebKit" : "Chromium"} ${browser.version()}; fixture uses a local WebSocket route and the live page receive path`);
    const page = await browser.newPage({ viewport: panel ? { width: 1414, height: 742 } : { width: 1470, height: 900 }, colorScheme: "light" });
    page.setDefaultTimeout(5000);
    await profile(page, base, messages, seconds, { placement, heap, contain, checkReveals, panel, update, instructions: process.argv.includes("--instructions") });
  } finally {
    await browser.close();
  }
} finally {
  await server.close();
}
