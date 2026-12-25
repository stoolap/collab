import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { join } from "node:path";
import { brandRecording, imagesReady } from "./image-browser.mjs";
import { readJsonl, readKind, ternRole } from "./kind-browser.mjs";
import { verifyMemberHeader, verifyPanelStreams } from "./member-browser.mjs";
import { corpusScene } from "./recording-browser.mjs";
import { visibleContrast } from "./theme-browser.mjs";

export async function verifyActivityEnd({ evaluate, send, corpus, shots, capture }) {
  const root = "document.querySelector('main .tsp-surface').shadowRoot";
  // With no working mark, the jobs mark starts where the turn's end mark above starts.
  const rows = {};
  for (const width of [1440, 390]) for (const working of [false, true]) for (const dark of width === 1440 ? [false, true] : [true]) {
    const name = `activity-end-${width}-${working ? "working" : "idle"}-${dark ? "dark" : "light"}`;
    await send("Emulation.setDeviceMetricsOverride", { width, height: 900, deviceScaleFactor: 1, mobile: false });
    await evaluate(`window.drawRecording(${JSON.stringify(corpusScene(corpus, working ? "browser-activity-end-working" : "browser-activity-end"))}, null, ${dark}, true, { liveMemberBar: true })`);
    await evaluate("new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done)))");
    const row = await evaluate(`(() => {
      const main = ${root}.querySelector('.cb-main'), activity = main.querySelector(':scope > [data-role="collab.view.stream.activity"]');
      const box = el => el.getBoundingClientRect(), last = [...main.children].filter(el => el !== activity && box(el).height > 0).at(-1);
      const shown = el => el && el.checkVisibility() && box(el).width > 0;
      const mark = activity.querySelector('.cb-background-mark'), first = [...mark.children].find(shown);
      const end = [...last.querySelectorAll('svg, img')].find(shown);
      const area = box(mark), column = box(main);
      return { gap: Math.round(box(activity).top - box(last).bottom), endLeft: Math.round(box(end).left), markLeft: Math.round(box(first).left),
        lead: activity.firstElementChild === mark.closest('.cb-background-jobs'), area: [Math.round(area.width), Math.round(area.height)],
        inColumn: area.left >= column.left - 0.5, working: activity.querySelector('[data-role="collab.view.working"]') ? Math.round(area.left - box(activity.querySelector('[data-role="collab.view.working"]')).right) : null };
    })()`);
    console.log(`Chromium: ${name}`, JSON.stringify(row));
    if (shots) await capture(name);
    rows[name] = row;
    if (!working) {
      assert.ok(row.lead && Math.abs(row.markLeft - row.endLeft) <= 1, `${name}: the jobs mark starts under the turn's end mark: ${JSON.stringify(row)}`);
      assert.ok(row.inColumn, `${name}: the jobs mark's capsule stays inside the stream column`);
      if (width === 1440 && dark) {
        // A click opens the jobs list over the mark, and the open capsule stays in the column.
        await evaluate(`${root}.querySelector('.cb-background-mark').click()`);
        await evaluate("new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done)))");
        const open = await evaluate(`(() => { const mark = ${root}.querySelector('.cb-background-mark'), pop = ${root}.querySelector('.cb-background-pop');
          return { expanded: mark.getAttribute('aria-expanded'), above: !!pop && pop.getBoundingClientRect().bottom <= mark.getBoundingClientRect().top + 0.5,
            fill: getComputedStyle(mark).backgroundColor }; })()`);
        assert.ok(open.expanded === "true" && open.above && open.fill !== "rgba(0, 0, 0, 0)", `${name}: the jobs list opens above the mark: ${JSON.stringify(open)}`);
        if (shots) await capture(`${name}-open`);
      }
    }
  }
  for (const width of [1440, 390]) {
    const idle = rows[`activity-end-${width}-idle-dark`], busy = rows[`activity-end-${width}-working-dark`];
    assert.equal(idle.gap, busy.gap, `${width}: the activity row keeps its gap with and without the working mark`);
    assert.ok(idle.area[1] === busy.area[1] && busy.area[0] - idle.area[0] <= 6, `${width}: the jobs mark keeps its click area: ${idle.area} and ${busy.area}`);
  }
}

export async function verifyReviewCards({ evaluate, send, corpus, shots, capture }) {
  const root = "document.querySelector('main .tsp-surface').shadowRoot";
  const resize = width => send("Emulation.setDeviceMetricsOverride", { width, height: 1400, deviceScaleFactor: 1, mobile: false });
  const settle = () => evaluate("new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done)))");
  const card = (role, i = 0) => `${root}.querySelectorAll('[data-role="collab.view.review.${role}"]')[${i}]`;
  const measure = (role, i = 0) => evaluate(`(() => {
    const card = ${card(role, i)}, box = el => el.getBoundingClientRect();
    const lines = el => {
      if (!el) return 0;
      const range = document.createRange();
      range.selectNodeContents(el);
      return new Set([...range.getClientRects()].filter(r => r.height > 0 && r.bottom <= box(el).bottom + 0.5).map(r => Math.round(r.top))).size;
    };
    const note = card.querySelector('.cb-review-note'), title = card.querySelector('.cb-handover-title');
    const head = card.querySelector('.cb-step-head'), detail = card.querySelector('.cb-review-detail');
    const capsule = card.querySelector('.cb-review-capsule'), more = card.querySelector('.cb-review-detail > .cb-more');
    const prose = note.querySelector('p, li') ?? note, style = getComputedStyle(prose);
    const shot = card.querySelector('img'), buttons = [...card.querySelectorAll('.cb-review-detail button:not(.cb-more)')];
    const visible = el => el.checkVisibility() && box(el).bottom <= box(detail).bottom + 0.5;
    return { width: Math.round(box(detail).width), bubble: parseFloat(getComputedStyle(card).getPropertyValue('--theme-message-bubble-width')), right: Math.round(box(detail).right), stream: Math.round(box(card).right),
      size: style.fontSize, line: style.lineHeight,
      detail: ['--theme-detail-size', '--theme-detail-line'].map(name => getComputedStyle(card).getPropertyValue(name).trim()), titleSize: title && getComputedStyle(title).fontSize,
      titleLines: title ? Math.round(box(title).height / parseFloat(getComputedStyle(title).lineHeight)) : 0,
      titleClipped: [title, title?.firstElementChild].some(el => el && el.scrollWidth > el.clientWidth), tooltip: title?.title ?? '',
      head: Math.round(Math.max(box(head).bottom, title ? box(title).bottom : 0, capsule ? box(capsule).bottom : 0) - box(head).top),
      capsuleRight: capsule ? Math.round(box(capsule).right) : null,
      noteLines: lines(note), more: more?.textContent ?? '', control: head.getAttribute('role'),
      shot: shot ? visible(shot) : null, buttons: buttons.filter(visible).map(b => b.textContent.trim()) };
  })()`);
  const draw = async (width, dark) => {
    await resize(width);
    await evaluate(`window.drawRecording(${JSON.stringify(corpusScene(corpus, width === 390 ? "browser-review-cards-phone" : "browser-review-cards"))}, null, ${dark}, true, { liveMemberBar: true })`);
    await evaluate(`(async () => { for (const img of ${root}.querySelectorAll('img')) await img.decode().catch(() => {}); })()`);
    await settle();
  };
  for (const width of [1440, 390]) for (const dark of width === 1440 ? [false, true] : [true]) {
    const name = `review-cards-${width}-${dark ? "dark" : "light"}`;
    await draw(width, dark);
    const [done, back, short] = await Promise.all([measure("handover"), measure("sent-back"), measure("sent-back", 1)]);
    console.log(`Chromium: ${name}`, JSON.stringify({ done, back, short }));
    if (shots) await capture(name);
    for (const row of [done, back]) {
      assert.deepEqual([row.size, row.line], row.detail, `${name}: the note uses the detail text`);
      assert.equal(row.noteLines, 4, name);
      assert.match(row.more, /^Show all \d+ more lines?$/, name);
      assert.equal(row.control, "button", name);
      if (width === 1440) {
        assert.ok(row.width <= 560 && row.width === row.bubble, `${name}: box ${row.width} px, bubble ${row.bubble} px`);
        assert.equal(row.capsuleRight, row.right, `${name}: the capsule ends at the box's right edge`);
        assert.equal(row.titleLines, 1, name);
        assert.ok(row.head <= 30, `${name}: head row ${row.head} px`);
      }
    }
    assert.ok(short.more === "" && short.control === null && short.noteLines <= 4, `${name}: a short note has no fold control`);
    for (const row of [done, back, short]) assert.equal(row.titleSize, row.detail[0], `${name}: the title uses the detail text`);
    assert.equal(done.shot, true, `${name}: the shot shows under the folded note`);
    assert.deepEqual(done.buttons.filter(Boolean), ["Diff", "Send back", "Approve"], name);
    if (width === 1440) {
      assert.ok(done.titleClipped, `${name}: the long title ends in an ellipsis`);
      assert.equal(done.tooltip, "Keep the saved report's date, label and preview heading when an older export has no date field");
    }
  }
  const key = async (key, code, windowsVirtualKeyCode, text) => {
    for (const type of ["keyDown", "keyUp"]) await send("Input.dispatchKeyEvent", { type, key, code, windowsVirtualKeyCode,
      ...(type === "keyDown" && text && { text }) });
    await settle();
  };
  // Enter on "N more lines" opens each note, in both themes.
  for (const dark of [false, true]) {
    const name = `review-cards-1440-${dark ? "dark" : "light"}-open`;
    await draw(1440, dark);
    for (const role of ["handover", "sent-back"]) {
      await evaluate(`${card(role)}.querySelector('.cb-review-detail > .cb-more').focus()`);
      await key("Enter", "Enter", 13, "\r");
      const open = await measure(role);
      assert.ok(open.noteLines > 4 && open.more === "" && open.control === "button", `${name}: Enter opens the ${role} note: ${JSON.stringify(open)}`);
    }
    assert.equal((await measure("handover")).shot, true, `${name}: the shot shows under the open note`);
    if (shots) await capture(name);
  }
  // Tab from the head reaches the link under the fold: the note opens and its first line stays in view.
  await draw(1440, true);
  await evaluate(`${card("handover")}.querySelector('.cb-step-head').focus()`);
  let focus;
  for (let i = 0; i < 4; i++) {
    await key("Tab", "Tab", 9);
    focus = await evaluate(`(() => { const note = ${card("handover")}.querySelector('.cb-review-note'), el = ${root}.activeElement;
      return { link: !!el && el.tagName === 'A' && note.contains(el), text: el?.textContent ?? '', scroll: note.scrollTop,
        firstLine: note.firstElementChild.getBoundingClientRect().top - note.getBoundingClientRect().top }; })()`);
    if (focus.link) break;
  }
  const tabbed = await measure("handover");
  assert.ok(focus.link && focus.text === "run log", `Tab reaches the folded link: ${JSON.stringify(focus)}`);
  assert.ok(tabbed.noteLines > 4 && tabbed.more === "", `Tab to the folded link opens the note: ${JSON.stringify(tabbed)}`);
  assert.ok(focus.scroll === 0 && Math.abs(focus.firstLine) < 1, `the note's first line stays in view: ${JSON.stringify(focus)}`);
  // A tap on the head folds it again.
  await send("Emulation.setTouchEmulationEnabled", { enabled: true });
  try {
    const point = await evaluate(`(() => { const box = ${card("handover")}.querySelector('.cb-step-head').getBoundingClientRect(); return { x: box.x + box.width / 2, y: box.y + box.height / 2 }; })()`);
    await send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [point] });
    await send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
    await settle();
    assert.equal((await measure("handover")).noteLines, 4, "a tap on the head folds the note");
  } finally {
    await send("Emulation.setTouchEmulationEnabled", { enabled: false });
  }
  await resize(1000);
}

/** The view follows the end and a folded note opens at Tab: the view does not go to the new end. */
export async function verifyFoldedLink({ evaluate, send, corpus }) {
  if (!corpus) return;
  const root = "document.querySelector('main .tsp-surface').shadowRoot";
  const records = JSON.stringify(corpusScene(corpus, "browser-review-cards")).replaceAll('"mode":"screen"', '"mode":"inline"');
  await send("Emulation.setDeviceMetricsOverride", { width: 1440, height: 920, deviceScaleFactor: 1, mobile: false });
  await evaluate(`document.querySelector('main').style.width = '1440px'; window.drawKind(${records}, false, 300, { reader: true, height: 920 })`);
  // All fits, so focus on the head does not scroll and does not stop the view.
  assert.deepEqual(await evaluate(`(() => { const view = ${root}.querySelector('.cb-main-viewport'); return [view.hasAttribute('data-following'), view.scrollHeight - view.clientHeight]; })()`),
    [true, 0], "the view follows the end, with nothing to scroll");
  await evaluate(`${root}.querySelector('[data-role="collab.view.review.handover"] > .cb-step-head').focus()`);
  for (const type of ["keyDown", "keyUp"]) await send("Input.dispatchKeyEvent", { type, key: "Tab", code: "Tab", windowsVirtualKeyCode: 9 });
  const at = await evaluate(`(async () => {
    // The view follows its end some frames after the note grows.
    await new Promise(done => setTimeout(done, 200));
    const link = ${root}.activeElement, box = link.getBoundingClientRect(), view = ${root}.querySelector('.cb-main-viewport').getBoundingClientRect();
    return { text: link.textContent, shown: box.top - 4 >= view.top && box.bottom + 4 <= view.bottom, scrolled: ${root}.querySelector('.cb-main-viewport').scrollTop };
  })()`);
  assert.deepEqual(at, { text: "run log", shown: true, scrolled: 0 }, "the note opens in place, with the focused link in view");
  await evaluate("document.querySelector('main').style.width = ''");
}

export async function verifyClosingNotes({ evaluate, send, corpus, shots, capture }) {
  const root = "document.querySelector('main .tsp-surface').shadowRoot";
  const note = prefix => `[...${root}.querySelectorAll('.cb-message')].find(row => row.querySelector('.cb-msg-body p')?.textContent.startsWith(${JSON.stringify(prefix)}))`;
  const five = note("Five lines.");
  const wrap = note("A note that wraps.");
  const resize = width => send("Emulation.setDeviceMetricsOverride", { width, height: 1180, deviceScaleFactor: 1, mobile: false });
  const settle = () => evaluate("new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done)))");
  const measure = row => evaluate(`(() => {
    const row = ${row}, body = row.querySelector('.cb-msg-body');
    const clip = body.querySelector('.cb-note-clip, .cb-card-body') ?? body;
    const bottom = clip.getBoundingClientRect().bottom;
    const more = body.querySelector('.cb-more');
    return { author: row.querySelector('.cb-msg-author')?.textContent ?? '', time: row.querySelector('.cb-msg-time')?.textContent ?? '',
      avatar: !!row.querySelector('.cb-msg-pic'), variant: row.dataset.variant, card: !!body.querySelector('.cb-card-head'),
      copy: row.querySelector('[data-act="copy"]')?.checkVisibility({ opacityProperty: true }),
      height: body.getBoundingClientRect().height, clipHeight: clip.getBoundingClientRect().height,
      lines: [...clip.querySelectorAll('p')].filter(p => p.getBoundingClientRect().bottom <= bottom + 0.5).length,
      more: more?.textContent ?? '', open: more?.getAttribute('aria-expanded') };
  })()`);
  const scenes = [];
  for (const width of [1440, 390]) for (const dark of [false, true]) {
    const name = `closing-notes-${width}-${dark ? "dark" : "light"}`;
    const records = corpusScene(corpus, width === 390 ? "browser-closing-notes-phone" : "browser-closing-notes");
    await resize(width);
    await evaluate(`window.drawRecording(${JSON.stringify(records)}, null, ${dark}, true, { liveMemberBar: true })`);
    await settle();
    const [four, fiveLines, wrapped, reply] = await Promise.all([
      measure(note("Four lines.")), measure(five), measure(wrap), measure(note("I will send")),
    ]);
    console.log(`Chromium: ${name}`, JSON.stringify({ four, five: fiveLines, wrap: wrapped }));
    if (shots) await capture(name);
    assert.ok(await evaluate(`${root}.querySelector('[data-role="collab.view.recap"]').textContent.includes('One quiet line.')`));
    scenes.push({ name, width, four, fiveLines, wrapped, reply });
  }
  for (const { name, width, four, fiveLines, wrapped, reply } of scenes) {
    for (const row of [four, fiveLines, wrapped]) {
      assert.deepEqual([row.author, row.time, row.avatar, row.variant, row.card],
        ["@lark", "14:17 · closing note", true, width === 390 ? "auto" : "bubble", false], name);
    }
    assert.deepEqual([four.lines, four.more, fiveLines.lines, fiveLines.more, fiveLines.copy, reply.author, reply.avatar],
      [4, "", 4, "1 more line", true, "@lark", true], name);
    assert.equal(wrapped.more, width === 390 ? "1 more line" : "", name);
  }
  await resize(1440);
  await settle();
  assert.equal((await measure(wrap)).more, "", "a wider note no longer needs a control");
  await resize(390);
  await settle();
  assert.equal((await measure(wrap)).more, "1 more line", "narrowing the same note measures it again");

  const toggle = `(${five}).querySelector('.cb-more')`;
  await evaluate(`${toggle}.focus()`);
  for (const type of ["keyDown", "keyUp"]) await send("Input.dispatchKeyEvent", { type, key: "Enter", code: "Enter", windowsVirtualKeyCode: 13,
    ...(type === "keyDown" && { text: "\r" }) });
  await settle();
  assert.deepEqual(await measure(five).then(row => [row.lines, row.more, row.open]), [5, "Show less", "true"], "Enter shows the full note");
  if (shots) await capture("closing-notes-390-dark-open");
  await send("Emulation.setTouchEmulationEnabled", { enabled: true });
  try {
    const point = await evaluate(`(() => { const box = ${toggle}.getBoundingClientRect(); return { x: box.x + box.width / 2, y: box.y + box.height / 2 }; })()`);
    await send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [point] });
    await send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
    await settle();
    assert.equal((await measure(five)).open, "false", "touch folds the note");
  } finally {
    await send("Emulation.setTouchEmulationEnabled", { enabled: false });
  }
  await send("Browser.grantPermissions", { origin: await evaluate("location.origin"), permissions: ["clipboardReadWrite", "clipboardSanitizedWrite"] });
  await evaluate(`(${five}).querySelector('[data-act="copy"]').click()`);
  await settle();
  assert.equal(await evaluate("navigator.clipboard.readText()"),
    "[Five lines.](https://example.invalid/start)\n\nThe tests pass.\n\nThe report is saved.\n\nThe team has the link.\n\nThe [final detail](https://example.invalid/detail) stays available.");
  await evaluate(`(${five}).querySelector('.cb-msg-body a').focus()`);
  assert.equal((await measure(five)).open, "false", "focus on a visible link does not open the note");
  for (const type of ["rawKeyDown", "keyUp"]) await send("Input.dispatchKeyEvent", { type, key: "Tab", code: "Tab", windowsVirtualKeyCode: 9 });
  await settle();
  assert.ok(await evaluate(`(() => {
    const row = ${five}, link = row.querySelector('.cb-msg-body a:last-of-type[href$="/detail"]');
    return ${root}.activeElement === link && link.getBoundingClientRect().bottom <= row.querySelector('.cb-note-clip').getBoundingClientRect().bottom;
  })()`), "Tab reveals the clipped link before it can be activated");
  assert.equal((await measure(five)).open, "true");
}

export async function verifyReviewHeader({ evaluate, send, shots, capture }, { clickKind }) {
  const title = "@oak2 finished task 2286; @aspen reviews it once its check passes";
  const summary = "web.rs +28 −16 · attachment.rs +40 −10 · preview.rs +218 −0 · tests.rs +155 −1 · wire.rs +11 −7";
  const labels = ["Diff", "Approve", "Send back"];
  const card = { id: "review", k: "card", p: { head: title, meta: summary, end: "actions", collapsible: true, collapsed: true }, c: [
    { id: "actions", k: "row", p: { gap: "sm" }, c: labels.map((text, i) => ({
      id: `review-action-${i}`, k: "button", p: { text, size: "sm", actions: { click: "activate" } },
    })) },
    { id: "review-body", k: "text", p: { text: "Ready for review." } },
  ] };
  const records = [
    { dir: "out", verb: "o", body: { id: "s1", mode: "inline" } },
    { dir: "out", verb: "f", body: { sf: "s1", s: 1, ops: [["add", "main", "s1", null,
      { id: "main", k: "col", c: [{ id: "notice", k: "message", c: [card] }] }]] } },
  ];
  for (const width of [1100, 360]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
    for (const dark of [false, true]) {
      await evaluate(`window.drawKind(${JSON.stringify(records)}, ${dark}, 0, { reader: true, height: 700 })`);
      if (shots) await capture(`review-header-${width}-${dark ? "dark" : "light"}`);
      const got = await evaluate(`(() => {
        const root = document.querySelector('.tsp-surface').shadowRoot;
        const head = root.querySelector('[data-id="review"] > .cb-card-head');
        const box = el => el.getBoundingClientRect();
        const bounds = box(head);
        const lines = el => {
          const range = document.createRange();
          range.selectNodeContents(el);
          return [...range.getClientRects()];
        };
        const title = lines(head.querySelector('.cb-head'));
        const summary = lines(head.querySelector('.cb-card-meta'));
        const buttons = [...head.querySelectorAll('button')];
        const within = r => r.left >= bounds.left && r.right <= bounds.right && r.top >= bounds.top && r.bottom <= bounds.bottom;
        return { titleLines: new Set(title.map(r => r.top)).size, summaryFits: summary.length > 0 && summary.every(within),
          buttons: buttons.filter(el => within(box(el))).map(el => el.textContent.trim()) };
      })()`);
      const scene = `${width} px, ${dark ? "dark" : "light"}: ${JSON.stringify(got)}`;
      assert.ok(got.titleLines > 0 && got.titleLines <= 3, `title wraps by words: ${scene}`);
      assert.ok(got.summaryFits, `full file summary fits: ${scene}`);
      assert.deepEqual(got.buttons, labels, `all review buttons fit: ${scene}`);
      await clickKind("review-action-0");
      assert.deepEqual(await evaluate("window.kindEvents.map(({ ev, id }) => [ev, id])"), [["action", "review-action-0"]],
        "Diff does not toggle the card");
    }
  }
  await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
  console.log("Chromium: a long review summary leaves room for the title and all three actions at 360 and 1100 pixels");
}

export async function verifySpendLayout({ evaluate, send, shots, capture }, { clickKind }) {
  const href = "https://chatgpt.com/settings/usage";
  const members = Array.from({ length: 11 }, (_, i) => ({ id: `member.${i}`, k: "item", p: {
    label: `@member-${i + 1}`, detail: `· 29% of 400K tokens${i === 0 ? " ▾" : ""} · ChatGPT plan`, value: "971M in (97% cached) · 2.1M out",
  } }));
  members.splice(1, 0, { id: "counts", k: "item", p: { label: "971M in, 942M cached, 2.1M out in 529 requests", disabled: true } });
  const panel = { id: "spend", k: "overlay", p: { head: "Spend", size: "lg", modal: true }, c: [
    { id: "summary", k: "text", p: { text: "Claude and OpenAI API costs come from reports." } },
    { id: "limit", k: "row", p: { gap: "md" }, c: [
      { id: "limit.label", k: "text", p: { text: "Weekly limit · 72%" } },
      { id: "limit.meter", k: "meter", p: { value: 0.72 } },
    ] },
    { id: "days", k: "chart", p: { kind: "bars", series: [{ value: 3 }, { value: 7 }, { value: 5 }], summary: "Reported USD by day" } },
    { id: "members", k: "list", c: members },
    { id: "manage", k: "text", p: { spans: [{ t: "Manage ChatGPT usage", href }] } },
  ] };
  const records = overlay => [
    { dir: "out", verb: "o", body: { id: "s1", mode: "inline" } },
    { dir: "out", verb: "f", body: { sf: "s1", s: 1, ops: [
      ["add", "layer", "s1", null, { id: "layer", k: "col", c: [overlay] }],
    ] } },
  ];
  const draw = (overlay, height, dark = false) => evaluate(
    `window.drawKind(${JSON.stringify(records(overlay))}, ${dark}, 0, {height: ${height}, reader: true})`);
  for (const width of [360, 768, 1100]) for (const dark of width === 1100 && shots ? [false, true] : [false]) {
    const height = width === 1100 ? 480 : 340;
    await send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
    await draw(panel, height, dark);
    const layout = await evaluate(`(() => {
      const root = document.querySelector('.tsp-surface').shadowRoot;
      const body = root.querySelector('.cb-ov-body');
      const box = node => node.getBoundingClientRect();
      const siblings = [...body.children];
      const list = body.querySelector('.cb-list');
      const last = list.querySelector('[data-id="member.10"]');
      const link = body.querySelector('a');
      window.spendClick = '';
      link.addEventListener('click', event => {
        event.preventDefault();
        window.spendClick = event.currentTarget.href;
      });
      body.scrollTop = body.scrollHeight;
      return { scrolls: body.scrollTop > 0, separated: siblings.every((el, i) =>
        el.scrollHeight <= el.clientHeight + 1 && (i === 0 || box(siblings[i - 1]).bottom <= box(el).top)),
        listBottom: box(list).bottom, lastBottom: box(last).bottom, linkTop: box(link).top,
        linkVisible: box(link).top >= box(body).top && box(link).bottom <= box(body).bottom };
    })()`);
    assert.ok(layout.scrolls && layout.separated && layout.lastBottom <= layout.listBottom &&
      layout.listBottom <= layout.linkTop && layout.linkVisible, `Spend list and link at ${width}px: ${JSON.stringify(layout)}`);
    await clickKind(".cb-ov-body a");
    assert.equal(await evaluate("window.spendClick"), href, `the link receives the click at ${width}px`);
    if (shots && width === 1100) await capture(`spend-overflow-${dark ? "dark" : "light"}`);
  }
  console.log("Chromium: the long Spend list keeps its rows above the clickable link at 360, 768 and 1100 px");

  const hint = { id: "hint", k: "text", p: { text: "Click a line to add a note." } };
  for (const props of [{ max: { lines: 4 } }, { grow: 1 }, {}]) {
    const list = { id: "review.list", k: "list", p: props, c: members };
    const split = !props.max && !props.grow;
    const pane = split ? { id: "review.split", k: "split", p: { grow: 1, dir: "row" }, c: [list,
      { id: "review.diff", k: "diff", p: { hunks: [{ lines: Array.from({ length: 30 }, (_, i) => `+Line ${i + 1}`) }] } },
    ] } : list;
    const content = props.max ? [pane, hint] : [{ id: "review.body", k: "col", p: { grow: 1 }, c: [pane, hint] }];
    await draw({ ...panel, p: { ...panel.p, head: "Review" }, c: content }, 320);
    const state = await evaluate(`(() => {
      const root = document.querySelector('.tsp-surface').shadowRoot;
      const body = root.querySelector('.cb-ov-body');
      const views = [...body.querySelectorAll('${split ? ".cb-split-body" : ".cb-list-scroll"}')];
      const hint = root.querySelector('[data-id="hint"]').getBoundingClientRect();
      return { inner: views.map(view => {
        view.scrollTop = view.scrollHeight;
        return view.scrollTop > 0 && view.getBoundingClientRect().bottom <= hint.top;
      }), outer: body.scrollHeight - body.clientHeight, hint: hint.bottom <= body.getBoundingClientRect().bottom };
    })()`);
    assert.ok(state.inner.length === (split ? 2 : 1) && state.inner.every(Boolean) && state.outer <= 1 && state.hint,
      `bounded review ${split ? "split" : JSON.stringify(props)}: ${JSON.stringify(state)}`);
  }
  await evaluate("window.drawKind([], false, 0, {height: 700})");
  console.log("Chromium: capped lists, growing lists and split review panes scroll without hiding the note hint");
}

