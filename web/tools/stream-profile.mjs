// Run against a production Web build: vite build && node tools/stream-profile.mjs
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { hostname } from "node:os";
import { setTimeout as delay } from "node:timers/promises";
import { chromium } from "playwright-core";
import { preview } from "vite";

const key = "a".repeat(64);
const rate = 11;
const packet = (verb, body) => `\x1b_tsp;${verb};${JSON.stringify(body)}\x1b\\`;
const frame = (s, ops) => packet("f", { sf: "stream-profile", s, ops });
const paragraph = "The field team checked the sample report before the next round. ";
const label = i => `Update ${i}. `;
const author = i => ["Reader", "Editor", "Reviewer"][i % 3];

function message(i) {
  const id = `sample.${i}`;
  const kind = i % 7 === 0 ? "review" : i % 3 === 0 ? "note" : "reply";
  const text = kind === "review" ? `${paragraph.repeat(3)}\n\n- First check\n- Second check\n- Third check\n\n**Result:** ready for the next round.`
    : kind === "note" ? `${paragraph.repeat(4)}\n\n${paragraph.repeat(2)}` : paragraph.repeat(2);
  return { id, k: "message", p: { variant: i % 4 === 0 ? "bubble" : "flat", author: author(i), time: "12:30", role: `fixture.${kind}`,
    actions: [{ act: "copy", title: "Copy" }, { act: "reply", title: "Reply" }] },
  c: [{ id: `${id}.body`, k: "md", p: { text: label(i) + text } }] };
}

async function fixture(count) {
  const dock = (await readFile(new URL("../fixtures/dock.jsonl", import.meta.url), "utf8")).trim().split("\n")
    .map(line => JSON.parse(line)).filter(record => record.verb === "f")
    .flatMap(record => record.body.ops).find(op => op[0] === "add" && op[1] === "dock")[4];
  const main = { id: "main", k: "col" };
  const layer = { id: "layer", k: "col" };
  const parts = [packet("o", { id: "stream-profile", mode: "inline", role: "omp.session" }),
    frame(1, [main, dock, layer].map(node => ["add", node.id, "stream-profile", null, node]))];
  for (let first = 0; first < count; first += 100) {
    const ops = Array.from({ length: Math.min(count - first, 100) }, (_, i) => {
      const node = message(first + i);
      return ["add", node.id, "main", null, node];
    });
    parts.push(frame(parts.length, ops));
  }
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
  const forced = layouts.filter(e => (e.args?.beginData?.stackTrace ?? e.args?.data?.stackTrace)?.length);
  layouts.sort((a, b) => a.ts - b.ts);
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
  const tasks = named("RunTask").sort((a, b) => a.ts - b.ts);
  assert.ok(tasks.length, "Chromium traced renderer main-thread tasks");
  let last = start.ts, busy = 0;
  for (const task of tasks) {
    const until = Math.min(task.ts + task.dur, end.ts);
    busy += Math.max(0, until - Math.max(last, task.ts));
    last = Math.max(last, until);
  }
  return { seconds: window / 1e6, layouts: layouts.length, layoutMs: sum(layouts),
    layoutsWithStacks: forced.length, layoutWithStackMs: sum(forced),
    layoutsInsideFunctionCall: nested.length, layoutInsideFunctionCallMs: sum(nested),
    styleMs: sum(named("UpdateLayoutTree")), paintMs: sum(named("Paint")), mainBusyPercent: 100 * busy / window };
}

async function profile(page, base, count, seconds, placement, heap) {
  const { initial, nextSequence } = await fixture(count);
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
  await lastRow.waitFor();
  const client = await page.context().newCDPSession(page);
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
    return { liveNodes: countNodes(document) + countNodes(shadow), messages, meanNodes: messageNodes / messages, byKind };
  });
  assert.equal(dom.messages, count);
  console.log(JSON.stringify({ host: hostname(), chromiumNodes, ...dom }));
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  const interval = 16384;
  if (heap) await client.send("HeapProfiler.startSampling", { samplingInterval: interval,
    includeObjectsCollectedByMajorGC: true, includeObjectsCollectedByMinorGC: true });
  const events = [];
  client.on("Tracing.dataCollected", ({ value }) => events.push(...value));
  const complete = new Promise(resolve => client.once("Tracing.tracingComplete", resolve));
  await client.send("Tracing.start", { categories: ["devtools.timeline", "blink.user_timing",
    "disabled-by-default-devtools.timeline", "disabled-by-default-devtools.timeline.stack"].join(",") });
  await page.evaluate(() => { performance.mark("stream-profile:start"); });
  const frames = Math.round(seconds * rate);
  const start = performance.now();
  let latestText;
  for (let i = 0; i < frames; i++) {
    let op;
    if (i % 2 === 1) {
      // A progress frame does not add prose or change the pane's dimensions.
      op = ["set", "dock.checks.c2066.bar", { value: i % 100 }];
    } else {
      latestText = `Stream frame ${i}.`;
      op = ["set", lastId, { text: `${latestText} ${paragraph.repeat(3 + i % 5)}` }];
    }
    const ops = [op];
    if (placement && i % 2 === 0) ops.push(["reveal", `sample.${Math.max(0, count - 1 - (i % 4) * 20)}`, "start"]);
    peer.send(Buffer.from(frame(nextSequence + i, ops)));
    await delay(Math.max(0, start + (i + 1) * 1000 / rate - performance.now()));
  }
  await page.evaluate(() => { performance.mark("stream-profile:end"); });
  await client.send("Tracing.end");
  await complete;
  assert.ok((await lastRow.textContent()).startsWith(latestText), "the live page drew the last prose update");
  assert.deepEqual(faults, []);
  const result = reportTrace(events);
  console.log(JSON.stringify({ placement, frames, ...result, layoutsPerFrame: result.layouts / frames }));
  if (heap) {
    const { profile: { samples } } = await client.send("HeapProfiler.stopSampling");
    // V8 reports size times its scaled allocation count, not the original object size.
    const bytes = samples.reduce((sum, sample) => sum + sample.size, 0);
    console.log(JSON.stringify({ samples: samples.length, estimatedJsHeapBytesPerFrame: bytes / frames }));
  }
}

const placement = process.argv.includes("--placement");
const heap = process.argv.includes("--heap");
const [seconds = 60, messages = 600] = process.argv.slice(2).filter(arg => arg !== "--placement" && arg !== "--heap").map(Number);
assert.ok(Number.isFinite(seconds) && seconds >= 1 && Number.isSafeInteger(messages) && messages > 0);
const server = await preview({ preview: { host: "127.0.0.1", port: 0 } });
try {
  const base = `http://127.0.0.1:${server.httpServer.address().port}`;
  const browser = await chromium.launch({ executablePath: process.env.CHROMIUM, chromiumSandbox: process.env.CHROMIUM_NO_SANDBOX !== "1" });
  try {
    console.log(`Chromium ${browser.version()}; fixture uses a local WebSocket route and the live page receive path`);
    const page = await browser.newPage({ viewport: { width: 1470, height: 900 }, colorScheme: "light" });
    await profile(page, base, messages, seconds, placement, heap);
  } finally {
    await browser.close();
  }
} finally {
  await server.close();
}
