import assert from "node:assert/strict";
import { corpusScene } from "./recording-browser.mjs";

export async function verifyInboxSearch({ corpus, shots, send, evaluate, capture }) {
  if (!corpus) return;
  const root = `document.querySelector('.tsp-surface').shadowRoot`;
  await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
  for (const dark of [false, true]) {
    for (const state of ["empty", "results", "none", "thread"]) {
      const name = `browser-search-${state}`;
      await evaluate(`window.drawRecording(${JSON.stringify(corpusScene(corpus, name))}, null, ${dark}, true)`);
      const actual = await evaluate(`(() => {
        const panel = ${root}.querySelector('[data-id="layer.inbox"]');
        const field = panel.querySelector('[data-role="collab.view.inbox.search"]');
        const markdown = panel.querySelector('.cb-md strong');
        return {
          text: panel.textContent, field: field?.querySelector('.ico') != null,
          clear: !!field?.querySelector('button[data-act="clear"]'),
          rows: panel.querySelectorAll('.cb-inbox-item-preview .cb-t-accent').length,
          highlights: [...(CSS.highlights.get('message-search') ?? [])].map(String),
          strong: markdown?.textContent,
          link: panel.querySelector('.cb-md a')?.getAttribute('href'),
        };
      })()`);
      if (state === "empty") assert.ok(actual.field && !actual.clear && actual.text.includes("Search messages"));
      if (state === "results") assert.ok(actual.field && actual.clear && actual.rows === 2 && actual.text.includes("2 matches"));
      if (state === "none") assert.ok(actual.field && actual.clear && actual.text.includes("No messages match") && actual.text.includes("missing phrase"));
      if (state === "thread") {
        assert.equal(actual.strong, "checksum");
        assert.equal(actual.link, "https://example.com");
        assert.deepEqual(actual.highlights, ["checksum", "checksum"]);
      }
      if (shots) await capture(`${name}-${dark ? "dark" : "light"}`);
    }
  }
  console.log("Chromium: My messages search states and in-place Markdown highlights in both themes");
}

export async function verifyInboxSearchKeys({ corpus, evaluate }, { clickKind, harness }) {
  if (!corpus) return;
  const field = "layer.inbox.search";
  const root = `document.querySelector('.tsp-surface').shadowRoot`;
  const scene = async state => evaluate(`window.drawKind(${JSON.stringify(corpusScene(corpus, `browser-search-${state}`))}, false, 0, { reader: true })`);
  const apply = async (s, ops) => evaluate(`(async () => {
    window.kind.accept(${JSON.stringify({ dir: "out", verb: "f", body: { sf: "s1", s, ops } })});
    await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
  })()`);
  const events = () => evaluate("window.kindEvents");
  await scene("empty");
  await clickKind(field);
  assert.ok((await events()).some(event => event.ev === "focus" && event.id === field));
  await apply(2, [["focus", field]]);
  await harness("commit", "checksum");
  assert.ok((await events()).some(event => event.ev === "edit" && event.id === field && event.text === "checksum"), JSON.stringify(await events()));
  await harness("key", "ArrowDown");
  assert.equal((await events()).at(-1).k, "\x1b[B");

  await scene("results");
  const list = await evaluate(`${root}.querySelector('[data-role="collab.view.inbox.matches"]').dataset.id`);
  await apply(2, [["focus", field]]);
  await apply(3, [["focus", list]]);
  assert.equal(await evaluate(`${root}.activeElement.dataset.id`), list);
  await harness("key", "Enter");
  assert.equal((await events()).at(-1).k, "\r");
  await apply(4, [["focus", field]]);
  await harness("key", "Escape");
  assert.equal((await events()).at(-1).k, "\x1b[27u");
  await clickKind(`[data-id="${field}"] button[data-act="clear"]`);
  assert.ok((await events()).some(event => event.ev === "action" && event.id === field && event.act === "clear"));
  console.log("Chromium: the search field types with IME, hands focus to results, and sends Enter, Escape and Clear");
}