async function verifyToastLayout({ evaluate, send, shots, capture }, { clickKind }) {
  const status = `2 working · ${Array.from({ length: 5 }, (_, i) => `@long-waiting-member-${i + 1}`).join(", ")} wait for you`;
  const preview = "#2162 — Web akışına otomatik ‘sona dön’ düğmesi. ".repeat(4).trimEnd();
  const error = { tone: "error", text: "@aspen sent back task 2301 by @cobalt",
    sub: "Web: dock arkasındaki eski solma geçişini aynen geri getir; Working, görev etiketi, denetim ve sıradaki mesaj satırları zeminsiz kalsın" };
  const success = { tone: "success", text: "Merged collab/cobalt into main",
    sub: "Old dock fade restored; the labels remain transparent when the conversation scrolls behind them." };
  const warning = { tone: "warn", text: "Disk almost full", sub: "attachment-without-spaces-" + "x".repeat(180) + "\nThe full warning is in the tooltip." };
  const node = (id, k, p, c) => ({ id, k, p, c });
  const toast = (p) => node("dock.notice", "toast", { ttl: 6000, ...p });
  const draw = (p, dark) => evaluate(`window.drawKind(${JSON.stringify([
    { dir: "out", verb: "o", body: { id: "s1", mode: "inline" } },
    { dir: "out", verb: "f", body: { sf: "s1", s: 1, ops: [["add", "dock", "s1", null, node("dock", "col", {}, [
      node("dock.activity", "row", { role: "collab.view.hud.activity" }, [
        node("dock.activity.status", "col", { role: "collab.view.hud.status" }, [node("dock.activity.status.working", "row", { role: "collab.view.working" }, [
          node("dock.spin", "spinner", { style: "orbit" }), node("dock.time", "elapsed", { stopped: 72000 }),
          node("dock.sep", "text", { text: "|", role: "collab.view.working.sep" }), node("dock.label", "shimmer", { text: status, role: "collab.view.working.label",
            palette: { low: "dim", mid: "muted", high: "accent" } }),
        ])]), node("dock.hud", "checklist", { role: "collab.view.hud.todo", mode: "hud", phases: [{ id: "tasks", items: [
          { id: "task-2165", text: "2165 · A long title for the remaining notification task", status: "active" },
        ] }] }),
      ]), node("dock.composer", "col", { role: "collab.view.editor", composerPart: "composer" },
        [node("dock.composer.ed", "editor", { text: "Keep this draft", cursor: 15, sendable: true })]), toast(p),
    ])]] } },
  ])}, ${dark}, 0, { height: 700, reader: true })`);
  const layout = () => evaluate(`(() => {
    const root = document.querySelector('.tsp-surface').shadowRoot;
    const get = s => root.querySelector(s);
    const box = el => el.getBoundingClientRect();
    const notice = get('.cb-notice'), area = get('.cb-main-area'), icon = get('.cb-notice-tile'), head = get('.cb-notice-caption');
    const sub = get('.cb-notice-preview'), action = get('.cb-notice-open');
    const dock = get('.cb-dock'), row = get('[data-role="collab.view.hud.activity"]'), label = get('[data-role="collab.view.working.label"]');
    const pill = get('.cb-ck-pill'), count = pill.querySelector('.n');
    const ink = getComputedStyle(label.firstElementChild);
    const oneLine = el => el && box(el).height === parseFloat(getComputedStyle(el).lineHeight);
    return { staticLabel: ink.backgroundImage === 'none' && ink.color === getComputedStyle(label.parentElement).color &&
        label.getAnimations({ subtree: true }).length === 0,
      clear: box(notice).bottom <= box(dock).top, width: box(notice).width, area: box(area).width, gutter: box(area).right - box(notice).right,
      top: box(notice).top - box(area).top, headLine: oneLine(head), lines: sub && box(sub).height / parseFloat(getComputedStyle(sub).lineHeight),
      stacked: !!head && !!sub && box(head).bottom <= box(sub).top && box(head).left === box(sub).left && box(icon).right <= box(head).left,
      tip: sub?.title, clamp: sub && getComputedStyle(sub).webkitLineClamp,
      status: row.scrollWidth <= row.clientWidth && box(pill).right <= box(row).right + 1,
      statusTip: label.title, time: get('[data-id="dock.time"]').textContent,
      count: count.textContent, ring: box(pill.firstElementChild).width > 0,
      role: notice.querySelector('[role]').getAttribute('role'), action: action?.getAttribute('aria-label'),
      spill: notice.scrollWidth > notice.clientWidth };
  })()`);
  for (const width of [360, 480, 1100]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
    for (const dark of shots ? [false, true] : [false]) {
      await draw({ text: "@fir wrote to you", sub: preview, tone: "info", action: "open" }, dark);
      const notice = await layout();
      assert.ok(notice.stacked && notice.headLine && notice.lines === 2 && notice.action === "Open", `notice title and two preview lines at ${width}px`);
      assert.equal(notice.clamp, "2", `the detail wraps to two lines at ${width}px`);
      assert.equal(notice.tip, preview, "the uncut preview is in the tooltip");
      assert.equal(notice.width, width <= 600 ? notice.area - 24 : 312);
      assert.deepEqual([notice.top, notice.gutter], [12, 12]);
      assert.ok(notice.clear && !notice.spill && notice.status && notice.ring, `notice and status fit at ${width}px`);
      assert.equal(notice.statusTip, status);
      assert.ok(notice.staticLabel, `the working label stays still and uses the working row's ink at ${width}px`);
      assert.equal(notice.time, "1m 12s");
      assert.equal(notice.count, "0/1");
      assert.equal(notice.role, "status");
      if (shots) await capture(`notice-status-${width}-${dark ? "dark" : "light"}`);
      await clickKind(".cb-notice-open");
      assert.deepEqual((await evaluate("window.kindEvents")).at(-1), { ev: "action", id: "dock.notice", act: "open", sf: "s1" });
      if (width === 480) continue;
      for (const props of [warning, error, success]) {
        await draw(props, dark);
        const passive = await layout();
        assert.ok(passive.clear && !passive.spill && passive.stacked && passive.headLine && passive.lines <= 2,
          `${props.tone} fits at ${width}px`);
        assert.equal(passive.clamp, "2");
        assert.equal(passive.tip, props.sub);
        assert.equal(passive.action, undefined);
        assert.equal(passive.role, props.tone === "error" ? "alert" : "status");
        if (shots && props !== warning) await capture(`notice-${props.tone}-${width}-${dark ? "dark" : "light"}`);
      }
      await draw({ text: "Saved" }, dark);
      const single = await layout();
      assert.ok(single.headLine && !single.lines, "a title without a detail fits on one line");
      await draw({ sub: warning.sub, tone: "error" }, dark);
      const detail = await layout();
      assert.ok(!detail.headLine && detail.lines === 2 && !detail.spill, "a detail without a title stays in the card");
    }
  }
  console.log("Chromium: signal cards wrap two lines inside their width and leave the composer alone");
}

export async function verifyComposerLayout({ corpus, evaluate, send, shots, capture }, { clickKind, harness }) {
  await verifyToastLayout({ evaluate, send, shots, capture }, { clickKind });
  await verifyTurnReceipts({ evaluate, send, shots, capture });
  await verifyPlanPanel({ evaluate, send }, clickKind);
  if (corpus) await verifyComposerSuggestions({ corpus, evaluate, send, shots, capture }, { clickKind, harness });
  for (const width of [360, 1000, 1920]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
    const records = readKind("checklist");
    // The live composer and tray sit below the task label. Keep the label away from the window edge.
    records.push({ dir: "out", verb: "f", body: { sf: "s1", s: 3, ops: [
      ["add", "dock.footer", "dock", null, { id: "dock.footer", k: "col", c: Array.from({ length: 3 }, (_, i) =>
        ({ id: `dock.footer.${i}`, k: "text", p: { text: "Editor and status" } })) }],
      ...(width === 360 ? [["set", "dock.hud", { phases: [{ id: "long", title: "Long task list", items:
        Array.from({ length: 60 }, (_, i) => ({ id: `task-${i}`, text: `Task ${i}`, status: "pending" })) }] }]] : []),
    ] } });
    await evaluate(`window.drawKind(${JSON.stringify(records)}, false)`);
    const state = () => evaluate(`(async () => {
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      const root = document.querySelector('.tsp-surface').shadowRoot;
      const pill = root.querySelector('.cb-ck-pill');
      const pop = root.querySelector('.cb-ck-pop');
      return { open: pill.getAttribute('aria-expanded') === 'true', above: !!pop &&
        pop.getBoundingClientRect().bottom <= pill.getBoundingClientRect().top,
        scrolls: !!pop && pop.scrollHeight > pop.clientHeight };
    })()`);
    await clickKind(".cb-ck-pill");
    if (shots) await capture(`task-hud-${width}`);
    assert.deepEqual(await state(), { open: true, above: true, scrolls: width === 360 }, `task list stays above its label at ${width}px`);
    await clickKind(".cb-ck-pill");
    assert.equal((await state()).open, false, "second click closes the task list");
    await clickKind(".cb-ck-pill");
    assert.equal((await state()).open, true, "reopen the task list before Escape");
    await harness("key", "Escape");
    assert.equal((await state()).open, false, "Escape closes the task list");
    await clickKind(".cb-ck-pill");
    assert.equal((await state()).open, true, "reopen the task list before an outside click");
    await clickKind("12 51"); // A point just inside the layer, above even the long popup.
    assert.equal((await state()).open, false, "outside click closes the task list");
    assert.deepEqual(await evaluate("window.kindEvents"), Array.from({ length: 6 }, () =>
      ({ ev: "activate", id: "dock.hud", item: "hud", sf: "s1" })), "each open and close sends Tern's HUD event");

    // Model and API key windows can sit over a side panel and receive a notice while open.
    const layers = [{ id: "layer.side", k: "overlay", p: { side: "right", head: "Spend" } },
      { id: "layer.form", k: "overlay", p: { anchor: "bottom", modal: true, head: "API key" }, c: [
        { id: "layer.form.save", k: "button", p: { text: "Save changes", actions: { click: "save" } } },
      ] }];
    records.push({ dir: "out", verb: "f", body: { sf: "s1", s: 4, ops: [
      ["add", "layer", "s1", null, { id: "layer", k: "col", c: layers }],
    ] } });
    await evaluate(`window.drawKind(${JSON.stringify(records)}, false)`);
    await evaluate(`window.focusOn('layer.form.save')`);
    const frame = (s, ops) => evaluate(`window.kind.accept(${JSON.stringify({ dir: "out", verb: "f", body: { sf: "s1", s, ops } })})`);
    await frame(5, [
      ["add", "dock.footer.notice", "dock.footer", null, { id: "dock.footer.notice", k: "toast",
        p: { text: "A member wrote to you", sub: "A notification with an action", action: "open", ttl: 1000 } }],
    ]);
    const noticeState = () => evaluate(`(() => {
      const root = document.querySelector('.tsp-surface').shadowRoot;
      return { focus: root.activeElement?.dataset.id, notice: !!root.querySelector('.cb-toast-layer .cb-notice') };
    })()`);
    await new Promise(resolve => setTimeout(resolve, 1200));
    assert.deepEqual(await noticeState(), { focus: "layer.form.save", notice: false }, "a deferred notice leaves focus in the form");
    await clickKind("layer.form.save");
    assert.deepEqual((await evaluate("window.kindEvents")).at(-1),
      { ev: "action", act: "save", id: "layer.form.save", sf: "s1" }, "notification cannot intercept the form action");
    if (shots) await capture(`notice-panel-${width}`);
    await frame(6, [["del", "layer.form"]]);
    await evaluate(`new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))`);
    assert.equal((await noticeState()).notice, false, "a second panel still defers the notice");
    await frame(7, [["del", "layer.side"]]);
    await evaluate(`new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))`);
    assert.equal((await noticeState()).notice, true, "notice survives longer than its normal display time while a sheet is open");
    if (shots) await capture(`notice-after-panel-${width}`);
    await clickKind(".cb-notice-open");
    assert.deepEqual((await evaluate("window.kindEvents")).at(-1),
      { ev: "action", act: "open", id: "dock.footer.notice", sf: "s1" }, "the preserved notice action still works");
  }
  console.log("Chromium: the task HUD closes like Tern; notices retain their action without taking focus from sheets");
  for (const [width, height] of [[360, 640], [1000, 440], [1440, 440], [1920, 700]]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
    const out = (verb, body) => ({ dir: "out", verb, body });
    const frame = (s, ops) => out("f", { sf: "s1", s, ops });
    const draw = (draft, numbered) => [out("q", { q: "hello", v: [1], app: "tests", features: ["edit", "send"] }), out("o", { id: "s1", mode: "inline" }), frame(1, [
      ["add", "dock", "s1", null, { id: "dock", k: "col", ...(numbered && { p: { typed: 0 } }), c: [
        ...(width === 360 && draft.length > 100 ? [{ id: "dock.permission", k: "tool", p: { title: "Run", status: "ask",
          ask: { text: "A long permission prompt\n".repeat(80) } } }] : []),
        { id: "dock.line", k: "col", p: { role: "collab.view.editor" }, c: [
          { id: "dock.line.ed", k: "editor", p: { text: draft, cursor: draft.length, maxLines: 12, sendable: true } },
          { id: "dock.line.bar", k: "row", p: { role: "collab.view.composer.bar" }, c: [
            { id: "dock.line.bar.status", k: "text", p: { text: "Status · Ready" } },
            { id: "dock.line.bar.send", k: "button", p: { text: "Send", actions: { click: "send" } } },
          ] },
        ] },
      ] }],
      ["add", "layer", "s1", null, { id: "layer", k: "col", c: [
        { id: "layer.tasks", k: "overlay", p: { side: "right", head: "Tasks", size: "md", actions: { outside: "close" } }, c: [
          { id: "layer.tasks.first", k: "button", p: { text: "Open task", actions: { click: "open" } } },
        ] },
      ] }],
      ["focus", "dock.line.ed"],
    ])];
    const render = (draft, numbered = false) => evaluate(`window.drawKind(${JSON.stringify(draw(draft, numbered))}, false, 0, { height: ${height}, reader: true })`);
    const layout = () => evaluate(`(async () => {
      await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
      const root = document.querySelector('.tsp-surface').shadowRoot;
      const scroll = root.querySelector('.cb-ed-scroll');
      const line = parseFloat(getComputedStyle(scroll).lineHeight);
      const dock = root.querySelector('.cb-dock').getBoundingClientRect();
      const bar = root.querySelector('[data-id="dock.line.bar"]').getBoundingClientRect();
      const card = root.querySelector('.cb-ov-card').getBoundingClientRect();
      const layer = root.querySelector('.cb-layer').getBoundingClientRect();
      const first = root.querySelector('[data-id="layer.tasks.first"]').getBoundingClientRect();
      const caret = scroll.querySelector('.cb-caret').getBoundingClientRect();
      const visible = scroll.getBoundingClientRect();
      const pane = root.querySelector('.cb-surface');
      const css = getComputedStyle(pane);
      // The point of the dock under the panel's middle.
      const hit = root.elementFromPoint(card.x + card.width / 2, dock.y + dock.height / 2);
      const beside = pane.dataset.sheet === 'beside';
      return { line, pane: pane.clientHeight - parseFloat(css.paddingTop) - parseFloat(css.paddingBottom),
        height: visible.height, inner: scroll.scrollHeight, fits: bar.bottom <= dock.bottom + 1,
        beside, card: card.height, full: Math.abs(card.top - layer.top) <= 1 && Math.abs(card.bottom - layer.bottom) <= 1,
        // Beside, nothing of the dock is under the panel. Over, the panel draws and takes presses over the dock.
        clear: beside ? card.left >= dock.right - 1 : !!hit?.closest('.cb-ov-card'),
        room: first.bottom <= card.bottom + 1,
        caret: caret.bottom <= visible.bottom + 1 && caret.top >= visible.top - 1 };
    })()`);
    await render("Done");
    const opened = await layout();
    assert.ok(opened.full && opened.clear, `the side panel is full height and beside or over the whole dock at ${width}px: ${JSON.stringify(opened)}`);
    // The 400px panel, the 720px composer column and the surface's two 10px insets.
    assert.equal(opened.beside, width >= 1140, `the panel sits beside the conversation only where the composer's column fits whole at ${width}px`);
    if (opened.beside) {
      await clickKind("dock.line.ed");
      await harness("type", "x");
      const edited = (await evaluate("window.kindEvents")).at(-1);
      assert.equal(edited?.ev, "edit", "type into the editor without sending a key to the side panel");
      assert.equal(edited?.id, "dock.line.ed");
      assert.equal(edited?.text, "x");
      await harness("key", "Enter");
      assert.equal((await evaluate("window.kindEvents")).at(-1)?.ev, "send", "Enter submits the editor instead of closing the panel");
      await clickKind("dock.line.bar.send");
      assert.deepEqual((await evaluate("window.kindEvents")).at(-1),
        { ev: "action", id: "dock.line.bar.send", act: "send", sf: "s1" });
      assert.ok((await evaluate("window.kindEvents")).every(event => event.act !== "close"),
        "a press on the composer or Send beside the panel leaves it open");
    } else {
      // Over the dock, as in Tern, the keys are the program's, for the panel.
      await harness("type", "x");
      assert.deepEqual((await evaluate("window.kindEvents")).at(-1), { k: "x" }, "typed text over the dock goes to the program");
      await harness("key", "Escape");
      assert.ok("k" in (await evaluate("window.kindEvents")).at(-1), "Esc goes to the program, which closes the panel");
      assert.ok((await evaluate("window.kindEvents")).every(event => event.ev !== "edit" && event.ev !== "send"),
        "the covered composer neither edits nor sends");
    }
    if (width === 1440) {
      // A half-typed draft and its focus survive the panel moving from beside to over and back, 1px either side of the limit.
      const echo = (text, s) => evaluate(`window.kind.accept(${JSON.stringify(frame(s, [["set", "dock.line.ed", { text, cursor: text.length }]]))})`);
      const focused = () => evaluate(`document.querySelector('.tsp-surface').shadowRoot.querySelector('.cb-editor.focused')?.dataset.id ?? null`);
      await render("");
      await harness("type", "ab");
      await echo("ab", 2);
      // A selected draft keeps its selection but takes no key under the panel.
      // The primary key, as the recorded gestures write it: Chromium gets Ctrl.
      await harness("key", "Meta+a");
      const before = (await evaluate("window.kindEvents")).length;
      await send("Emulation.setDeviceMetricsOverride", { width: 1140, height, deviceScaleFactor: 1, mobile: false });
      assert.ok((await layout()).beside, "at the limit the panel still sits beside");
      await send("Emulation.setDeviceMetricsOverride", { width: 1139, height, deviceScaleFactor: 1, mobile: false });
      const over = await layout();
      assert.ok(!over.beside && over.full && over.clear, `narrowed 1px below the limit, the panel covers the dock: ${JSON.stringify(over)}`);
      assert.equal(await focused(), "dock.line.ed", "the composer keeps the focus over the dock");
      assert.equal(await evaluate(`document.querySelector('.tsp-surface').shadowRoot.querySelector('[data-id="dock.line.ed"] .cb-ed-text').textContent`), "ab",
        "the half-typed draft stays");
      await harness("type", "c");
      assert.deepEqual((await evaluate("window.kindEvents")).at(-1), { k: "c" });
      await harness("key", "Backspace");
      const under = (await evaluate("window.kindEvents")).slice(before);
      assert.ok(under.length === 2 && under.every(event => "k" in event), `the covered selection edits nothing: ${JSON.stringify(under)}`);
      assert.equal(await evaluate(`document.querySelector('.tsp-surface').shadowRoot.querySelector('[data-id="dock.line.ed"] .cb-ed-text').textContent`), "ab");
      await send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
      assert.ok((await layout()).beside);
      assert.equal(await focused(), "dock.line.ed", "the composer keeps the focus beside the panel again");
      await harness("type", "d");
      const edited = (await evaluate("window.kindEvents")).at(-1);
      assert.ok(edited.ev === "edit" && edited.id === "dock.line.ed" && edited.text === "d" && edited.from === 0 && edited.to === 2, `beside the panel again, typing edits the draft: ${JSON.stringify(edited)}`);
    }
    if (width === 1440) {
      let seq = 1;
      const echo = (text, typed) => evaluate(`window.kind.accept(${JSON.stringify(frame(++seq, [
        ["set", "dock.line.ed", { text, cursor: text.length }], ["set", "dock", { typed }],
      ]))})`);
      const lastFieldEvent = () => evaluate(`window.kindEvents.filter(e => e.id === "dock.line.ed").at(-1)`);
      await render("", true);
      await harness("type", "ab");
      await echo("a", 1);
      await harness("type", "c");
      assert.deepEqual(await lastFieldEvent(), { ev: "edit", id: "dock.line.ed", from: 2, to: 2, text: "c", cursor: 3, len: 2, sf: "s1" },
        "a partial echo keeps the edit that the app has not drawn yet");
      await echo("abc", 3);
      await harness("key", "Enter");
      await echo("", 4);
      await harness("key", "Enter");
      await echo("", 5);
      await harness("type", "d");
      assert.equal((await lastFieldEvent()).len, 0, "the first edit after send uses an empty draft");
      await harness("key", "Enter");
      assert.deepEqual(await evaluate(`window.kindEvents.filter(e => e.ev === "send").map(e => e.text)`), ["abc", "d"],
        "the next message contains only its own text; a second Enter cannot repeat the first");
      seq = 1;
      await render("", true);
      await harness("commit", "abc");
      await echo("abc", 1);
      await harness("key", "Enter");
      await harness("key", "Enter");
      await echo("", 3);
      await harness("key", "Enter");
      assert.deepEqual(await evaluate(`window.kindEvents.filter(e => e.ev === "send").map(e => e.text)`), ["abc"],
        "a cleared draft cannot resurrect a previously echoed edit");
      seq = 1;
      await render("", true);
      await harness("type", "ab");
      await harness("key", "Backspace");
      await echo("a", 1);
      await echo("ab", 2);
      await harness("key", "Enter");
      assert.deepEqual(await evaluate(`window.kindEvents.filter(e => e.ev === "send").map(e => e.text)`), ["a"],
        "a repeated echo cannot acknowledge the later Backspace before its turn");
    }
    for (const [count, draft] of [[1, ""], [3, "a\nb\nc"], [40, Array.from({ length: 40 }, () => "Line").join("\n")]]) {
      await render(draft);
      const state = await layout();
      assert.ok(Math.abs(state.height - Math.min(count * state.line, 8 * state.line, state.pane * .4)) <= 1,
        `draft uses its lines up to the pane cap at ${width}px: ${JSON.stringify(state)}`);
      assert.ok(state.fits && state.caret && state.full && state.clear && state.room, "the footer, caret and side panel remain reachable");
      assert.equal(state.card, opened.card, `a short or tall dock leaves the panel's height alone at ${width}px`);
      if (count === 40) {
        assert.ok(state.inner > state.height, "only the long draft needs an internal scrollbar");
        if (shots) await capture(`composer-and-panel-${width}`);
      }
    }
    await evaluate(`window.kind.accept(${JSON.stringify(frame(2, [["add", "layer.modal", "layer", null,
      { id: "layer.modal", k: "overlay", p: { head: "Modal", modal: true } }]]))})`);
    assert.ok(await evaluate(`Boolean(document.querySelector('.tsp-surface').shadowRoot.querySelector('.cb-dock.cb-covered'))`),
      "a modal above the side panel still covers the dock");
    await clickKind("dock.line.ed");
    await harness("type", "y");
    await harness("key", "Enter");
    assert.ok((await evaluate("window.kindEvents")).every(event => event.ev !== "edit" && event.ev !== "send"),
      "the side panel does not let addressed editing or sending bypass a modal");
  }
  console.log("Chromium: short and long drafts keep their footer and caret; a side panel stays open while composing");
  const replyLayouts = [];
  for (const [width, dark] of [[1440, false], [1440, true], [360, false]]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
    const out = (verb, body) => ({ dir: "out", verb, body });
    const frame = (s, ops) => out("f", { sf: "reply", s, ops });
    const region = (id, c) => ["add", id, "reply", null, { id, k: "col", c }];
    const thread = "layer.inbox.thread";
    const message = (i, panel) => {
      const id = `${panel ? thread : "main"}.${i}`;
      return { id, k: "message", p: { author: "@reader", side: "start", ...(panel && { chatPart: "reply" }) }, c: [
        { id: `${id}.t`, k: "md", p: { text: `**Note ${i}.** ${"This example has enough text to wrap onto another line. ".repeat(3)}\n\nLast line of note ${i}.` } },
      ] };
    };
    const records = [out("o", { id: "reply", mode: "inline" }), frame(1, [
      region("main", Array.from({ length: 18 }, (_, i) => message(i, false))),
      region("dock", [{ id: "dock.editor", k: "editor", p: { placeholder: "Message the group" } }]),
      region("layer", [{ id: "layer.inbox", k: "overlay", p: {
        head: "@reader", side: "right", role: "collab.inbox", end: "layer.inbox.end", foot: "layer.inbox.foot",
      }, c: [
        { id: thread, k: "scroll", p: { stick: "end", grow: true }, c: Array.from({ length: 10 }, (_, i) => message(i, true)) },
        { id: "layer.inbox.end", k: "row", p: { gap: "sm" }, c: ["Back", "Show in stream", "Expand"].map((text, i) =>
          ({ id: `layer.inbox.end.${i}`, k: "button", p: { text } })) },
        { id: "layer.inbox.foot", k: "editor", p: { variant: "field", placeholder: [{ t: "⇥ Tab" }, { t: "  Review the example" }] } },
      ] }]),
      ["focus", "layer.inbox.foot"],
    ])];
    await evaluate(`window.drawKind(${JSON.stringify(records)}, ${dark}, 0, { height: 700, reader: true })`);
    const inside = body => evaluate(`(async () => {
      await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
      const root = document.querySelector('.tsp-surface').shadowRoot;
      const view = root.querySelector('[data-id="${thread}"] .cb-scroll-view');
      ${body}
    })()`);
    // Place the viewport before adding the reply, as the TSP scroll effect does.
    await inside("view.scrollTop -= 52; view.dispatchEvent(new Event('scroll'));");
    const newer = message(10, true);
    await evaluate(`window.kind.accept(${JSON.stringify(frame(2, [["add", newer.id, thread, null, newer]]))})`);
    const reading = await inside(`
      const jump = view.parentElement.querySelector('.cb-scroll-jump');
      const field = root.querySelector('[data-id="layer.inbox.foot"]');
      return { label: jump.textContent, below: jump.getBoundingClientRect().top >= view.getBoundingClientRect().bottom - 1,
        caret: field.querySelector('.cb-caret').getBoundingClientRect().right,
        hint: field.querySelector('.cb-ed-ph').getBoundingClientRect().left };
    `);
    if (shots) await capture(`reader-reply-${width}${dark ? "-dark" : ""}`);
    await clickKind(`[data-id="${thread}"] .cb-scroll-jump`);
    const end = await inside(`
      for (let stop = performance.now() + 2000; view.parentElement.querySelector('.cb-scroll-jump') && performance.now() < stop;) {
        await new Promise(resolve => requestAnimationFrame(resolve));
      }
      const last = view.lastElementChild.getBoundingClientRect();
      const viewport = view.getBoundingClientRect();
      return { gap: view.scrollHeight - view.scrollTop - view.clientHeight,
        lastVisible: last.bottom <= viewport.bottom + 1 && last.bottom > viewport.top,
        jump: !!view.parentElement.querySelector('.cb-scroll-jump') };
    `);
    replyLayouts.push({ width, reading, end });
  }
  for (const { width, reading, end } of replyLayouts) {
    assert.equal(reading.label, "1 new ↓");
    assert.ok(reading.below, `the unread button does not cover the reply thread at ${width}px: ${JSON.stringify(reading)}`);
    assert.ok(reading.caret <= reading.hint, `the caret does not overlap the Tab hint at ${width}px: ${JSON.stringify(reading)}`);
    assert.ok(end.gap <= 1 && end.lastVisible && !end.jump, `jump shows the whole last line at ${width}px: ${JSON.stringify(end)}`);
  }
  console.log("Chromium: the unread button and Tab hint stay clear of the reply thread and caret");
  // Measure final geometry without translating the card or reader. Motion has its own checks.
  await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-reduced-motion", value: "reduce" }] });
  for (const width of [360, 768, 1100, 1280, 1440, 1920]) {
    const resize = width => send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
    await resize(width);
    const out = (verb, body) => ({ dir: "out", verb, body });
    const frame = (s, ops) => out("f", { sf: "side", s, ops });
    const region = (id, c) => ["add", id, "side", null, { id, k: "col", c }];
    const records = [out("o", { id: "side", mode: "inline" }), frame(1, [
      region("main", Array.from({ length: 45 }, (_, i) => ({ id: `main.${i}`, k: "card", c: [
        { id: `main.${i}.body`, k: "text", p: { text: `${i}: ${"A long line that wraps as the conversation narrows. ".repeat(5)}` } },
      ] }))),
      region("dock", [{ id: "dock.editor", k: "editor", p: { placeholder: "Write a reply" } }]),
      region("layer", []),
    ])];
    await evaluate(`window.drawKind(${JSON.stringify(records)}, false, 0, { height: 700, reader: true })`);
    let seq = 1;
    const apply = (...ops) => evaluate(`window.kind.accept(${JSON.stringify(frame(++seq, ops))})`);
    const panel = (id, props) => ["add", id, "layer", null, { id, k: "overlay", p: { head: "Conversation", ...props } }];
    const layout = () => evaluate(`(async () => {
      await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
      const root = document.querySelector('.tsp-surface').shadowRoot;
      const view = root.querySelector('.cb-main-viewport');
      const box = selector => root.querySelector(selector)?.getBoundingClientRect().toJSON();
      return { view: box('.cb-main-viewport'), main: box('.cb-main'), dock: box('[data-id="dock.editor"]'),
        card: box('[data-id="layer.side"] > .cb-ov-card'), row: box('[data-id="main.19"]'), layer: box('.cb-layer'),
        beside: root.querySelector('.cb-surface').dataset.sheet === 'beside',
        gap: view.scrollHeight - view.scrollTop - view.clientHeight, following: view.hasAttribute('data-following'),
        spill: view.scrollWidth - view.clientWidth };
    })()`);
    const centered = ({ view, main, dock }) => {
      for (const item of [main, dock]) assert.ok(Math.abs(item.left + item.width / 2 - view.left - view.width / 2) <= 1);
    };
    const sideFits = (state, side, reserve) => {
      centered(state);
      assert.ok(Math.abs(state.card.top - state.layer.top) <= 1 && Math.abs(state.card.bottom - state.layer.bottom) <= 1,
        `the ${side} panel runs the surface's full height at ${width}px: ${JSON.stringify(state)}`);
      assert.equal(state.beside, reserve, "the surface says whether the panel sits beside the conversation");
      if (reserve) assert.ok(side === "right" ? state.dock.right <= state.card.left : state.dock.left >= state.card.right,
        `the main editor stays beside the ${side} panel at ${width}px`);
      assert.ok(state.spill <= 1, "the transcript wraps without horizontal overflow");
      if (reserve) assert.ok(side === "right" ? state.view.right <= state.card.left : state.view.left >= state.card.right,
        `conversation overlaps the ${side} panel at ${width}px: ${JSON.stringify(state)}`);
      else assert.equal(state.view.width, closed.view.width, "a narrow panel floats without resizing the conversation");
    };
    const closed = await layout();
    await apply(panel("layer.side", { side: "right" }));
    const right = await layout();
    if (shots) await capture(`reader-panel-${width}`);
    // Beside only where the 720px composer column fits whole next to the panel and the surface's 10px insets.
    sideFits(right, "right", width >= 1140);
    assert.ok(right.following && right.gap <= 2, "opening the panel preserves following");
    await apply(["set", "layer.side", { side: "left" }]);
    sideFits(await layout(), "left", width >= 1140);
    await apply(["set", "layer.side", { size: 0.5 }]);
    sideFits(await layout(), "left", width >= 1480);
    await apply(["set", "layer.side", { side: "right", size: 0.9 }]);
    sideFits(await layout(), "right", false);
    await apply(["set", "layer.side", { size: "md", hidden: true }]);
    assert.deepEqual((await layout()).view, closed.view, "hide restores the original width");
    await apply(["set", "layer.side", { hidden: false, modal: true }]);
    assert.deepEqual((await layout()).view, closed.view, "a modal does not reserve space");
    await apply(["del", "layer.side"]);
    const position = await layout();
    await send("Input.dispatchMouseEvent", { type: "mouseWheel",
      x: position.view.x + position.view.width / 2, y: position.view.y + position.view.height / 2,
      deltaX: 0, deltaY: position.row.top - position.view.top });
    const reading = await layout();
    assert.ok(!reading.following);
    await apply(panel("layer.side", { side: "right" }));
    assert.ok(Math.abs((await layout()).row.top - reading.row.top) <= 2, "the row being read stays in place on open");
    if (width === 1440) {
      await resize(1140);
      assert.equal((await layout()).view.width, 720, "the panel reserves space where the composer's column just fits");
      await resize(1139);
      assert.equal((await layout()).view.width, 1119, "1px narrower, the panel opens over and the conversation keeps its width");
      assert.ok(Math.abs((await layout()).row.top - reading.row.top) <= 2, "the row being read stays in place on resize");
      await resize(width);
      sideFits(await layout(), "right", true);
    }
    await apply(["del", "layer.side"]);
    assert.deepEqual((await layout()).view, closed.view, "close restores the original column");
    assert.ok(Math.abs((await layout()).row.top - reading.row.top) <= 2, "the row being read stays in place on close");
  }
  console.log("Chromium: side panels reserve space only where the composer's 720px column fits whole, else open over; neither loses the reading position");
  await send("Emulation.setEmulatedMedia", { features: [] });
  await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
}

