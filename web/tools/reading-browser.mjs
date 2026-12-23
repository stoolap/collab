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

    for (const nudge of [0, 4]) {
      await reset();
      await page.mouse.wheel(0, -24);
      await delay(350);
      if (nudge) await page.mouse.wheel(0, nudge);
      await page.waitForFunction(gap => {
        const el = document.querySelector(".tsp-surface").shadowRoot.querySelector(".cb-main-viewport");
        return Math.abs(el.scrollHeight - el.clientHeight - el.scrollTop - gap) <= 0.5;
      }, 24 - nudge);
      const anchor = await view.evaluate(el => {
        const rows = [...el.querySelectorAll(".cb-main > .cb-message")];
        const index = rows.findIndex(row => row.getBoundingClientRect().bottom > el.getBoundingClientRect().top + 1);
        return { id: rows[index].dataset.id, y: rows[index].getBoundingClientRect().top, above: rows[index - 1].dataset.id };
      });
      const grown = prose.repeat(90);
      apply([["set", `${anchor.above}.body`, { text: grown }], ["text", "reply.body", "append", prose]]);
      await page.waitForFunction(({ id, length }) => {
        const body = document.querySelector(".tsp-surface").shadowRoot.querySelector(`[data-id="${id}.body"]`);
        return body?.textContent.length >= length;
      }, { id: anchor.above, length: grown.trimEnd().length });
      await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
      const after = await view.evaluate((el, id) => ({ y: el.querySelector(`[data-id="${id}"]`).getBoundingClientRect().top,
        following: el.hasAttribute("data-following"), jump: !el.getRootNode().querySelector(".cb-main-jump").hidden }), anchor.id);
      assert.ok(!after.following && after.jump && Math.abs(after.y - anchor.y) <= 1,
        `${engine}: growing history after ${nudge} px down shifted a reader from ${anchor.y} to ${JSON.stringify(after)}`);
    }

    await page.mouse.wheel(0, 10000);
    await page.waitForFunction(() => document.querySelector(".tsp-surface").shadowRoot
      .querySelector(".cb-main-viewport").hasAttribute("data-following"));
    await page.mouse.wheel(80, -2);
    await delay(200);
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
      await view.evaluate(el => {
        let previous = el.scrollTop, returns = 0;
        const scroll = Object.getOwnPropertyDescriptor(Element.prototype, "scrollTop");
        Object.defineProperty(el, "scrollTop", { get: () => scroll.get.call(el), set: top => {
          const from = el.scrollTop;
          scroll.set.call(el, top);
          if (from < previous - 0.5 && el.scrollTop >= previous) returns++;
          previous = el.scrollTop;
        } });
        window.readingResult = () => ({ returns, following: el.hasAttribute("data-following"), gap: el.scrollHeight - el.clientHeight - el.scrollTop });
      });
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

function message(id, text) {
  return { id, k: "message", p: { variant: "flat", author: "Reader", time: "12:30", chatPart: "reply" },
    c: [{ id: `${id}.body`, k: "md", p: { text } }] };
}
