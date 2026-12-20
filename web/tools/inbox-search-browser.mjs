import assert from "node:assert/strict";
import { corpusScene, installRecordingPage } from "./recording-browser.mjs";

async function verifyInboxGeometry({ corpus, shots, send, evaluate, capture }, root) {
  const records = corpusScene(corpus, "browser-search-empty");
  const frame = records.findLast(record => record.verb === "f").body;
  const visit = node => {
    const row = node.c?.find(child => child.p?.inboxRow);
    if (row) node.c = ["answer", "approval", "review", null].map((state, i) => {
      const name = ["carbon2", "sol", "astra", "fable"][i];
      return { ...row, id: `${row.id}.${i}`, p: { ...row.p, key: i, mark: { ...row.p.mark, text: name, seed: name, palette: i },
        detail: ["Should we check the totals before sending the report?", "Review the new task list.", "The timing checks are ready to review.", "The export passed all checks."][i],
        inboxRow: { ...row.p.inboxRow, name, kind: ["question", "plan", "review", "finding"][i], state, unread: i === 0 } } };
    });
    else node.c?.forEach(visit);
  };
  for (const op of frame.ops) if (op[0] === "add") visit(op[4]);
  const close = (actual, expected, label) => assert.ok(Math.abs(actual - expected) <= 0.5, `${label}: ${actual}, expected ${expected}`);
  const measure = () => evaluate(`(() => {
    const root = ${root}, panel = root.querySelector('[data-id="layer.inbox"]');
    const head = panel.querySelector('.cb-ov-head'), field = panel.querySelector('.cb-input'), body = panel.querySelector('.cb-ov-body');
    const box = el => el.getBoundingClientRect().toJSON(), style = el => getComputedStyle(el);
    const caret = el => [box(el).width, box(el).height, style(el).backgroundColor, style(el).display];
    const fieldCaret = field.querySelector('.cb-caret'), placeholder = field.querySelector('.cb-ed-ph');
    const firstLetter = document.createTreeWalker(placeholder ?? field.querySelector('.cb-ed-text [data-o="0"]'), NodeFilter.SHOW_TEXT).nextNode();
    const letter = document.createRange();
    letter.setStart(firstLetter, 0);
    letter.setEnd(firstLetter, 1);
    const rgb = (el, token) => { const probe = document.createElement('span');
      probe.style.color = 'var(' + token + ')'; el.append(probe);
      const color = style(probe).color; probe.remove(); return color;
    };
    const rows = [...panel.querySelectorAll('.cb-inbox-item')].map(row => {
      const name = row.querySelector('.cb-inbox-item-name'), kind = row.querySelector('.cb-inbox-item-kind');
      const tag = row.querySelector('.cb-inbox-item-tag'), group = row.querySelector('.cb-inbox-item-time');
      const dot = group.querySelector('.cb-inbox-item-unread'), time = document.createRange();
      time.selectNode(group.lastChild);
      const head = row.querySelector('.cb-inbox-item-head');
      return { name: box(name), nameFits: name.scrollWidth === name.clientWidth, kind: box(kind), kindEllipsis: style(kind).textOverflow,
        tag: tag && box(tag), dot: dot && box(dot), time: box(time), right: box(head).right,
        state: tag?.dataset.state, validColor: !tag || style(tag).backgroundColor === rgb(tag,
          tag.dataset.state === 'answer' ? '--theme-decision-band-blue' : '--theme-plan-approval-band') };
    });
    return { head: box(head), divider: style(head).backgroundSize, field: box(field), row: box(panel.querySelector('.cb-inbox-item')),
      bodyInset: [style(body).paddingInlineStart, style(body).paddingInlineEnd],
      iconGap: placeholder && box(placeholder).left - box(field.querySelector('.cb-in-ic svg')).right,
      letter: box(letter), caretBox: box(fieldCaret), scrollBox: box(field.querySelector('.cb-ed-scroll')),
      fieldCaret: caret(fieldCaret), composerCaret: caret(root.querySelector('.cb-dock .cb-editor .cb-caret')),
      border: style(field).boxShadow, line: rgb(field, '--theme-line'), accent: rgb(field, '--cb-c-accent'), rows };
  })()`);
  const update = (step, ...ops) => evaluate(`(async () => {
    window.recording.accept(${JSON.stringify({ dir: "out", verb: "f", body: { sf: frame.sf, s: frame.s + step, ops } })});
    await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
  })()`);
  for (const width of [1100, 390]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
    for (const dark of [false, true]) {
      await evaluate(`window.drawRecording(${JSON.stringify(records)}, null, ${dark}, true)`);
      const rest = await measure();
      assert.equal(rest.divider, "calc(100% - 28px) 1px");
      assert.deepEqual(rest.bodyInset, width === 390 ? ["4px", "4px"] : ["10px", "10px"]);
      close(rest.field.left - rest.head.left, 14, "left edge matches the divider");
      close(rest.head.right - rest.field.right, 14, "right edge matches the divider");
      close(rest.field.height, 36, "field height");
      close(rest.field.top - rest.head.bottom, 12, "divider to field");
      close(rest.row.top - rest.field.bottom, 8, "field to first hover target");
      close(rest.iconGap, 8, "icon to text");
      assert.equal(rest.fieldCaret[3], "none");
      assert.ok(rest.border.includes(rest.line), rest.border);
      assert.deepEqual(rest.rows.map(row => row.state ?? null), ["answer", "approval", "review", null]);
      const nameGap = row => row.kind.left - row.name.right;
      for (const row of rest.rows) {
        close(nameGap(row), nameGap(rest.rows.at(-1)), "name to kind has the same gap");
        assert.equal(row.kindEllipsis, "ellipsis");
        assert.ok(row.validColor && row.time.right <= row.right + 0.5);
        if (!row.tag) continue;
        assert.ok(Math.abs((row.tag.top + row.tag.bottom - row.name.top - row.name.bottom) / 2) <= 1);
        close((row.dot ?? row.time).left - row.tag.right, 8, "tag to dot or time");
        assert.ok(row.kind.right <= row.tag.left);
      }
      const answer = rest.rows[0];
      assert.ok(answer.nameFits, "@carbon2 stays whole with an unread question");
      close(answer.dot.width, 9, "the unread dot does not shrink");
      close(answer.time.left - answer.dot.right, 8, "dot to time");
      const name = `inbox-geometry-${width}-${dark ? "dark" : "light"}`;
      if (shots) await capture(`${name}-rest`);
      await update(1, ["focus", "layer.inbox.search"]);
      const focus = await measure();
      assert.deepEqual(focus.fieldCaret.slice(0, 3), focus.composerCaret.slice(0, 3));
      assert.ok(focus.fieldCaret[3] !== "none" && focus.border.includes(focus.accent), focus.border);
      close(focus.iconGap, 8, "icon to text with focus");
      assert.ok(focus.caretBox.right <= focus.letter.left, `caret right ${focus.caretBox.right} covers the placeholder at ${focus.letter.left}`);
      assert.ok(focus.caretBox.left >= focus.scrollBox.left && focus.caretBox.top >= focus.scrollBox.top &&
        focus.caretBox.bottom <= focus.scrollBox.bottom, "the scroll area does not clip the caret");
      close(focus.letter.top, rest.letter.top, "placeholder does not move on focus");
      if (shots) {
        await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-reduced-motion", value: "reduce" }] });
        await capture(`${name}-focus`);
        await capture(`${name}-focus-4x`, { x: focus.field.left - 4, y: focus.field.top - 4, width: 180, height: 44, scale: 4 });
        await send("Emulation.setEmulatedMedia", { features: [] });
      }
      await update(2, ["set", "layer.inbox.search", { text: "Search", cursor: 0 }]);
      const typed = await measure();
      close(typed.letter.top, rest.letter.top, "typed text and placeholder share a baseline");
      const list = await evaluate(`${root}.querySelector('[data-id="layer.inbox"] .cb-list').dataset.id`);
      await update(3, ["focus", list]);
      close((await measure()).letter.top, typed.letter.top, "typed text does not move on blur");
    }
  }
  console.log("My messages search, caret and decision tags line up at 1100 and 390 pixels");
}

export async function verifyWebKitInboxGeometry(base, browser, corpus) {
  const page = await browser.newPage();
  try {
    await page.goto(`${base}/framework.html`);
    const evaluate = expression => page.evaluate(expression);
    await installRecordingPage(evaluate);
    const send = (_command, { width, height }) => page.setViewportSize({ width, height });
    await verifyInboxGeometry({ corpus, evaluate, send }, "document.querySelector('.tsp-surface').shadowRoot");
  } finally { await page.close(); }
}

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
  await verifyInboxGeometry({ corpus, shots, send, evaluate, capture }, root);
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
  assert.equal(await evaluate(`getComputedStyle(${root}.querySelector('[data-id="${field}"] .cb-caret')).display`), "none");
  await harness("key", "Enter");
  assert.equal((await events()).at(-1).k, "\r");
  await apply(4, [["focus", field]]);
  await harness("key", "Escape");
  assert.equal((await events()).at(-1).k, "\x1b[27u");
  await clickKind(`[data-id="${field}"] button[data-act="clear"]`);
  assert.ok((await events()).some(event => event.ev === "action" && event.id === field && event.act === "clear"));
  console.log("Chromium: the search field types with IME, hands focus to results, and sends Enter, Escape and Clear");
}