export async function verifyComposerSuggestions({ corpus, evaluate, send, shots, capture }, { clickKind, harness }) {
  const load = suffix => readJsonl(join(corpus, `composer-suggestions${suffix}.jsonl`)).filter(r => r.dir === "out" && r.verb !== "x");
  const records = load("");
  const typedRecords = load("-typed");
  const dock = records.flatMap(r => r.body?.ops ?? []).find(op => op[4]?.id === "dock")[4];
  const composer = dock.c.find(n => n.id === "dock.line");
  const bar = composer.c.find(n => n.id === "dock.line.bar");
  const chips = bar.c.find(n => n.k === "suggestions");
  const items = [chips.p.items[0], { ...chips.p.items[1], text: "@cedar Yes" }];
  const selector = '[data-composer-part="suggestions"] button';
  const draw = (dark, frames = records) => evaluate(`window.drawKind(${JSON.stringify(frames)}, ${dark}, 0, { reader: true, height: 900 })`);
  const inspect = fn => evaluate(`(${fn})(document.querySelector('.tsp-surface').shadowRoot, ${JSON.stringify(selector)})`);
  const measure = () => inspect((root, selector) => {
    const composer = root.querySelector('[data-composer-part="composer"]');
    const bar = composer.querySelector('[data-composer-part="bar"]');
    const buttons = [...root.querySelectorAll(selector)].filter(el => el.checkVisibility());
    const box = el => el.getBoundingClientRect();
    return {
      size: [box(composer).width, box(composer).height], dock: box(composer.parentElement).height,
      items: buttons.map(b => {
        const icon = box(b.querySelector('svg')).width, label = b.querySelector('.cb-sug-text');
        return { width: box(b).width, height: box(b).height, icon, font: getComputedStyle(b).fontSize,
          content: icon + 6 + box(label).width, title: b.title, truncated: label.scrollWidth > label.clientWidth };
      }),
      share: buttons.length === 2 ? (box(buttons[0].parentElement.parentElement).width - 8) / 2 : null,
      row: buttons.every(b => b.parentElement.parentElement.parentElement === bar && box(b).right <= box(bar.lastElementChild).left),
      gap: buttons.length > 1 ? box(buttons[1]).left - box(buttons[0]).right : null,
      fill: buttons[0] && getComputedStyle(buttons[0]).backgroundColor,
    };
  });
  for (const dark of [false, true]) {
    const theme = dark ? "dark" : "light";
    await send("Emulation.setDeviceMetricsOverride", { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false });
    chips.p.items = items;
    await draw(dark);
    const full = await measure();
    assert.deepEqual(full.size, [768, 91], theme);
    assert.equal(full.items.length, 2, JSON.stringify(full));
    const [long, short] = full.items;
    assert.ok(full.items.every(({ width, height, icon, font }) => width <= full.share + 1 && height === 24 && icon === 16 && font === "13px"), JSON.stringify(full));
    assert.ok(full.row && full.gap === 8 && long.truncated && long.title === items[0].text, JSON.stringify(full));
    assert.ok(!short.truncated && short.title === "" && Math.abs(short.width - short.content - 16) <= 1, JSON.stringify(short));
    assert.equal(full.fill, "rgba(0, 0, 0, 0)");
    const contrast = await evaluate(`(${visibleContrast})(document.querySelector('.tsp-surface').shadowRoot, '[data-composer-part="suggestions"] .cb-sug-text')`);
    assert.equal(contrast.checked, 2, theme);
    assert.deepEqual(contrast.low, [], theme);
    if (shots) await capture(`composer-suggestions-two-${theme}`);
    await inspect(root => root.querySelector('.cb-main-viewport').focus());
    for (let i = 0; i < 8; i++) {
      await harness("key", "Tab");
      if (await inspect((root, selector) => root.activeElement?.matches(selector))) break;
    }
    const focused = () => inspect(root => root.activeElement?.querySelector('.cb-sug-text')?.textContent);
    assert.equal(await focused(), items[0].text, "the page's Tab order reaches the first suggestion");
    await evaluate("window.kindEvents.length = 0");
    if (shots) await capture(`composer-suggestions-focus-${theme}`);
    await harness("key", "Tab");
    assert.equal(await focused(), items[1].text, "Tab reaches the second suggestion");
    await harness("key", "Enter");
    assert.deepEqual((await evaluate("window.kindEvents")).filter(e => e.k || e.ev === "activate"),
      [{ ev: "activate", id: chips.id, item: items[1].text, sf: "s1" }], "Enter sends only the suggestion action");
    await inspect(root => root.querySelector('textarea.cb-ime').focus());
    await harness("key", "Tab");
    await harness("key", "Shift+Tab");
    const keys = (await evaluate("window.kindEvents")).filter(e => e.k).map(e => e.k);
    assert.deepEqual(keys, ["\t", "\x1b[9;2u"], "the editor sends Tab and Shift+Tab to the program");
    chips.p.items = items.slice(1);
    await draw(dark);
    const point = await evaluate(`window.centerOf(${JSON.stringify(selector)})`);
    await send("Input.dispatchMouseEvent", { type: "mouseMoved", ...point });
    const hovered = await measure();
    assert.deepEqual(hovered.items, [short], "the short button stays the same width with no neighbor");
    assert.notEqual(hovered.fill, "rgba(0, 0, 0, 0)");
    if (shots) await capture(`composer-suggestions-hover-${theme}`);
    await clickKind(selector);
    assert.equal((await evaluate("window.kindEvents")).find(e => e.ev === "activate")?.item, items[1].text);
    await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: 2, y: 50 });
    const medium = { ...items[0], text: "@finch Check it" };
    chips.p.items = [medium, items[1]];
    await draw(dark);
    const desktop = await measure();
    assert.equal(desktop.items[0].title, medium.text, "two suggestions share the available width on desktop");
    await send("Emulation.setDeviceMetricsOverride", { width: 390, height: 900, deviceScaleFactor: 1, mobile: false });
    await evaluate("new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))");
    const phone = await measure();
    assert.ok(phone.row && phone.items.length === 1 && !phone.items[0].truncated, JSON.stringify(phone));
    assert.equal(phone.items[0].title, "", "the tooltip goes away when the suggestion fits after resize");
    chips.p.items = items;
    await draw(dark);
    assert.equal((await measure()).items.length, 1, "the phone hides the second suggestion");
    if (shots) await capture(`composer-suggestions-phone-${theme}`);
    await send("Emulation.setDeviceMetricsOverride", { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false });
    await draw(dark, typedRecords);
    const typed = await measure();
    assert.deepEqual([typed.size, typed.dock, typed.items], [full.size, full.dock, []]);
    if (shots) await capture(`composer-suggestions-typed-${theme}`);
  }
  console.log("Chromium: composer suggestions fit, meet contrast, take keyboard and pointer activation, and leave the editor size unchanged");
}

async function verifyPlanPanel({ evaluate, send }, clickKind) {
  const node = (id, k, p, c) => ({ id, k, p, ...(c && { c }) });
  const plan = "layer.plan", body = `${plan}.body`, lines = `${body}.lines`, foot = `${plan}.foot`;
  const button = (id, text) => node(`${foot}.${id}`, "button", { text, actions: { click: "click" } });
  const sources = ["# The preview", "    - A nested **item**", "```sh\ncheck one\ncheck two\n```",
    ...Array.from({ length: 57 }, (_, i) => `Review line ${i + 4}.`)];
  const panel = node(plan, "overlay", { role: "collab.view.review.plan", size: "full", modal: true,
    head: "Plan · @long-member-name · #7", reviewTitle: "Plan #7", reviewState: "yours", foot,
    actor: { seed: "long-member-name", text: "long-member-name", variant: "pixel" } }, [
    node(body, "col", { grow: 1 }, [
      node(lines, "list", { role: "collab.view.review.plan.lines", grow: 1, selected: `${lines}.l1` }, sources.map((label, i) =>
        node(`${lines}.l${i}`, "item", { label, value: String(i + 1), actions: { click: "click" } }))),
      node(`${body}.note7`, "editor", { reviewTarget: "Line 2", variant: "field", placeholder: "Add a note" }),
    ]),
    node(foot, "row", { gap: "sm", justify: "end", wrap: true }, [
      node(`${foot}.step`, "text", { text: "Enter adds the note · Esc drops it", grow: 1 }),
      button("cancel7", "Cancel plan…"), button("back7", "Send back"), button("ok7", "Approve"),
    ]),
  ]);
  const records = [
    { dir: "out", verb: "o", body: { id: "s1", mode: "inline" } },
    { dir: "out", verb: "f", body: { sf: "s1", s: 1, ops: [["add", "layer", "s1", null, node("layer", "col", {}, [panel])]] } },
  ];
  for (const [width, height] of [[1440, 900], [390, 844]]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
    await evaluate(`window.drawKind(${JSON.stringify(records)}, true, 0, { reader: true, height: ${height} })`);
    const got = await evaluate(`(() => {
      const root = document.querySelector('main .tsp-surface').shadowRoot;
      const pick = id => root.querySelector('[data-id="' + id + '"]');
      const box = el => el.getBoundingClientRect();
      const head = root.querySelector('.cb-review-head'), capsule = root.querySelector('.cb-review-state');
      const field = pick('${body}.note7'), ok = pick('${foot}.ok7'), back = pick('${foot}.back7'), step = pick('${foot}.step'), cancel = pick('${foot}.cancel7');
      const list = pick('${lines}'), scroll = list.querySelector('.cb-list-scroll');
      const code = pick('${lines}.l2');
      const before = [head, field, ok].map(el => box(el).top);
      scroll.scrollTop = scroll.scrollHeight;
      const result = {
        fixed: scroll.scrollTop > 0 && [head, field, ok].every((el, i) => box(el).top === before[i]),
        count: list.querySelectorAll('.cb-review-gutter').length, column: list.querySelector('.cb-list-slot').clientWidth,
        code: [...code.querySelectorAll('.cb-review-gutter, pre')].map(el => el.textContent),
        capsule: capsule.textContent, capsuleFits: box(capsule).right <= box(head).right,
        field: field.querySelector('.cb-review-target').textContent,
        decisions: box(back).right <= box(ok).left && box(back).top === box(ok).top,
        cancel: box(cancel).right <= box(back).left && box(cancel).top === box(back).top && box(step).left < box(cancel).left,
        wrapped: box(ok).top >= box(step).bottom,
      };
      scroll.scrollTop = 0;
      return result;
    })()`);
    assert.ok(got.fixed && got.column <= 820 && got.capsuleFits && got.decisions && got.cancel, JSON.stringify(got));
    assert.deepEqual([got.count, got.code, got.capsule, got.field, got.wrapped],
      [60, ["3", "check one\ncheck two"], "Needs your approval", "Line 2", width === 390]);
    await clickKind(`${lines}.l1`);
    assert.ok((await evaluate("window.kindEvents")).some(e => e.ev === "action" && e.id === `${lines}.l1` && e.act === "click"));
  }
  console.log("Chromium: the A2 Plan keeps note targets, the decision buttons, and only the body scrolls");
}

async function verifyTurnReceipts({ evaluate, send, shots, capture }) {
  const receipt = readJsonl(new URL("../fixtures/turn-receipt.jsonl", import.meta.url));
  const turns = receipt.find(record => record.verb === "f").body.ops[0][4].c;
  const copy = (node, serial) => ({ ...node, id: node.id.replace("main.turn", serial), ...(node.c && { c: node.c.map(child => copy(child, serial)) }) });
  for (const [status, detail] of [["failed", "API Error: 529 Overloaded"], ["stopped", ""]]) {
    const turn = copy(turns[0], `main.${status}`);
    const card = turn.c[0];
    card.p = { ...card.p, status };
    card.c[0].c[1].p = { ...card.c[0].c[1].p, text: status };
    card.c[1].p = { ...card.c[1].p, text: detail };
    turns.push(turn);
  }
  const root = "document.querySelector('main .tsp-surface').shadowRoot";
  const cards = `${root}.querySelectorAll('[data-role="collab.view.fleet.receipt"]')`;
  const main = receipt.find(record => record.verb === "f").body.ops[0][4];
  const trailLayout = () => evaluate(`(() => {
    const r = ${root};
    const rect = element => element.getBoundingClientRect();
    const center = element => { const box = rect(element); return box.left + box.width / 2; };
    return [...${cards}].map((card, i) => {
      const run = card.parentElement.nextElementSibling;
      const lead = run.querySelector('.cb-step-head[data-lead]');
      const step = run.querySelector('.cb-step-head[data-trail]:not([data-lead])');
      const dot = getComputedStyle(step, '::before');
      const [face, name] = ['.cb-step-face', '.cb-step-name'].map(selector => rect(lead.querySelector(selector)));
      return { mark: center(card.querySelector('.cb-receipt-marks > .ico')), run: center(run.querySelector('.cb-work-head-line > .cb-work-ring')),
        dot: rect(step).left + parseFloat(dot.insetInlineStart) + parseFloat(dot.inlineSize) / 2,
        face: face.left, name: name.left, message: rect(r.querySelector('[data-id="receipt-reply-' + i + '"]')).left,
        stepGap: name.left - face.right };
    });
  })()`);
  const shown = () => evaluate(`[...${cards}].map(card =>
    card.querySelector('button').checkVisibility({ opacityProperty: true }))`);
  const move = (x, y) => send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
  const contrast = () => evaluate(`(${visibleContrast})(${root})`);
  const viewport = `${root}.querySelector('.cb-main-viewport')`;
  const tab = async (back = false) => {
    for (const type of ["rawKeyDown", "keyUp"])
      await send("Input.dispatchKeyEvent", { type, key: "Tab", code: "Tab", windowsVirtualKeyCode: 9, modifiers: back ? 8 : 0 });
  };
  const longName = "member-with-a-long-name-for-tests";
  const sizes = [[1440, "quinn"], ...[481, 500, 540].flatMap(width => [[width, "quinn"], [width, longName]]), [390, "quinn"]];
  for (const [width, member] of sizes) for (const dark of [false, true]) {
    for (const turn of turns) {
      const card = turn.c[0];
      card.p.ref = member;
      card.p.actor = { text: member, variant: "pixel", seed: member };
      card.c[0].c[0].p.text = `@${member}`;
    }
    await send("Emulation.setDeviceMetricsOverride", { width, height: 420, deviceScaleFactor: 1, mobile: false });
    await evaluate(`window.drawKind(${JSON.stringify(receipt)}, ${dark}, 0, { reader: true, height: 420 })`);
    const layout = await evaluate(`(async () => {
      const root = document.querySelector('main .tsp-surface').shadowRoot;
      const probe = root.querySelector('.cb-surface').appendChild(document.createElement('span'));
      const tone = token => { probe.style.color = 'var(--theme-' + token + ')'; return getComputedStyle(probe).color; };
      const color = ['success', 'error', 'muted'].map(tone);
      probe.remove();
      return [...root.querySelectorAll('[data-role="collab.view.fleet.receipt"]')].map((card, i) => {
        const part = suffix => card.querySelector('[data-role="collab.view.fleet.receipt.' + suffix + '"]');
        const rect = element => element.getBoundingClientRect();
        const icon = card.querySelector('.cb-receipt-marks > .ico');
        const face = card.querySelector('.cb-receipt-face');
        const [head, name, verb, meta, line] = ['head', 'name', 'verb', 'meta', 'line'].map(part);
        const show = part('acts').querySelector('button');
        const [h, n, v, m, l, b, g, a] = [head, name, verb, meta, line, show, icon, face].map(rect);
        const inLine = (a, b) => a.top < b.bottom && b.top < a.bottom;
        const after = (a, b) => b.top >= a.bottom || b.left > a.right;
        const edge = rect(card).right;
        return {
          gaps: [a.left - g.right, n.left - a.right],
          spaced: after(n, v) && after(v, m) && (!l.height || after(m, l)),
          fits: [h, n, v, m, l, b].every(box => !box.height || box.right <= edge + 1) && Math.abs(b.right - edge) <= 1,
          sameLine: inLine(n, v) && inLine(n, m) && (!l.height || inLine(n, l)) && inLine(n, b),
          changesBelow: !l.height || b.top >= h.bottom && l.top >= h.bottom && inLine(l, b) && Math.abs(l.left - n.left) <= 1,
          readable: !l.height || l.width >= 150 && l.height <= 2 * parseFloat(getComputedStyle(line).lineHeight),
          verbColor: getComputedStyle(verb).color === color[i],
          muted: [meta, line].every(el => getComputedStyle(el).color === color[2]),
          bold: Number(getComputedStyle(name).fontWeight) > Number(getComputedStyle(verb).fontWeight),
          mark: g.width === 14 && g.height === 14 && Math.abs(g.top + g.bottom - a.top - a.bottom) <= 1 &&
            Math.abs(g.top + g.bottom - 2 * h.top - parseFloat(getComputedStyle(verb).lineHeight)) <= 1 &&
            getComputedStyle(icon).color === color[i] && getComputedStyle(icon).borderTopWidth === '0px' &&
            icon.getAttribute('stroke-width') === '1.75' && (i !== 0 || icon.querySelectorAll('path').length === 2),
          glyph: icon.innerHTML,
          nameX: n.left,
          face: face.getAttribute('aria-hidden') === 'true' && a.width === 14,
          text: [name.textContent, verb.textContent, meta.textContent, line.textContent],
          show: show.textContent === 'Show' && show.tabIndex === 0 && b.width >= 24,
          compact: b.height <= parseFloat(getComputedStyle(verb).lineHeight),
          centered: Math.abs(b.top + b.bottom - v.top - v.bottom) <= 1,
        };
      });
    })()`);
    const scene = `turn-receipt-${width}-${dark ? "dark" : "light"}${member === longName ? "-long" : ""}`;
    await move(0, 0);
    assert.deepEqual(await shown(), [false, true, false], "only a failed receipt shows its action at rest");
    if (shots) await capture(scene);
    assert.equal(layout.length, 3);
    assert.equal(new Set(layout.map(row => row.glyph)).size, 3, "status icons differ without color");
    assert.equal(new Set(layout.map(row => row.nameX)).size, 1, "all receipt names start in the same column");
    if (width === 1440 || width === 390) console.log(`Chromium: ${scene} icon/face/name gaps in px`, layout[0].gaps);
    for (const [i, row] of layout.entries()) {
      assert.deepEqual(row.gaps, [6, 6], `${scene}: equal gaps around the face`);
      assert.deepEqual(row.text, [member, ["turn ended", "failed", "stopped"][i], "45s · 18k tok · $0.76 · 3 tool calls",
        ["changed parser.rs and tests.rs", "API Error: 529 Overloaded", ""][i]]);
      assert.ok(row.spaced && row.fits && row.readable && row.verbColor && row.muted && row.bold && row.mark && row.face && row.show && row.compact &&
        (width === 1440 ? row.sameLine && row.centered : row.changesBelow),
      `${scene} receipt ${i}: ${JSON.stringify(row)}`);
      const geometry = () => evaluate(`(() => {
        const card = ${cards}[${i}];
        return [card, card.querySelector('button')].map(el => el.getBoundingClientRect().toJSON());
      })()`);
      const before = await geometry();
      await move(before[0].left + 3, before[0].top + 3);
      assert.deepEqual(await shown(), [i === 0, true, i === 2], "hover reveals only this row's action");
      assert.deepEqual(await geometry(), before, "hover does not move or resize the row or button");
      assert.deepEqual((await contrast()).low, [], "visible receipt text meets 4.5:1 contrast");
      if (shots) await capture(`${scene}-hover-${i}`);
    }
  }
  const id = "main.turn.receipt.acts.show";
  const event = { ev: "action", id, act: "peek", sf: "s1" };
  await move(0, 0);
  await evaluate(`${viewport}.focus()`);
  await tab();
  assert.deepEqual(await shown(), [true, true, false], "Tab reveals the first Show button with no hover");
  for (const type of ["keyDown", "keyUp"])
    await send("Input.dispatchKeyEvent", { type, key: "Enter", code: "Enter", windowsVirtualKeyCode: 13 });
  assert.deepEqual(await evaluate("window.kindEvents"), [event], "Show works by Enter");
  await tab(true);
  assert.deepEqual(await shown(), [false, true, false], "Shift+Tab hides Show again with no hover");
  await send("Emulation.setTouchEmulationEnabled", { enabled: true });
  try {
    assert.deepEqual(await shown(), [true, true, true], "touch shows all actions without hover or focus");
    assert.ok(await evaluate(`[...${cards}].every(card => {
      const box = card.querySelector('button').getBoundingClientRect();
      return box.width >= 24 && box.height >= 28;
    })`), "the touch target keeps its default size");
    const touchContrast = await contrast();
    assert.ok(touchContrast.checked >= 14, "the three receipts and their Show buttons are visible");
    assert.deepEqual(touchContrast.low, [], "the touch view meets 4.5:1 contrast");
    const point = await evaluate(`window.centerOf(${JSON.stringify(id)})`);
    await send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [point] });
    await send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
    await evaluate(`(async () => {
      for (let i = 0; i < 45 && window.kindEvents.length < 2; i++) await new Promise(requestAnimationFrame);
    })()`);
    assert.deepEqual(await evaluate("window.kindEvents"), [event, event], "Show works by touch");
  } finally {
    await send("Emulation.setTouchEmulationEnabled", { enabled: false });
  }
  const stream = turns.flatMap((turn, i) => [turn, ...["cedar", "quinn", "quinn"].map((name, j) => ({
    id: `receipt-step-${i}-${j}`, k: "tool", p: { name: "read", title: "Read", target: `src/report-${j}.rs`, targetKind: "path",
      status: j === 2 ? "running" : "done", actor: { text: name, seed: name, variant: "pixel" } },
  })), { id: `receipt-message-${i}`, k: "message", p: { author: "@cedar", side: "start" },
    c: [{ id: `receipt-reply-${i}`, k: "md", p: { text: "The report is ready for review." } }] }]);
  for (const [width, height, dark] of [[1440, 900, false], [1440, 900, true], [390, 844, true]]) {
    main.c = width === 390 ? stream.slice(0, 5) : stream;
    await send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
    await evaluate(`window.drawKind(${JSON.stringify(receipt)}, ${dark}, 0, { reader: true, height: ${height} })`);
    const rows = await trailLayout();
    assert.equal(rows.length, width === 390 ? 1 : 3);
    for (const row of rows) {
      assert.ok(Math.abs(row.mark - row.run) <= 0.5 && Math.abs(row.mark - row.dot) <= 0.5 &&
        Math.abs(row.stepGap - 5) <= 0.5, `${width}px: ${JSON.stringify(row)}`);
    }
    if (shots) {
      const scene = `receipt-trail-${width}-${dark ? "dark" : "light"}`;
      await capture(scene);
      if (width === 1440) {
        const crop = await evaluate(`(() => {
          const card = ${cards}[0];
          const icon = card.querySelector('.cb-receipt-marks > .ico').getBoundingClientRect();
          const head = card.parentElement.nextElementSibling.querySelector('.cb-work-head-line').getBoundingClientRect();
          return { x: Math.floor(icon.left - 4), y: Math.floor(icon.top - 4), width: 140, height: Math.ceil(head.bottom - icon.top + 8), scale: 4 };
        })()`);
        await capture(`${scene}-4x`, crop);
      }
    }
  }
  // Use a native button with no TSP role. An unavailable control must not take the program's Tab.
  main.c = [];
  await evaluate(`window.drawKind(${JSON.stringify(receipt)}, false, 0, { reader: true })`);
  await evaluate(`(() => {
    const button = ${viewport}.appendChild(document.createElement('button'));
    button.textContent = 'Native button';
    button.disabled = true;
    button.addEventListener('click', () => { button.textContent = 'Activated'; });
    ${viewport}.focus();
  })()`);
  await tab();
  assert.match((await evaluate("window.kindEvents"))[0]?.k ?? "", /\t|\[9(?:;\d+)?u/, "Tab still reaches the program without an available control");
  await evaluate(`(() => {
    window.kindEvents.length = 0;
    ${viewport}.querySelector('button').disabled = false;
    ${viewport}.focus();
  })()`);
  await tab();
  assert.equal(await evaluate(`${root}.activeElement.textContent`), "Native button");
  for (const type of ["rawKeyDown", "keyUp"])
    await send("Input.dispatchKeyEvent", { type, key: " ", code: "Space", windowsVirtualKeyCode: 32 });
  assert.equal(await evaluate(`${root}.activeElement.textContent`), "Activated");
  await tab(true);
  assert.ok(await evaluate(`${root}.activeElement === ${viewport}`), "Shift+Tab returns from a native button to the conversation");
  assert.deepEqual(await evaluate("window.kindEvents"), [], "native focus and activation do not send program keys");
  await tab(true);
  assert.equal(typeof (await evaluate("window.kindEvents"))[0]?.k, "string", "a control after the conversation does not consume Shift+Tab");
  await evaluate(`document.querySelector('main').style.height = '700px'`);
  console.log("Chromium: turn receipts align, wrap and use accessible status colors; Show works by keyboard and touch");
}

async function verifyCodeFence({ evaluate, send, shots, capture }) {
  const source = "if (!rows.length) return header(report);\nconst columns = report.columns.map(column => column.title).filter(Boolean).join(\", \");";
  const records = [
    { dir: "out", verb: "o", body: { id: "fence", role: "demo.chat" } },
    { dir: "out", verb: "f", body: { sf: "fence", s: 1, ops: [
      ["add", "main", "fence", null, { id: "main", k: "col", c: [
        { id: "reply", k: "md", p: { text: "The preview kept its header only when there was a row.\n\n```ts\n" + source + "\n```\n\nAll five tests pass.\n\n```sh\ncargo nextest run\n```" } }] }],
      ["add", "dock", "fence", null, { id: "dock", k: "col", c: [
        { id: "composer", k: "col", p: { role: "collab.view.editor" }, c: [{ id: "entry", k: "editor", p: { text: "Draft" } }] }] }],
      ["focus", "entry"],
    ] } },
  ];
  const state = `(() => {
    const root = document.querySelector('main .tsp-surface').shadowRoot;
    const code = root.querySelector('.cb-md .code'), head = code.querySelector('.code-head'), copy = head.querySelector('.code-copy');
    const box = el => el.getBoundingClientRect().toJSON();
    const viewport = root.querySelector('.cb-main-viewport');
    return { opacity: getComputedStyle(head).opacity, position: getComputedStyle(head).position, label: head.textContent,
      code: box(code), head: box(head), pre: box(code.querySelector('pre')), copy: box(copy),
      composer: !!root.activeElement?.matches('textarea.cb-ime'), spill: viewport.scrollWidth > viewport.clientWidth };
  })()`;
  const mouse = async (x, y, ...types) => {
    for (const type of types) await send("Input.dispatchMouseEvent", { type, x, y, button: types.length > 1 ? "left" : "none", clickCount: 1 });
    await evaluate(`new Promise(r => requestAnimationFrame(r))`);
  };
  const draw = dark => evaluate(`window.drawRecording(${JSON.stringify(records)}, null, ${dark}, true)`);
  await send("Browser.grantPermissions", { origin: await evaluate("location.origin"), permissions: ["clipboardReadWrite", "clipboardSanitizedWrite"] });
  for (const dark of [false, true]) {
    const name = dark ? "dark" : "light";
    await send("Emulation.setDeviceMetricsOverride", { width: 1100, height: 520, deviceScaleFactor: 1, mobile: false });
    await draw(dark);
    await mouse(2, 2, "mouseMoved");
    const away = await evaluate(state);
    assert.ok(away.opacity === "0" && away.composer, `${name}: the head waits for hover: ${JSON.stringify(away)}`);
    assert.ok(away.head.height > 0 && away.head.bottom <= away.pre.top + 1, `${name}: the hidden head reserves its own row above the code`);
    await mouse(away.pre.left + away.pre.width / 2, away.pre.top + away.pre.height / 2, "mouseMoved");
    const over = await evaluate(state);
    assert.ok(over.opacity === "1" && over.label === "tsCopy" && over.copy.right <= over.code.right + 1 && over.head.top >= over.code.top - 1,
      `${name}: hover shows the language and Copy in the row above the code: ${JSON.stringify(over)}`);
    assert.deepEqual(over.head, away.head, `${name}: hover does not move the head`);
    assert.deepEqual(over.pre, away.pre, `${name}: hover does not move the code`);
    if (shots) await capture(`code-fence-hover-${name}`);
    await mouse(over.copy.left + over.copy.width / 2, over.copy.top + over.copy.height / 2, "mouseMoved", "mousePressed", "mouseReleased");
    await evaluate(`new Promise(r => setTimeout(r, 50))`);
    const copied = await evaluate(state);
    assert.ok(copied.label === "tsCopied" && copied.composer, `${name}: Copy says Copied and leaves the caret in the draft: ${JSON.stringify(copied)}`);
    assert.equal(await evaluate("navigator.clipboard.readText()"), source);
    const contrast = `(${visibleContrast})(document.querySelector('main .tsp-surface').shadowRoot)`;
    assert.deepEqual((await evaluate(contrast)).low, [], `${name}: Copied keeps 4.5:1 contrast`);
    if (shots) await capture(`code-fence-copied-${name}`);
    await evaluate(`(async () => {
      navigator.clipboard.writeText = () => Promise.reject(new Error('denied'));
      await new Promise(r => setTimeout(r, 1600));
    })()`);
    assert.equal((await evaluate(state)).label, "tsCopy", `${name}: the result clears`);
    await mouse(over.copy.left + over.copy.width / 2, over.copy.top + over.copy.height / 2, "mousePressed", "mouseReleased");
    await evaluate(`new Promise(r => setTimeout(r, 50))`);
    const refused = await evaluate(state);
    await evaluate("delete navigator.clipboard.writeText");
    assert.ok(refused.label === "tsCopy failed" && refused.composer, `${name}: a refused copy says so: ${JSON.stringify(refused)}`);
    assert.deepEqual((await evaluate(contrast)).low, [], `${name}: Copy failed keeps 4.5:1 contrast`);
    if (shots) await capture(`code-fence-failed-${name}`);
    // From the conversation, with no hover, the keyboard walks the two blocks' Copy buttons and leaves them;
    // the program gets none of these keys.
    await evaluate(`new Promise(r => setTimeout(r, 1600))`);
    await mouse(2, 2, "mouseMoved");
    const key = async (key, shift = false) => {
      const code = key === "Tab" ? "Tab" : "Enter", keyCode = key === "Tab" ? 9 : 13, modifiers = shift ? 8 : 0;
      await send("Input.dispatchKeyEvent", { type: "keyDown", key, code, windowsVirtualKeyCode: keyCode, modifiers, ...key === "Enter" ? { text: "\r" } : {} });
      await send("Input.dispatchKeyEvent", { type: "keyUp", key, code, windowsVirtualKeyCode: keyCode, modifiers });
      await evaluate(`new Promise(r => setTimeout(r, 50))`);
    };
    const focusAt = `(() => {
      const root = document.querySelector('main .tsp-surface').shadowRoot;
      return [...root.querySelectorAll('.code-copy')].indexOf(root.activeElement);
    })()`;
    await evaluate(`(() => {
      document.querySelector('main .tsp-surface').shadowRoot.querySelector('.cb-main-viewport').focus();
      window.recordingSent.length = 0;
    })()`);
    await key("Tab");
    const reached = await evaluate(state);
    assert.ok(reached.opacity === "1" && reached.label === "tsCopy", `${name}: Tab from the conversation shows the head: ${JSON.stringify(reached)}`);
    assert.equal(await evaluate(focusAt), 0, `${name}: Tab from the conversation reaches the first Copy`);
    if (shots) await capture(`code-fence-tab-${name}`);
    await key("Tab");
    assert.equal(await evaluate(focusAt), 1, `${name}: Tab moves from the first block's Copy to the second's`);
    await key("Tab", true);
    assert.equal(await evaluate(focusAt), 0, `${name}: Shift+Tab moves back`);
    await key("Enter");
    const typed = await evaluate(state);
    assert.ok(typed.label === "tsCopied" && typed.opacity === "1", `${name}: Enter copies: ${JSON.stringify(typed)}`);
    assert.equal(await evaluate("navigator.clipboard.readText()"), source);
    await key("Tab");
    assert.equal(await evaluate(focusAt), 1, `${name}: Tab moves on to the second Copy`);
    assert.deepEqual(await evaluate("window.recordingSent"), [], `${name}: the program gets no key while focus is on the Copy buttons`);
    // Past the conversation's last stop, Tab is the program's again, as with fields.ts's shared rule.
    await key("Tab");
    const left = await evaluate(`(() => {
      const root = document.querySelector('main .tsp-surface').shadowRoot;
      return { draft: !!root.activeElement?.matches('textarea.cb-ime'), sent: window.recordingSent.map(m => m.body.data) };
    })()`);
    assert.deepEqual(left, { draft: true, sent: ["\t"] }, `${name}: Tab leaves the last Copy for the draft`);
    // Chromium ignores an emulated `hover` media feature; touch emulation makes `(hover: none)` match.
    await send("Emulation.setTouchEmulationEnabled", { enabled: true, maxTouchPoints: 1 });
    assert.ok(await evaluate("matchMedia('(hover: none)').matches"), "touch emulation turns hover off");
    for (const width of [1100, 360]) {
      await send("Emulation.setDeviceMetricsOverride", { width, height: 520, deviceScaleFactor: 1, mobile: false });
      await draw(dark);
      const touch = await evaluate(state);
      assert.ok(touch.opacity === "1" && touch.position === "static" && touch.head.bottom <= touch.pre.top + 1 && touch.head.right <= touch.code.right + 1 && !touch.spill,
        `${name} ${width}px without hover: the head sits in the flow above the code: ${JSON.stringify(touch)}`);
      if (shots) await capture(`code-fence-no-hover-${width}-${name}`);
    }
    await send("Emulation.setTouchEmulationEnabled", { enabled: false });
  }
  console.log("Chromium: code block head on hover, Copied with the draft's caret kept, in the flow without hover at 1100 and 360 pixels");
}

