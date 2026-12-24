import assert from "node:assert/strict";
import { setTimeout as delay } from "node:timers/promises";
import { withScene } from "./today-browser.mjs";

const packet = (verb, body) => `\x1b_tsp;${verb};${JSON.stringify(body)}\x1b\\`;
const frame = (s, ops) => Buffer.from(packet("f", { sf: "s1", s, ops }));
const node = (id, k, p, c) => ({ id, k, p, c });
const message = (id, author, text) => node(id, "message", { author, variant: "flat" }, [node(`${id}.body`, "md", { text })]);
const first = '[data-id="first.body"] p', second = '[data-id="second.body"] p';
const recording = working => Buffer.concat([
  Buffer.from(packet("q", { q: "hello", v: [1], app: "collab", features: ["send", "edit"] }) +
    packet("o", { id: "s1", mode: "inline", role: "collab.view.session" })),
  frame(1, [
    node("main", "col", {}, [
      message("first", "Cedar", "Sample prose stays here."),
      ...(!working ? [] : [
        message("second", "Cedar", "Another published line."),
        node("tool", "tool", { name: "bash", title: "Bash", status: "running", age: 1250 }, [
          node("output", "text", { text: "Sample output stays here." }),
        ]),
        message("code", "Cedar", "```text\nSample source stays here.\n```"),
        message("live", "Ash", "Another member is writing."),
        node("clock", "elapsed", { age: 1250 }),
      ]),
    ]),
    node("dock", "col", {}, [node("editor", "editor", { text: "", cursor: 0, sendable: true })]),
  ].map(child => ["add", child.id, "s1", null, child]).concat([["focus", "editor"]])),
]);

// WebKit also gives the character that the resting text area holds (`idle` in fields.ts).
const selected = reader => reader.evaluate(el => (el.getRootNode().getSelection?.() ?? window.getSelection()).toString().replace("\u2063", ""));
const point = (reader, selector, offset) => reader.locator(selector).evaluate((el, offset) => {
  const range = document.createRange();
  const start = document.createTreeWalker(el, NodeFilter.SHOW_TEXT).nextNode();
  range.setStart(start, offset);
  range.collapse(true);
  const box = range.getBoundingClientRect();
  return [box.x, box.y + box.height / 2];
}, offset);

async function drag(page, from, to) {
  await page.mouse.move(...from);
  await page.mouse.down();
  await page.mouse.move(...to, { steps: 8 });
  await page.mouse.up();
  // The surface checks the browser selection after pointerup, in a separate task.
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
}

async function verifyIdleSelection(base, browser, api = "modern") {
  const appPage = await browser.newPage({ viewport: { width: 1440, height: 900 }, reducedMotion: "reduce" });
  try {
    if (api !== "modern") await appPage.addInitScript(api => {
      const composed = Selection.prototype.getComposedRanges;
      Object.defineProperty(ShadowRoot.prototype, "getSelection", { value: undefined });
      Object.defineProperty(Selection.prototype, "getComposedRanges", { value: api === "missing" ? undefined : function (...roots) {
        if (!roots.every(root => root instanceof ShadowRoot)) throw new TypeError("Expected ShadowRoot arguments");
        return composed.call(this, { shadowRoots: roots });
      } });
    }, api);
    const errors = [];
    appPage.on("pageerror", error => errors.push(error));
    await withScene(browser, base, recording(false), async (page, reader) => {
      await reader.locator("textarea.cb-ime:focus").waitFor({ state: "attached" });
      const a = await point(reader, first, 0), b = await point(reader, first, 12);
      await drag(page, a, b);
      assert.equal(await selected(reader), "Sample prose", "releasing the mouse keeps the selection on an idle page");
      await page.mouse.click(...b);
      await reader.locator("textarea.cb-ime:focus").waitFor({ state: "attached" });
      assert.equal(await selected(reader), "", "a click without a selection gives the message box the keys");
    }, "light", 1, { appPage });
    assert.deepEqual(errors, [], `${api}: selection and focus do not raise an error`);
  } finally { await appPage.close(); }
}

