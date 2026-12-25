import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { files } from "./image-browser.mjs";
import { corpusScene } from "./recording-browser.mjs";
import { choiceRing, visibleContrast } from "./theme-browser.mjs";

const css = readFileSync(join(files, "collab.css"), "utf8");
const questions = "dock.question.body.options0";
const long = "Show only the empty state, and keep the saved report's header, footer and totals out of it until the member sends a new one.";

// The paper-kite question card as collab draws it, with collab's sheet; `items` replaces its questions.
function scene(items, step) {
  const records = corpusScene(fileURLToPath(new URL("../fixtures/", import.meta.url)), "paper-kite-question");
  const open = records.findIndex(record => record.verb === "o");
  records.splice(open + 1, 0, { dir: "out", verb: "s", body: { sf: "s1", name: "collab", css } });
  for (const record of records) if (record.verb === "o") record.body = { ...record.body, mode: "inline" };
  if (items) records.push({ dir: "out", verb: "f", body: { sf: "s1", s: 37, ops: [["set", questions, { items, step }]] } });
  return records;
}

const choice = (value, label, detail) => ({ value, label, ...detail && { detail } });
const many = [0, 1, 2].map(n => ({ id: String(n), prompt: `Question ${n + 1}: should the empty preview keep its header?`, description: "Select one answer.",
  choices: [choice("0", "Keep it", "Match the saved report."), choice("1", "Hide it", long), choice("2", "Ask again later", long), choice("other", "Other…")],
  multi: false, required: true }));

/** Where each part sits: `whole` inside every clipping box and on top at its corners, `covered`, `cut` or `hidden`. */
const seen = `((card, el) => {
  if (!el) return 'none';
  const r = el.getBoundingClientRect(), root = el.getRootNode();
  let top = 0, bottom = innerHeight;
  for (let a = el.parentElement; a && a !== card.parentElement; a = a.parentElement) {
    if (getComputedStyle(a).overflowY !== 'visible') { const c = a.getBoundingClientRect(); top = Math.max(top, c.top); bottom = Math.min(bottom, c.bottom); }
  }
  if (r.bottom <= top + 1 || r.top >= bottom - 1) return 'hidden';
  if (r.top < top - 0.5 || r.bottom > bottom + 0.5) return 'cut';
  const on = (x, y) => el.contains(root.elementFromPoint(x, y));
  return [r.top + 2, r.bottom - 2].every(y => on(r.left + 8, y) && on(r.right - 8, y)) ? 'whole' : 'covered';
})`;