// Every neighbour pair the conversation can have, Markdown blocks in a message, and folded closing notes, as transcript.rs draws them.
function rhythmScenes() {
  const image = readKind("image").find(record => record.verb === "b");
  const png = createHash("sha256").update(Buffer.from(image.body, "base64")).digest("hex");
  const n =(id, k, p, c) => ({ id, k, p, ...(c ? { c } : {}) });
  const avatar = (id, who) => n(`${id}.avatar`, "avatar", { text: who, seed: who, size: "sm", key: "avatar" });
  const msg = (who, text, p = {}) => id => {
    const own = who === "robin", head = !own && !p.continued;
    return n(id, "message", { key: id, author: `@${who}`, time: "09:05:00", chatPart: own ? "prompt" : "reply", continued: false, actions: [{ act: "copy" }],
      side: own ? "end" : "start", ...(own ? {} : { variant: "bubble" }), ...(head ? { avatar: `${id}.avatar` } : {}), ...p },
    [n(`${id}.t`, "md", { text, key: "t" }), ...(head ? [avatar(id, who)] : [])]);
  };
  const tool = (name, target) => id => n(id, "tool", { key: id, name: name.toLowerCase(), title: `@cedar · ${name}`, target, targetKind: "path", meta: [],
    status: "done", at: 4000, took: 900, collapsible: true, collapsed: true }, [n(`${id}.out`, "ansi", { text: "ok", key: "out" })]);
  const receipt = who => id => n(id, "col", { key: id }, [n(`${id}.r`, "col", { key: "receipt", role: "collab.view.fleet.receipt", ref: who, status: "done" }, [
    n(`${id}.r.head`, "row", { key: "head", role: "collab.view.fleet.receipt.head" }, [["name", `@${who}`], ["verb", "· turn ended"], ["meta", "12s"]]
      .map(([key, text]) => n(`${id}.r.head.${key}`, "text", { text, key, role: `collab.view.fleet.receipt.${key}` }))),
    n(`${id}.r.line`, "text", { text: "", key: "line", role: "collab.view.fleet.receipt.line" }),
    n(`${id}.r.acts`, "row", { key: "acts", role: "collab.view.fleet.receipt.acts" }, [n(`${id}.r.acts.show`, "button", { text: "Show", key: "show", actions: { click: "peek" } })])])]);
  const notice = text => id => n(id, "text", { spans: [{ t: text, s: "dim" }], key: id, chatPart: "notice" });
  const rule = label => id => n(id, "rule", { key: id, label, time: "09:05", chatPart: "notice" });
  const recap = text => id => n(id, "row", { key: id, role: "collab.view.recap", title: "Closing note", gap: "sm", align: "start", chatPart: "notice" },
    [n(`${id}.icon`, "icon", { name: "note", key: "icon" }), n(`${id}.t`, "md", { text, key: "t" })]);
  const note = text => id => n(id, "message", { key: id, author: "@oak4", time: "09:05:00", chatPart: "reply", continued: false, actions: [{ act: "copy" }],
    side: "start", avatar: `${id}.avatar` }, [n(`${id}.fold`, "card", { key: "fold", head: "Closing note", collapsible: true, collapsed: true, preview: { lines: 2 } },
    [n(`${id}.fold.t`, "md", { text, key: "t" })]), avatar(id, "oak4")]);
  const picture = (who, caption, bounds) => id => {
    const message = msg(who, caption)(id);
    message.c.splice(1, 0, n(`${id}.img`, "image", { blob: png, alt: "screenshot", key: "img", ...bounds }));
    return message;
  };
  const two = "The receipt lines fit one line when wide and wrap when narrow. The three status colours and Show were checked.";
  const scenes = {
    flow: [msg("robin", "Prompt one"), msg("cedar", "Reply after a prompt"), msg("cedar", "Continued reply", { continued: true }), msg("pebble", "Palet ayrı görevde bitiyor."),
      tool("Read", "demo/a.ts"), tool("Read", "demo/b.ts"), msg("pebble", "Reply after work"), receipt("pebble"), notice("@wren joined the group"),
      recap("@pebble · Nothing left."), receipt("cedar"), msg("robin", "Palet ayrı görevde bitiyor."), rule("Earlier"), msg("cedar", "Reply after a rule")],
    markdown: [msg("cedar", "First paragraph.\n\nSecond paragraph.\n\n- item one\n- item two\n\nAfter the list.\n\n## Heading\n\nAfter the heading.\n\n```ts\nconst a = 1;\n```\n\n" +
      "After the code with **bold**, a [link](https://example.com) and `code` on one line.\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\nAfter the table.\n\n> quote\n\nAfter the quote.")],
    notes: [note("Two short lines.\nThe second one."), note(`${two} ${two} ${two}`), note("## Result\n\nA note that does not fit:\n\n- first item\n- second item\n- third item"),
      note("**Bold**, a [link](https://example.com), `code`.\n\n| a | b |\n|---|---|\n| 1 | 2 |"), recap("@pebble · Nothing left.")],
    bubbles: [msg("robin", "Palet ayrı görevde bitiyor."), msg("cedar", "Palet ayrı görevde bitiyor."),
      msg("robin", "A longer prompt that wraps onto a second line at narrow widths and onto more lines when the window is a phone's."),
      msg("cedar", "- first item\n- second item"), msg("cedar", "```ts\nconst bubble = { padding: \"10px 16px\" };\n```"),
      ...["robin", "cedar"].map(who => picture(who, "The screenshot:", { w: 480, h: 320 })),
      picture("cedar", "Tall:", { w: 480, h: 1280, max: { h: "10lines" } })],
  };
  return Object.entries(scenes).map(([name, nodes]) => [name, [
    ...(name === "bubbles" ? [image] : []),
    { dir: "out", verb: "o", body: { id: "rhythm", role: "demo.chat" } },
    { dir: "out", verb: "f", body: { sf: "rhythm", s: 1, ops: [["add", "main", "rhythm", null, n("main", "col", {}, nodes.map((make, i) => make(`m${i}`)))]] } },
  ]]);
}

async function verifyBubbleFills({ evaluate, send, shots, capture }) {
  const text = "A [link](https://example.com), `inline code` and @cedar.\n\n> Quoted text\n\n```text\nA sample line\n```";
  const message = (id, own, continued = false) => ({ id, k: "message", p: own ? { side: "end" } : {
    side: "start", variant: "bubble", author: "@cedar", continued, ...(continued ? {} : { avatar: `${id}.av` }),
  }, c: [
    ...(!own && !continued ? [{ id: `${id}.av`, k: "avatar", p: { text: "cedar" } }] : []),
    { id: `${id}.body`, k: "md", p: { text: continued ? "Continued reply." : text } },
  ] });
  const region = (id, c) => ["add", id, "fills", null, { id, k: "col", c }];
  // A member's bubble draws above 800 px (narrower windows draw the full line), so 820 is the narrow one.
  for (const width of [1100, 820]) for (const deviceScaleFactor of [1, 2]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height: 670, deviceScaleFactor, mobile: false });
    for (const dark of [false, true]) {
      for (const panel of [false, true]) {
        const messages = [message("own", true), message("other", false), message("continued", false, true)];
        const records = [
          { dir: "out", verb: "o", body: { id: "fills", mode: "inline" } },
          { dir: "out", verb: "f", body: { sf: "fills", s: 1, ops: [region("main", panel ? [] : messages), ...(panel ? [region("layer", [
            { id: "reply", k: "overlay", p: { head: "Reply thread", role: "collab.inbox", side: "right" }, c: messages },
          ])] : [])] } },
        ];
        await evaluate(`window.drawRecording(${JSON.stringify(records)}, null, ${dark}, true)`);
        const sample = await evaluate(`(async () => {
          await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
          const root = document.querySelector('.tsp-surface').shadowRoot;
          const layout = id => {
            const message = root.querySelector('[data-id="' + id + '"]');
            const body = message.querySelector('.cb-msg-body');
            const style = getComputedStyle(body), tail = getComputedStyle(body, '::before');
            const { left, right } = body.getBoundingClientRect(), row = message.getBoundingClientRect();
            const grid = getComputedStyle(message), columns = grid.gridTemplateColumns.split(' ');
            const columnStart = columns.length === 2 ? parseFloat(columns[0]) + parseFloat(grid.columnGap) : 0;
            const avatar = message.querySelector('.cb-msg-pic')?.getBoundingClientRect();
            return { fill: style.backgroundColor, pad: style.padding, x: left, left: left - row.left - columnStart, right: row.right - right,
              avatarGap: avatar ? left - avatar.right : null,
              corners: ['TopLeft', 'TopRight', 'BottomRight', 'BottomLeft'].map(corner => style['border' + corner + 'Radius']),
              tail: { content: tail.content, fill: tail.backgroundColor, left: tail.left, right: tail.right,
                height: tail.height, width: tail.width, path: tail.clipPath, transform: tail.transform } };
          };
          const rows = [...root.querySelectorAll('.cb-message')];
          const geometry = () => rows.flatMap(row => [row, ...row.querySelectorAll('.cb-msg-body, .cb-msg-body > *')]
            .map(el => el.getBoundingClientRect().toJSON()));
          const port = rows[0].closest('.cb-ov-body, .cb-main-viewport');
          const result = { own: layout('own'), other: layout('other'), continued: layout('continued'),
            contrast: (${visibleContrast})(root), overflow: port.scrollWidth - port.clientWidth, before: geometry() };
          const off = document.createElement('style');
          off.textContent = '.cb-message > .cb-msg-body::before { content: none !important }';
          root.append(off);
          result.after = geometry();
          off.remove();
          return result;
        })()`);
        const name = `bubble-fills-${width}-${dark ? "dark" : "light"}${panel ? "-reply" : ""}${deviceScaleFactor === 2 ? "-2x" : ""}`;
        if (shots) await capture(name);
        assert.equal(sample.own.fill, sample.other.fill, `${name}: both sides have the same fill`);
        assert.notEqual(sample.own.fill, "rgba(0, 0, 0, 0)", `${name}: the fill is visible`);
        assert.deepEqual(sample.own.corners, ["12px", "0px", "12px", "12px"], name);
        assert.deepEqual(sample.other.corners, ["0px", "12px", "12px", "12px"], name);
        assert.deepEqual(sample.continued.corners, Array(4).fill("12px"), name);
        assert.equal(sample.other.avatarGap, 12, `${name}: the tip leaves 6px to the avatar`);
        assert.equal(sample.other.x, sample.continued.x, `${name}: continued bubble aligns with the first`);
        assert.equal(sample.continued.tail.content, "none", name);
        for (const [bubble, side, transform] of [[sample.own, "right", "matrix(-1, 0, 0, 1, 0, 0)"], [sample.other, "left", "none"]]) {
          const { tail } = bubble;
          assert.equal(tail.content, '""', name);
          assert.equal(tail.fill, bubble.fill, name);
          assert.equal(tail[side], "-6px", name);
          assert.equal(tail.transform, transform, name);
          assert.deepEqual([tail.width, tail.height], ["7px", "8px"], `${name}: 6px visible with a 1px overlap`);
          assert.match(tail.path, /Q\s*5\.4\s*3\.2\s*0\s*0/, name);
        }
        assert.equal(sample.overflow, 0, `${name}: no horizontal scroll`);
        assert.deepEqual(sample.before, sample.after, `${name}: the tail takes no layout space`);
        assert.equal(sample.own.right, 0, `${name}: own bubble stays at the right edge`);
        assert.ok(Math.abs(sample.other.left) <= 0.5, `${name}: the other bubble starts at the left edge of its column`);
        assert.deepEqual([sample.own.pad, sample.other.pad], ["10px 16px", "10px 16px"], name);
        assert.ok(sample.contrast.checked >= 10, `${name}: both bubbles' text is visible`);
        assert.deepEqual(sample.contrast.low, [], `${name}: bubble text meets 4.5:1 contrast`);
      }
    }
  }
  console.log("Chromium: own and other bubbles share their fill in both themes and in the reply thread");
}

// A message avatar's initials and status dot scale with its edge, as Tern's do: 0.39 and 0.3 of it, the initials at least
// the small avatar's 9 px. The widest pair stays inside the face, and an avatar outside a message keeps its size.
async function verifyMessageAvatars({ evaluate, send, shots, capture }) {
  const who = ["wm", "maple", "aspen", "oak2", "oak4", "lark", "moss"];
  const message = (variant, name, i) => ({ id: `${variant}${i}`, k: "message", p: { author: `@${name}`, variant, side: "start", avatar: `${variant}${i}.av` }, c: [
    { id: `${variant}${i}.t`, k: "md", p: { text: `A ${variant} message.` } },
    { id: `${variant}${i}.av`, k: "avatar", p: { text: name, seed: name, size: "sm", status: i % 2 ? "success" : "warning",
      ...(name === "claude" ? { variant: "pixel", palette: 0 } : {}) } },
  ] });
  const nodes = [...["flat", "bubble", "auto"].flatMap(variant => [...who, "claude"].map((name, i) => message(variant, name, i))),
    { id: "plain", k: "avatar", p: { text: "wm", seed: "wm", size: "sm" } }];
  await send("Emulation.setDeviceMetricsOverride", { width: 1100, height: 1400, deviceScaleFactor: 1, mobile: false });
  for (const dark of [false, true]) {
    const records = [
      { dir: "out", verb: "o", body: { id: "avatars", mode: "inline" } },
      { dir: "out", verb: "f", body: { sf: "avatars", s: 1, ops: [["add", "main", "avatars", null, { id: "main", k: "col", c: nodes }]] } },
    ];
    await evaluate(`window.drawRecording(${JSON.stringify(records)}, null, ${dark}, true)`);
    const sample = await evaluate(`(async () => {
      await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
      const root = document.querySelector('.tsp-surface').shadowRoot;
      const look = avatar => {
        const face = avatar.querySelector('.av-face'), dot = avatar.querySelector('.av-dot'), range = document.createRange();
        range.selectNodeContents(face);
        const s = getComputedStyle(face), text = range.getBoundingClientRect(), box = face.getBoundingClientRect();
        const grid = face.querySelector('.av-pixel-grid');
        return { edge: box.width, size: parseFloat(s.fontSize), tracking: s.letterSpacing, dot: dot && dot.getBoundingClientRect().width,
          inside: text.left >= box.left && text.right <= box.right, text: face.textContent,
          grid: grid?.getBoundingClientRect().width, corner: grid?.querySelector('path').getAttribute('d').startsWith('M0 0') };
      };
      return { messages: [...root.querySelectorAll('.cb-message')].map(m => ({ variant: m.dataset.variant, ...look(m.querySelector('.cb-msg-pic > .cb-avatar')) })),
        plain: look(root.querySelector('[data-id="plain"]')) };
    })()`);
    const name = `message-avatars-${dark ? "dark" : "light"}`;
    if (shots) await capture(name);
    const edges = { flat: 32, bubble: 28, auto: 20 };
    assert.equal(sample.messages.filter(m => m.grid !== undefined).length, 3, `${name}: each message variant draws a pixel face`);
    for (const m of sample.messages) {
      const label = `${name} ${m.variant} ${m.text}: ${JSON.stringify(m)}`;
      assert.equal(m.edge, edges[m.variant], `${label}: the avatar fills the message's avatar column`);
      assert.ok(Math.abs(m.dot - 0.3 * m.edge) < 0.05, `${label}: the status dot is 0.3 of the edge`);
      if (m.grid !== undefined) {
        assert.equal(m.corner, true, `${label}: the first corner contains a cell`);
        assert.equal(m.grid, m.variant === "auto" ? 15 : 20, `${label}: the grid is inset from the rounded corners`);
      } else {
        assert.ok(Math.abs(m.size - Math.max(9, 0.39 * m.edge)) < 0.05, `${label}: the initials are 0.39 of the edge, at least 9 px`);
        assert.ok(Math.abs(parseFloat(m.tracking) - 0.02 * m.size) < 0.01, `${label}: the initials are spaced 0.02em`);
        assert.ok(m.inside, `${label}: the initials stay inside the face`);
      }
    }
    assert.ok(sample.plain.edge === 20 && sample.plain.size === 9 && sample.plain.dot === null, `${name}: an avatar outside a message keeps its size: ${JSON.stringify(sample.plain)}`);
  }
  console.log("Chromium: flat, bubble and auto messages size the avatar's initials, grid and status dot");
}

// Every "N more lines" button looks the same: a quiet 22 px row with no frame or fill, 13 px medium text,
// its text where the text above starts (textLeft; none for code and terminal output, whose rows have a gutter),
// and its mark a 12 px chevron icon centred on the text's line.
const quietMore = `const quiet = (button, textLeft) => { const s = getComputedStyle(button), b = button.getBoundingClientRect();
  const mark = button.querySelector(':scope > svg.ico')?.getBoundingClientRect(), range = document.createRange();
  range.selectNodeContents([...button.childNodes].find(node => node.nodeType === 3 || node.matches('.n')));
  const line = range.getBoundingClientRect();
  return { frame: s.borderTopWidth, fill: s.backgroundColor, height: b.height, size: s.fontSize, weight: s.fontWeight,
    start: textLeft === undefined ? 0 : Math.round((b.left + parseFloat(s.paddingLeft) - textLeft) * 10) / 10,
    mark: mark && [mark.width, mark.height, Math.round(Math.abs(mark.top + mark.bottom - line.top - line.bottom) / 2 * 10) / 10],
    after: getComputedStyle(button, '::after').content }; };`;
function assertQuiet(look, label) {
  assert.ok(look && look.frame === "0px" && look.fill === "rgba(0, 0, 0, 0)" && look.height === 22 && look.size === "13px" && look.weight === "500"
    && Math.abs(look.start) <= 1, `${label}: "more lines" is a quiet row at the text's start: ${JSON.stringify(look)}`);
  assert.ok(look.mark && look.mark[0] === 12 && look.mark[1] === 12 && look.mark[2] <= 1 && look.after === "none",
    `${label}: "more lines" ends in a 12 px chevron icon centred on its text, not a character: ${JSON.stringify(look)}`);
}

// The reader's conversation keeps one rhythm: 20 px between items, half a text line between Markdown blocks, and folded notes cut at whole lines.
async function verifyStreamRhythm({ evaluate, send, shots, capture }) {
  const measure = `(() => {
    const root = document.querySelector('main .tsp-surface').shadowRoot, main = root.querySelector('.cb-main');
    const box = el => el.getBoundingClientRect();
    const px = (el, prop) => Number.parseFloat(getComputedStyle(el)[prop]);
    ${quietMore}
    const items = [...main.children].filter(el => el.checkVisibility() && box(el).height);
    const gaps = items.slice(1).map((el, i) => ({ gap: Math.round((box(el).top - box(items[i]).bottom) * 10) / 10,
      pair: [items[i], el].map(e => String(e.className).split(' ').filter(c => c !== 'cb').slice(0, 2).join('.')).join(' > '),
      work: el.matches('.cb-work-line, .cb-work-step') }));
    const md = main.querySelector('.cb-message .cb-md'), line = md && px(md, 'lineHeight');
    const blocks = md ? [...md.children] : [];
    const blockGaps = blocks.slice(1).map((el, i) => Math.round((box(el).top - box(blocks[i]).bottom) * 10) / 10);
    const h = md?.querySelector('h2');
    const heading = h && { above: box(h).top - box(h.closest('.md').previousElementSibling).bottom, below: box(h.closest('.md').nextElementSibling).top - box(h).bottom };
    const bubbles = [...main.querySelectorAll('.cb-message > .cb-msg-body')].filter(b => getComputedStyle(b).backgroundColor !== 'rgba(0, 0, 0, 0)')
      .map(b => {
        const inner = [...b.children].map(box), outer = box(b);
        // The content's space to each bubble edge: the padding, not cut or overflowing.
        const inset = [Math.min(...inner.map(r => r.left)) - outer.left, outer.right - Math.max(...inner.map(r => r.right)),
          Math.min(...inner.map(r => r.top)) - outer.top, outer.bottom - Math.max(...inner.map(r => r.bottom))].map(v => Math.round(v * 10) / 10);
        const img = b.querySelector('img.cb-img-frame');
        const row = box(b.parentElement), column = parseFloat(getComputedStyle(b.parentElement).gridTemplateColumns.split(' ').at(-1));
        return { pad: getComputedStyle(b).padding, text: b.innerText, inset, ratio: Math.round(outer.width / box(main).width * 100) / 100,
          fitsColumn: outer.left >= row.right - column - 0.5 && outer.right <= row.right + 0.5,
          column, columnUse: outer.width / column, code: !!b.querySelector('pre'),
          image: img && { width: box(img).width, height: box(img).height,
            cellLine: parseFloat(getComputedStyle(img).getPropertyValue('--cb-lh')) },
          lines: Math.round((outer.height - px(b, 'paddingTop') - px(b, 'paddingBottom')) / px(b, 'lineHeight')) };
      });
    const notes = [...main.querySelectorAll('.cb-card.collapsible')].map(card => {
      const body = card.querySelector('.cb-card-body'), head = card.querySelector('.cb-card-head'), title = head.querySelector('.cb-head');
      const first = body.querySelector('p, h2'), chev = head.querySelector('.cb-chev');
      const text = body.querySelector('.cb-md'), lh = px(text, 'lineHeight'), button = card.querySelector(':scope > .cb-more');
      return { shown: body.clientHeight, full: body.scrollHeight, lh, heading: body.querySelector('h2') && px(body.querySelector('h2'), 'lineHeight'),
        size: px(text, 'fontSize'), titleSize: px(title, 'fontSize'), titleLine: px(title, 'lineHeight'), faintArrow: getComputedStyle(chev).color !== getComputedStyle(title).color,
        look: button && quiet(button, box(first).left), fade: getComputedStyle(body).maskImage,
        more: button?.textContent ?? '', weight: getComputedStyle(title).fontWeight,
        arrowAtEnd: box(head).right - box(chev).right <= px(head, 'paddingRight') + 8, aligned: Math.abs(box(title).left - box(first).left) <= 1 };
    });
    const recaps = [...main.querySelectorAll('[data-role="collab.view.recap"]')].map(row => {
      const icon = box(row.querySelector(':scope > .cb-icon')), range = document.createRange();
      range.selectNodeContents(row.querySelector('p').firstChild);
      const glyph = range.getClientRects()[0];
      return Math.abs((icon.top + icon.bottom) - (glyph.top + glyph.bottom)) / 2;
    });
    return { gaps, line, blockGaps, heading, bubbles, notes, recaps };
  })()`;
  const runs = rhythmScenes().flatMap(([scene, records]) => (scene === "bubbles" ? [[1100, false], [360, false]] : [[900, false], [360, false], [900, true]])
    .map(([width, big]) => [width, big, scene, records]));
  const imageErrors = [];
  for (const [width, big, scene, records] of runs) {
    const name = `stream-rhythm-${scene}-${width}${big ? "-big" : ""}`;
    await send("Emulation.setDeviceMetricsOverride", { width, height: 1600, deviceScaleFactor: 1, mobile: false });
    await evaluate(`window.drawRecording(${JSON.stringify(records)}, null, false, true)`);
    // Larger text: the theme's prose size and line grow, as a user's text setting would.
    if (big) await evaluate(`(() => { const s = document.querySelector('main .tsp-surface').shadowRoot.querySelector('.cb-surface').style;
      s.setProperty('--theme-prose-size', '20px'); s.setProperty('--theme-prose-line', '32px');
      s.setProperty('--theme-note-size', '17px'); s.setProperty('--theme-note-line', '26px'); s.setProperty('--theme-note-head-line', '24px'); })()`);
    if (scene === "bubbles") await imagesReady(evaluate, ".cb-img-frame", 3);
    await evaluate("new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))");
    const got = await evaluate(measure);
    const where = `${name}: ${JSON.stringify(got)}`;
    for (const { gap, pair, work } of got.gaps) if (!work) assert.ok(Math.abs(gap - 20) <= 0.5, `${name}: ${pair} is ${gap} px apart, not 20`);
    if (scene === "markdown") {
      const half = got.line / 2;
      assert.ok(got.blockGaps.length > 8 && got.blockGaps.every(gap => Math.abs(gap - half) <= 0.5 || gap > half), `${name}: Markdown blocks are half a line apart: ${where}`);
      assert.ok(got.heading.above > got.heading.below + 4 && Math.abs(got.heading.below - half) <= 0.5, `${name}: a heading has more space above than below: ${where}`);
    }
    if (scene === "flow") {
      // A window of 800 px or less draws a member's bubble as the full line: only the person's own keep one.
      const wide = width > 800;
      assert.ok(got.bubbles.length >= (wide ? 4 : 2) && got.bubbles.every(b => b.pad === "10px 16px"), `${name}: bubbles are padded 10 by 16 px: ${where}`);
      const short = got.bubbles.filter(b => b.text.startsWith("Palet"));
      assert.ok(short.length === (wide ? 2 : 1) && short.every(b => b.lines === 1), `${name}: a short sentence stays on one line on either side: ${where}`);
    }
    if (scene === "bubbles") {
      assert.equal(got.bubbles.length, width > 800 ? 8 : 3, `${name}: every message has a bubble, a member's only in a wide window: ${where}`);
      for (const b of got.bubbles) {
        assert.equal(b.pad, "10px 16px", `${name}: bubble padding: ${where}`);
        assert.ok(b.fitsColumn && (width === 360 || b.ratio <= 0.78 + 0.01), `${name}: bubble fits its column and keeps the wide-screen cap: ${where}`);
        // Text and list lines end short of the right edge; code and images fill the width and keep the padding.
        assert.ok(Math.abs(b.inset[0] - 16) <= 0.5 && b.inset[1] >= 15.5 && Math.abs(b.inset[2] - 10) <= 0.5 && Math.abs(b.inset[3] - 10) <= 0.5,
          `${name}: the content keeps the padding on every side: ${where}`);
      }
      if (width === 360) assert.ok(!got.bubbles.some(b => b.code), `${name}: a narrow window draws a member's code as the full line: ${where}`);
      for (const b of got.bubbles.filter(b => b.image)) {
        const tall = b.text.startsWith("Tall:"), ratio = tall ? 480 / 1280 : 480 / 320;
        const expected = tall ? 10 * b.image.cellLine * ratio : Math.min(480, b.column - 32);
        if (Math.abs(b.image.width - expected) > 0.5 || Math.abs(b.image.height - expected / ratio) > 0.5 || Math.abs(b.inset[1] - 16) > 0.5)
          imageErrors.push({ name, caption: b.text, expected, actual: b.image });
      }
      assert.equal(got.bubbles.filter(b => b.text.startsWith("Palet"))[0].lines, 1, `${name}: the prompt's short sentence stays on one line: ${where}`);
    }
    for (const offset of got.recaps) assert.ok(offset <= 1, `${name}: the closing note's icon centres on its first line: ${where}`);
    if (scene === "notes") {
      const [fits, long, headed, mixed] = got.notes;
      // Bold, link and code share their line; the table's two rows are two lines.
      assert.equal(mixed.more, "Show all 1 more line", `${name}: a mixed line counts once: ${where}`);
      for (const note of got.notes) assert.ok(note.weight === "400" && note.arrowAtEnd && note.aligned, `${name}: the card's plain title, arrow at its end and aligned body: ${where}`);
      // A closing note is secondary: its text is the note size, not the message's, and its arrow is faint.
      const [size, lh, titleLine] = big ? [17, 26, 24] : [14, 22, 20];
      for (const note of got.notes) assert.ok(note.size === size && note.lh === lh && note.titleSize === size && note.titleLine === titleLine && note.faintArrow,
        `${name}: the note's text is ${size}/${lh}, its title ${size}/${titleLine}, its arrow faint: ${where}`);
      for (const note of got.notes) if (note.more) assertQuiet(note.look, name);
      // A cut note fades over its last 2.2 lines of its own line height, as in Tern; a note shown whole does not fade.
      for (const note of got.notes) assert.equal(note.fade, note.more ? `linear-gradient(rgb(0, 0, 0) calc(100% - ${Math.round(2.2 * note.lh * 100) / 100}px), rgba(0, 0, 0, 0))` : "none",
        `${name}: only a cut note fades, over 2.2 of its lines: ${where}`);
      // A note of plain paragraphs: every line is lh tall, so the preview is two whole lines and the count is the rest.
      for (const note of [fits, long]) {
        const lines = Math.round(note.full / note.lh), hidden = Math.max(0, lines - 2);
        assert.ok(note.shown === Math.min(lines, 2) * note.lh, `${name}: the preview shows whole lines only: ${where}`);
        assert.equal(note.more, hidden ? `Show all ${hidden} more ${hidden === 1 ? "line" : "lines"}` : "", `${name}: the count is the hidden lines: ${where}`);
      }
      assert.ok(long.more, `${name}: the long note is cut: ${where}`);
      assert.ok(headed.shown === headed.heading + headed.lh / 2 + headed.lh && headed.more === "Show all 3 more lines", `${name}: the heading note shows its heading and one line: ${where}`);
    }
    if (shots) await capture(name);
  }
  assert.deepEqual(imageErrors, [], "bubble images use their requested width up to the column or height limit, not the caption width");
  console.log("Chromium: conversation rhythm, whole-line notes, and bubble image size at wide and narrow widths");
}

