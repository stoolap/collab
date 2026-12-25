import assert from "node:assert/strict";
import { setTimeout as delay } from "node:timers/promises";
import { readJsonl } from "./kind-browser.mjs";

const prose = "The field team reviewed the sample report before writing its next update. ";
const packet = (verb, body) => `\x1b_tsp;${verb};${JSON.stringify(body)}\x1b\\`;
const frame = (s, ops) => packet("f", { sf: "reading", s, ops });
const key = "a".repeat(64);

export async function verifyReading(base, engine, browser) {
  const page = await browser.newPage({ viewport: { width: 1180, height: 760 } });
  try {
    await page.addInitScript(() => sessionStorage.clear());
    const dock = readJsonl(new URL("../fixtures/dock.jsonl", import.meta.url)).flatMap(record => record.body.ops ?? [])
      .find(op => op[0] === "add" && op[1] === "dock")[4];
    dock.c = dock.c.filter(node => node.id === "dock.line");
    const add = (node, parent = "main") => ["add", node.id, parent, null, node];
    const records = [packet("o", { id: "reading", mode: "inline", role: "omp.session" }), frame(1,
      [{ id: "main", k: "col" }, dock, { id: "layer", k: "col" }].map(node => add(node, "reading")))];
    for (let first = 0; first < 240; first += 40) records.push(frame(records.length,
      Array.from({ length: 40 }, (_, n) => {
        const i = first + n;
        return add(message(`row.${i}`, `Update ${i}. ${prose.repeat(i % 7 + 1)}`));
      })));
    records.push(frame(records.length, [add(message("reply", prose))]));
    let peer, sequence;
    await page.routeWebSocket("**/live", socket => {
      peer = socket;
      socket.onMessage(data => {
        if (data !== '{"t":"code","code":"123456"}') return;
        socket.send(JSON.stringify({ t: "open", key }));
        socket.send(Buffer.from(records.join("")));
      });
      socket.send(JSON.stringify({ t: "hello", page: key }));
    });
    const view = page.locator(".cb-main-viewport");
    const follows = () => view.evaluate(el => el.hasAttribute("data-following"));
    const apply = ops => peer.send(Buffer.from(frame(sequence++, ops)));
    const reset = async () => {
      sequence = records.length;
      await page.goto(`${base}/live.html`);
      await page.locator("#code").fill("123456");
      await page.locator('[data-id="reply"]').waitFor();
      await delay(400);
      const box = await view.boundingBox();
      await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
    };

    // The last case grows by one line, which is as much as the reader's distance from the end.
    for (const [up, nudge, line] of [[24, 0], [24, 4], [30, 4, true]]) {
      await reset();
      await page.mouse.wheel(0, -up);
      await delay(350);
      if (nudge) await page.mouse.wheel(0, nudge);
      await page.waitForFunction(gap => {
        const el = document.querySelector(".tsp-surface").shadowRoot.querySelector(".cb-main-viewport");
        return Math.abs(el.scrollHeight - el.clientHeight - el.scrollTop - gap) <= 0.5;
      }, up - nudge);
      const anchor = await view.evaluate(el => {
        const rows = [...el.querySelectorAll(".cb-main > .cb-message")];
        const index = rows.findIndex(row => row.getBoundingClientRect().bottom > el.getBoundingClientRect().top + 1);
        const above = rows[index - 1];
        return { id: rows[index].dataset.id, y: rows[index].getBoundingClientRect().top, above: above.dataset.id,
          text: above.querySelector(".cb-md").textContent, line: parseFloat(getComputedStyle(above.querySelector("p")).lineHeight) };
      });
      if (line) assert.equal(anchor.line, up - nudge, "one line is the reader's distance from the end");
      const added = "One more line.";
      const grown = line ? `${anchor.text}\\\n${added}` : prose.repeat(90);
      const length = line ? anchor.text.length + added.length : grown.trimEnd().length;
      apply([["set", `${anchor.above}.body`, { text: grown }], ["text", "reply.body", "append", prose]]);
      await page.waitForFunction(({ id, length }) => {
        const body = document.querySelector(".tsp-surface").shadowRoot.querySelector(`[data-id="${id}.body"]`);
        return body?.textContent.length >= length;
      }, { id: anchor.above, length });
      await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
      const after = await view.evaluate((el, id) => ({ y: el.querySelector(`[data-id="${id}"]`).getBoundingClientRect().top,
        following: el.hasAttribute("data-following"), jump: !el.getRootNode().querySelector(".cb-main-jump").hidden }), anchor.id);
      assert.ok(!after.following && after.jump && Math.abs(after.y - anchor.y) <= 1,
        `${engine}: growing history by ${line ? "one line" : "a page"} after ${nudge} px down shifted a reader from ${anchor.y} to ${JSON.stringify(after)}`);
    }

    await page.mouse.wheel(0, 10000);
    await page.waitForFunction(() => document.querySelector(".tsp-surface").shadowRoot
      .querySelector(".cb-main-viewport").hasAttribute("data-following"));
    await page.mouse.wheel(80, -2);
    // For 250 ms after the wheel to the end, a scroll still counts as the reader's.
    await delay(300);
    assert.ok(await follows(), `${engine}: mostly horizontal wheel keeps following`);
    await page.keyboard.down("Control");
    try { await page.mouse.wheel(0, -24); }
    finally { await page.keyboard.up("Control"); }
    await delay(200);
    assert.ok(await follows(), `${engine}: a zoom wheel keeps following`);
    apply([add({ id: "nested", k: "ansi", p: { follow: true, max: { h: "6lines" }, text: "Tool output line\n".repeat(40) } })]);
    const nested = page.locator('[data-id="nested"]');
    await nested.waitFor();
    const oldTop = await nested.evaluate(el => el.scrollTop);
    assert.ok(oldTop > 100, `${engine}: nested output starts at its own end`);
    const box = await nested.boundingBox();
    await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
    await page.mouse.wheel(0, -100);
    await delay(400);
    assert.ok(await nested.evaluate(el => el.scrollTop) < oldTop, `${engine}: wheel scrolled the nested output`);
    assert.ok(await follows(), `${engine}: nested output does not stop the main follow`);

    for (const step of [1, 2, 4, 100]) {
      await reset();
      await view.evaluate(watchReturns);
      const count = step === 100 ? 1 : 300 / step, pending = [];
      const timer = setInterval(() => apply([["text", "reply.body", "append", `\n\n${prose}`]]), 1000 / 60);
      try {
        await delay(20);
        for (let i = 0; i < count; i++) {
          pending.push(page.mouse.wheel(0, -step));
          await delay(1000 / 60);
        }
        await Promise.all(pending);
      } finally { clearInterval(timer); }
      await delay(350);
      const result = await page.evaluate(() => window.readingResult());
      assert.ok(!result.following && result.returns === 0 && result.gap >= step * count,
        `${engine}: step ${step} px lost reading position: ${JSON.stringify(result)}`);
    }

    await reset();
    apply(Array.from({ length: 240 }, (_, i) => ["del", `row.${i}`]));
    await page.locator('[data-id="row.0"]').waitFor({ state: "detached" });
    assert.equal(await view.evaluate(el => el.scrollTop), 0);
    await page.mouse.wheel(0, -100);
    await delay(200);
    assert.ok(await follows(), `${engine}: cannot stop following when there is nowhere to scroll up`);
    await view.evaluate(el => el.removeAttribute("data-following"));
    await page.mouse.wheel(0, 100);
    await delay(200);
    assert.ok(await follows(), `${engine}: downward wheel at the end resumes without a scroll event`);
  } finally { await page.close(); }
}

