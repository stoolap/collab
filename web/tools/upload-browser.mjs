import assert from "node:assert/strict";
import { EventEmitter, once } from "node:events";
import { mkdir, readFile } from "node:fs/promises";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";

const token = "a".repeat(64), field = "dock.line.ed", path = "/project/attachments/draft/fixture.png";
const draft = "Draft text ";
const longName = "fixture-with-a-deliberately-long-name-to-check-truncation-in-the-composer.png";
const apc = (verb, body) => Buffer.from(`\x1b_tsp;${verb};${JSON.stringify(body)}\x1b\\`);

export function uploadFixture() {
  const requests = [], arrivals = new EventEmitter();
  return { async take(signal) {
    if (!requests.length) await once(arrivals, "request", { signal });
    return requests.shift();
  }, plugin: { name: "upload-fixture", configureServer(server) {
    server.middlewares.use("/attachment", (req, res) => {
      if (req.method !== "POST" || req.headers["x-collab-attachment"] !== token) { res.writeHead(400).end(); return; }
      req.resume();
      requests.push({
        reply(status) { res.writeHead(status, { "content-type": "application/json" }).end(JSON.stringify({ path })); },
      });
      arrivals.emit("request");
    });
  } } };
}

async function pair(page, base, recorded) {
  let s = 0, text = draft, images = 0;
  let peer;
  await page.routeWebSocket("**/live", socket => {
    peer ??= socket;
    const json = value => socket.send(JSON.stringify(value));
    const frame = ops => socket.send(apc("f", { sf: "trial", s: ++s, ops }));
    socket.onMessage(value => {
      if (typeof value === "string") {
        if (JSON.parse(value).t !== "code") return;
        json({ t: "open", key: token, attachment: { token, max_bytes: 10240 } });
        socket.send(apc("q", { q: "hello", v: [1], features: ["edit", "send"] }));
        socket.send(apc("o", { id: "trial", mode: "inline" }));
        frame([
          ["add", "main", "trial", null, { id: "main", k: "col", c: [{ id: "stream", k: "text", p: { text: "A message in the stream" } }] }],
          ["add", "dock", "trial", null, { id: "dock", k: "col", p: { typed: 0 }, c: [
            recorded ?? { id: "dock.line", k: "col", p: { role: "collab.view.editor" }, c: [
              { id: field, k: "editor", p: { text: draft, cursor: draft.length, ref: "trial-draft", sendable: true } },
              { id: "dock.line.bar", k: "row", p: { role: "collab.view.composer.bar" }, c: [
                { id: "dock.line.bar.send", k: "button", p: { text: "Send", actions: { click: "send" } } },
              ] },
            ] },
          ] }],
          ["set", field, { text: draft, cursor: draft.length }],
          ["focus", field],
        ]);
      } else {
        const input = value.toString();
        const events = Array.from(input.matchAll(/\x1b_tsp;e;(.*?)\x1b\\/g), m => JSON.parse(m[1]));
        const typed = events.find(e => e.ev === "typed");
        const edit = events.find(e => e.ev === "edit") ?? (input.replace(/\x1b_tsp;.*?\x1b\\/g, "") === "Z"
          ? { from: text.length, to: text.length, text: "Z" } : undefined);
        if (edit && typed) {
          const inserted = edit.text === path ? `[image fixture.png${++images === 1 ? "" : ` #${images}`}] ` : edit.text;
          text = text.slice(0, edit.from) + inserted + text.slice(edit.to);
          frame([["set", field, { text, cursor: edit.from + inserted.length }], ["set", "dock", { typed: typed.n }]]);
        }
      }
    });
    json({ t: "hello", page: token, attachments: true });
  });
  await page.goto(`${base}/live.html`);
  await page.locator("#code").fill("123456");
  await page.locator(`[data-id="${field}"].focused`).waitFor();
  return peer;
}