// A command's folded output: the preview shows whole lines of the output's own line height, and the count is the lines it hides.
async function verifyToolPreview({ evaluate, send, shots, capture }) {
  const output = count => Array.from({ length: count }, (_, i) => i === 3
    ? "line 4: error[E0277]: the trait bound `Config: Clone` is not satisfied in the field that the builder copies"
    : `line ${i + 1}: error[E0${i}]: something went wrong here`).join("\n");
  const tool = (id, preview, status, kind = "ansi") => ({ id, k: "tool", p: { name: kind === "code" ? "write" : "bash", title: `@cedar · ${kind === "code" ? "Write" : "Bash"}`,
    target: kind === "code" ? "src/main.rs" : "cargo check", targetKind: kind === "code" ? "path" : "command", meta: [],
    status, ...(status === "error" && { exit: 1 }), at: 4000, took: 900, collapsible: true, collapsed: true, preview },
  c: [{ id: `${id}.out`, k: kind, p: { text: output(8) } }] });
  const msg = id => ({ id, k: "message", p: { author: "@cedar", time: "09:05:00", chatPart: "reply", side: "start" }, c: [{ id: `${id}.t`, k: "md", p: { text: `Message ${id}.` } }] });
  const records = [{ dir: "out", verb: "o", body: { id: "preview", role: "demo.chat" } },
    { dir: "out", verb: "f", body: { sf: "preview", s: 1, ops: [["add", "main", "preview", null, { id: "main", k: "col", c: [
      msg("a"), tool("tail", { tail: 3 }, "error"), msg("b"), tool("head", { lines: 3 }, "done"), msg("c"),
      tool("write", undefined, "done", "code"), tool("exec", undefined, "done"), msg("d"),
      { id: "code", k: "code", p: { text: output(8), lang: "text", preview: { lines: 3 } } }, { id: "term", k: "ansi", p: { text: output(8), preview: { lines: 3 } } }] }]] } }];
  const settle = "new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))";
  // The tool's button starts at its output's first glyph; code and terminal output have none to match.
  const looks = `(() => {
    const root = document.querySelector('main .tsp-surface').shadowRoot;
    ${quietMore}
    const first = body => { const range = document.createRange(), walk = document.createTreeWalker(body, NodeFilter.SHOW_TEXT);
      for (let node = walk.nextNode(); node; node = walk.nextNode()) { range.selectNodeContents(node); const r = range.getClientRects()[0]; if (r) return r.left; } };
    return { tail: quiet(root.querySelector('[data-id="tail"] .cb-tool-more'), first(root.querySelector('[data-id="tail"] .cb-tool-body'))),
      head: quiet(root.querySelector('[data-id="head"] .cb-tool-more'), first(root.querySelector('[data-id="head"] .cb-tool-body'))),
      code: quiet(root.querySelector('.cb-code-more')), term: quiet(root.querySelector('.cb-ansi-more')) };
  })()`;
  const measure = `(() => {
    const root = document.querySelector('main .tsp-surface').shadowRoot;
    return Object.fromEntries(['tail', 'head'].map(id => {
      const tool = root.querySelector('[data-id="' + id + '"]'), body = tool.querySelector('.cb-tool-body');
      const box = body.getBoundingClientRect(), shown = [box.top, box.top + body.clientHeight];
      const range = document.createRange(), glyphs = [];
      const walk = document.createTreeWalker(body, NodeFilter.SHOW_TEXT);
      for (let node = walk.nextNode(); node; node = walk.nextNode()) { range.selectNodeContents(node); glyphs.push(...range.getClientRects()); }
      const tops = [...new Set(glyphs.map(r => Math.round(r.top)))];
      const inside = r => r.top >= shown[0] - 0.5 && r.bottom <= shown[1] + 0.5, outside = r => r.bottom <= shown[0] + 0.5 || r.top >= shown[1] - 0.5;
      return [id, { lines: tops.length, visible: new Set(glyphs.filter(inside).map(r => Math.round(r.top))).size,
        cut: glyphs.filter(r => !inside(r) && !outside(r)).length, last: glyphs.every(r => r.bottom <= shown[1] + 0.5),
        more: tool.querySelector('.cb-tool-more .n')?.textContent ?? '' }];
    }));
  })()`;
  const check = (got, label, previews = [["tail", "earlier"], ["head", "more"]]) => {
    for (const [id, word] of previews) {
      const p = got[id], hidden = p.lines - 3;
      assert.ok(p.cut === 0 && p.visible === 3, `${label}: the ${id} preview shows three whole lines: ${JSON.stringify(got)}`);
      assert.equal(p.more, `${hidden} ${word} ${hidden === 1 ? "line" : "lines"}`, `${label}: the ${id} count is the hidden lines: ${JSON.stringify(got)}`);
    }
    assert.ok(got.tail.last, `${label}: the tail preview ends at the output's last line: ${JSON.stringify(got)}`);
  };
  for (const [width, big] of [[1100, false], [360, false], [1100, true]]) {
    const name = `tool-preview-${width}${big ? "-big" : ""}`;
    await send("Emulation.setDeviceMetricsOverride", { width, height: 1100, deviceScaleFactor: 1, mobile: false });
    await evaluate(`window.drawRecording(${JSON.stringify(records)}, null, false, true)`);
    if (big) await evaluate(`(() => { const s = document.querySelector('main .tsp-surface').shadowRoot.querySelector('.cb-surface').style;
      s.setProperty('--theme-code-size', '17px'); s.setProperty('--theme-code-line', '26px'); })()`);
    await evaluate(settle);
    check(await evaluate(measure), name);
    for (const [id, look] of Object.entries(await evaluate(looks))) assertQuiet(look, `${name} ${id}`);
    // On touch, code and terminal output open from the right end of the button's row too, with a full button's height.
    await send("Emulation.setTouchEmulationEnabled", { enabled: true, maxTouchPoints: 1 });
    await evaluate(settle);
    const touch = await evaluate(`(() => {
      const root = document.querySelector('main .tsp-surface').shadowRoot;
      const tall = parseFloat(getComputedStyle(root.querySelector('.cb-surface')).getPropertyValue('--theme-button-height'));
      return Object.fromEntries(['.cb-code-more', '.cb-ansi-more'].map(sel => {
        const button = root.querySelector(sel), row = button.parentElement.getBoundingClientRect(), b = button.getBoundingClientRect();
        const mid = b.top + b.height / 2, x = row.right - 2;
        return [sel, [mid, mid - tall / 2 + 1, mid + tall / 2 - 1].map(y => root.elementFromPoint(x, y)?.closest(sel) === button)];
      }));
    })()`);
    await send("Emulation.setTouchEmulationEnabled", { enabled: false });
    await evaluate(settle);
    assert.ok(Object.values(touch).flat().every(Boolean), `${name}: on touch, code and terminal "more lines" open from the row's right end: ${JSON.stringify(touch)}`);
    if (shots) await capture(name);
    // The output grows while folded: the cut and the count follow.
    await evaluate(`window.recording.accept(${JSON.stringify({ dir: "out", verb: "f", body: { sf: "preview", s: 2, ops: [
      ["set", "tail.out", { text: output(12) }], ["set", "head.out", { text: output(12) }]] } })})`);
    await evaluate(settle);
    const grown = await evaluate(measure);
    check(grown, `${name} grown`);
    assert.ok(grown.tail.lines > 8, `${name}: the output grew: ${JSON.stringify(grown)}`);
    const surface = `document.querySelector('main .tsp-surface').shadowRoot`;
    for (const id of ["write", "exec", "head", "tail", "code", "term"]) {
      const preview = id === "head" || id === "tail";
      const whole = id === "write" || id === "exec";
      const item = `${surface}.querySelector('[data-id="${id}"]')`;
      const button = `${item}.querySelector('${whole || preview ? ".cb-work-line" : ".cb-more"}')`;
      const read = `(() => {
        const button = ${button}, body = ${item}.querySelector('.cb-tool-body');
        return { expanded: button?.getAttribute('aria-expanded') ?? null, height: body?.clientHeight,
          clipped: body && body.clientHeight < body.scrollHeight,
          more: ${item}.querySelector('.cb-tool-more')?.textContent,
          heads: ${item}.querySelectorAll(':scope > .cb-tool-head').length,
          controls: ${item}.querySelectorAll(':scope > .cb-tool-head [aria-expanded], :scope > .cb-tool-head[aria-expanded]').length,
          rows: ${item}.querySelectorAll('${id === "code" ? ".cb-lt" : ".tv-row"}').length };
      })()`;
      const state = async open => {
        const got = await evaluate(read);
        assert.equal(got.expanded, String(open), `${name} ${id}: the same control reports ${open ? "open" : "closed"}`);
        if (whole || preview) assert.deepEqual([got.heads, got.controls], [1, 1], `${name} ${id}: only one tool head toggles output`);
        if (whole) assert.equal(got.height > 0, open, `${name} ${id}: the output hides when closed`);
        else if (preview) {
          assert.equal(got.clipped, !open, `${name} ${id}: the output returns to its preview`);
          assert.match(got.more, open ? /^Show less$/ : /Show all/, `${name} ${id}: the preview button names the next action`);
        } else assert.equal(got.rows, open ? 8 : 3, `${name} ${id}: the output returns to its preview`);
      };
      const toggle = async (control = button) => {
        const { x, y } = await evaluate(`(() => {
          const button = ${control};
          button.scrollIntoView({ block: 'center' });
          const b = button.getBoundingClientRect();
          return { x: b.left + b.width / 2, y: b.top + b.height / 2 };
        })()`);
        await send("Input.dispatchMouseEvent", { type: "mousePressed", x, y, button: "left", clickCount: 1 });
        await send("Input.dispatchMouseEvent", { type: "mouseReleased", x, y, button: "left", clickCount: 1 });
        await evaluate(settle);
      };
      await state(false);
      await toggle(id === "tail" ? `${item}.querySelector('.cb-tool-more')` : button);
      await state(true);
      await toggle();
      await state(false);
      if (id === "tail") check(await evaluate(measure), `${name} returned to its tail`, [["tail", "earlier"]]);
      await toggle();
      await state(true);
    }
  }
  console.log("Chromium: whole-line preview counts follow growing output; code and command output open, collapse and reopen at 1100 and 360 pixels and with larger text");
}

async function verifyWorkDisclosure({ evaluate, send }) {
  const tool = (id, props, c = []) => ({ id, k: "tool", p: { name: "bash", title: id, target: "printf 'first\\n'\nprintf 'second\\n'", targetKind: "command",
    status: "done", collapsible: true, collapsed: true, ...props }, c });
  const script = { id: "script.code", k: "code", p: { lang: "sh", text: "printf 'first\\n'\nprintf 'second\\n'" } };
  const edit = tool("edit", { name: "edit", target: "demo.rs", targetKind: "path", meta: ["+1 −1"] }, [
    { id: "changes", k: "diff", p: { path: "demo.rs", hunks: [{ start: 1, end: 1, lines: ["-old", "+new"] }] } },
  ]);
  const read = tool("read", { name: "read", target: "demo.rs", targetKind: "path", preview: "children" }, [
    { id: "read.out", k: "section", p: { key: "output-25", head: "Output", collapsed: true, collapsible: true } },
  ]);
  const standalone = tool("standalone", {}, [{ id: "standalone.out", k: "text", p: { text: "Standalone output" } }]);
  const ask = tool("approval", { status: "ask", ask: { allow: "Allow", deny: "Deny" } });
  const out = (verb, body) => ({ dir: "out", verb, body });
  const sf = "disclosure", frame = (s, ops) => out("f", { sf, s, ops });
  const records = [out("o", { id: sf }), frame(1, [
    ["add", "main", sf, null, { id: "main", k: "col", c: [tool("old", { key: "old-12", note: "Verified", took: 1200,
      approved: "once", badges: [{ text: "Local" }] }), tool("script", {}, [script]), edit, read,
      { id: "reply", k: "text", p: { text: "All checks finished." } }, ask] }],
    ["add", "layer", sf, null, { id: "layer", k: "col", c: [standalone] }],
  ])];
  const root = "document.querySelector('main .tsp-surface').shadowRoot";
  const find = (id, child = "") => `${root}.querySelector('[data-id="${id}"]${child ? " " + child : ""}')`;
  const line = id => `(${find(id, ".cb-work-line")} ?? ${root}.querySelector('.cb-work-line:has(+ [data-id="${id}"])'))`;
  const shown = id => evaluate(`!!${find(id)}?.getBoundingClientRect().height`);
  const expanded = el => evaluate(`${el}?.getAttribute('aria-expanded')`);
  const wait = () => evaluate("new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))");
  const click = async el => {
    const at = await evaluate(`(() => { const el = ${el}; el.scrollIntoView({block:'center'});
      const r = el.getBoundingClientRect(); return {x:r.left + r.width / 2, y:r.top + r.height / 2}; })()`);
    await send("Input.dispatchMouseEvent", { type: "mouseMoved", ...at });
    await send("Input.dispatchMouseEvent", { type: "mousePressed", ...at, button: "left", buttons: 1, clickCount: 1 });
    await send("Input.dispatchMouseEvent", { type: "mouseReleased", ...at, button: "left", clickCount: 1 });
    await wait();
  };
  const enter = async el => {
    await evaluate(`${el}.focus()`);
    for (const type of ["keyDown", "keyUp"]) await send("Input.dispatchKeyEvent", {
      type, key: "Enter", code: "Enter", windowsVirtualKeyCode: 13, ...type === "keyDown" && { text: "\r" },
    });
    await wait();
  };
  const update = (s, ops) => evaluate(`window.recording.accept(${JSON.stringify(frame(s, ops))})`).then(wait);
  const sent = () => evaluate("window.recordingSent.map(m => m.body).filter(m => m.ev === 'toggle')");
  const event = (id, key, collapsed) => ({ ev: "toggle", id, key, collapsed, sf });
  await send("Emulation.setDeviceMetricsOverride", { width: 1100, height: 950, deviceScaleFactor: 1, mobile: false });
  await evaluate(`window.drawRecording(${JSON.stringify(records)}, null, false, true)`);
  assert.equal(await evaluate(`${find("approval", ".cb-tool-head")}.textContent.includes('Needs your approval')`), true);
  const oldHead = find("old", ".cb-tool-head");
  for (const text of ["Verified", "1.2s", "Allowed once", "Local"]) assert.ok((await evaluate(`${oldHead}.textContent`)).includes(text));
  assert.equal(await evaluate(`${oldHead}.querySelector('[aria-label="Copy command"]').dataset.tip`), "Copy command");
  await click(line("old"));
  assert.equal(await expanded(line("old")), "true");
  assert.deepEqual(await sent(), [event("old", "old-12", false)]);
  await enter(line("old"));
  assert.equal(await expanded(line("old")), "false");
  assert.equal(await evaluate(`${root}.activeElement === ${line("old")}`), true);
  await update(2, [["add", "old.out", "old", null, { id: "old.out", k: "ansi", p: { text: "Late output" } }]]);
  assert.equal(await shown("old.out"), false, "a late reply does not reopen an explicitly closed step");
  await click(line("old"));
  assert.equal(await shown("old.out"), true);
  assert.deepEqual(await sent(), [event("old", "old-12", false), event("old", "old-12", true), event("old", "old-12", false)]);
  await evaluate(`Object.defineProperty(navigator, 'clipboard', { configurable: true, value: {
    writeText: async text => { window.copiedWork = text; },
  } });`);
  try {
    await click(find("old", ".cb-tool-copy"));
    assert.equal(await evaluate("window.copiedWork"), "printf 'first\\n'\nprintf 'second\\n'");
    assert.equal(await expanded(line("old")), "true");
    assert.equal((await sent()).length, 3, "Copy command does not toggle the step");
  } finally {
    await evaluate("delete navigator.clipboard");
  }
  await click(line("script"));
  assert.equal(await shown("script.code"), true);
  await evaluate(`(() => {
    const range = document.createRange();
    range.selectNodeContents(${find("script.code")});
    const selection = ${root}.getSelection(); selection.removeAllRanges(); selection.addRange(range);
    ${line("script")}.addEventListener('mousedown', e => e.preventDefault(), {once:true});
  })()`);
  assert.match(await evaluate(`${root}.getSelection().toString()`), /first/);
  await click(line("script"));
  assert.equal(await shown("script.code"), false, "a pointer click closes even with text selected inside");
  await enter(line("edit"));
  assert.equal(await shown("changes"), true);
  await enter(line("edit"));
  assert.equal(await shown("changes"), false);
  await click(line("read"));
  const readOut = find("read.out", ".cb-section-head");
  assert.equal(await expanded(readOut), "false");
  assert.equal((await sent()).some(e => e.id === "read"), false);
  await click(readOut);
  assert.deepEqual((await sent()).at(-1), event("read.out", "output-25", false));
  await enter(line("read"));
  assert.equal(await shown("read.out"), false);
  const head = find("standalone", ".cb-tool-head");
  await enter(head);
  assert.equal(await shown("standalone.out"), true);
  await enter(head);
  assert.equal(await shown("standalone.out"), false);
  console.log("Chromium: one step head closes selected output; delayed output stays closed, and nested read and standalone toggles still work");
}

// A plan's approval card in a message, as collab sends it: the card and its Review row in one column without a gap, drawn as Tern's chat draws it.
async function verifyApprovalCard({ evaluate, send, shots, capture }) {
  const records = [{ dir: "out", verb: "o", body: { id: "plan", role: "demo.chat" } },
    { dir: "out", verb: "f", body: { sf: "plan", s: 1, ops: [["add", "main", "plan", null, { id: "main", k: "col", c: [
      { id: "m", k: "message", p: { author: "@lark", time: "21:43", chatPart: "reply", side: "start" }, c: [
        { id: "m.t", k: "md", p: { text: "#2254: the fade goes under the stream." } },
        { id: "m.plan", k: "col", p: { key: "plan" }, c: [
          { id: "ask", k: "tool", p: { name: "plan", title: "@lark's plan #29331", status: "ask", confirm: "card",
            ask: { allow: "Approve", deny: "Send back", always: false } } },
          { id: "m.row", k: "row", p: { gap: "sm" }, c: [{ id: "review", k: "button", p: { text: "Review", size: "sm" } }] }] }] }] }]] } }];
  const root = "document.querySelector('main .tsp-surface').shadowRoot";
  // The buttons ease their colors; the badge's dot breathes forever, so only the buttons are waited for.
  const settle = `new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))
    .then(() => Promise.all([...${root}.querySelectorAll('.cb-tool-ask-btn')].flatMap(b => b.getAnimations().map(a => a.finished))))`;
  const measure = `(() => {
    const root = ${root}, item = s => root.querySelector(s), rect = s => item(s).getBoundingClientRect();
    const paint = value => { const probe = document.createElement('i'); probe.style.color = value; item('.cb-surface').append(probe);
      const color = getComputedStyle(probe).color; probe.remove(); return color; };
    const back = item('.cb-tool-ask-btn'), label = back.querySelector('.cb-btn-label').getBoundingClientRect(), box = back.getBoundingClientRect();
    const chip = item('.cb-tool-askchip'), dot = chip.querySelector('.dot'), title = item('.cb-tool-title'), key = item('.cb-tool-ask-btn[data-variant="primary"] .kbd');
    const chipBox = chip.getBoundingClientRect(), titleBox = title.getBoundingClientRect(), s = getComputedStyle(chip);
    const card = getComputedStyle(item('.cb-tool.ask-card')), ask = getComputedStyle(item('.cb-tool-ask.card'));
    return { gap: rect('[data-id="m.row"]').top - rect('.cb-tool.ask-card').bottom, review: rect('[data-id="m.row"]').top - rect('.cb-tool-ask-btn[data-variant="primary"]').bottom,
      frame: { edge: card.borderTopWidth + ' ' + card.borderLeftWidth, fill: card.backgroundColor, shadow: card.boxShadow,
        rule: ask.borderTopWidth + ' ' + ask.borderTopStyle, ruleColor: ask.borderTopColor, wantRule: paint('var(--theme-permission-rule)'),
        icon: rect('.cb-tool-ic').left - rect('[data-id="m.t"]').left, weight: getComputedStyle(title).fontWeight },
      back: { color: getComputedStyle(back).color, fill: getComputedStyle(back).backgroundColor, left: label.left - box.left, right: box.right - label.right,
        icon: label.left - rect('.cb-tool-ic').left },
      muted: paint('var(--theme-muted)'), text: paint('var(--theme-text)'),
      key: { color: getComputedStyle(key).color, cap: getComputedStyle(key).backgroundColor, want: paint('var(--theme-on-accent-key)') },
      chip: { after: chipBox.left - titleBox.right, sameRow: Math.abs((chipBox.top + chipBox.bottom) - (titleBox.top + titleBox.bottom)) <= 2,
        below: chipBox.top >= titleBox.bottom - 1, fill: s.backgroundColor, font: [s.fontSize, s.lineHeight, s.fontWeight].join(' '),
        cut: title.scrollWidth > title.clientWidth, dot: dot && getComputedStyle(dot).animationName },
      contrast: (${visibleContrast})(root, '.cb-tool.ask-card *') };
  })()`;
  const center = async selector => evaluate(`(() => { const b = ${root}.querySelector('${selector}').getBoundingClientRect(); return [b.left + b.width / 2, b.top + b.height / 2]; })()`);
  for (const width of [1100, 360]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
    await evaluate(`window.drawRecording(${JSON.stringify(records)}, null, false, true)`);
    for (const theme of ["light", "dark"]) {
      const name = `approval-card-${width}-${theme}`;
      await evaluate(`(() => { ${root}.querySelector('.cb-surface').dataset.theme = '${theme}'; })()`);
      await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: 1, y: 1 });
      await evaluate(settle);
      const got = await evaluate(measure), where = JSON.stringify(got);
      assert.deepEqual([got.frame.edge, got.frame.fill, got.frame.shadow], ["0px 0px", "rgba(0, 0, 0, 0)", "none"], `${name}: the card has no frame and no fill, as in Tern: ${where}`);
      assert.equal(got.frame.rule, "1px solid", `${name}: a thin line runs under the head: ${where}`);
      assert.equal(got.frame.ruleColor, got.frame.wantRule, `${name}: the line is the faint warning color: ${where}`);
      assert.ok(Math.abs(got.frame.icon) <= 0.5, `${name}: the head's icon starts at the message text: ${where}`);
      assert.equal(got.frame.weight, "500", `${name}: the title is medium, as in Tern: ${where}`);
      assert.ok(Math.abs(got.gap) <= 0.5 && Math.abs(got.review - 10) <= 0.5, `${name}: Review follows the card, 10 px under its buttons as in Tern: ${where}`);
      assert.equal(got.back.color, got.muted, `${name}: Send back rests in the secondary text color: ${where}`);
      assert.equal(got.back.fill, "rgba(0, 0, 0, 0)", `${name}: Send back rests without a fill: ${where}`);
      assert.ok(Math.abs(got.back.icon - 16) <= 0.5, `${name}: Send back's text starts 16 px in from the head's icon, as in Tern: ${where}`);
      assert.ok(got.back.left >= 8 && got.back.right >= 8, `${name}: Send back's fill reaches past its text on both sides: ${where}`);
      assert.equal(got.key.cap, "rgba(0, 0, 0, 0)", `${name}: the Enter key has no box: ${where}`);
      assert.equal(got.key.color, got.key.want, `${name}: the Enter key takes the button's ink, a little under it: ${where}`);
      assert.equal(got.chip.font, "12px 16px 500", `${name}: the badge is badge text: ${where}`);
      assert.notEqual(got.chip.fill, "rgba(0, 0, 0, 0)", `${name}: the badge has a tint: ${where}`);
      assert.equal(got.chip.dot, "cb-tray-breathe", `${name}: the badge's dot breathes: ${where}`);
      assert.ok(!got.chip.cut, `${name}: the title is whole: ${where}`);
      assert.ok(width === 360 ? got.chip.below : got.chip.sameRow && got.chip.after >= 4 && got.chip.after <= 12,
        `${name}: the badge follows the title, or goes under it in a narrow panel: ${where}`);
      assert.ok(got.contrast.checked >= 4 && got.contrast.low.length === 0, `${name}: the card's text meets 4.5:1: ${where}`);
      if (shots) await capture(name);
      const [x, y] = await center(".cb-tool-ask-btn");
      await send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
      await evaluate(settle);
      const hovered = await evaluate(measure);
      assert.equal(hovered.back.color, hovered.text, `${name}: Send back takes the main text color on hover: ${JSON.stringify(hovered)}`);
      assert.equal(hovered.back.fill, await evaluate(`(() => { const p = document.createElement('i'); p.style.backgroundColor = 'var(--theme-hover-fill)';
        ${root}.querySelector('.cb-surface').append(p); const c = getComputedStyle(p).backgroundColor; p.remove(); return c; })()`),
      `${name}: Send back's hover fill is the shared one: ${JSON.stringify(hovered)}`);
      if (shots) await capture(`${name}-hover`);
    }
  }
  await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-reduced-motion", value: "reduce" }] });
  assert.equal((await evaluate(measure)).chip.dot, "none", "the badge's dot holds still under reduced motion");
  await send("Emulation.setEmulatedMedia", { features: [] });
  await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: 1, y: 1 });
  await evaluate(`window.recording.dispose()`);
  console.log("Chromium: a plan's approval card has no frame, a warning line under its head, a quiet Send back, a plain Enter key and a breathing badge, at 1100 and 360 pixels in both themes");
}