export async function verifyQuestionCard({ corpus, evaluate, send, shots, capture }) {
  const root = "document.querySelector('main .tsp-surface').shadowRoot";
  const look = `(() => {
    const card = ${root}.querySelector("[data-role='collab.choice']"), find = text => [...card.querySelectorAll('button')].find(b => b.textContent.trim().startsWith(text));
    const at = ${seen};
    return { send: at(card, find('Send answers')), next: at(card, find('Next')), back: at(card, find('Back')), dismiss: at(card, find('Dismiss')),
      other: at(card, find('Other')), first: card.querySelector('.q-choice .q-label').textContent,
      focused: card.contains(${root}.activeElement) ? ${root}.activeElement.textContent.trim() : null,
      focus: card.contains(${root}.activeElement) ? at(card, ${root}.activeElement) : 'none' };
  })()`;
  const key = async (code, key, keyCode, modifiers = 0) => {
    // A browser's order: Enter's char activates a button unless its keydown was handled.
    await send("Input.dispatchKeyEvent", { type: "rawKeyDown", key, code, windowsVirtualKeyCode: keyCode, modifiers });
    if (key === "Enter") await send("Input.dispatchKeyEvent", { type: "char", key, code, text: "\r" });
    await send("Input.dispatchKeyEvent", { type: "keyUp", key, code, windowsVirtualKeyCode: keyCode, modifiers });
    await evaluate("new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))");
  };
  // What the card sent to collab since `from`, as {ev, item, act, value}.
  const sentSince = async from => JSON.parse(JSON.stringify((await evaluate(`window.recordingSent.slice(${from})`))
    .map(({ body: { ev, item, act, value } }) => ({ ev, item, act, value }))));
  if (corpus) {
    const card = `${root}.querySelector('[data-role="collab.view.ask"]')`;
    for (const width of [1440, 390]) for (const dark of [false, true]) for (const kind of ["single", "multi", "other", "second", "saved"]) {
      const label = `decision-ask-${kind}-${width}-${dark ? "dark" : "light"}`;
      await send("Emulation.setDeviceMetricsOverride", { width, height: 800, deviceScaleFactor: 1, mobile: false });
      await evaluate(`window.drawRecording(${JSON.stringify(corpusScene(corpus, `browser-question-${kind}`))}, null, ${dark}, true)`);
      const got = await evaluate(`(() => {
        const card = ${card}, editor = card.querySelector('[data-id="dock.question.body.other"]');
        if (editor) card.querySelector('.cb-decision-body').scrollTop = editor.offsetTop;
        const band = card.querySelector('.cb-decision-band'), status = band.firstElementChild, actions = band.lastElementChild;
        const at = ${seen}, box = el => el.getBoundingClientRect(), primary = actions.querySelector('[data-variant="primary"]'), samples = [];
        const { low } = (${visibleContrast})(${root}, '[data-role="collab.view.ask"] .cb-decision-band *', samples);
        return { head: card.querySelector('strong').textContent, avatar: box(card.querySelector('.cb-avatar')).width,
          progress: card.querySelector('small')?.textContent ?? null, status: status.textContent, tone: band.dataset.tone,
          secondLine: box(actions).top >= box(status).bottom, lastRow: [...card.querySelectorAll('.q-label')].at(-1).textContent,
          multi: card.querySelectorAll('[role="checkbox"]').length > 0, editor: editor?.previousElementSibling.className ?? null,
          overflow: Math.max(...[card, band, card.querySelector('.cb-decision-body')].map(el => el.scrollWidth - el.clientWidth)),
          rows: new Set([...actions.querySelectorAll('button')].map(b => box(b).top)).size, answers: [...actions.querySelectorAll('button')].map(b => [b.textContent, at(card, b)]),
          tools: [...card.querySelectorAll('.q-tools button')].map(b => [b.textContent, at(card, b)]),
          disabled: primary.getAttribute('aria-disabled'), primary: primary.textContent, low, samples };
      })()`);
      assert.deepEqual([got.head, got.avatar, got.progress, got.status, got.tone, got.lastRow],
        ["@alice", 20, ["second", "saved"].includes(kind) ? "2 of 2" : null, "Needs your answer", "blue",
          kind === "saved" ? "Other: Beside the source file." : "Other…"], label);
      assert.deepEqual(got.answers.map(([, place]) => place), got.answers.map(() => "whole"), `${label}: each answer is in view`);
      assert.equal(got.rows, 1, `${label}: the answers stay on one line: ${JSON.stringify(got.answers)}`);
      if (kind === "saved") {
        assert.deepEqual(got.answers.map(([text]) => text), ["Dismiss", "Back", "Send answers"], label);
        assert.deepEqual(got.tools, [["Clear choice", "whole"], ["Edit other answer", "whole"]], label);
      }
      assert.equal(got.disabled, null, label);
      assert.equal(got.secondLine, width === 390, label);
      assert.equal(got.multi, ["multi", "second"].includes(kind), label);
      assert.equal(got.editor, kind === "other" ? "q-choices" : null, label);
      assert.match(got.primary, kind === "other" ? /^Save answer.*⏎/ : /^Send answers$/, label); // Enter in the composer sends nothing here.
      assert.ok(got.overflow <= 1 && !got.low.length && Object.fromEntries(got.samples)[got.status] >= 4.5, JSON.stringify({ label, got }));
      if (kind === "single" || kind === "multi") {
        const row = `${card}.querySelector('.q-choice[aria-checked="false"]')`;
        const center = await evaluate(`(() => { const r = ${row}.getBoundingClientRect(); return { x: r.x + r.width / 2, y: r.y + r.height / 2 }; })()`);
        for (const hover of [false, true]) {
          await send("Input.dispatchMouseEvent", { type: "mouseMoved", ...(hover ? center : { x: 0, y: 0 }) });
          const ring = await evaluate(`(${choiceRing})(${row})`);
          assert.ok(ring.hover === hover && ring.width && ring.contrast >= 3, JSON.stringify({ label, ring }));
        }
        await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: 0, y: 0 });
      }
      if (shots) await capture(label);
      if (kind === "single") {
        const from = await evaluate(`(${card}.querySelector('.q-choice').focus(), window.recordingSent.length)`);
        await key("ArrowDown", "ArrowDown", 40);
        const focused = await evaluate(`(() => { const el = ${root}.activeElement;
          return [el.querySelector('.q-label')?.textContent, el.matches(':focus-visible'), getComputedStyle(el).outlineStyle]; })()`);
        assert.deepEqual(focused, ["Database", true, "solid"], label);
        assert.deepEqual(await sentSince(from), [], label);
        await key("Enter", "Enter", 13);
        assert.deepEqual(await sentSince(from), [{ ev: "change", item: "0", value: "1" }], label);
        if (shots) await capture(`${label}-picked`);
        await evaluate(`${card}.querySelector('.cb-decision-band [data-variant="primary"]').focus()`);
        await key("Enter", "Enter", 13);
        assert.deepEqual((await sentSince(from)).at(-1), { ev: "action", act: "submit", value: { "0": "1" } }, label);
      }
    }
    console.log("Chromium: the blue Ask band, inline Other, focus, Enter, contrast and narrow wrapping passed in both themes");
    for (const [width, height] of [[1000, 700], [390, 844]]) for (const dark of [false, true]) {
      const label = `decision-ask-error-${width}-${dark ? "dark" : "light"}`;
      await send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
      // The recording holds the page's event and collab's answer to it. Press the button, compare the event, then show the answer.
      const records = corpusScene(corpus, "browser-question-error");
      const pressed = records.findIndex(record => record.dir === "in" && record.verb === "e");
      assert.notEqual(pressed, -1, `${label}: the recording has the press`);
      const answer = records.slice(pressed + 1).filter(record => record.dir === "out");
      await evaluate(`window.drawRecording(${JSON.stringify(records.slice(0, pressed))}, null, ${dark}, true)`);
      const { sent, ...point } = await evaluate(`(() => {
        const r = ${card}.querySelector('.cb-decision-band [data-variant="primary"]').getBoundingClientRect();
        return { sent: window.recordingSent.length, x: r.x + r.width / 2, y: r.y + r.height / 2 };
      })()`);
      for (const type of ["mousePressed", "mouseReleased"]) await send("Input.dispatchMouseEvent", { type, ...point, button: "left", clickCount: 1 });
      assert.deepEqual(await evaluate(`window.recordingSent.slice(${sent}).filter(m => m.body.ev === 'action').map(m => m.body)`), [records[pressed].body], label);
      await evaluate(`(async () => {
        for (const record of ${JSON.stringify(answer)}) window.recording.accept(record);
        await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
      })()`);
      await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: 0, y: 0 });
      const got = await evaluate(`(() => {
        const card = ${card}, body = card.querySelector('.cb-decision-body'), error = card.querySelector('[role="alert"]'), at = ${seen};
        const { low } = (${visibleContrast})(${root}, '[data-role="collab.view.ask"] [role="alert"] *');
        return { text: error?.textContent, error: at(card, error), send: at(card, card.querySelector('.cb-decision-band [data-variant="primary"]')),
          prompt: at(card, card.querySelector('.q-prompt')), scrolls: body.scrollHeight > body.clientHeight, top: body.scrollTop, low };
      })()`);
      if (shots) await capture(label);
      assert.deepEqual(got, { text: "Answer each question before you send.", error: "whole", send: "whole", prompt: "whole", scrolls: true, top: 0, low: [] }, label);
    }
    console.log("Chromium: the Ask card shows a failed send's error whole without a scroll, at 1000 and 390 pixels in both themes");
  }
  for (const [width, height] of [[1100, 760], [768, 760], [360, 640]]) for (const [name, items, step] of [["one"], ["many", many, 2]]) {
    for (const dark of [false, true]) {
      const label = `question-${name}-${width}x${height}-${dark ? "dark" : "light"}`;
      await send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
      await evaluate(`window.drawRecording(${JSON.stringify(scene(items, step))}, null, ${dark}, true)`);
      const got = await evaluate(look), where = JSON.stringify(got);
      // collab.css draws the action row's line in its own ink; the Web's rule gives it the one line colour.
      const rowLine = await evaluate(`(() => {
        const row = ${root}.querySelector("[data-role='collab.choice'] > .cb-row"), probe = row.appendChild(document.createElement('i'));
        probe.style.color = 'var(--theme-line)';
        const line = getComputedStyle(probe).color;
        probe.remove();
        return getComputedStyle(row).borderTopColor === line;
      })()`);
      assert.ok(rowLine, `${label}: the choice card's row line is the one line colour`);
      assert.equal(got.send, "whole", `${label}: Send answers shows whole without scrolling: ${where}`);
      assert.equal(got.dismiss, "whole", `${label}: Dismiss shows whole: ${where}`);
      assert.equal(got.back, step ? "whole" : "none", `${label}: Back shows whole after the first step: ${where}`);
      if (shots) await capture(label);
      // Tab walks the choices in order; the one it reaches scrolls clear of the actions, Other last.
      await evaluate(`${root}.querySelector("[data-role='collab.choice'] .q-choice").focus()`);
      for (const next of items ? ["Hide it", "Ask again later", "Other…"] : ["Hide it", "Other…"]) {
        await key("Tab", "Tab", 9);
        const now = await evaluate(look);
        assert.ok(now.focused?.startsWith(next), `${label}: Tab reaches ${next}: ${JSON.stringify(now)}`);
      }
      const reached = await evaluate(look);
      assert.equal(reached.other, "whole", `${label}: Other shows whole above the actions once focused: ${JSON.stringify(reached)}`);
      if (shots) await capture(`${label}-other`);
      const item = items ? "2" : "0";
      // Arrows move the focus between the choices, wrapping at the ends, keep it in view and send nothing.
      let sent = await evaluate("window.recordingSent.length");
      for (const [code, keyCode, back] of [["ArrowDown", 40], ["ArrowUp", 38, true], ["ArrowRight", 39], ["ArrowLeft", 37, true]]) {
        await key(code, code, keyCode);
        const now = await evaluate(look);
        assert.ok(now.focused?.startsWith(back ? "Other" : now.first) && now.focus === "whole", `${label}: ${code} moves the focus to the ${back ? "last" : "first"} choice, in view: ${JSON.stringify(now)}`);
      }
      assert.deepEqual(await sentSince(sent), [], `${label}: arrow keys send nothing`);
      await key("Enter", "Enter", 13);
      assert.deepEqual(await sentSince(sent), [{ ev: "change", item, value: "other" }], `${label}: Enter on Other sends the same change as a click`);
      // Shift+Tab goes back to a listed answer; Enter picks it.
      await key("Tab", "Tab", 9, 8);
      assert.ok((await evaluate(look)).focused?.startsWith(items ? "Ask again later" : "Hide it"), `${label}: Shift+Tab goes back a choice`);
      sent = await evaluate("window.recordingSent.length");
      await key("Enter", "Enter", 13);
      const picked = items ? "2" : "1";
      assert.deepEqual(await sentSince(sent), [{ ev: "change", item, value: picked }], `${label}: Enter picks the focused choice`);
      // Enter on Send answers sends the answers once; with required questions left unanswered it sends nothing.
      await evaluate(`[...${root}.querySelectorAll("[data-role='collab.choice'] button")].find(b => b.textContent.trim() === 'Send answers').focus()`);
      sent = await evaluate("window.recordingSent.length");
      await key("Enter", "Enter", 13);
      const submitted = await sentSince(sent);
      if (items) assert.deepEqual(submitted, [], `${label}: Send answers sends nothing while questions 1 and 2 are unanswered`);
      else {
        assert.equal(submitted.length, 1, `${label}: Enter on Send answers sends once: ${JSON.stringify(submitted)}`);
        assert.equal(submitted[0].act, "submit", `${label}: Send answers sends a submit: ${JSON.stringify(submitted)}`);
        assert.equal(submitted[0].value[item], picked, `${label}: the submit carries the picked answer: ${JSON.stringify(submitted)}`);
      }
    }
  }
  await evaluate("window.recording.dispose()");
  console.log("Chromium: the question card keeps Send answers, Back and Dismiss in view and Tab brings Other into view; arrows move the focus, Enter picks and Send answers submits once, at 1100, 768 and 360 pixels in both themes");
}