// The empty text area rests on one selected character, so that no engine blinks an unseen caret (task 3518).
// Nobody sees it, copies it or sends it.
async function verifyRestingBox(base, browser) {
  const engine = browser.browserType().name();
  const sent = [];
  await withScene(browser, base, recording(false), async (page, reader) => {
    const box = reader.locator("textarea.cb-ime");
    await reader.locator("textarea.cb-ime:focus").waitFor({ state: "attached" });
    const rests = async what => assert.deepEqual(await box.evaluate(el => [el.value.length, el.selectionStart, el.selectionEnd]), [1, 0, 1], `${engine}: the box rests ${what}`);
    const bytes = async (what, act, expected) => {
      sent.length = 0;
      await act();
      await page.evaluate(() => new Promise(resolve => setTimeout(resolve, 60)));
      assert.equal(sent.join(""), expected, `${engine}: ${what}`);
      await rests(`after ${what}`);
    };
    await rests("at the start");
    for (const colorScheme of ["light", "dark"]) {
      await page.emulateMedia({ colorScheme });
      await reader.and(page.locator(`[data-theme="${colorScheme}"]`)).waitFor();
      const draw = () => reader.locator('[data-id="editor"]').screenshot({ animations: "disabled" });
      await draw();
      const resting = await draw();
      // Not against a box with a caret: Chromium draws that caret in its own layer, which rounds other pixels.
      await box.evaluate(el => el.blur());
      const without = await draw();
      await box.evaluate(el => el.focus());
      assert.ok(resting.equals(without), `${engine}: the selection is not drawn in ${colorScheme}`);
      await rests(`after the keys came back in ${colorScheme}`);
    }
    // No clipboard is written: the page reads what the events would put there.
    await page.evaluate(() => {
      window.clips = [];
      for (const type of ["copy", "cut"]) window.addEventListener(type, e => window.clips.push([type, e.defaultPrevented, [...e.clipboardData.types]]));
    });
    await box.evaluate(el => {
      for (const type of ["copy", "cut"]) el.dispatchEvent(new ClipboardEvent(type, { bubbles: true, cancelable: true, composed: true, clipboardData: new DataTransfer() }));
    });
    assert.deepEqual(await page.evaluate(() => window.clips), [["copy", true, []], ["cut", true, []]], `${engine}: Copy and Cut take nothing`);
    await rests("after Copy and Cut");
    await bytes("a letter", () => page.keyboard.press("a"), "a");
    await bytes("Space", () => page.keyboard.press("Space"), " ");
    await bytes("Backspace", () => page.keyboard.press("Backspace"), "\x7f");
    await bytes("fast keys", () => page.keyboard.type("quick keys"), "quick keys");
    await bytes("text without a key", () => page.keyboard.insertText("日本"), "日本");
    for (const text of ["a\u2063b", "\u2063a", "\u2063"]) await bytes("text with the resting character", () => page.keyboard.insertText(text), text);
    await bytes("a paste", () => box.evaluate(el => {
      const clipboardData = new DataTransfer();
      clipboardData.setData("text/plain", "x y");
      el.dispatchEvent(new ClipboardEvent("paste", { bubbles: true, cancelable: true, composed: true, clipboardData }));
    }), "\x1b[200~x y\x1b[201~");
    if (engine === "chromium") {
      const cdp = await page.context().newCDPSession(page);
      const compose = text => cdp.send("Input.imeSetComposition", { text, selectionStart: text.length, selectionEnd: text.length });
      await bytes("a composition", async () => {
        await compose("に");
        await compose("日本");
        await cdp.send("Input.insertText", { text: "日本" });
      }, "日本");
      await bytes("a dead key", async () => { await compose("^"); await cdp.send("Input.insertText", { text: "â" }); }, "â");
      await bytes("a composition that is canceled", async () => { await compose("に"); await compose(""); }, "");
    }
  }, "light", 1, { onInput: keys => sent.push(keys) });
}

export async function verifyTranscriptSelection(base, browser) {
  await verifyRestingBox(base, browser);
  await verifyIdleSelection(base, browser);
  if (browser.browserType().name() === "webkit") {
    await verifyIdleSelection(base, browser, "missing");
    await verifyIdleSelection(base, browser, "variadic");
  }
  let socket, seq = 1;
  const send = ops => socket.send(frame(++seq, ops));
  await withScene(browser, base, recording(true), async (page, reader) => {
    const cases = [
      [first, first, 0, 12, "Sample prose"],
      ['[data-id="output"]', '[data-id="output"]', 0, 13, "Sample output"],
      ['[data-id="code.body"] pre code', '[data-id="code.body"] pre code', 0, 13, "Sample source"],
      [first, first, 3, 3, "Sample"],
      [first, second, 13, 17, /stays here\.[\s\S]*Another published/],
    ];
    const copy = async expected => {
      await page.keyboard.press("ControlOrMeta+c");
      const paste = await page.evaluateHandle(() => document.body.appendChild(document.createElement("textarea")));
      try {
        await paste.focus();
        await page.keyboard.press("ControlOrMeta+v");
        assert.equal(await paste.evaluate(el => el.value), expected, "the native clipboard contains the selection");
      } finally { await paste.evaluate(el => el.remove()); await paste.dispose(); }
    };
    for (const [from, to, start, end, text] of cases) {
      if (from.includes('"output"')) await reader.locator('[data-id="tool"] .cb-work-line').click();
      await reader.locator(from).scrollIntoViewIfNeeded();
      const a = await point(reader, from, start), b = await point(reader, to, end);
      if (from === to && start === end) await page.mouse.dblclick(...a);
      else await drag(page, a, b);
      const before = await selected(reader);
      if (typeof text === "string") assert.equal(before, text);
      else assert.match(before, text);

      const clock = reader.locator('[data-id="clock"]');
      const elapsed = await clock.textContent();
      const started = performance.now();
      for (let i = 0; i <= 10; i++) {
        const word = ` word${seq}`;
        send([["text", "live.body", "append", word], ...(i === 0 ? [["focus", "editor"]] : [])]);
        await reader.locator('[data-id="live.body"]').filter({ hasText: word }).waitFor();
        assert.equal(await selected(reader), before, "a streamed update and a focus frame leave the selected text alone");
        if (i < 10) await delay(Math.max(0, started + (i + 1) * 1000 - performance.now()));
      }
      assert.notEqual(await clock.textContent(), elapsed, "the elapsed time ticks while text stays selected");
      await copy(before);
    }
  }, "light", 1, { onConnect: live => { socket = live; } });
}