async function verifyApprovalBubble({ corpus, evaluate, send, shots, capture }) {
  if (!corpus) return;
  const root = "document.querySelector('main .tsp-surface').shadowRoot";
  const band = '[data-role="collab.view.plan.approval"]';
  const bodySelector = '.cb-message[data-side="start"] > .cb-msg-body';
  const draw = async (scene, theme) => {
    await evaluate(`window.drawRecording(${JSON.stringify(corpusScene(corpus, scene))}, null, ${theme === "dark"}, true)`);
  };
  const labels = ["Review", "Send back", "Approve"];
  const inspect = (selector) => `(() => {
    const root = ${root}, band = root.querySelector(${JSON.stringify(selector)}), body = band.parentElement;
    const bounds = band.getBoundingClientRect(), bubble = body.getBoundingClientRect(), paint = getComputedStyle(body);
    const tail = getComputedStyle(body, '::before'), style = getComputedStyle(band), status = band.firstElementChild;
    const port = body.closest('.cb-main-viewport, .cb-viewport, .cb-ov-body');
    const message = body.parentElement.getBoundingClientRect(), avatar = body.parentElement.querySelector('.cb-msg-pic').getBoundingClientRect();
    const buttons = Array.from(band.querySelectorAll('button')), samples = [];
    const { low } = (${visibleContrast})(root, ${JSON.stringify(`${selector} *`)}, samples);
    return { fill: style.backgroundColor, bubble: paint.backgroundColor, tail: [tail.content, tail.backgroundColor],
      radius: [style.borderBottomLeftRadius, paint.borderBottomLeftRadius], frame: [paint.borderTopWidth, paint.boxShadow],
      edges: [bounds.left - bubble.left, bounds.right - bubble.right, bounds.bottom - bubble.bottom],
      fullLine: Math.abs(message.width - bubble.width) <= .5 && avatar.width === 20 && avatar.bottom <= bubble.top,
      gap: bounds.right - buttons.at(-1).getBoundingClientRect().right,
      status: [status.textContent, getComputedStyle(status).fontSize, getComputedStyle(status).fontWeight],
      secondLine: buttons[0].getBoundingClientRect().top >= status.getBoundingClientRect().bottom,
      controls: buttons.map(b => [b.querySelector('.cb-btn-label').textContent, b.offsetHeight, getComputedStyle(b).borderRadius, getComputedStyle(b).padding, b.scrollWidth <= b.clientWidth]),
      oneRow: new Set(buttons.map(b => b.getBoundingClientRect().top)).size === 1,
      key: band.querySelector('.kbd')?.textContent, oldCard: !!body.querySelector('.ask-card'),
      quote: body.querySelector('.cb-msg-quote')?.textContent ?? null,
      overflow: Math.max(port ? port.scrollWidth - port.clientWidth : 0, band.scrollWidth - band.clientWidth), samples, low };
  })()`;
  const checkContrast = (got, name) => {
    assert.deepEqual(got.low, [], `${name}: band text meets 4.5:1`);
    const ratios = Object.fromEntries(got.samples);
    for (const text of ["Needs your approval", ...labels, got.key]) assert.ok(ratios[text] >= 4.5, `${name}: ${text}: ${JSON.stringify(ratios)}`);
    return ratios;
  };
  const controls = labels.map(label => [label, 30, "8px", "0px 12px", true]);
  for (const width of [1440, 390, 320]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
    for (const theme of ["light", "dark"]) {
      const name = `approval-band-${width}-${theme}`, phone = width <= 390 ? "-phone" : "";
      let neutral;
      for (const addressed of [false, true]) {
        await draw(`browser-approval${addressed ? "" : "-ordinary"}${phone}`, theme);
        const got = await evaluate(inspect(band));
        if (!addressed) neutral = got.bubble;
        assert.equal(got.bubble, neutral, `${name}: the normal bubble fill wins even when addressed`);
        assert.equal(got.fill, theme === "dark" ? "rgb(227, 179, 65)" : "rgb(242, 199, 68)");
        assert.equal(got.fullLine, !!phone, `${name}: only a narrow stream moves the avatar into the head`);
        if (phone) assert.equal(got.tail[0], "none", `${name}: the full-width plan has no tail`);
        else assert.deepEqual(got.tail, ['""', got.bubble], `${name}: the tail takes the body fill`);
        assert.deepEqual(got.frame, ["0px", "none"]);
        assert.equal(got.oldCard, false);
        assert.ok(got.edges.every(edge => Math.abs(edge) <= .5), `${name}: band flush with body ${got.edges}`);
        assert.equal(got.radius[0], got.radius[1]);
        assert.deepEqual(got.status, ["Needs your approval", "13px", "600"]);
        assert.equal(got.secondLine, !!phone);
        assert.ok(got.gap > 0 && got.gap <= 16);
        assert.deepEqual(got.controls, controls, name);
        assert.equal(got.oneRow, width > 320, `${name}: the buttons wrap only at 320 pixels`);
        assert.equal(got.quote, addressed ? "Verify the offline queue after reconnect." : null);
        assert.ok(got.overflow <= 1, `${name}: no horizontal overflow`);
        const ratios = checkContrast(got, name);
        console.log(`Chromium: ${name}-${addressed ? "addressed" : "ordinary"}: ${JSON.stringify(ratios)}`);
        if (shots) await capture(`${name}-${addressed ? "addressed" : "ordinary"}`);
      }
      await draw(`browser-approval-verdict${phone}`, theme);
      const after = await evaluate(`(() => { const body = ${root}.querySelector('${bodySelector}');
        return [!!body.querySelector(${JSON.stringify(band)}), body.parentElement.classList.contains('for-me'), getComputedStyle(body).backgroundColor]; })()`);
      assert.deepEqual(after.slice(0, 2), [false, true]);
      assert.notEqual(after[2], neutral, `${name}: the addressed fill returns after the verdict`);
      if (shots) await capture(`${name}-verdict`);
      if (!phone) {
        await draw("browser-approval-inbox", theme);
        const inbox = `[data-id^="layer.inbox"]${band}`;
        const got = await evaluate(inspect(inbox));
        assert.equal(got.bubble, neutral);
        assert.equal(got.fullLine, true, `${name}: the plan uses the whole narrow thread`);
        assert.equal(got.tail[0], "none");
        assert.deepEqual(got.controls, controls, `${name}-my-messages`);
        assert.ok(got.overflow <= 1 && got.gap >= 6 && got.secondLine && got.oneRow, `${name}: buttons wrap inside My messages: ${JSON.stringify(got)}`);
        assert.equal(await evaluate(`${root}.querySelectorAll(${JSON.stringify(inbox)}).length`), 2);
        checkContrast(got, `${name}-my-messages`);
        if (shots) await capture(`${name}-my-messages`);
      }
    }
  }
  await draw("browser-approval", "light");
  const button = index => `${root}.querySelectorAll(${JSON.stringify(`${band} button`)})[${index}]`;
  for (const [index, label] of labels.entries()) {
    const getFill = () => evaluate(`getComputedStyle(${button(index)}).backgroundColor`);
    await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: 1, y: 1 });
    const settle = `new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))
      .then(() => Promise.all(${button(index)}.getAnimations().map(a => a.finished)))`;
    await evaluate(settle);
    const before = await getFill();
    const at = await evaluate(`(() => { const r = ${button(index)}.getBoundingClientRect(); return {x:r.left+r.width/2,y:r.top+r.height/2}; })()`);
    await send("Input.dispatchMouseEvent", { type: "mouseMoved", ...at });
    await evaluate(settle);
    assert.notEqual(await getFill(), before, `${label}: hover changes the fill`);
    checkContrast(await evaluate(inspect(band)), `${label} hover`);
  }
  const enter = async index => {
    await evaluate(`${button(index)}.focus(); window.recordingSent.length = 0`);
    for (const type of ["keyDown", "keyUp"]) await send("Input.dispatchKeyEvent", { type, key: "Enter", code: "Enter", windowsVirtualKeyCode: 13 });
    return evaluate(`window.recordingSent.filter(m => m.body.ev === 'action').map(m => [m.body.id, m.body.act])`);
  };
  await draw("browser-approval-multiple", "light");
  assert.equal(await evaluate(`${root}.querySelectorAll(${JSON.stringify(band)}).length`), 2);
  assert.deepEqual(await enter(2), [["main.1.plan.actions.approve", "click"]], "Enter approves the focused plan, not the newer one");
  assert.deepEqual(await evaluate(`(() => { const b = ${button(2)}, s = getComputedStyle(b);
    return [b.matches(':focus-visible'), s.outlineStyle, s.outlineColor, s.outlineWidth]; })()`), [true, "solid", "rgb(31, 35, 40)", "2px"]);
  assert.deepEqual(await enter(5), [["main.3.plan.actions.approve", "click"]]);
  await evaluate(`window.recording.dispose()`);
}

/** Plan and Diff share one footer bar, and Cancel plan asks in the shared dialog. */
async function verifyReviewFooter({ corpus, evaluate, send, shots, capture }) {
  if (!corpus) return;
  const root = "document.querySelector('main .tsp-surface').shadowRoot";
  const cases = {
    "plan-waiting": ["Click a line to add a note.", ["Cancel plan…", "Send back", "Approve"], "Approve"],
    "plan-back": ["Write why it goes back, then Send back · Esc cancels", ["Cancel plan…", "Send back", "Approve"], "Send back"],
    "task-diff": ["Enter adds the note · Esc drops it", ["Send back · 1 note", "Approve · 1 note"], "Approve · 1 note"],
    "task-diff-empty": [null, ["Send back · 1 note", "Approve · 1 note"], "Approve · 1 note"],
  };
  for (const width of [1000, 390]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
    for (const theme of ["light", "dark"]) {
      const draw = scene => evaluate(`window.drawRecording(${JSON.stringify(corpusScene(corpus, `browser-${scene}`))}, null, ${theme === "dark"}, true)`);
      for (const [scene, [hint, labels, filled]] of Object.entries(cases)) {
        const name = `review-foot-${scene}-${width}-${theme}`;
        await draw(scene);
        const got = await evaluate(`(() => {
          const root = ${root}, foot = root.querySelector('.cb-ov-foot'), card = foot.parentElement;
          const box = el => el.getBoundingClientRect(), step = foot.querySelector('.cb-text');
          const buttons = [...foot.querySelectorAll('button')], samples = [];
          const { low } = (${visibleContrast})(root, '.cb-ov-foot *', samples);
          return { hint: step?.textContent ?? null, low, bottom: Math.abs(box(card).bottom - box(foot).bottom),
            hintLeft: !step || box(step).left < box(buttons[0]).left || box(step).bottom <= box(buttons[0]).top,
            right: box(foot).right - box(buttons.at(-1)).right,
            inView: buttons.every(b => box(b).left >= box(card).left && box(b).right <= box(card).right && box(b).bottom <= innerHeight),
            rows: new Set(buttons.map(b => box(b).top)).size,
            labels: buttons.map(b => b.querySelector('.cb-btn-label').textContent),
            filled: buttons.filter(b => b.dataset.variant === 'primary').map(b => b.querySelector('.cb-btn-label').textContent),
            keys: buttons.filter(b => b.querySelector('.cb-kbd')).map(b => b.querySelector('.cb-btn-label').textContent),
            paint: Object.fromEntries(buttons.map(b => [b.dataset.tone ?? b.dataset.variant, [getComputedStyle(b).color, getComputedStyle(b).backgroundColor]])) };
        })()`);
        assert.deepEqual([got.hint, got.labels, got.filled, got.keys], [hint, labels, [filled], scene === "plan-back" ? [filled] : []], name);
        assert.ok(got.hintLeft && got.inView && got.rows === 1 && got.right === 12 && got.bottom <= 1, `${name}: ${JSON.stringify(got)}`);
        assert.deepEqual(got.low, [], name);
        assert.ok(!["rgb(227, 179, 65)", "rgb(242, 199, 68)"].includes(got.paint.primary[1]), `${name}: only the state pill is yellow`);
        if (got.paint.error) assert.deepEqual(got.paint.error, [theme === "dark" ? "rgb(255, 118, 110)" : "rgb(181, 24, 37)", "rgba(0, 0, 0, 0)"], name);
        if (shots) await capture(name);
      }
      const name = `plan-cancel-${width}-${theme}`;
      await draw("plan-cancel");
      const got = await evaluate(`(() => {
        const root = ${root}, card = root.querySelector('[data-role="collab.setup.dialog"]');
        const box = el => el.getBoundingClientRect(), title = getComputedStyle(card.querySelector('[data-role="collab.setup.title"]'));
        const buttons = [...root.querySelectorAll('.cb-overlay button')], samples = [];
        const { low } = (${visibleContrast})(root, '[data-role="collab.setup.dialog"] *', samples);
        return { width: box(card).width, title: [title.fontSize, title.fontWeight], low, inView: box(card).left >= 0 && box(card).right <= innerWidth,
          buttons: buttons.map(b => b.innerText.replace(/\\s+/g, ' ').trim()), fill: getComputedStyle(buttons[0]).backgroundColor,
          apart: box(buttons[0]).left < box(buttons[1]).left && box(card).right - box(buttons[1]).right < 32 };
      })()`);
      assert.deepEqual([got.buttons, got.fill, got.title, got.low], [["Cancel plan", "Keep plan Esc"], "rgb(198, 40, 40)", ["18px", "600"], []], name);
      assert.ok(got.inView && got.apart && (width === 390 ? got.width <= 390 : got.width === 480), `${name}: ${JSON.stringify(got)}`);
      if (shots) await capture(name);
    }
  }
  await evaluate(`window.recording.dispose()`);
  console.log("Chromium: Plan and Diff share one footer with one filled answer, and Cancel plan asks in a 480 px dialog, at 1000 and 390 px");
}

async function verifyDecisionPermission({ corpus, evaluate, send, shots, capture }) {
  if (!corpus) return;
  const root = "document.querySelector('main .tsp-surface').shadowRoot";
  const card = `${root}.querySelector('.cb-dock > .cb-decision-card')`;
  for (const width of [1440, 390, 320]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
    for (const theme of ["light", "dark"]) for (const kind of ["command", "short", "lines", "wide", "mcp", "once"]) {
      const name = `decision-permission-${kind}-${width}-${theme}`;
      await evaluate(`window.drawRecording(${JSON.stringify(corpusScene(corpus, `browser-permission-${kind}`))}, null, ${theme === "dark"}, true)`);
      const got = await evaluate(`(() => {
        const card = ${card}, root = ${root}, band = card.lastElementChild;
        const box = el => el.getBoundingClientRect(), composer = root.querySelector('[data-composer-part="composer"]');
        const status = band.firstElementChild, actions = band.lastElementChild, body = card.querySelector('.cb-decision-body');
        const buttons = [...band.querySelectorAll('button')], samples = [];
        const { low } = (${visibleContrast})(root, '.cb-decision-band *', samples);
        return { fill: getComputedStyle(band).backgroundColor, radius: getComputedStyle(card).borderRadius,
          status: status.textContent, key: band.querySelector('.kbd')?.textContent ?? null, rows: new Set(buttons.map(b => box(b).top)).size,
          inView: buttons.every(b => box(b).left >= 0 && box(b).right <= innerWidth && box(b).bottom <= innerHeight), count: card.querySelector('small')?.textContent ?? null,
          avatar: box(card.querySelector('.cb-avatar')).width, aligned: [box(card).left - box(composer).left, box(card).right - box(composer).right],
          below: box(composer).top >= box(card).bottom, flush: box(card).bottom === box(band).bottom,
          secondLine: box(actions).top >= box(status).bottom, right: box(band).right - box(actions).right,
          overflow: Math.max(...[card, band, body, ...buttons].map(el => el.scrollWidth - el.clientWidth)),
          scroll: body.scrollHeight > body.clientHeight, literal: body.querySelector('.cb-decision-literal')?.innerText ?? null, rule: body.querySelector('.cb-decision-detail pre code')?.textContent ?? null, low, samples,
          buttons: buttons.map(b => [b.querySelector('.cb-btn-label').textContent, box(b).height, getComputedStyle(b).borderRadius, getComputedStyle(b).padding]) };
      })()`);
      const labels = kind === "once" ? ["Deny", "Allow once"] : ["Deny", "Always allow", "Allow once"];
      assert.equal(got.fill, theme === "dark" ? "rgb(227, 179, 65)" : "rgb(242, 199, 68)", name);
      assert.deepEqual([got.radius, got.avatar, got.status, got.count], ["14px", 20, "Needs your permission", kind === "command" ? "+2 more" : null], name);
      assert.deepEqual(got.buttons, labels.map(label => [label, 30, "8px", "0px 12px"]), name);
      assert.ok(got.aligned.every(delta => Math.abs(delta) < 1) && got.below && got.flush, `${name}: card and band edges`);
      assert.ok(got.overflow <= 1 && got.right === 14, `${name}: fits and aligns right`);
      assert.equal(got.secondLine, width <= 390, name);
      assert.equal(got.key, null, `${name}: Enter in the composer does not press Allow once`);
      if (width >= 390) assert.deepEqual([got.rows, got.inView], [1, true], `${name}: the answers stay on one line in view`);
      assert.equal(got.scroll, ["mcp", "lines"].includes(kind) || kind === "wide" && width === 320,`${name}: only long content scrolls`);
      if (kind === "short") assert.equal(got.literal, "for crate in cli server; do\n    CARGO_TOKEN=ghp_…[secret] cargo publish -p $crate\ndone", `${name}: each line keeps its indent`);
      if (kind === "lines") assert.equal(got.literal.split("\n").length, 200, `${name}: blank lines stay`);
      if (kind === "once") assert.match(got.rule, /"file_path": "notes.txt"/, `${name}: the once-only rule keeps its formatted detail`);
      assert.deepEqual(got.low, [], name);
      const ratios = Object.fromEntries(got.samples);
      for (const label of [got.status, ...labels]) assert.ok(ratios[label] >= 4.5, `${name}: ${label}: ${JSON.stringify(ratios)}`);
      console.log(`Chromium: ${name}: ${JSON.stringify(ratios)}`);
      if (shots) await capture(name);
    }
  }
  const allow = `${card}.querySelector('.cb-decision-band button:last-child')`;
  await evaluate(`${allow}.focus(); window.recordingSent.length = 0`);
  for (const type of ["keyDown", "keyUp"]) await send("Input.dispatchKeyEvent", { type, key: "Enter", code: "Enter", windowsVirtualKeyCode: 13 });
  const enter = await evaluate(`(() => {
    const style = getComputedStyle(${allow});
    return [window.recordingSent.filter(m => m.body.ev === 'action').map(m => m.body.act), style.outlineStyle, style.outlineColor];
  })()`);
  assert.deepEqual(enter, [["allow"], "solid", "rgb(31, 35, 40)"]);
  await evaluate(`window.recording.dispose()`);
}

async function verifyDecisionDockGap({ corpus, evaluate, send, shots, capture }) {
  if (!corpus) return;
  for (const width of [1440, 390]) for (const dark of [false, true]) for (const kind of ["permission", "ask", "stack", "tail"]) {
    const name = `dock-gap-${kind}-${width}-${dark ? "dark" : "light"}`;
    const records = corpusScene(corpus, kind === "ask" ? "browser-question-single" : "browser-permission-once");
    const ops = records.find(record => record.verb === "f").body.ops;
    const main = ops.find(op => op[1] === "main")[4], dock = ops.find(op => op[1] === "dock")[4];
    main.c = Array.from({ length: 30 }, (_, i) => ({ id: `main.line.${i}`, k: "md", p: { text: `Transcript line ${i + 1}` } }));
    const [card, , , composer] = dock.c;
    const row = (id, text) => ({ id, k: "text", p: { text } });
    dock.c = kind === "tail" ? [card, { id: "dock.empty", k: "row" }] : kind !== "stack" ? [card, composer]
      : [card, { ...card, id: "dock.second", c: [] }, row("dock.queue", "Queued message"), row("dock.status", "Working"), composer];
    await send("Emulation.setDeviceMetricsOverride", { width, height: 800, deviceScaleFactor: 1, mobile: false });
    await evaluate(`window.drawRecording(${JSON.stringify(records)}, null, ${dark}, true)`);
    const got = await evaluate(`(() => {
      const root = document.querySelector('main .tsp-surface').shadowRoot;
      const dock = root.querySelector('.cb-dock'), rows = [...dock.children].filter(row => row.getClientRects().length);
      const box = el => el.getBoundingClientRect();
      return { gaps: rows.slice(1).map((row, i) => Math.round(box(row).top - box(rows[i]).bottom)),
        tail: rows.length === 1 ? box(dock).bottom - box(rows[0]).bottom : null,
        clear: box(root.querySelector('[data-id="main.line.29"]')).bottom <= box(dock).top + 0.5 };
    })()`);
    const gaps = kind === "stack" ? [12, 12, 4, 4] : kind === "tail" ? [] : [12];
    assert.deepEqual(got, { gaps, tail: kind === "tail" ? 0 : null, clear: true }, name);
    if (shots && ["permission", "ask"].includes(kind)) await capture(name);
  }
  await evaluate(`window.recording.dispose()`);
  console.log("Chromium: decision cards leave 12 px to the next dock row; ordinary gaps stay 4 px and the transcript stays clear");
}

export async function verifyDockPermissionCommand({ evaluate, send, shots, capture }) {
  const command = "cargo nextest run --workspace --all-features -- --test-threads 4 && cargo clippy --all-targets -- -D warnings && sh web/check.sh";
  const note = "Ctrl+Y allow · Ctrl+A always · Ctrl+X deny";
  for (const width of [360, 1100]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
    for (const [summary, target, duplicated] of [[command, undefined, true], [`${command}\n\nReview the whole command.`, command, true],
      ["Review this command.", undefined, false]]) {
      const tool = { id: "ask", k: "tool", p: { name: "bash", title: "@ann", status: "ask", confirm: "card",
        targetKind: "command", target, command, note, ask: { text: summary } } };
      const records = [{ dir: "out", verb: "o", body: { id: "permission", role: "demo.chat" } },
        { dir: "out", verb: "f", body: { sf: "permission", s: 1, ops: [
          ["add", "main", "permission", null, { id: "main", k: "col", c: [{ id: "message", k: "md", p: { text: "A message before the permission." } }] }],
          ["add", "dock", "permission", null, { id: "dock", k: "col", c: [tool] }],
        ] } }];
      const got = await evaluate(`(async () => {
        await window.drawRecording(${JSON.stringify(records)}, null, false, true);
        const card = document.querySelector('main .tsp-surface').shadowRoot.querySelector('.cb-dock > [data-id="ask"]');
        const visible = selector => { const node = card.querySelector(selector); return node?.getClientRects().length ? node.textContent : null; };
        return { target: visible('.cb-tool-target'), body: visible('.cb-tool-ask-text'), title: visible('.cb-tool-title'),
          badge: visible('.cb-tool-askchip'), note: visible('.cb-tool-note') };
      })()`);
      if (shots && summary === command) await capture(`dock-command-${width}`);
      assert.deepEqual(got, { target: duplicated ? null : command, body: summary, title: "@ann", badge: "Needs your approval", note }, `dock command at ${width}px`);
    }
  }
  await evaluate(`window.recording.dispose()`);
  console.log("Chromium: a dock permission shows the full command once at 360 and 1100 pixels");
}

async function verifyDockPermissionInsets({ evaluate, send, shots, capture }) {
  const node = (id, k, p = {}, c = []) => ({ id, k, p, c });
  const command = "cargo nextest run --workspace --all-features -- --test-threads 4";
  const mcp = ["Send to MCP server docs at https://example.test/api/mcp, tool search_documentation",
    "Always Allow covers this tool on this server for all members and conversations, with any arguments.",
    `Arguments: ${JSON.stringify({ query: "very_long_argument_".repeat(8) })}`];
  const failures = [];
  for (const width of [360, 1100]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
    for (const dark of [false, true]) for (const kind of ["mcp", "command", "edit"]) {
      const props = { title: kind === "mcp" ? "docs · search_documentation" : "@ann", status: "ask", confirm: "card",
        note: "Ctrl+Y allow once · Ctrl+A saves approval · Ctrl+X deny",
        ask: { allow: "Allow once", always: "Always Allow", ...(kind === "command" && { text: command }) },
        ...(kind === "command" && { targetKind: "command", command }) };
      const body = kind === "mcp" ? [node("body", "col", {}, mcp.map((text, i) => node(`line${i}`, "text", { text })))]
        : kind === "edit" ? [node("diff", "diff", { path: "demo.rs", hunks: [{ lines: ["-old", "+new"] }] })] : [];
      const records = [{ dir: "out", verb: "o", body: { id: "permission", role: "demo.chat" } },
        { dir: "out", verb: "f", body: { sf: "permission", s: 1, ops: [
          ["add", "dock", "permission", null, node("dock", "col", {}, [node("ask", "tool", props, body),
            node("composer", "col", { composerPart: "composer" }, [node("editor", "editor", { placeholder: "Message the group" })])])],
        ] } }];
      const layout = await evaluate(`(async () => {
        await window.drawRecording(${JSON.stringify(records)}, null, ${dark}, true);
        const root = document.querySelector('main .tsp-surface').shadowRoot;
        const card = root.querySelector('.cb-dock > .cb-tool.ask-card');
        const box = el => el.getBoundingClientRect();
        const bounds = box(card), placeholder = box(root.querySelector('.cb-ed-ph'));
        const head = card.querySelector('.cb-tool-head'), foot = card.querySelector('.cb-tool-ask-foot');
        const content = card.querySelector('.cb-tool-ask-text, .cb-tool-body > *');
        const deny = foot.querySelector('.cb-btn-label'), allow = foot.querySelector('button:last-child');
        return { aligned: [head.firstElementChild, content, deny].every(el => Math.abs(box(el).left - placeholder.left) <= 1),
          right: Math.abs(bounds.right - box(allow).right - (placeholder.left - bounds.left)) <= 1,
          top: box(head.firstElementChild).top - bounds.top, bottom: bounds.bottom - Math.max(box(content).bottom, box(foot).bottom),
          fits: [card, content, head, foot, ...foot.querySelectorAll('button')].every(el => el.scrollWidth === el.clientWidth) };
      })()`);
      const scene = `dock-permission-${kind}-${width}-${dark ? "dark" : "light"}`;
      if (shots && kind !== "edit") await capture(scene);
      if (!layout.aligned || !layout.right || !layout.fits || layout.top < 10 || layout.bottom < 12) failures.push({ scene, ...layout });
    }
  }
  await evaluate(`window.recording.dispose()`);
  assert.deepEqual(failures, [], "dock permission content aligns with the composer and clears the corners");
}

async function screenshotPixels({ evaluate, send }, points) {
  const { data } = await send("Page.captureScreenshot", { format: "png" });
  return evaluate(`(async () => {
    const bytes = Uint8Array.fromBase64(${JSON.stringify(data)});
    const image = await createImageBitmap(new Blob([bytes], { type: 'image/png' }));
    const canvas = document.createElement('canvas'); canvas.width = image.width; canvas.height = image.height;
    const ctx = canvas.getContext('2d', { willReadFrequently: true }); ctx.drawImage(image, 0, 0);
    image.close();
    return ${JSON.stringify(points)}.map(([x, y]) => ctx.getImageData(x, y, 1, 1).data[0]);
  })()`);
}

async function verifyDockPermissionShadow({ evaluate, send, shots, capture }) {
  const command = "cargo nextest run --workspace --all-features";
  const shell = `document.querySelector('main .tsp-surface').shadowRoot`;
  const card = `${shell}.querySelector('.cb-dock > [data-id="ask"]')`;
  const out = (verb, body) => ({ dir: "out", verb, body });
  const missingShadows = [];
  for (const width of [360, 1100]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 2, mobile: false });
    for (const dark of [false, true]) for (const long of [false, true]) {
      const rows = Array.from({ length: 36 }, (_, i) => ({ id: `row.${i}`, k: "md", p: { text: `**${i + 1}.** A conversation line behind the dock.` } }));
      const tool = { id: "ask", k: "tool", p: { name: "bash", title: "@ann", status: "ask", confirm: "card", targetKind: "command",
        command, ask: { text: long ? Array.from({ length: 100 }, () => command).join("\n") : command, allow: "Allow", deny: "Deny" } } };
      const records = [out("o", { id: "shadow", role: "demo.chat" }), out("f", { sf: "shadow", s: 1, ops: [
        ["add", "main", "shadow", null, { id: "main", k: "col", c: rows }],
        ["add", "dock", "shadow", null, { id: "dock", k: "col", c: [tool] }],
      ] })];
      await evaluate(`window.drawRecording(${JSON.stringify(records)}, null, ${dark}, true)`);
      await send("Input.dispatchMouseEvent", { type: "mouseWheel", x: width / 2, y: 60, deltaX: 0, deltaY: -400 });
      const { points, scrolls, withinDock, noSideScroll, behindDock } = await evaluate(`(async () => {
        await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
        const card = ${card}, dock = card.parentElement, box = card.getBoundingClientRect();
        const text = card.querySelector('.cb-tool-ask-text'); text.scrollTop = 64;
        const x = Math.floor(box.left + box.right), y = Math.floor(box.top + box.bottom);
        return { points: [[x, Math.floor(2 * box.top) - 1], [Math.floor(2 * box.left) - 1, y],
          [Math.ceil(2 * box.right), y], [x, Math.ceil(2 * box.bottom)]], scrolls: text.scrollTop > 0,
          withinDock: box.top >= dock.getBoundingClientRect().top && box.bottom <= dock.getBoundingClientRect().bottom,
          behindDock: ${shell}.querySelector('.cb-main-fade').getBoundingClientRect().height > box.height,
          noSideScroll: dock.scrollWidth === dock.clientWidth && text.scrollWidth === text.clientWidth };
      })()`);
      const scene = `dock-permission-shadow-${width}-${dark ? "dark" : "light"}-${long ? "long" : "short"}`;
      if (shots) await capture(scene);
      const shadow = await screenshotPixels({ evaluate, send }, points);
      await evaluate(`void (${card}.style.boxShadow = 'none')`);
      const plain = await screenshotPixels({ evaluate, send }, points);
      if (shadow.some((sample, i) => sample >= plain[i])) missingShadows.push(`${scene}: ${shadow} vs ${plain}`);
      assert.ok(behindDock, `${scene}: the conversation fades behind the card`);
      assert.equal(scrolls, long, `${scene}: only the long command scrolls inside the card`);
      assert.ok(withinDock && noSideScroll, `${scene}: the card fits the dock without side scroll`);
    }
  }
  assert.deepEqual(missingShadows, [], "the shadow darkens pixels outside the top, left, right and bottom edges");
  await evaluate(`window.recording.dispose()`);
  console.log("Chromium: all four permission shadows paint while long commands scroll inside the dock card");
}

export async function verifyWelcomeNotice({ corpus, evaluate, send, shots, capture }) {
  if (!corpus) return;
  const records = corpusScene(corpus, "welcome"), frame = records.find(record => record.verb === "f");
  records.find(record => record.verb === "o").body.mode = "inline";
  const welcome = frame.body.ops.find(op => op[1] === "main")[4].c[0];
  welcome.c.find(child => child.p.role === "collab.members").p.text = "@alice  @bob  @carol";
  const dock = frame.body.ops.find(op => op[1] === "dock")[4];
  dock.c.find(child => child.id === "dock.line").c.find(child => child.id === "dock.line.bar").c
    .find(child => child.id === "dock.line.bar.extras").c.find(child => child.id === "dock.line.bar.extras.crew").p.text = "3 members";
  if (!welcome.c.some(child => child.p.role === "collab.logo")) {
    const [logoBlob, , , , brand] = brandRecording();
    records.unshift(logoBlob);
    welcome.c.unshift({ ...brand.body.ops[0][4].c[0], id: `${welcome.id}.logo` });
  }
  const cleared = "Cleared: every member starts a new conversation, after its turn if it is in one. Dropped 0 unfinished tasks; the tasks table keeps them. Tasks in review, finished tasks, branches, worktrees and spend stay. /clear @name clears one member and keeps the stream and the board.";
  const news = text => ({ ...frame, body: { ...frame.body, s: frame.body.s + 1, ops: [
    ["add", `${welcome.id}.news`, welcome.id, null, { id: `${welcome.id}.news`, k: "col", p: { role: "collab.news", gap: "sm" }, c: [
      { id: `${welcome.id}.news.0`, k: "text", p: { spans: [{ t: text, s: "dim" }], chatPart: "notice" } },
    ] }],
  ] } });
  const measure = `(() => {
    const root = document.querySelector('main .tsp-surface').shadowRoot;
    const viewport = root.querySelector('.cb-main-viewport'), main = root.querySelector('.cb-main');
    const welcome = main.querySelector('[data-role="collab.welcome"]'), news = welcome.querySelector('[data-role="collab.news"]');
    const box = node => node.getBoundingClientRect(), center = r => (r.left + r.right) / 2;
    const column = box(main), x = center(column), text = document.createRange();
    if (news) text.selectNodeContents(document.createTreeWalker(news, NodeFilter.SHOW_TEXT).nextNode());
    return { scroll: [document.documentElement, viewport].map(node => node.scrollWidth - node.clientWidth),
      center: [...welcome.children].filter(node => node !== news).map(node => center(box(node)) - x),
      welcome: box(welcome).width, column: column.width,
      news: !news ? null : { offset: center(box(news)) - x, lines: [...text.getClientRects()].map(r => Math.max(column.left - r.left, r.right - column.right)) } };
  })()`;
  await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-reduced-motion", value: "reduce" }] });
  for (const width of [1440, 390]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height: 800, deviceScaleFactor: 1, mobile: false });
    for (const dark of [false, true]) {
      await evaluate(`window.drawRecording(${JSON.stringify(records)}, null, ${dark}, true)`);
      const before = await evaluate(measure);
      assert.ok(before.center.every(delta => Math.abs(delta) <= 1), JSON.stringify(before));
      for (const text of [cleared, `Updated: ${"A".repeat(250)}`]) {
        const after = await evaluate(`window.drawRecording(${JSON.stringify([...records, news(text)])}, null, ${dark}, true).then(() => ${measure})`);
        const label = `welcome-${text === cleared ? "cleared" : "long-word"}-${width}-${dark ? "dark" : "light"}`;
        if (shots) await capture(label);
        assert.deepEqual(after.scroll, [0, 0], `${label}: ${JSON.stringify(after)}`);
        assert.ok(after.center.every((delta, i) => Math.abs(delta) <= 1 && Math.abs(delta - before.center[i]) <= 1), `${label}: ${JSON.stringify(after)}`);
        assert.ok(Math.abs(after.news.offset) <= 1 && after.news.lines.length > 1 && after.news.lines.every(delta => delta <= 1), `${label}: ${JSON.stringify(after)}`);
      }
    }
  }
  await evaluate(`window.recording.dispose()`);
  await send("Emulation.setEmulatedMedia", { features: [] });
  console.log("Chromium: the welcome stays centered without horizontal overflow after /clear or a long notice");
}