export async function verifyUploads(base, browser, fixture, corpus, shots, signal) {
  let recorded;
  if (corpus) {
    const bytes = await readFile(join(corpus, "paper-kite-live.tsp"), "utf8");
    for (const [, data] of bytes.matchAll(/\x1b_tsp;f;(.*?)\x1b\\/gs)) {
      const dock = JSON.parse(data).ops.find(([op, id]) => op === "add" && id === "dock")?.[4];
      recorded ??= dock?.c.find(node => node.id === "dock.line");
    }
    assert.ok(recorded, "the scene contains the real composer");
  }
  if (shots) await mkdir(shots, { recursive: true });
  for (const width of [1000, 390]) for (const colorScheme of ["light", "dark"]) {
    const page = await browser.newPage({ viewport: { width, height: 700 }, colorScheme });
    try {
      const peer = await pair(page, base, recorded);
      const editor = page.locator(`[data-id="${field}"]`), row = editor.locator(".cb-ed-upload");
      const card = page.locator("#upload-card");
      const editorText = () => editor.locator(".cb-ed-text").textContent();
      const capture = scene => shots && page.screenshot({ path: join(shots, `${scene}-${width}-${colorScheme}.png`), animations: "disabled" });
      const checkBounds = async () => {
        const bounds = await row.evaluate(el => {
          const box = el.getBoundingClientRect(), cancel = el.querySelector("button").getBoundingClientRect();
          const name = el.querySelector("bdi"), text = el.parentElement.querySelector(".cb-ed-text").getBoundingClientRect();
          const root = el.getRootNode();
          const action = root.querySelector('[data-id="dock.line.bar.stop"], [data-id="dock.line.bar.send"]').getBoundingClientRect();
          const stream = root.querySelector('[data-id="stream"]').getBoundingClientRect();
          return { fits: box.left >= 0 && box.right <= innerWidth && cancel.right <= box.right + 1 && box.bottom <= text.top,
            clear: stream.bottom <= box.top && box.bottom <= action.top && action.right <= innerWidth && action.bottom <= innerHeight && action.width > 0,
            cut: name.scrollWidth > name.clientWidth, ellipsis: getComputedStyle(name).textOverflow };
        });
        assert.ok(bounds.fits && bounds.clear, "the row fits above the draft and does not cover the stream or the send or stop button");
        assert.equal(bounds.ellipsis, "ellipsis");
        if (width === 390) assert.ok(bounds.cut, "a long name truncates in the narrow composer");
      };
      const drop = async (...names) => {
        const ms = await editor.evaluate(async (element, names) => {
          const canvas = document.createElement("canvas"); canvas.width = canvas.height = 1;
          const png = await new Promise(resolve => canvas.toBlob(resolve));
          const dataTransfer = new DataTransfer();
          for (const name of names) dataTransfer.items.add(new File([png], name, { type: "image/png" }));
          const start = performance.now();
          element.dispatchEvent(new DragEvent("drop", { bubbles: true, cancelable: true, dataTransfer }));
          while (!element.querySelector(".cb-ed-upload")) {
            if (performance.now() - start >= 100) throw Error("No upload row within 100 ms of the drop");
            await new Promise(requestAnimationFrame);
          }
          return performance.now() - start;
        }, names);
        assert.ok(ms < 100, `upload row at ${ms} ms`);
        return { ms, request: await fixture.take(AbortSignal.any([signal, AbortSignal.timeout(5000)])) };
      };
      const { ms, request } = await drop(longName);
      assert.match(await row.getByRole("status").textContent(), /Uploading….*fixture-with/);
      await checkBounds();
      await capture("uploading");
      const caret = () => editor.locator(".cb-caret").boundingBox();
      const before = await caret();
      await card.getByRole("heading", { name: "Uploading image", exact: true }).waitFor();
      assert.deepEqual(await caret(), before, "the card opens without moving the caret");
      const [noticeBox, rowBox] = await Promise.all([card.boundingBox(), row.boundingBox()]);
      assert.ok(noticeBox.y + noticeBox.height <= rowBox.y, "the card stays above the composer");
      assert.equal(await card.getByRole("status").count(), 1, "the progress status is announced politely");
      assert.equal(await card.getByRole("alert").count(), 0);
      assert.ok(await card.getByRole("button", { name: "Close", exact: true }).isVisible());
      const motion = () => card.getByRole("progressbar").evaluate(element => getComputedStyle(element, "::before").animationName);
      await page.emulateMedia({ reducedMotion: "reduce" });
      assert.equal(await motion(), "none", "the upload line stays still with reduced motion");
      await page.emulateMedia({ reducedMotion: "no-preference" });
      await page.mouse.move(width - 12, 12);
      await capture("upload-card-single");
      await page.keyboard.type("Z");
      await editor.locator(".cb-ed-text").filter({ hasText: draft + "Z" }).waitFor();
      await delay(5000, undefined, { signal });
      assert.ok(await row.isVisible(), "the row remains while the HTTP response is held");
      assert.equal(await editorText(), draft + "Z");
      await card.getByRole("button", { name: "Close", exact: true }).click();
      await card.waitFor({ state: "hidden" });
      assert.ok(await row.isVisible(), "Close leaves the upload running and the row visible");
      await capture("upload-card-closed");
      request.reply(201);
      await editor.locator(".cb-ed-text").filter({ hasText: draft + "Z[image fixture.png]" }).waitFor();
      await row.waitFor({ state: "hidden" });
      assert.equal(await card.isVisible(), false);

      const first = await drop("first.png", longName, "third.png");
      first.request.reply(201);
      await fixture.take(AbortSignal.any([signal, AbortSignal.timeout(5000)]));
      await row.getByText("Uploading 2 of 3 ·").waitFor();
      assert.equal(await row.locator("bdi").textContent(), longName);
      await checkBounds();
      await capture("uploading-2-of-3");
      const title = card.getByRole("heading", { name: "Uploading image 2 of 3" });
      await title.waitFor();
      assert.ok(await title.evaluate(element => element.clientHeight <= parseFloat(getComputedStyle(element).lineHeight)), "the batch title fits on one line at 390px");
      assert.equal(await card.locator("bdi").textContent(), longName);
      assert.equal(await card.getByRole("progressbar").getAttribute("aria-valuenow"), null);
      await page.mouse.move(width - 12, 12);
      await capture("upload-card");
      const was = await editorText();
      const aborted = page.waitForEvent("requestfailed", req => req.url() === `${base}/attachment`);
      await card.getByRole("button", { name: "Cancel upload" }).click();
      await aborted;
      await row.waitFor({ state: "hidden" });
      assert.equal(await editorText(), was, "Cancel does not insert the pending image");
      assert.equal(await editor.locator(".cb-caret").count(), 1, "Cancel does not take the composer focus");

      const failing = await drop("failed.png");
      await card.waitFor();
      failing.request.reply(500);
      await page.getByText("failed.png: Could not upload the image.", { exact: true }).waitFor();
      assert.equal(await card.isVisible(), false, "an upload failure closes the card immediately");
      await row.waitFor({ state: "hidden" });
      assert.equal(await editorText(), was);
      await capture("upload-failed");

      await drop("leaving.png");
      const leaving = page.waitForEvent("requestfailed", req => req.url() === `${base}/attachment`);
      await page.evaluate(() => {
        Object.defineProperty(document, "hidden", { value: true, configurable: true });
        document.dispatchEvent(new Event("visibilitychange"));
      });
      await leaving;
      await page.getByText("Image upload canceled when you left the tab.", { exact: true }).waitFor();
      await row.waitFor({ state: "hidden" });
      assert.equal(await editorText(), was);
      await page.evaluate(() => {
        Object.defineProperty(document, "hidden", { value: false, configurable: true });
        document.dispatchEvent(new Event("visibilitychange"));
      });

      await drop("disconnect.png");
      await card.waitFor();
      await peer.close({ code: 4002 });
      await page.locator("#reconnect[open]").waitFor();
      assert.equal(await card.isVisible(), false, "Connection lost closes the upload card");
      console.log(`Chromium ${width}px ${colorScheme}: upload row in ${ms.toFixed(1)} ms; card preserves the caret, and Close, Cancel upload and disconnect differ`);
    } finally { await page.close(); }
  }
}