// A panel, a terminal output and the conversation leave their end at the first small wheel step.
export async function verifySlowScroll(base, engine, browser) {
  const add = (node, parent) => ["add", node.id, parent, null, node];
  const row = (name, i) => ({ id: `${name}.${i}`, k: "text", p: { text: `${name} line ${i}` } });
  const rows = (name, count) => Array.from({ length: count }, (_, i) => row(name, i));
  const records = packet("o", { id: "reading", mode: "inline", role: "omp.session" }) + frame(1, [
    { id: "main", k: "col", c: [...rows("top", 80),
      { id: "log", k: "scroll", p: { stick: "end", max: { h: "6lines" } }, c: rows("log", 100) },
      { id: "output", k: "ansi", p: { follow: true, max: { h: "6lines" }, text: "Output line\n".repeat(100) } },
      ...rows("tail", 8)] },
    { id: "dock", k: "col" }, { id: "layer", k: "col" }].map(node => add(node, "reading")));
  const views = { panel: ['[data-id="log"] .cb-scroll-view'], output: ['[data-id="output"]'],
    conversation: [".cb-main-viewport", '[data-id="tail.4"]'] };
  const check = async (scale, name, stream) => {
    const page = await browser.newPage({ viewport: { width: 1180, height: 760 }, deviceScaleFactor: scale });
    let peer, timer;
    try {
      await page.addInitScript(() => sessionStorage.clear());
      await page.routeWebSocket("**/live", socket => {
        peer = socket;
        socket.onMessage(data => {
          if (data !== '{"t":"code","code":"123456"}') return;
          socket.send(JSON.stringify({ t: "open", key }));
          socket.send(Buffer.from(records));
        });
        socket.send(JSON.stringify({ t: "hello", page: key }));
      });
      const [selector, over = selector] = views[name];
      const view = page.locator(selector);
      // WebKit sends no wheel event for a step below 1 px. Chromium moves by 1 px for each two of them.
      for (const step of engine === "webkit" ? [1, 2, 4] : [0.5, 1, 2, 4]) {
        await page.goto(`${base}/live.html`);
        await page.locator("#code").fill("123456");
        await view.waitFor();
        await delay(400);
        const box = await page.locator(over).boundingBox();
        await page.mouse.move(box.x + 60, box.y + box.height / 2);
        await view.evaluate(watchReturns);
        // A stream moves the end until the first wheel event.
        await view.evaluate(el => el.addEventListener("wheel", () => { window.wheelStart = el.scrollTop; }, { once: true, capture: true }));
        let s = 2;
        // New conversation rows would move a panel away from the pointer.
        const grow = () => peer.send(Buffer.from(frame(s++, [add(row("log", 100 + s), "log"),
          ["text", "output", "append", "More output\n"], ...(name === "conversation" ? [add(row("tail", 100 + s), "main")] : [])])));
        if (stream) timer = setInterval(grow, 1000 / 30);
        for (let i = 0; i < 40; i++) {
          await page.mouse.wheel(0, -step);
          await delay(1000 / 60);
        }
        await delay(300);
        if (stream) {
          // The line that the person reads stays in its place while new lines arrive.
          const [before, after] = await view.evaluate(async el => {
            const top = el.getBoundingClientRect().top;
            const line = [...el.querySelectorAll(".tv-row, .cb-text, [data-id]")]
              .find(row => !row.childElementCount && row.getBoundingClientRect().top >= top);
            const place = () => ({ y: line.getBoundingClientRect().top, end: el.scrollHeight });
            const first = place();
            await new Promise(resolve => setTimeout(resolve, 500));
            return [first, { ...place(), attached: line.isConnected }];
          });
          assert.ok(after.attached && after.end > before.end && Math.abs(after.y - before.y) <= 0.5,
            `${engine} x${scale}: the line in the ${name} moved: ${JSON.stringify({ before, after })}`);
        }
        clearInterval(timer);
        const { returns, gap } = await page.evaluate(() => window.readingResult());
        const up = await view.evaluate(el => window.wheelStart - el.scrollTop);
        assert.ok(returns === 0 && Math.abs(up - 40 * step) <= Math.max(1, step) && (stream ? gap > up : Math.abs(gap - up) <= 1),
          `${engine} x${scale}: 40 steps of ${step} px in the ${name}${stream ? " during a stream" : ""}: ${JSON.stringify({ up, gap, returns })}`);
        if (stream) continue;
        await page.mouse.wheel(0, 1000);
        await page.waitForFunction(() => window.readingResult().gap <= 1);
        await delay(300);
        grow();
        await page.locator('[data-id="log.103"]').waitFor({ state: "attached" });
        await delay(100);
        assert.ok(await page.evaluate(() => window.readingResult().gap) <= 1,
          `${engine} x${scale}: a scroll back to the end of the ${name} follows it again`);
        if (name !== "panel") continue;
        // One small step can stop the following by accident. The next row shows it.
        await page.mouse.wheel(0, -1);
        await page.waitForFunction(() => window.readingResult().gap > 0);
        grow();
        const jump = page.getByRole("button", { name: "Jump to end, 1 new" });
        await jump.waitFor();
        await jump.click();
        await page.waitForFunction(() => window.readingResult().gap <= 1);
        grow();
        await page.locator('[data-id="log.105"]').waitFor({ state: "attached" });
        await delay(100);
        assert.ok(await page.evaluate(() => window.readingResult().gap) <= 1, `${engine} x${scale}: the button follows the panel again`);
      }
    } finally { clearInterval(timer); await page.close(); }
  };
  // WebKit can stall on more pages at a time.
  for (const scale of [1, 2]) for (const stream of [false, true])
    await Promise.all(Object.keys(views).map(name => check(scale, name, stream)));
}

// Count how often a program puts a view that moved up back at its end.
function watchReturns(el) {
  let previous = el.scrollTop, returns = 0;
  const scroll = Object.getOwnPropertyDescriptor(Element.prototype, "scrollTop");
  Object.defineProperty(el, "scrollTop", { get: () => scroll.get.call(el), set: top => {
    const from = el.scrollTop;
    scroll.set.call(el, top);
    if (from < previous - 0.5 && el.scrollTop >= previous) returns++;
    previous = el.scrollTop;
  } });
  window.readingResult = () => ({ returns, following: el.hasAttribute("data-following"), gap: el.scrollHeight - el.clientHeight - el.scrollTop });
}

function message(id, text) {
  return { id, k: "message", p: { variant: "flat", author: "Reader", time: "12:30", chatPart: "reply" },
    c: [{ id: `${id}.body`, k: "md", p: { text } }] };
}