export async function verifyReaderLayout({ corpus, evaluate, send, shots, capture }) {
  await verifyPanelStreams(evaluate);
  await verifyMemberHeader(evaluate);
  await verifyCodeFence({ evaluate, send, shots, capture });
  await verifyStreamRhythm({ evaluate, send, shots, capture });
  await verifyBubbleFills({ evaluate, send, shots, capture });
  await verifyMessageAvatars({ evaluate, send, shots, capture });
  await verifyToolPreview({ evaluate, send, shots, capture });
  await verifyWorkDisclosure({ evaluate, send });
  await verifyApprovalCard({ evaluate, send, shots, capture });
  await verifyApprovalBubble({ corpus, evaluate, send, shots, capture });
  await verifyDecisionDockGap({ corpus, evaluate, send, shots, capture });
  await verifyDecisionPermission({ corpus, evaluate, send, shots, capture });
  await verifyReviewFooter({ corpus, evaluate, send, shots, capture });
  await verifyDockPermissionCommand({ evaluate, send, shots, capture });
  await verifyDockPermissionInsets({ evaluate, send, shots, capture });
  await verifyDockPermissionShadow({ evaluate, send, shots, capture });
  for (const width of [360, 768, 1100, 1920]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height: 440, deviceScaleFactor: 1, mobile: false });
    const reader = await evaluate(`(async () => {
      const region = (id, c) => ['add', id, 'reader', null, { id, k: 'col', c }];
      const text = (id, value) => ({ id, k: 'text', p: { text: value } });
      const records = [
        { dir: 'out', verb: 'o', body: { id: 'reader', role: 'demo.chat' } },
        { dir: 'out', verb: 'f', body: { sf: 'reader', s: 1, ops: [
          region('main', [text('prose', 'A message'), text('second', 'Another message'),
            { id: 'reply', k: 'message', p: { author: '@maple', variant: 'bubble', side: 'start', avatar: 'reply.avatar' }, c: [
              { id: 'reply.body', k: 'md', p: { text: 'Palet ayrı görevde bitiyor.' } },
              { id: 'reply.avatar', k: 'avatar', p: { text: 'maple' } },
            ] },
            { id: 'source', k: 'code', p: { text: 'fn main() {}' } }]),
          region('dock', [
            { id: 'permission', k: 'tool', p: { title: 'Run', status: 'ask', ask: { text: 'A long permission\\n'.repeat(80), always: 'Always allow, every member' } } },
            { id: 'composer', k: 'col', p: { role: 'collab.view.editor' }, c: [
              { id: 'entry', k: 'editor', p: { text: 'A long draft\\n'.repeat(40), maxLines: 8 } }, text('bar', 'Status bar')] },
          ]),
        ] } },
      ];
      const host = document.querySelector('main');
      host.style.height = '100vh'; host.style.width = '${width}px';
      await window.drawRecording(records, null, false, true);
      const root = host.querySelector('.tsp-surface').shadowRoot;
      const item = s => root.querySelector(s);
      const rect = s => item(s).getBoundingClientRect();
      const font = s => getComputedStyle(item(s)).fontFamily;
      const main = rect('.cb-main'), editor = rect('[data-id="entry"]'), bar = rect('[data-id="bar"]');
      const dock = rect('.cb-dock'), summary = item('.cb-tool-ask-text');
      const ask = getComputedStyle(item('.cb-tool-ask.card'));
      const body = rect('.cb-tool-ask.card'), foot = rect('.cb-tool-ask-foot'), summaryBox = summary.getBoundingClientRect();
      const buttons = [...root.querySelectorAll('.cb-tool-ask-btn')];
      const [deny, always, allow] = buttons.map(el => el.getBoundingClientRect());
      const denyText = buttons[0].querySelector('.cb-btn-label').getBoundingClientRect();
      const paints = [];
      for (const dark of [false, true]) {
        item('.cb-surface').dataset.theme = dark ? 'dark' : 'light';
        // Let the button's fill reach the new theme before measuring text against it.
        await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
        await Promise.all(buttons.flatMap(button => button.getAnimations().map(a => a.finished)));
        const frame = getComputedStyle(item('.cb-tool.ask-card'));
        const [quiet, secondary] = buttons;
        paints.push({ fill: frame.backgroundColor, edgeWidth: frame.borderWidth, shadow: frame.boxShadow, rule: ask.borderTopWidth,
          quiet: getComputedStyle(quiet).backgroundColor, secondary: getComputedStyle(secondary).backgroundColor,
          contrast: (${visibleContrast})(root) });
      }
      item('.cb-surface').dataset.theme = 'light';
      const lines = document.createRange();
      const reply = item('[data-id="reply.body"] p');
      const textNodes = document.createTreeWalker(reply, NodeFilter.SHOW_TEXT);
      const rows = new Set();
      while (textNodes.nextNode()) {
        lines.selectNodeContents(textNodes.currentNode);
        for (const box of lines.getClientRects()) rows.add(Math.round(box.top));
      }
      return { width: main.width, aligned: Math.abs(main.left + main.right - editor.left - editor.right) <= 2,
        gap: getComputedStyle(item('.cb-main')).rowGap,
        bubbleLines: rows.size, bubbleWidth: reply.getBoundingClientRect().width,
        askPadding: ask.padding, askGap: Math.round(allow.left - always.right), paints,
        commandGap: foot.top - summaryBox.bottom, footerInset: body.bottom - foot.bottom,
        denyOffset: denyText.left - summaryBox.left, rightOffset: foot.right - allow.right,
        buttonsFit: deny.right <= always.left && always.right <= allow.left && buttons.every(el => el.scrollWidth <= el.clientWidth),
        barBottom: bar.bottom <= dock.bottom, bottomGap: rect('.cb-surface').bottom - rect('[data-composer-part="composer"]').bottom,
        editor: editor.height, scroll: summary.scrollHeight > summary.clientHeight && summary.clientHeight > 0,
        allow: allow.height > 0 && allow.bottom < editor.top,
        spill: item('.cb-main-viewport').scrollWidth > item('.cb-main-viewport').clientWidth,
        prose: font('[data-id="prose"]'), input: font('[data-id="entry"]'), code: font('[data-id="source"]') };
    })()`);
    assert.equal(reader.gap, "20px");
    assert.ok(width >= 1100 ? reader.width === 880 : reader.width < width);
    assert.ok(reader.aligned && reader.editor > 0 && reader.barBottom && reader.scroll && reader.allow && !reader.spill, JSON.stringify(reader));
    assert.equal(reader.bottomGap, 10, "short window keeps room for the permission and draft");
    assert.equal(reader.askPadding, "10px 16px 12px", `dock permission inset at ${width}px`);
    assert.equal(reader.askGap, 8, `permission button gap at ${width}px`);
    assert.ok(reader.commandGap >= 10 && reader.footerInset >= 10, `permission body and actions have space at ${width}px: ${JSON.stringify(reader)}`);
    assert.ok(Math.abs(reader.denyOffset) <= 0.5 && Math.abs(reader.rightOffset) <= 0.5 && reader.buttonsFit, `three permission actions fit and align at ${width}px: ${JSON.stringify(reader)}`);
    for (const paint of reader.paints) {
      assert.equal(paint.edgeWidth, "0px", `the dock's permission has no outline at ${width}px`);
      assert.match(paint.fill, /^rgb\(/, `the dock's permission is opaque, so the stream behind it does not show: ${paint.fill}`);
      assert.notEqual(paint.shadow, "none", `the dock's permission keeps its shadow at ${width}px`);
      assert.equal(paint.rule, "1px", `a thin line runs under the permission's head at ${width}px`);
      assert.equal(paint.quiet, "rgba(0, 0, 0, 0)", "Deny remains quiet");
      assert.notEqual(paint.secondary, paint.quiet, "Always keeps the plain button fill, as in Tern");
      assert.ok(paint.contrast.checked >= 8, "permission text and controls are visible");
      assert.deepEqual(paint.contrast.low, [], "permission text meets 4.5:1 contrast");
    }
    assert.notEqual(reader.paints[0].fill, reader.paints[1].fill, "permission fill follows the theme");
    assert.equal(reader.bubbleLines, 1, `the short reply fits at ${width}px: ${JSON.stringify(reader)}`);
    if (shots && (width === 360 || width === 1100)) {
      await capture(`composer-permission-${width}-light`);
      await evaluate(`(() => { document.querySelector('.tsp-surface').shadowRoot.querySelector('.cb-surface').dataset.theme = 'dark'; })()`);
      await capture(`composer-permission-${width}-dark`);
    }
    assert.equal(reader.prose, reader.input);
    assert.match(reader.prose, /system-ui/);
    assert.match(reader.code, /monospace/);
  }
  await evaluate(`window.recording.dispose(); document.querySelector('main').style.width = document.querySelector('main').style.height = ''`);
  await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
  console.log("Chromium: Reader alignment, fixed composer, permission scrolling and typography passed at four widths");

  // A full dock as collab draws it (fixtures/dock.jsonl): four checks, the status row with a long task, eleven
  // members and a suggestion, with the tray at its start, scrolled into the middle and at its end. The checks
  // stand at 51.7s, 1m 20s, 10m 20s and 12h 05m. The composer views a member and goes back at the same width:
  // the Main column narrows the strip, and the cards fit it again.
  const ages = { c2066: 51_700, c2080: 80_000, c2083: 620_000, c2075: 43_500_000 };
  const aged = node => {
    if (!node || typeof node !== "object") return;
    const check = /^dock\.checks\.(c\d+)\.time$/.exec(node.id ?? "");
    if (check) node.p.stopped = ages[check[1]];
    const member = /^dock\.tray\.(maple|oak1|moss)\.head\.time$/.exec(node.id ?? "");
    if (member) node.p.stopped = { maple: 59_900, oak1: 85_000, moss: 3_723_000 }[member[1]];
    if (node.id === "dock.tray.maple.meta.stats") Object.assign(node.p, { value: 1, label: "100%" });
    if (node.id === "dock.tray.maple.meta.runs.0") node.p.text = "TyPQ gypq çığ";
    Object.values(node).forEach(aged);
  };
  const dockRecords = readJsonl(new URL("../fixtures/dock.jsonl", import.meta.url))
    .filter(record => record.verb !== "x");
  const rest = structuredClone(dockRecords);
  const restDock = rest.find(record => record.verb === "f").body.ops.find(op => op[1] === "dock")[4];
  restDock.c = restDock.c.filter(node => node.id === "dock.line");
  await send("Emulation.setDeviceMetricsOverride", { width: 1440, height: 700, deviceScaleFactor: 2, mobile: false });
  for (const dark of [false, true]) {
    await evaluate(`window.drawRecording(${JSON.stringify(rest)}, null, ${dark}, true)`);
    const scene = `composer-shadow-rest-${dark ? "dark" : "light"}`;
    if (shots) await capture(scene);
    await verifyComposerShadowPixels({ evaluate, send }, scene, dark);
  }
  await verifyFoldedTray({ evaluate, send, capture, shots }, dockRecords);
  const clockRecords = structuredClone(dockRecords);
  dockRecords.forEach(aged);
  await verifyRunningCheckEdge({ evaluate, send, shots, capture }, dockRecords);
  dockRecords.find(record => record.verb === "f").body.ops.push(["focus", "dock.line.ed"]);
  const suggestionRecords = structuredClone(dockRecords);
  const dockNode = suggestionRecords.flatMap(record => record.body?.ops ?? []).find(op => op[4]?.id === "dock")[4];
  const suggestion = { id: "dock.suggestion", k: "col", p: { align: "center" }, c: [
    { id: "dock.suggestion.chips", k: "suggestions", p: { items: [
      { id: "first", text: "Check the last change" },
      { id: "second", text: "Compare the layout at a narrow width and check that no suggestion runs into the member cards" },
    ] } },
  ] };
  const project = { id: "dock.project", k: "col", c: [
    { id: "dock.project.close", k: "button", p: { text: "Close project check" } },
  ] };
  const queue = { id: "dock.queue", k: "col", p: { role: "collab.view.queue" }, c: [
    { id: "dock.queue.item", k: "row", p: { role: "collab.view.queue.item", gap: "sm" }, c: [
      { id: "dock.queue.icon", k: "icon", p: { name: "corner-down-right" } },
      { id: "dock.queue.text", k: "text", p: { text: "A long queued message waiting on two busy members. ".repeat(10) } },
      { id: "dock.queue.count", k: "text", p: { role: "collab.view.queue.count", text: "waits for @lark @moss" } },
      { id: "dock.queue.steer", k: "button", p: { icon: "send", variant: "quiet", size: "sm", title: "Steer" } },
    ] },
  ] };
  dockNode.c.splice(dockNode.c.findIndex(node => node.p?.role === ternRole("editor")), 0, suggestion, project);
  const composerFocus = `(() => {
    const root = document.querySelector('.tsp-surface').shadowRoot;
    const composer = root.querySelector('[data-composer-part="composer"]');
    return [root.activeElement?.matches('textarea.cb-ime'), getComputedStyle(composer).outlineStyle];
  })()`;
  const viewing = (s, on) => JSON.stringify({ dir: "out", verb: "f", body: { sf: "s1", s, ops: [on
    ? ["add", "dock.focus", "dock.line", null, { id: "dock.focus", k: "row", p: { role: "collab.view.composer.focus" }, c: [
      { id: "dock.focus.agent", k: "text", p: { role: "collab.view.composer.agent", text: "@lark" } },
      { id: "dock.focus.exit", k: "text", p: { role: "collab.view.composer.exit", text: "Back" } }] }]
    : ["del", "dock.focus"]] } });
  for (const width of [360, 768, 1100, 1920]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
    await evaluate(`window.drawRecording(${JSON.stringify(dockRecords)}, null, false, true)`);
    if (width === 1100) {
      const point = await evaluate(`(() => {
        const root = document.querySelector('.tsp-surface').shadowRoot;
        const editor = root.querySelector('.cb-editor').getBoundingClientRect();
        return { x: editor.left + editor.width / 2, y: editor.top + editor.height / 2 };
      })()`);
      const click = async () => {
        for (const type of ["mousePressed", "mouseReleased"])
          await send("Input.dispatchMouseEvent", { ...point, type, button: "left", clickCount: 1 });
        await evaluate(`new Promise(r => requestAnimationFrame(r))`);
      };
      await click();
      assert.deepEqual(await evaluate(composerFocus), [true, "none"], "mouse focus shows only the caret");
      for (const type of ["keyDown", "keyUp"])
        await send("Input.dispatchKeyEvent", { type, key: "Tab", code: "Tab", windowsVirtualKeyCode: 9 });
      assert.deepEqual(await evaluate(composerFocus), [true, "solid"], "Tab shows a focus ring on the active composer");
      await click();
      assert.deepEqual(await evaluate(composerFocus), [true, "none"], "a click removes the keyboard ring");
    }
    for (const [s, member] of [[1, false], [2, true], [3, false]]) {
      // The viewing header stays hidden, so only the Main column changes the strip's width: the dock keeps its size.
      if (s > 1) await evaluate(`(() => {
        const root = document.querySelector('.tsp-surface').shadowRoot;
        if (!root.querySelector('#dock-header-hidden')) root.append(Object.assign(document.createElement('style'),
          { id: 'dock-header-hidden', textContent: '[data-id="dock.focus"] { display: none }' }));
        window.recording.accept(${viewing(s, member)});
      })()`);
      for (const at of ["end", "middle", "start"]) await dockAt(width, member, at);
      if (shots && member) await capture(`dock-${width}-member`);
    }
    const largeLabel = await evaluate(`(() => {
      const root = document.querySelector('.tsp-surface').shadowRoot;
      const pill = root.querySelector('[data-role="collab.view.hud.todo"] .cb-ck-pill');
      const before = pill.getBoundingClientRect().height;
      const style = getComputedStyle(pill);
      const detail = [style.fontSize, style.lineHeight];
      pill.style.setProperty('--theme-detail-line', '40px');
      const box = pill.getBoundingClientRect();
      const whole = [...pill.querySelectorAll('.t, .n')].every(el => {
        const text = el.getBoundingClientRect();
        return text.height >= 40 && text.top >= box.top && text.bottom <= box.bottom;
      });
      const fits = whole && pill.querySelector('.n').scrollWidth <= pill.querySelector('.n').clientWidth;
      pill.style.removeProperty('--theme-detail-line');
      return { detail, grows: box.height > before, fits };
    })()`);
    assert.deepEqual(largeLabel, { detail: ["13px", "18px"], grows: true, fits: true }, `task label grows with text at ${width}px`);
    const trayText = await evaluate(`(async () => {
      const host = document.querySelector('.tsp-surface');
      const root = host.shadowRoot;
      const label = root.querySelector('[data-id="dock.tray.maple.meta.runs.0"]');
      const card = label.closest('.cb-tray-card');
      const range = document.createRange();
      range.selectNodeContents(label);
      const measure = () => {
        const limit = card.getBoundingClientRect().bottom;
        return { glyphs: limit - range.getBoundingClientRect().bottom, row: limit - label.getBoundingClientRect().bottom,
          overflow: document.documentElement.scrollWidth - innerWidth };
      };
      const normal = measure();
      host.style.setProperty('--tsp-sans', 'DejaVu Sans Mono, monospace');
      await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
      const wide = measure();
      host.style.removeProperty('--tsp-sans');
      return { normal, wide };
    })()`);
    for (const [font, { glyphs, row, overflow }] of Object.entries(trayText)) {
      assert.ok(glyphs >= 2 && row >= 2 && overflow === 0, `${width}px ${font}: keep the card's last row inside the card (${glyphs}, ${row}, ${overflow})`);
    }
    if (shots) {
      await capture(`dock-${width}`);
      await evaluate(`window.drawRecording(${JSON.stringify(dockRecords)}, null, true, true)`);
      await capture(`dock-${width}-dark`);
    }
    // The open task list stands in the window, above its label.
    const openList = () => evaluate(`(async () => {
      const root = document.querySelector('.tsp-surface').shadowRoot;
      const pill = root.querySelector('[data-role="collab.view.hud.todo"] .cb-ck-pill');
      pill.click();
      await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
      const card = root.querySelector('.cb-ck-pop');
      const pop = card.getBoundingClientRect(), label = pill.getBoundingClientRect();
      const max = () => parseFloat(getComputedStyle(card).maxHeight);
      // The theme caps the list at 420px; a taller composer can leave less room above the label.
      const capped = max() === Math.min(420, parseFloat(card.style.getPropertyValue('--ck-room')));
      card.style.setProperty('--theme-task-list-height', '40px');
      const themed = max() === 40;
      card.style.setProperty('--theme-task-list-height', '10000px');
      const placed = max() === parseFloat(card.style.getPropertyValue('--ck-room')) && max() < 700;
      card.style.removeProperty('--theme-task-list-height');
      // The painted line does not add a layout border to the card.
      const probe = card.appendChild(document.createElement('i'));
      probe.style.boxShadow = 'var(--theme-light-card-shadow)';
      probe.style.borderRadius = 'var(--theme-radius-card)';
      const style = getComputedStyle(card), want = getComputedStyle(probe);
      const edge = style.borderTopWidth === '0px' && style.boxShadow === want.boxShadow && style.borderRadius === want.borderRadius;
      probe.remove();
      return { inside: pop.left >= 0 && pop.right <= innerWidth && pop.top >= 0, above: pop.bottom <= label.top,
        capped, themed, placed, edge };
    })()`);
    assert.deepEqual(await openList(), { inside: true, above: true, capped: true, themed: true, placed: true, edge: true }, `task list at ${width}px`);
    if (shots) {
      await capture(`dock-${width}-open-dark`);
      await evaluate(`window.drawRecording(${JSON.stringify(dockRecords)}, null, false, true)`);
      await openList();
      await capture(`dock-${width}-open`);
    }
  }
  const dockSurfaces = () => evaluate(`(() => {
    const root = document.querySelector('.tsp-surface').shadowRoot;
    const dock = root.querySelector('.cb-dock');
    const probe = dock.appendChild(document.createElement('i'));
    probe.style.boxShadow = 'var(--theme-raised-surface-shadow)';
    probe.style.color = 'color-mix(in srgb, var(--theme-border), var(--theme-page))';
    const trayShadow = getComputedStyle(probe).boxShadow;
    const edge = getComputedStyle(probe).color;
    probe.style.boxShadow = 'var(--theme-raised-surface-depth)';
    const depth = getComputedStyle(probe).boxShadow;
    probe.remove();
    const surface = selector => {
      const style = getComputedStyle(dock.querySelector(selector));
      return { border: style.borderTopColor, width: style.borderTopWidth, shadow: style.boxShadow };
    };
    return { trayShadow, edge, depth, tray: surface('.cb-tray:not(.tier-dots)'),
      composer: surface('[data-composer-part="composer"]') };
  })()`);
  for (const dark of [false, true]) {
    await evaluate(`window.drawRecording(${JSON.stringify(dockRecords)}, null, ${dark}, true)`);
    const { trayShadow, edge, depth, tray, composer } = await dockSurfaces();
    assert.ok(trayShadow !== "none" && depth !== "none" && trayShadow !== depth);
    assert.deepEqual(tray, { border: "rgba(0, 0, 0, 0)", width: "1px", shadow: trayShadow },
      "the open tray draws its edge and depth together as a shadow");
    assert.deepEqual([composer.border, composer.width], [edge, "1px"], "the composer keeps its faint border");
    const colors = await evaluate(`(async () => {
      const extras = 'dock.line.bar.extras';
      window.recording.accept({ dir: 'out', verb: 'f', body: { sf: 's1', s: 2, ops: [
        ['set', extras + '.unread', { text: [{ t: 'messages · 1 new', s: 'warning' }], tone: 'warning' }],
        ['add', extras + '.restart', extras, null, { id: extras + '.restart', k: 'seg',
          p: { text: 'Code is newer', icon: 'repeat', tone: 'success', side: 'right' } }],
        ['set', 'dock.tray.maple', { status: 'failed' }],
        ['add', 'dock.tray.maple.why', 'dock.tray.maple', null, { id: 'dock.tray.maple.why', k: 'text',
          p: { text: 'The check was interrupted', role: 'collab.view.tray.why', tone: 'danger' } }],
      ] } });
      await new Promise(r => requestAnimationFrame(r));
      const root = document.querySelector('.tsp-surface').shadowRoot;
      const color = (suffix, part) => getComputedStyle(root.querySelector('[data-id="' + extras + suffix + '"] ' + part)).color;
      const gray = color('.crew', '.cb-seg-t');
      const failed = root.querySelector('[data-id="dock.tray.maple"]');
      const ink = selector => getComputedStyle(failed.querySelector(selector)).color;
      const mark = getComputedStyle(failed.querySelector('.cb-fg'));
      return { neutral: ['.cb-seg-t', '.cb-seg-ic'].every(part => color('.restart', part) === gray),
        semantic: color('.unread', '.cb-seg-ic') === gray && color('.unread', '.cb-run') !== gray,
        failedText: ['.cb-tray-word', '[data-role="collab.view.tray.why"]'].every(part => ink(part) === gray),
        failedMark: parseFloat(mark.borderBottomWidth) > 0 && mark.borderBottomColor !== gray && mark.borderBottomColor !== 'rgba(0, 0, 0, 0)' };
    })()`);
    assert.deepEqual(colors, { neutral: true, semantic: true, failedText: true, failedMark: true }, `composer and tray in ${dark ? "dark" : "light"} mode`);
  }
  await send("Emulation.setDeviceMetricsOverride", { width: 1100, height: 700, deviceScaleFactor: 1, mobile: false });
  for (const dark of [false, true]) {
    await evaluate(`window.drawRecording(${JSON.stringify(dockRecords)}, null, ${dark}, true)`);
    const point = await evaluate(`(() => {
      const root = document.querySelector('.tsp-surface').shadowRoot;
      const b = root.querySelector('.cb-tray-card').getBoundingClientRect();
      return { x: b.left + b.width / 2, y: b.top + b.height / 2 };
    })()`);
    if (shots) await capture(`tray-start-${dark ? "dark" : "light"}`);
    for (const type of ["mousePressed", "mouseReleased"])
      await send("Input.dispatchMouseEvent", { ...point, type, button: "left", clickCount: 1 });
    const selected = await evaluate(`(() => {
      const root = document.querySelector('.tsp-surface').shadowRoot;
      const card = root.querySelector('.cb-tray-card[aria-selected="true"]');
      const meter = card?.querySelector('.cb-mt-lbl');
      return { card: card?.dataset.id, fill: card && getComputedStyle(card).backgroundColor,
        meter: meter?.textContent, inset: meter && Math.round(card.getBoundingClientRect().right - meter.getBoundingClientRect().right) };
    })()`);
    assert.equal(selected.card, "dock.tray.maple");
    assert.notEqual(selected.fill, "rgba(0, 0, 0, 0)");
    assert.deepEqual([selected.meter, selected.inset], ["100%", 12], "the whole label sits 12 px inside the separator");
    if (shots) await capture(`tray-selected-${dark ? "dark" : "light"}`);
  }
  const scrollbars = () => evaluate(`(() => {
    const root = document.querySelector('.tsp-surface').shadowRoot;
    const surface = root.querySelector('.cb-surface');
    const view = root.querySelector('.cb-main-viewport');
    const probe = surface.appendChild(document.createElement('i'));
    probe.style.color = 'var(--theme-scroll-thumb)';
    const thumb = getComputedStyle(probe).color;
    probe.remove();
    const all = [surface, ...surface.querySelectorAll('*')].filter(el => el !== view && !el.classList.contains('cb-main-fade'));
    return {
      color: getComputedStyle(surface).scrollbarColor, thumb,
      inherited: all.every(el => getComputedStyle(el).scrollbarColor === getComputedStyle(surface).scrollbarColor),
      wide: all.filter(el => !['thin', 'none'].includes(getComputedStyle(el).scrollbarWidth)).map(el => el.className),
      gutter: getComputedStyle(view).scrollbarGutter,
      width: getComputedStyle(view, '::-webkit-scrollbar').width,
      trackEnd: parseFloat(getComputedStyle(view, '::-webkit-scrollbar-track').marginBottom),
      overlap: parseFloat(getComputedStyle(view).scrollPaddingBottom),
    };
  })()`);
  await evaluate(`window.drawRecording(${JSON.stringify(dockRecords)}, null, false, true)`);
  const light = await scrollbars();
  await evaluate(`(() => { document.querySelector('.tsp-surface').shadowRoot.querySelector('.cb-surface').dataset.theme = 'dark'; })()`);
  const dark = await scrollbars();
  for (const bars of [light, dark]) {
    assert.ok(bars.color === `${bars.thumb} rgba(0, 0, 0, 0)` && bars.inherited && !bars.wide.length &&
      bars.gutter === "stable both-edges" && bars.width === "10px" && bars.trackEnd === bars.overlap && bars.overlap > 0,
    `themed thin scrollbars stop above the dock: ${JSON.stringify(bars)}`);
  }
  assert.notEqual(light.thumb, dark.thumb, "the scrollbar thumb follows a theme change at once");
  await send("Emulation.setEmulatedMedia", { features: [{ name: "forced-colors", value: "active" }] });
  const forced = await scrollbars();
  const { tray: forcedTray, composer: forcedComposer } = await dockSurfaces();
  await send("Emulation.setEmulatedMedia", { features: [] });
  assert.equal(forced.color, "auto", `forced colors keep the browser's scrollbar: ${JSON.stringify(forced)}`);
  for (const [name, surface] of [["tray", forcedTray], ["composer", forcedComposer]]) {
    assert.ok(surface.shadow === "none" && surface.width === "1px" && surface.border !== "rgba(0, 0, 0, 0)",
      `the ${name} keeps a visible edge in forced colors: ${JSON.stringify(surface)}`);
  }
  console.log("Chromium: thin themed scrollbars with a clear track in light and dark, browser bars under forced colors");
  const insetRecords = structuredClone(suggestionRecords);
  const insetDock = insetRecords.flatMap(record => record.body?.ops ?? []).find(op => op[4]?.id === "dock")[4];
  insetDock.c.splice(insetDock.c.findIndex(node => node.p?.role === ternRole("editor")), 0, queue);
  const insetResults = [];
  for (const width of [360, 1100]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
    for (const dark of [false, true]) {
      await evaluate(`window.drawRecording(${JSON.stringify(insetRecords)}, null, ${dark}, true)`);
      const { x, y } = await evaluate(`(() => {
        const pill = document.querySelector('.tsp-surface').shadowRoot.querySelector('.cb-ck-pill').getBoundingClientRect();
        return { x: (pill.left + pill.right) / 2, y: (pill.top + pill.bottom) / 2 };
      })()`);
      await send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
      const insets = await evaluate(`(async () => {
        await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
        const root = document.querySelector('.tsp-surface').shadowRoot;
        const get = s => root.querySelector(s), box = el => el.getBoundingClientRect();
        const pill = get('.cb-ck-pill'), fill = box(pill), tray = box(get('.cb-tray'));
        const orbit = get('[data-role="collab.view.working"]').firstElementChild;
        const queue = get('[data-role="collab.view.queue.item"]');
        const suggestions = get('.cb-suggestions');
        const chips = [...suggestions.querySelectorAll('button')];
        const left = box(pill.firstElementChild).left - fill.left;
        const right = fill.right - box(pill.lastElementChild).right;
        const queueBox = box(queue);
        const edges = [box(orbit).left - tray.left, box(queue.firstElementChild).left - queueBox.left,
          queueBox.right - box(queue.lastElementChild).right, right,
          ...[...root.querySelectorAll('[data-role="collab.view.hud.progress"]')].map(row => tray.right - box(row.lastElementChild).right),
          ...chips.flatMap(chip => [getComputedStyle(chip).paddingLeft, getComputedStyle(chip).paddingRight].map(parseFloat))];
        const dock = get('.cb-dock');
        return { left, right, edges, hover: pill.matches(':hover') && getComputedStyle(pill).backgroundColor !== 'rgba(0, 0, 0, 0)',
          outer: [fill.right - tray.right, box(suggestions).left - tray.left, box(suggestions).right - tray.right,
            queueBox.left - tray.left, box(queue.parentElement).right - tray.right],
          spill: dock.scrollWidth - dock.clientWidth };
      })()`);
      const name = `dock-insets-${width}-${dark ? "dark" : "light"}`;
      if (shots) await capture(name);
      insetResults.push([name, insets]);
    }
  }
  for (const [name, { left, edges, hover, outer, spill }] of insetResults)
    assert.ok(left > 0 && edges.every(edge => Math.abs(edge - left) <= 1) && hover &&
      outer.every(edge => Math.abs(edge) <= 1) && spill === 0, `${name}: ${JSON.stringify(insetResults)}`);
  console.log(`Chromium: dock rows keep a shared ${insetResults[0][1].left}px inset with the task label hovered`);
  await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: 2, y: 100 });
  for (const width of [360, 900, 1440]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
    await evaluate(`window.drawRecording(${JSON.stringify(suggestionRecords)}, null, false, true)`);
    await dockInteractions(width);
  }
  async function dockInteractions(width) {
    const script = body => evaluate(`(async () => {
      const root = document.querySelector('.tsp-surface').shadowRoot;
      const frame = () => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
      const get = id => root.querySelector('[data-id="' + id + '"]');
      const box = el => el.getBoundingClientRect();
      const chips = () => [...get('dock.suggestion.chips').querySelectorAll('button')];
      const settleDots = async () => {
        const tray = get('dock.tray');
        for (let i = 0; i < 40 && !tray.matches('.tier-dots'); i++) await new Promise(r => setTimeout(r, 50));
        await frame();
        await Promise.allSettled(tray.getAnimations().map(animation => animation.finished));
        await frame();
      };
      ${body}
    })()`);
    const focus = () => script(`return root.activeElement.closest('[data-item], [data-id]')?.getAttribute('data-item') ?? root.activeElement.dataset.id;`);
    const key = async (key, code) => {
      for (const type of ["keyDown", "keyUp"]) await send("Input.dispatchKeyEvent", { type, key, code: key, windowsVirtualKeyCode: code });
    };
    for (const [s, member] of [[1, false], [2, true], [3, false]]) {
      if (s > 1) await script(`window.recording.accept(${viewing(s, member)}); await frame();`);
      const layout = await script(`
        const tray = box(get('dock.tray')), check = box(get('dock.project')), [a, b] = chips().map(box);
        const orbit = box(root.querySelector('[data-role="collab.view.working"]').firstElementChild);
        const pill = root.querySelector('.cb-ck-pill'), count = box(pill.lastElementChild);
        const inset = box(pill.firstElementChild).left - box(pill).left;
        const edges = [a.left - tray.left, orbit.left - tray.left - inset, count.right - tray.right + inset,
          ...[...root.querySelectorAll('[data-role="collab.view.hud.progress"]')].map(row => box(row.lastElementChild).right - tray.right + inset)];
        return { clear: Math.max(a.bottom, b.bottom) <= check.top && check.bottom <= tray.top,
          aligned: edges.every(offset => Math.abs(offset) <= 2), stacked: a.bottom <= b.top, height: a.height };`);
      assert.ok(layout.clear && layout.aligned && layout.height === 28 && (width !== 360 || layout.stacked),
        `${width}px: suggestion and project layout ${member ? "in the member view" : "in the main view"} (${JSON.stringify(layout)})`);
    }
    await script(`chips()[0].focus(); window.recordingSent.length = 0;`);
    await key("Tab", 9);
    assert.equal(await focus(), "second", `${width}px: Tab reaches the second suggestion`);
    await key("Enter", 13);
    await key("Tab", 9);
    assert.equal(await focus(), "dock.project.close", `${width}px: Tab reaches the project check before the tray`);
    const point = await script(`const b = box(chips()[0]); return { x: b.right - 2, y: b.bottom - 2 };`);
    for (const type of ["mousePressed", "mouseReleased"])
      await send("Input.dispatchMouseEvent", { ...point, type, button: "left", clickCount: 1 });
    assert.deepEqual(await evaluate(`window.recordingSent.map(m => m.body).filter(m => m?.ev === 'activate').map(m => [m.id, m.item])`),
      [["dock.suggestion.chips", "second"], ["dock.suggestion.chips", "first"]], `${width}px: keyboard and the chip's edge both activate`);
    const frame = (s, ops) => `window.recording.accept(${JSON.stringify({ dir: "out", verb: "f", body: { sf: "s1", s, ops } })});`;
    const transcript = { id: "main.lines", k: "code", p: { text: Array.from({ length: 90 }, (_, i) => `Line ${i + 1}`).join("\n") } };
    await script(`
      ${frame(4, [["add", transcript.id, "main", null, transcript], ["set", "dock.line.ed", { text: "Unsent draft", cursor: 6 }], ["focus", "dock.line.ed"]])}
      await frame();`);
    await send("Input.dispatchMouseEvent", { type: "mouseWheel", x: width / 2, y: 190, deltaX: 0, deltaY: -220 });
    const stable = await script(`
      const input = root.querySelector('.cb-ime'), editor = get('dock.line.ed'), tray = get('dock.tray');
      const view = root.querySelector('.cb-main-viewport');
      for (let i = 0; i < 30 && view.hasAttribute('data-following'); i++) await frame();
      const before = () => [box(get('dock.line')).bottom, view.scrollTop, editor.textContent,
        box(editor.querySelector('.cb-caret')).left, input === root.activeElement, editor === get('dock.line.ed'), tray === get('dock.tray')];
      const initial = before();
      ${frame(5, [["del", suggestion.id]])}
      await frame();
      const removed = before();
      const hidden = !get('dock.suggestion');
      ${frame(6, [["add", suggestion.id, "dock", project.id, suggestion]])}
      await frame();
      return { initial, removed, restored: before(), hidden, shown: !!get('dock.suggestion'), reading: !view.hasAttribute('data-following') };`);
    assert.ok(stable.reading && stable.initial[1] > 0 && stable.initial[2].includes("Unsent draft") && stable.initial.slice(4).every(Boolean),
      `${width}px: begin with a draft and read above the end (${JSON.stringify(stable.initial)})`);
    assert.ok(stable.hidden && stable.shown);
    assert.deepEqual(stable.removed, stable.initial, `${width}px: removing a suggestion keeps the draft, editor and reading position`);
    assert.deepEqual(stable.restored, stable.initial, `${width}px: adding a suggestion keeps the draft, editor and reading position`);
    // Quiet cards fold into dots without changing the order of the rows above them.
    await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: 2, y: 100 });
    await script(`${frame(7, [["set", "dock.tray", { quiet: true }]])} await settleDots();`);
    const dots = await script(`const tray = get('dock.tray'), project = box(get('dock.project'));
      return { tier: tray.className, dots: tray.matches('.tier-dots'), chips: Math.max(...chips().map(chip => box(chip).bottom)),
        project: [project.top, project.bottom], tray: [box(tray).top, box(tray).bottom], composer: box(get('dock.line')).top };`);
    assert.ok(dots.dots && dots.chips <= dots.project[0] && dots.project[1] <= dots.tray[0] && dots.tray[1] <= dots.composer,
      `${width}px: suggestions and the project check clear the dot tray and composer (${JSON.stringify(dots)})`);
    const withoutTray = await script(`${frame(8, [["del", "dock.tray"]])} await frame();
      const project = box(get('dock.project'));
      return chips().every(chip => box(chip).bottom <= project.top) && project.bottom <= box(get('dock.line')).top;`);
    assert.ok(withoutTray, `${width}px: suggestions and the project check clear the composer without member cards`);
  }
  await verifyWorkingClock({ evaluate, send, shots, capture }, clockRecords);
  await verifyCaretRest({ evaluate, send, shots, capture }, dockRecords);

  async function dockAt(width, member, at) {
    const dock = await evaluate(`(async () => {
        const root = document.querySelector('.tsp-surface').shadowRoot;
        const box = el => el.getBoundingClientRect();
        const role = name => root.querySelector('[data-role="' + name + '"]');
        const inside = (outer, inner) => inner.left >= outer.left - 1 && inner.right <= outer.right + 1;
        const strip = root.querySelector('.cb-tray-strip');
        const far = strip.scrollWidth - strip.clientWidth;
        strip.scrollLeft = ${JSON.stringify(at)} === 'start' ? 0 : ${JSON.stringify(at)} === 'end' ? far : far / 2;
        for (let i = 0; i < 3; i++) await new Promise(r => requestAnimationFrame(r));
        await new Promise(r => setTimeout(r, 100));
        const composer = box(root.querySelector('[data-composer-part="composer"]'));
        const editor = box(root.querySelector('.cb-editor'));
        const bar = box(role('collab.view.composer.bar'));
        const tray = root.querySelector('.cb-tray'), trayBox = box(tray);
        const edges = [...root.querySelector('.cb-dock').children].filter(el => box(el).width > 0 && !el.matches('[data-composer-part="composer"]'))
          .map(el => [el.dataset.role, Math.round(box(el).left - trayBox.left), Math.round(box(el).right - trayBox.right)])
          .filter(([, l, r]) => Math.abs(l) > 1 || Math.abs(r) > 1);
        const activity = role('collab.view.hud.activity');
        const row = box(activity);
        const spaced = [...role('collab.view.working').children].map(box);
        const gaps = spaced.slice(1).map((b, i) => Math.round(b.left - spaced[i].right));
        const pill = activity.querySelector('.cb-ck-pill');
        const shown = [activity.querySelector('.cb-elapsed'), role('collab.view.working.label'), pill.querySelector('.n')]
          .every(el => box(el).width > 0 && inside(row, box(el)));
        const checks = [...root.querySelectorAll('[data-role="collab.view.hud.progress"]')];
        const bars = checks.map(check => box(check.children[1]));
        const times = checks.map(check => check.lastElementChild).map(el => el.scrollWidth > el.clientWidth ? 'cut ' + el.textContent : el.textContent);
        const lane = box(strip);
        const fade = parseFloat(getComputedStyle(strip).getPropertyValue('--cb-tray-fade'));
        const cards = [...strip.children].map(card => [card, box(card)]);
        const whole = cards.filter(([, b]) => b.left >= lane.left - 1 && b.right <= lane.right + 1);
        const faded = whole.filter(([, b]) => tray.classList.contains('more-l') && b.left < lane.left + fade - 1
          || tray.classList.contains('more-r') && b.right > lane.right - fade + 1).length;
        const padded = whole.flatMap(([card, b]) => {
          const pad = getComputedStyle(card);
          const room = { left: b.left + parseFloat(pad.paddingLeft), right: b.right - parseFloat(pad.paddingRight) };
          return [...card.querySelectorAll('[data-role^="collab.view.tray."], .cb-mt-lbl')].filter(el => box(el).width > 0 && !inside(room, box(el)))
            .map(el => el.dataset.role ?? el.textContent);
        });
        const segments = [...tray.querySelectorAll('.cb-tray-segs > i')];
        const wrongShade = cards.flatMap(([card, b], i) => {
          const segment = segments[i];
          const out = segment.classList.contains('out');
          const color = getComputedStyle(segment).backgroundColor;
          segment.classList.remove('out');
          const dimmed = color !== getComputedStyle(segment).backgroundColor;
          segment.classList.toggle('out', out);
          return dimmed === (!inside(lane, b) && !segment.matches('.sel, .viewed')) ? [] : [card.dataset.id];
        });
        const time = id => root.querySelector('[data-id="dock.tray.' + id + '.head.time"]').textContent;
        // A card's tone colors its chrome, as in Tern; its untoned texts keep their own color. The muted tone is
        // the grey those texts take anyway.
        const tinted = [...strip.querySelectorAll('.cb-tray-card[data-tone]:not([data-tone="neutral"], [data-tone="muted"])')].flatMap(card => {
          const probe = card.appendChild(document.createElement('i'));
          probe.style.color = 'var(--tc)';
          const tone = getComputedStyle(probe).color;
          probe.remove();
          return [...card.querySelectorAll('.cb-text:not([data-tone])')].filter(text => getComputedStyle(text).color === tone)
            .map(text => card.dataset.tone + ' ' + (text.dataset.role ?? text.textContent));
        });
        // Tern's task label: frameless, at most 320px or half the row, clear of the status at its left; its name
        // is cut, never hidden, and its count stays whole.
        const label = box(pill), look = getComputedStyle(pill), title = pill.querySelector('.t'), count = pill.querySelector('.n');
        const task = { wide: label.width <= Math.min(320, row.width / 2) + 0.5, clear: label.left >= box(role('collab.view.hud.status')).right,
          frame: look.borderTopWidth + ' ' + look.backgroundColor, name: box(title).width > 0, count: count.scrollWidth <= count.clientWidth };
        const caret = root.querySelector('.cb-caret'), hint = root.querySelector('.cb-ed-ph');
        const view = root.querySelector('.cb-main-viewport'), dockEl = root.querySelector('.cb-dock');
        return { edges, gaps: new Set(gaps).size === 1 && gaps[0] > 0, shown, cut: pill.querySelector('.t').title,
          inRow: [...activity.querySelectorAll('[data-role="collab.view.working"] > *, .cb-ck-pill, .cb-ck-pill > *')].every(el => box(el).width === 0 || inside(row, box(el))),
          bars: new Set(bars.map(b => Math.round(b.left) + ':' + Math.round(b.right))).size, whole: whole.length > 0, faded, padded,
          times, memberTimes: ['maple', 'oak1', 'moss'].map(time), wrongShade, tinted, task,
          // each check's time ends where the task label's count ends
          edge: checks.map(check => box(check.lastElementChild).right - box(count).right).filter(d => Math.abs(d) > 1),
          main: ${member} ? box(root.querySelector('.cb-tray-main')).width > 0 && lane.left > box(tray).left + 1
            : getComputedStyle(root.querySelector('.cb-tray-main')).display === 'none' && Math.round(lane.left) === Math.round(box(tray).left) + 1,
          layered: Math.abs(trayBox.left - composer.left - 8) <= 1 && Math.abs(composer.right - trayBox.right - 8) <= 1
            && parseFloat(getComputedStyle(root.querySelector('[data-composer-part="composer"]')).borderTopLeftRadius) > 10
            && trayBox.bottom > composer.top,
          trayOverlap: Math.round(trayBox.bottom - composer.top),
          barGap: Math.round(bar.top - editor.bottom),
          barInset: Math.round(composer.bottom - bar.bottom),
          bottom: Math.round(box(root.querySelector('.cb-surface')).bottom - composer.bottom),
          stop: getComputedStyle(role('collab.view.composer.stop')).borderRadius,
          well: getComputedStyle(root.querySelector('.cb-editor')).backgroundColor, caret: box(caret).right <= box(hint).left,
          spill: view.scrollWidth > view.clientWidth || dockEl.scrollWidth > dockEl.clientWidth || document.documentElement.scrollWidth > innerWidth };
      })()`);
      assert.deepEqual(dock, { edges: [], gaps: true, shown: true, inRow: true,
        cut: "1 · Canlı web sayfasında mesajlardaki görseller yüklenmiyor: sayfa kuralı (CSP) data: adreslerini reddediyor (from #26771)",
        bars: 1, times: ["51.7s", "1m 20s", "10m 20s", "12h 05m"], tinted: [], whole: true, faded: 0, padded: [], main: true, layered: true,
        memberTimes: ["59.9s", "1m", "1h 02m"], wrongShade: [],
        task: { wide: true, clear: true, frame: "0px rgba(0, 0, 0, 0)", name: true, count: true }, edge: [],
        trayOverlap: 8, barGap: 0, barInset: 10,
        bottom: width === 360 ? 16 : 24, stop: "50%",
        well: "rgba(0, 0, 0, 0)", caret: true, spill: false },
        `dock at ${width}px, ${member ? "viewing a member" : "main"}, tray at its ${at}`);
  }
  await evaluate(`window.recording.dispose()`);
  await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
  console.log("Chromium: the composer, inset tray, status and checks fit at four widths; Tab and mouse focus differ");
}

export async function verifyRunningCheckEdge({ evaluate, send, shots, capture }, dockRecords) {
  const results = [];
  for (const [width, height, count, dark, panel] of [
    [1440, 900, 1, false, false], [1440, 900, 1, true, false],
    [1440, 900, 3, false, false], [1440, 900, 3, true, false],
    [1440, 900, 3, true, true], [390, 844, 1, true, false],
  ]) {
    const records = structuredClone(dockRecords);
    const ops = records.find(record => record.verb === "f").body.ops;
    const main = ops.find(op => op[1] === "main")[4];
    const dock = ops.find(op => op[1] === "dock")[4];
    const checks = dock.c.splice(dock.c.findIndex(node => node.id === "dock.checks"), 1)[0];
    const activity = dock.c.find(node => node.id === "dock.activity");
    const working = activity.c.shift();
    checks.c.length = count;
    checks.c.forEach((row, i) => { row.c[2].p.stopped = [51_700, 80_000, 620_000][i]; });
    main.c.push(
      { id: "main.rule", k: "rule", p: { label: "Earlier", time: "09:05", chatPart: "notice" } },
      { id: "main.prompt", k: "message", p: { author: "@robin", side: "end", chatPart: "prompt" }, c: [
        { id: "main.prompt.text", k: "md", p: { text: "Please run the checks." } },
      ] },
      { id: "main.stream-activity", k: "row", p: { role: "collab.view.stream.activity" }, c: [working, checks] },
    );
    if (panel) ops.push(["add", "layer", "s1", null, { id: "layer", k: "col", c: [
      { id: "layer.checks", k: "overlay", p: { head: "Conversation", side: "right" } },
    ] }]);
    await send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
    await evaluate(`window.drawRecording(${JSON.stringify(records)}, null, ${dark}, true)`);
    const geometry = await evaluate(`(async () => {
      await document.fonts.ready;
      await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
      const root = document.querySelector('.tsp-surface').shadowRoot;
      const box = el => el.getBoundingClientRect();
      const get = selector => root.querySelector(selector);
      const bubble = box(get('[data-id="main.prompt"] > .cb-msg-body'));
      const rule = box(get('[data-id="main.rule"]'));
      const composer = box(get('[data-composer-part="composer"]'));
      const rows = [...root.querySelectorAll('[data-role="collab.view.hud.progress"]')];
      const time = rows.map(row => {
        const range = document.createRange();
        range.selectNodeContents(row.lastElementChild);
        return range.getBoundingClientRect().right;
      });
      const bars = rows.map(row => box(row.children[1])).map(bar => [bar.left, bar.right]);
      const clip = { x: Math.floor(bubble.right) - 80, y: Math.floor(bubble.top) - 2, width: 86,
        height: Math.ceil(box(rows.at(-1)).bottom - bubble.top) + 4, scale: 4 };
      return { bubble: bubble.right, rule: rule.right, composer: composer.right, time, bars, clip,
        working: box(get('[data-role="collab.view.working"]').firstElementChild).left,
        message: box(get('[data-id="main.0.t"]')).left,
        clear: box(get('[data-role="collab.view.working"]')).right <= bars[0][0],
        beside: get('.cb-surface').dataset.sheet === 'beside' };
    })()`);
    const name = `running-check-edge-${width}-${count}-${dark ? "dark" : "light"}${panel ? "-panel" : ""}`;
    const { clip, ...edges } = geometry;
    results.push([name, count, panel, edges]);
    if (shots) {
      await capture(name);
      if (width === 1440 && count === 3 && !panel) await capture(`${name}-4x`, clip);
    }
  }
  for (const [name, count, panel, edges] of results) {
    const { bubble, rule, time, bars, clear, beside } = edges;
    assert.ok(time.length === count && time.every(right => Math.abs(right - bubble) <= 0.5) &&
      Math.abs(rule - bubble) <= 0.5 && bars.every(bar => bar.every((edge, i) => Math.abs(edge - bars[0][i]) <= 0.5)) &&
      beside === panel && clear, `${name}: ${JSON.stringify(edges)}`);
    console.log(`Chromium: ${name}: ${JSON.stringify(edges)}`);
  }
}

async function verifyComposerShadowPixels({ evaluate, send }, scene, dark, folded = false) {
  const composer = `document.querySelector('.tsp-surface').shadowRoot.querySelector('[data-composer-part="composer"]')`;
  const { points, grid } = await evaluate(`(() => {
    const el = ${composer};
    const { left, right, top, bottom, width } = el.getBoundingClientRect();
    const scale = devicePixelRatio, x = Math.floor((left + right) / 2 * scale), y = Math.floor((top + bottom) / 2 * scale);
    return { points: [[x, Math.floor(top * scale) - 1], [Math.floor(left * scale) - 1, y],
      [Math.ceil(right * scale), y], [x, Math.ceil(bottom * scale)], [x, Math.floor(bottom * scale) - scale - 1]],
      grid: getComputedStyle(el.parentElement).display === 'grid' && Math.abs(el.parentElement.getBoundingClientRect().width - width) < 1 };
  })()`);
  if (folded) assert.ok(grid, `${scene}: the folded dock is as wide as the composer`);
  const shadow = await screenshotPixels({ evaluate, send }, points);
  await evaluate(`void (${composer}.style.boxShadow = 'none')`);
  const plain = await screenshotPixels({ evaluate, send }, points);
  await evaluate(`${composer}.style.removeProperty('box-shadow')`);
  if (dark) {
    assert.deepEqual(shadow.slice(0, 4), plain.slice(0, 4), `${scene}: dark theme has no exterior shadow`);
    assert.ok(shadow[4] > plain[4], `${scene}: the inner edge catches light (${shadow} vs ${plain})`);
  } else {
    assert.equal(shadow[0], plain[0], `${scene}: no shadow above the composer`);
    assert.ok(shadow.slice(1, 4).every((pixel, i) => plain[i + 1] - pixel > 0 && plain[i + 1] - pixel <= 12),
      `${scene}: a faint shadow paints left, right and below (${shadow} vs ${plain})`);
  }
}

async function verifyFoldedTray({ evaluate, send, capture, shots }, dockRecords) {
  const cases = ['closed', 'open', 'no-pips', 'no-label', 'working'].map(scene => {
    const records = structuredClone(dockRecords);
    const dock = records.flatMap(record => record.body?.ops ?? []).find(op => op[4]?.id === 'dock')[4];
    dock.c = dock.c.filter(node => node.id !== 'dock.checks' && (scene !== 'no-pips' || node.id !== 'dock.tray'));
    const activity = dock.c.find(node => node.id === 'dock.activity');
    if (scene !== 'working') activity.c = activity.c.filter(node => node.p.role === ternRole('hud.todo'));
    if (scene === 'no-label') activity.c = [];
    const tray = dock.c.find(node => node.id === 'dock.tray');
    if (tray && scene !== 'open') {
      tray.p.quiet = true;
      const cards = tray.c.filter(node => node.p.role === ternRole('tray.card'));
      tray.c = scene === 'working' ? cards : cards.slice(0, 4);
      tray.c.forEach((node, i) => { node.p.status = i % 3 === 0 ? 'done' : 'queued'; });
    }
    return [scene, records];
  });
  for (const width of [360, 800, 1100]) {
    await send('Emulation.setDeviceMetricsOverride', { width, height: 700, deviceScaleFactor: width === 800 ? 2 : 1, mobile: false });
    for (const dark of [false, true]) for (const [scene, records] of cases) {
      await evaluate(`window.drawRecording(${JSON.stringify(records)}, null, ${dark}, true)`);
      const layout = await evaluate(`(() => {
        const root = document.querySelector('.tsp-surface').shadowRoot;
        const get = s => root.querySelector(s), box = s => get(s)?.getBoundingClientRect();
        const dock = get('.cb-dock'), composer = box('[data-composer-part="composer"]');
        const tray = box('.cb-tray'), dots = box('.cb-tray-dots'), label = box('.cb-ck-pill'), working = box('[data-role="collab.view.hud.status"]');
        const style = getComputedStyle(dock);
        const center = box => (box.top + box.bottom) / 2;
        return { folded: !!dots, tray: !!tray, label: !!label, working: !!working,
          aligned: dots && label && Math.abs(center(dots) - center(label)) < 1,
          ordered: dots && label && (!working || working.right <= dots.left + 1) && dots.right <= label.left + 1,
          composerGap: composer.top - Math.max(label?.bottom ?? 0, tray?.bottom ?? 0),
          openClear: tray && label && label.bottom <= tray.top + 1,
          contained: [dots, label, working].filter(Boolean).every(item => item.left >= composer.left - 1 && item.right <= composer.right + 1),
          edges: [composer, tray, dots, label, working].map(item => item && [item.left, item.right]),
          spill: dock.scrollWidth - dock.clientWidth, gap: parseFloat(style.rowGap),
          fade: parseFloat(style.getPropertyValue('--theme-transcript-dock-fade-end')) + 2 * parseFloat(style.getPropertyValue('--theme-space-16')) };
      })()`);
      const name = `dock-folded-${scene}-${width}${dark ? '-dark' : ''}`;
      assert.ok(layout.contained && layout.spill <= 1 && layout.fade === 128, `${name}: ${JSON.stringify(layout)}`);
      if (scene === 'open') assert.ok(layout.openClear && !layout.folded, `${name}: ${JSON.stringify(layout)}`);
      else {
        assert.equal(layout.folded, scene !== 'no-pips', name);
        assert.equal(layout.label, scene !== 'no-label', name);
        assert.ok(Math.abs(layout.composerGap - layout.gap) < 1, `${name}: ${JSON.stringify(layout)}`);
        if (scene === 'closed' || scene === 'working') assert.ok(layout.aligned && layout.ordered, `${name}: ${JSON.stringify(layout)}`);
      }
      if (shots) await capture(name);
      if (width === 800 && (scene === 'open' || scene === 'working'))
        await verifyComposerShadowPixels({ evaluate, send }, name, dark, scene === 'working');
    }
  }
  console.log('Chromium: folded indicators and the task label share one row above the composer');
}

async function verifyWorkingClock({ evaluate, send, shots, capture }, records) {
  const dock = records.flatMap(record => record.body?.ops ?? []).find(op => op[4]?.id === 'dock')[4];
  const activity = dock.c.find(node => node.p.role === ternRole('hud.activity'));
  const working = activity.c.find(node => node.p.role === ternRole('hud.status')).c[0];
  working.c.find(node => node.k === 'elapsed').p.age = 8_000;
  working.c.find(node => node.p.role === ternRole('working.label')).p.text = '2 working';
  await send('Emulation.setDeviceMetricsOverride', { width: 1100, height: 700, deviceScaleFactor: shots ? 4 : 1, mobile: false });
  await send('Emulation.setEmulatedMedia', { features: [{ name: 'prefers-reduced-motion', value: 'no-preference' }] });
  try {
    await evaluate(`window.clockTestNow = Date.now`);
    for (const dark of [false, true]) {
      await evaluate(`(async () => {
        const start = window.clockTestNow();
        window.clockTestAt = seconds => { Date.now = () => start + (seconds - 8) * 1000; };
        window.clockTestAt(8);
        await window.drawRecording(${JSON.stringify(records)}, null, ${dark}, true);
        await document.fonts.ready;
      })()`);
      let previous;
      const ticks = [8, 9, 10, 59, 60, ...Array.from({ length: 11 }, (_, i) => 110 + i)];
      for (const seconds of ticks) {
        const info = await evaluate(`(async () => {
          window.clockTestAt(${seconds});
          document.dispatchEvent(new Event('visibilitychange'));
          await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
          const root = document.querySelector('.tsp-surface').shadowRoot;
          const row = root.querySelector('[data-role="collab.view.working"]'), clock = row.querySelector('[role="timer"]');
          const box = row.getBoundingClientRect(), label = row.querySelector('[data-role="collab.view.working.label"]').getBoundingClientRect();
          const x = Math.floor(box.left) - 2, y = Math.floor(box.top) - 2;
          return { text: clock.textContent, nodes: clock.childNodes.length, children: clock.childElementCount,
            animations: clock.getAnimations({ subtree: true }).length, labelX: label.left,
            clip: { x, y, width: Math.ceil(label.right - x) + 4, height: Math.ceil(box.bottom - y) + 4, scale: 1 } };
        })()`);
        const expected = seconds < 60 ? `${seconds}s` : `${Math.floor(seconds / 60)}m ${String(seconds % 60).padStart(2, '0')}s`;
        assert.deepEqual([info.text, info.nodes, info.children, info.animations], [expected, 1, 0, 0]);
        if (previous) {
          const delta = info.labelX - previous.labelX;
          assert.ok(info.text.length === previous.text.length ? Math.abs(delta) < 0.25 : delta > 0.25,
            `the working label moves only when the timer gains characters: ${previous.text} → ${info.text} (${delta}px)`);
        }
        previous = info;
        if (shots && (seconds === 59 || seconds === 114)) await capture(`working-clock-${seconds}-${dark ? 'dark' : 'light'}`, info.clip);
      }
    }
  } finally {
    await evaluate(`if (window.clockTestNow) Date.now = window.clockTestNow; delete window.clockTestNow; delete window.clockTestAt;`);
    await send('Emulation.setEmulatedMedia', { features: [] });
  }
  console.log('Chromium: the working clock uses plain text; equal-length ticks leave its label in place in both themes');
}

async function verifyCaretRest({ evaluate, send, shots, capture }, records) {
  const media = value => send("Emulation.setEmulatedMedia", { features: value ? [{ name: "prefers-reduced-motion", value }] : [] });
  const caret = `document.querySelector('.tsp-surface').shadowRoot.querySelector('[data-id="dock.line.ed"] .cb-caret')`;
  const animations = `${caret}.getAnimations()`;
  const finish = () => evaluate(`[...${animations}].forEach(animation => animation.finish())`);
  const state = () => evaluate(`(() => {
    const caret = ${caret};
    const blink = caret.getAnimations().find(animation => animation.playState === 'running');
    return [getComputedStyle(caret).opacity, blink?.effect.getTiming().iterations ?? 0];
  })()`);
  let sequence = 2;
  const frame = ops => evaluate(`(async () => {
    window.recording.accept(${JSON.stringify({ dir: "out", verb: "f", body: { sf: "s1", s: sequence++, ops } })});
    await new Promise(resolve => requestAnimationFrame(resolve));
  })()`);
  const edit = values => frame([["set", "dock.line.ed", values]]);
  try {
    await media("no-preference");
    await evaluate(`window.drawRecording(${JSON.stringify(records)}, null, false, true)`);
    assert.equal((await state())[1], 5, "focus starts a finite blink");
    await finish();
    assert.deepEqual(await state(), ["1", 0], "the idle caret stays visible without an animation");
    if (shots) await capture("composer-idle-caret-visible");
    await frame([["set", "dock.checks.c2066.bar", { value: 50 }]]);
    assert.deepEqual(await state(), ["1", 0], "unrelated frames leave the caret still");
    await edit({ text: "Draft", cursor: 4 });
    assert.equal((await state())[1], 5, "a text edit restarts the blink");
    await finish();
    await edit({ anchor: 2 });
    assert.equal((await state())[1], 5, "a selection change restarts the blink without moving the caret");
    await frame([["focus", null]]);
    assert.equal((await state())[1], 0, "blur stops the blink");
    await frame([["focus", "dock.line.ed"]]);
    assert.equal((await state())[1], 5, "refocus restarts the blink");
    await media("reduce");
    await edit({ text: "Draft text", cursor: 5 });
    assert.deepEqual(await state(), ["1", 0], "reduced motion keeps the caret visible after editing");
  } finally {
    await media();
  }
  console.log("Chromium: the focused caret comes to rest and restarts only after editor activity");
}
