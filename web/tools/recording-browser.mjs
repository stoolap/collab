import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { imagesReady, verifyImages, verifyPathPreview, verifyPreview } from "./image-browser.mjs";
import { fixtures, joinKeys, readJsonl, readKind, readLines } from "./kind-browser.mjs";
import { verifyRoleLayouts } from "./role-browser.mjs";

const withoutClose = path => readJsonl(path).filter(record => record.verb !== "x");

export async function captureField({ evaluate, send, shots, capture }) {
  // A field sends no events of its own: only its look is compared.
  if (!shots) return;
  await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 1000, deviceScaleFactor: 1, mobile: false });
  for (const dark of [false, true]) {
    await evaluate(`window.drawKind(${JSON.stringify(readKind("field"))}, ${dark})`);
    await capture(`kind-field${dark ? "-dark" : ""}`);
  }
}

export async function capturePreview({ kinds, evaluate, send, capture, shots }, { clickKind, harness }) {
  if (kinds.includes("image")) await verifyPreview({ evaluate, send, click: clickKind, harness, capture });
  await verifyPathPreview({ evaluate, send, harness, capture: shots ? capture : undefined });
}

export async function verifyGestures({ corpus, shots, capture, evaluate, send }, { makeGesture, clickKind }, corpusRecords) {
  await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
  if (corpus && shots) {
    const present = new Set(readdirSync(corpus));
    for (const [scene, target, expected] of [
      ["model", ".cb-picker-esc", { ev: "action", id: "layer.model", act: "close", sf: "s1" }],
      ["spend", "layer.spend.context-menu.context-members.0.0", { ev: "change", id: "layer.spend.context-menu.context-members.0.0", value: "0", checked: true, name: "member", sf: "s1" }],
      ["endpoint-form", "layer.endpoints.end", { ev: "action", id: "layer.endpoints.end", act: "click", sf: "s1" }],
    ]) {
      if (!present.has(`${scene}.jsonl`)) continue;
      const records = readJsonl(join(corpus, `${scene}.jsonl`))
        .filter(record => record.dir === "out" && record.verb !== "x");
      await evaluate(`window.drawKind(${JSON.stringify(records)}, false)`);
      await capture(`notice-${scene}`);
      await clickKind(target);
      assert.deepEqual((await evaluate("window.kindEvents")).at(-1), expected, `notice over recorded ${scene}`);
    }
  }
  const checked = [];
  for (const file of readdirSync(new URL("events/", fixtures)).filter(name => name.endsWith(".gestures"))) {
    const kind = file.slice(0, -".gestures".length);
    const records = readKind(kind);
    const gestures = readLines(new URL(`events/${file}`, fixtures));
    const keyboardTray = kind === "tray-keyboard";
    await evaluate(`window.drawKind(${JSON.stringify(records)}, false, 300, { numbered: ${kind === "editor"} })`);
    if (shots && !keyboardTray) await capture(`kind-${kind}`);
    for (const line of gestures) await makeGesture(line);
    const tern = readJsonl(new URL(`events/${kind}.events`, fixtures));
    assert.deepEqual(joinKeys(await evaluate("window.kindEvents")), joinKeys(tern), kind);
    checked.push(`${kind} ${tern.length}`);
    if (keyboardTray) {
      const selection = await evaluate(`(() => {
        const root = document.querySelector('.tsp-surface').shadowRoot;
        return [root.querySelector('.cb-tray-card[aria-selected=true]')?.dataset.id,
          root.querySelector('[data-key-selected]')?.dataset.id];
      })()`);
      assert.deepEqual(selection, ["done", "wren"]);
      if (shots) await capture("tray-keyboard");
      console.log("Chromium: tray keyboard navigation and finished rows match Tern");
    }
    if (shots) {
      await evaluate(`window.drawKind(${JSON.stringify(records)}, true)`);
      if (keyboardTray) for (const line of gestures) await makeGesture(line);
      await capture(`${keyboardTray ? kind : `kind-${kind}`}-dark`);
    }
  }
  console.log(`Chromium: the real mouse and keyboard send Tern's recorded events and key bytes (${checked.join(", ")})`);
  {
    // The live web's reader. Over the dock at 900px, a press outside the side sheet sends `close` and
    // still reaches the dock or the conversation, as in Tern. Beside the conversation at 1400px, the dock
    // is the composer's: its button sends only its own action, and the sheet stays open.
    // (Narrower, the gestures' targets are under the sheet, whose card takes the press.)
    const records = readKind("side");
    const tern = readJsonl(new URL("events/side.events", fixtures));
    const dockPress = tern.findIndex(event => event.id === "dock.go");
    assert.equal(tern[dockPress - 1]?.act, "close", "Tern closes the sheet before the dock button's action");
    for (const width of [900, 1400]) {
      await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
      await evaluate(`window.drawKind(${JSON.stringify(records)}, false, 0, { height: 700, reader: true })`);
      const beside = await evaluate(`document.querySelector('.tsp-surface').shadowRoot.querySelector('.cb-surface').dataset.sheet === 'beside'`);
      assert.equal(beside, width === 1400, `the side sheet sits ${width === 1400 ? "beside" : "over"} the conversation at ${width}px`);
      for (const line of readLines(new URL("events/side.gestures", fixtures))) await makeGesture(line);
      const expected = beside ? tern.filter((_, i) => i !== dockPress - 1) : tern;
      assert.deepEqual(joinKeys(await evaluate("window.kindEvents")), joinKeys(expected), `side sheet in the reader at ${width}px`);
    }
    await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
    console.log("Chromium: in the reader, a side sheet's outside press matches Tern's recording over the dock (900px); beside it (1400px) the dock keeps it open");
  }
  if (corpusRecords.size) {
    for (const [name, { gestures, events }] of Object.entries(corpusScenes())) {
      const records = corpusRecords.get(name);
      assert.ok(records, `${name}: missing SDK recording`);
      await evaluate(`window.drawKind(${JSON.stringify(records)}, false)`);
      for (const line of gestures) await makeGesture(line);
      assert.deepEqual(joinKeys(await evaluate("window.kindEvents")), joinKeys(events), name);
    }
    console.log("Chromium: the SDK screen corpus matches Tern's recorded mouse and keyboard events");
  }
}

const corpusScenes = () => JSON.parse(readFileSync(new URL("../fixtures/corpus-gestures.json", import.meta.url), "utf8"));

// A corpus scene's records: its own file, or a recording cut at the frame corpus-gestures.json names.
export function corpusScene(corpus, name, scenes = corpusScenes()) {
  const { source = name, frame } = scenes[name] ?? {};
  const records = withoutClose(join(corpus, `${source}.jsonl`));
  if (frame) {
    const index = records.findIndex(record => record.dir === "out" && record.verb === "f" && record.body.s === frame);
    assert.notEqual(index, -1, `${name}: no frame ${frame}`);
    records.length = index + 1;
  }
  return records;
}

export async function verifyReaderTypography({ corpus, shots, capture, evaluate, send }) {
  if (!corpus) return;
  const results = [];
  for (const [name, panel] of [["browser-reply", "layer.inbox"], ["member", "layer.member"]]) {
    const records = withoutClose(join(corpus, `${name}.jsonl`));
    // The member recording was exported from a full screen. Test the same tree in the web reader.
    for (const record of records) if (record.verb === "o") record.body.mode = "inline";
    for (const [width, dark] of [[1440, false], [1440, true], [360, false], [360, true]]) {
      await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
      await evaluate(`window.drawRecording(${JSON.stringify(records)}, null, ${dark}, true, { liveMemberBar: ${name === "browser-reply"} })`);
      if (shots) await capture(`reader-type-${name}-${width}-${dark ? "dark" : "light"}`);
      const actual = await evaluate(`(() => {
        const root = document.querySelector('.tsp-surface').shadowRoot;
        const panel = '[data-id="${panel}"]';
        const measure = selector => {
          const node = root.querySelector(selector);
          if (!node) return null;
          const s = getComputedStyle(node);
          return [s.fontSize, s.lineHeight, s.fontWeight].join('/');
        };
        return {
          main: measure('.cb-main .cb-msg-body .cb-md'),
          composer: measure('.cb-dock .cb-editor .cb-ed-text'),
          body: measure(panel + ' .cb-msg-body .cb-md'),
          reply: measure(panel + ' .cb-editor .cb-ed-text'),
        };
      })()`);
      results.push({ name, width, dark, actual });
    }
  }
  await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
  for (const { name, width, dark, actual } of results) {
    assert.deepEqual(actual, {
      main: "16px/26px/400",
      composer: "16px/24px/400",
      body: "14px/22px/400",
      reply: name === "browser-reply" ? "14px/22px/400" : null,
    }, `${name}, ${width}px, ${dark ? "dark" : "light"}`);
  }
  console.log("Chromium: main conversation, composer, member panel and reply use their text roles");
}

export async function verifyReplyRhythm({ corpus, shots, capture, evaluate, send }) {
  if (!corpus) return;
  const path = "/fixtures/attachments/" + "a79d".repeat(20) + "/Screenshot 2026-12-17 at 22.05.48.png";
  const overlay = records => records.flatMap(r => r.verb === "f" ? r.body.ops : [])
    .find(op => op[0] === "add" && op[1] === "layer")[4].c.find(n => n.id === "layer.inbox");
  const conversation = panel => panel.c.find(n => n.id === "layer.inbox.thread");
  const pending = conversation(overlay(withoutClose(join(corpus, "browser-approval-inbox.jsonl")))).c.find(n => n.p.approvalPending);
  const widthKey = "test:reply-panel-width";
  const panelHandle = `document.querySelector('.tsp-surface').shadowRoot.querySelector('[data-id="layer.inbox"] .cb-panel-resize')`;
  const insets = {};
  await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-reduced-motion", value: "reduce" }] });
  try {
    for (const { name, width, panelWidth, table, rich } of [
      { name: "desktop", width: 1440, panelWidth: 385, rich: true }, { name: "minimum", width: 1440, panelWidth: 320 },
      { name: "last-narrow", width: 1440, panelWidth: 560 }, { name: "first-wide", width: 1440, panelWidth: 561 },
      { name: "wide", width: 1440, panelWidth: 640, rich: true },
      { name: "narrow", width: 800 }, { name: "phone", width: 390 }, { name: "table", width: 1440, table: true },
    ]) {
      const suffix = table ? "-table" : width === 390 ? "-phone" : "";
      const records = withoutClose(join(corpus, `browser-reply${suffix}.jsonl`));
      const thread = conversation(overlay(records));
      const own = (key, text) => {
        const id = `${thread.id}.${key}`;
        return { id, k: "message", p: { key, author: "you", side: "end", chatPart: "reply", time: "21:08" },
          c: [{ id: `${id}.t`, k: "md", p: { text } }] };
      };
      if (!table) thread.c[0].c.find(n => n.k === "md").p.text = `> ${path}\n\nI checked the alignment. The message below is the next reply.`;
      thread.c.unshift(own("before", rich ? "Can you check the saved exports?" : `Check the alignment in ${path}.`));
      thread.c.push(own("after", "The next message uses the same reply composer."));
      if (rich) {
        const member = thread.c[1];
        member.c.find(n => n.k === "md").p.text = "I checked the saved exports:\n\n- Compare the headers.\n- Keep the original order.\n\n```sh\nwc -l exports/*.csv\n```";
        const copy = (node, key) => JSON.parse(JSON.stringify(node).replaceAll(node.id, `${thread.id}.${key}`));
        const addressed = copy(member, "addressed");
        addressed.p.forMe = true;
        addressed.c.find(n => n.k === "md").p.text = "@you The comparison is ready.";
        thread.c.unshift(addressed, copy(pending, "waiting"));
      }
      await send("Emulation.setDeviceMetricsOverride", { width, height: rich ? 900 : 700, deviceScaleFactor: 1, mobile: false });
      for (const dark of [false, true]) {
        if (rich) await evaluate(`localStorage.setItem(${JSON.stringify(widthKey)}, '{"layer.inbox":385}')`);
        await evaluate(`window.drawRecording(${JSON.stringify(records)}, null, ${dark}, true, {
          liveMemberBar: true, panelWidthKey: ${rich ? JSON.stringify(widthKey) : "undefined"}
        })`);
        if (rich && panelWidth === 640) {
          const grip = await evaluate(`(() => {
            const node = ${panelHandle};
            if (!node || node.hidden || node.getAttribute('aria-valuenow') !== '385' || Number(node.getAttribute('aria-valuemax')) < 640) return null;
            const rect = node.getBoundingClientRect();
            return { x: Math.ceil(rect.x + rect.width * .75), y: Math.round(rect.y + rect.height / 2) };
          })()`);
          assert.ok(grip, "the 385 px panel has a resize handle");
          await send("Input.dispatchMouseEvent", { type: "mouseMoved", ...grip });
          await send("Input.dispatchMouseEvent", { type: "mousePressed", ...grip, button: "left", buttons: 1, clickCount: 1 });
          assert.ok(await evaluate(`${panelHandle}.classList.contains('held')`), "the resize grip takes the pointer");
          await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: grip.x - 255, y: grip.y, button: "left", buttons: 1 });
          assert.equal(await evaluate(`new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() =>
            resolve(${panelHandle}.parentElement.offsetWidth))))`), 640, "the active drag widens the panel");
          await send("Input.dispatchMouseEvent", { type: "mouseReleased", x: grip.x - 255, y: grip.y, button: "left", clickCount: 1 });
          await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: 1, y: 1 });
        }
        const actual = await evaluate(`(async () => {
          const root = document.querySelector('.tsp-surface').shadowRoot;
          const panel = root.querySelector('[data-id="layer.inbox"]');
          const card = panel.querySelector('.cb-ov-card');
          if (${!rich && !!panelWidth}) panel.style.setProperty('--ov-size', '${panelWidth}px');
          await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
          const view = panel.querySelector('.cb-scroll-view');
          const port = view.getBoundingClientRect();
          const box = el => el.getBoundingClientRect();
          const member = view.querySelector('.cb-message[data-side="start"]:not(.for-me, .approval-pending) > .cb-msg-body');
          const next = view.querySelector('[data-id$=".after"] > .cb-msg-body');
          const quote = member.querySelector('blockquote p');
          const range = document.createRange();
          if (quote) range.selectNodeContents(quote);
          const lines = quote ? [...range.getClientRects()] : [];
          const row = member.parentElement;
          const avatar = box(row.querySelector('.cb-msg-pic'));
          const body = box(member);
          const style = getComputedStyle(member);
          const tail = getComputedStyle(member, '::before');
          const editor = box(panel.querySelector('.cb-ov-foot .cb-editor'));
          const bubble = el => getComputedStyle(el).backgroundColor !== 'rgba(0, 0, 0, 0)';
          const incoming = key => {
            const row = view.querySelector('[data-id$=".' + key + '"]');
            const body = row.querySelector('.cb-msg-body'), face = box(row.querySelector('.cb-msg-pic'));
            return { fill: bubble(body), full: Math.abs(box(body).width - box(row).width) < 1,
              avatar: [face.width, face.bottom <= box(body).top], tail: getComputedStyle(body, '::before').content !== 'none' };
          };
          return { variant: row.dataset.variant, panelWidth: Math.round(box(card).width),
            inset: avatar.left - box(card).left, seam: card.clientLeft,
            quoteFits: !quote || lines.length > 1 && lines.every(line => line.left >= port.left && line.right <= port.right),
            overflow: view.scrollWidth - view.clientWidth, gap: box(next).top - box(member).bottom,
            pageOverflow: document.documentElement.scrollWidth - innerWidth,
            composerFits: editor.height > 0 && editor.top >= port.bottom && editor.bottom <= box(card).bottom,
            hasTable: Boolean(member.querySelector('table')),
            usesColumn: Math.abs(body.right - box(row).right) < 1,
            tail: tail.content === 'none' ? null : [tail.left, tail.height, tail.backgroundColor === style.backgroundColor, body.left - 6 >= port.left],
            fullLine: Math.abs(body.left - box(row).left) < 1 && avatar.bottom <= body.top,
            shape: bubble(member) ? [avatar.width, body.left - avatar.right, style.borderRadius] : null,
            rich: ${Boolean(rich)} ? { list: member.querySelectorAll('li').length, code: Boolean(member.querySelector('pre')),
              own: bubble(next) && Math.abs(box(next).right - box(next.parentElement).right) <= 1 && getComputedStyle(next, '::before').content !== 'none' &&
                box(next).right - parseFloat(getComputedStyle(next, '::before').right) <= port.left + view.clientWidth,
              plan: incoming('waiting'), addressed: incoming('addressed'),
              narrow: avatar.width === 20 && style.padding === '0px' && Math.abs(box(member.firstElementChild).left - port.left - parseFloat(getComputedStyle(view).paddingLeft)) <= 1 &&
                box(member.firstElementChild).left - box(card).left <= 16 && box(card).right - body.right <= 16 + view.offsetWidth - view.clientWidth } : null };
        })()`);
        // The docked card has a 1 px seam outside the size query.
        const bubble = !table && width !== 390, drawn = bubble && panelWidth >= 561;
        const label = `${name}, ${dark ? "dark" : "light"}`;
        const { inset, seam, ...layout } = actual;
        assert.ok(Math.abs(inset - seam - 14) <= 1, `${label}: avatar is ${inset}px from panel edge (${seam}px seam)`);
        if (!dark && rich) insets[panelWidth] = inset;
        assert.deepEqual(layout, { variant: bubble ? "bubble" : "auto", panelWidth: panelWidth ?? Math.min(width, 400),
          quoteFits: true, overflow: 0, gap: 46, pageOverflow: 0, composerFits: true, hasTable: Boolean(table), usesColumn: !rich || !drawn,
          tail: drawn ? ["-6px", "8px", true, true] : null, fullLine: !drawn,
          shape: drawn ? [28, 12, "0px 12px 12px"] : null,
          rich: rich ? { list: 2, code: true, own: true,
            plan: { fill: true, full: !drawn, avatar: [drawn ? 28 : 20, !drawn], tail: drawn },
            addressed: { fill: true, full: !drawn, avatar: [drawn ? 28 : 20, !drawn], tail: drawn }, narrow: !drawn } : null }, label);
        if (shots) await capture(`inbox-bubbles-${name}-${dark ? "dark" : "light"}`);
      }
    }
    assert.ok(Math.abs(insets[640] - insets[385]) <= 1, "resizing the panel keeps the avatar inset");
    console.log(`Chromium: My messages avatar inset is ${insets[385]}px at 385px and ${insets[640]}px at 640px`);
  } finally {
    await evaluate(`localStorage.removeItem(${JSON.stringify(widthKey)})`);
    await send("Emulation.setEmulatedMedia", { features: [] });
    await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
  }
}

export async function captureRecordings({ corpus, shots, kinds, capture, evaluate, send, requests }) {
  const corpusRecords = new Map();
  if (corpus && shots && process.env.READER_SHOTS === "1") {
    for (const name of ["group", "mcp-ask", "paper-kite-permission"]) {
      const file = `${name}.jsonl`;
      if (!readdirSync(corpus).includes(file)) continue;
      const records = withoutClose(join(corpus, file));
      if (!records.some(r => r.verb === "o" && r.body.mode === "inline")) continue;
      for (const width of [1100, 360]) {
        await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
        for (const dark of [false, true]) {
          await evaluate(`window.drawRecording(${JSON.stringify(records)}, null, ${dark}, true)`);
          await capture(`${name}-${width}${dark ? "-dark" : ""}`);
        }
      }
    }
    await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
  } else if (corpus && shots) {
    const corpusGestures = corpusScenes();
    // Capture the settled frame, not an animation a headless browser just started.
    await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-reduced-motion", value: "reduce" }] });
    const used = new Map();
    const contentErrors = [];
    const files = readdirSync(corpus).filter(file => file.endsWith(".jsonl")).sort();
    for (const name of [...files.map(file => file.slice(0, -6)), ...Object.keys(corpusGestures).filter(name => corpusGestures[name].frame)]) {
      const file = `${corpusGestures[name]?.source ?? name}.jsonl`;
      const records = corpusScene(corpus, name, corpusGestures);
      const css = records.find(record => record.verb === "s")?.body.css;
      assert.equal(typeof css, "string", `${file}: no stylesheet`);
      const draw = dark => evaluate(`window.drawRecording(${JSON.stringify(records)}, ${JSON.stringify(css)}, ${dark})`);
      const result = await draw(false);
      for (const [selector, matched] of result.selectors) {
        const key = selector.replace(/\[data-scope="cb\d+"\]/g, "[surface]");
        used.set(key, Math.max(used.get(key) ?? 0, matched));
      }
      assert.deepEqual(result.dropped, [], `${file}: rejected stylesheet rules`);
      assert.deepEqual(result.unsupported, [], `${file}: unsupported nodes`);
      if (name === "browser-branch-paths") {
        const paths = await evaluate(`(() => {
          const root = document.querySelector('.tsp-surface').shadowRoot;
          return [...root.querySelectorAll('[data-role="collab.view.review.path"]')].map(head => [
            head.firstElementChild.textContent, head.querySelector('strong').textContent,
            head.querySelector('.cb-count-add').textContent, head.querySelector('.cb-count-del').textContent,
            head.nextElementSibling.classList.contains('cb-diff'),
          ]);
        })()`);
        assert.deepEqual(paths, [["src/", "preview.ts", "+1", "−1", true], ["src/", "format.ts", "+1", "−1", true], ["tests/", "preview.test.ts", "+1", "−1", true]]);
      }
      if (result.content.length) contentErrors.push({ name, width: 1000, content: result.content });
      await capture(name);
      if (!Object.hasOwn(corpusGestures, name)) continue;
      corpusRecords.set(name, records);
      await draw(true);
      await capture(`${name}-dark`);
      await send("Emulation.setDeviceMetricsOverride", { width: 360, height: 700, deviceScaleFactor: 1, mobile: false });
      for (const dark of [false, true]) {
        const narrow = await draw(dark);
        if (narrow.content.length) contentErrors.push({ name, width: 360, dark, content: narrow.content });
        await capture(`${name}-narrow${dark ? "-dark" : ""}`);
      }
      await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
    }
    await send("Emulation.setEmulatedMedia", { features: [] });
    assert.deepEqual(contentErrors, [], "SDK corpus: visible text, buttons and child order");
    await verifyRoleLayouts({ corpus, capture, evaluate, send });
    console.log(JSON.stringify({
      matched: [...used.values()].filter(value => value === 2).length,
      missingKindClass: [...used].filter(([, value]) => value === 1).map(([selector]) => selector),
      unmatched: [...used].filter(([, value]) => value === 0).map(([selector]) => selector),
    }, null, 2));
  }
  if (kinds.length) {
    assert.ok(shots, "A shot directory is required");
    await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 1000, deviceScaleFactor: 1, mobile: false });
    for (const kind of kinds) {
      assert.match(kind, /^[a-z-]+$/);
      const records = withoutClose(new URL(`${kind}.jsonl`, fixtures));
      for (const dark of [false, true]) {
        const unsupported = await evaluate(`window.drawRecording(${JSON.stringify(records)}, null, ${dark})`);
        assert.ok(unsupported && !unsupported.includes(kind), `Fixture did not draw ${kind}`);
        if (kind === "image") await imagesReady(evaluate, ".cb-img-frame, .av-face img", 4);
        await capture(`${kind}${dark ? "-dark" : ""}`);
      }
    }
    if (kinds.includes("image")) await verifyImages(evaluate, capture, requests);
    if (kinds.includes("ansi") && kinds.includes("code")) {
      const output = await evaluate(`(async () => {
        const url = 'https://tsp-test-load.invalid/ansi';
        window.codeRan = false;
        const code = '<img src="' + url + '"><script>window.codeRan = true</script>';
        const log = '\x1b]8;;' + url + '\x07inert link\x1b]8;;\x07';
        await window.drawRecording([
          { dir: 'out', verb: 'o', body: { id: 'output' } },
          { dir: 'out', verb: 'f', body: { sf: 'output', s: 1, ops: [['add', 'main', 'output', null, { id: 'main', k: 'col', c: [
            { id: 'log', k: 'ansi', p: { text: log } }, { id: 'source', k: 'code', p: { text: code, lang: 'html' } },
          ] }]] } },
        ]);
        const root = document.querySelector('.tsp-surface').shadowRoot;
        const label = root.querySelector('[data-href="' + url + '"]');
        label.click();
        return { text: label.textContent, tag: label.localName, literal: root.querySelector('.cb-lt').textContent === code,
          inserted: !!root.querySelector('img, script'), ran: window.codeRan };
      })()`);
      assert.deepEqual(output, { text: "inert link", tag: "span", literal: true, inserted: false, ran: false });
      assert.ok(!requests.some(url => url.includes("tsp-test-load.invalid/ansi")), "ANSI and code must not request external resources");
      console.log("Chromium: ANSI links do not load resources and code stays literal");
    }
    if (kinds.includes("diff")) {
      const scroll = await evaluate(`(async () => {
        const lines = [' context', '-' + 'old'.repeat(70), '+' + 'new'.repeat(70)];
        await window.drawRecording([
          { dir: 'out', verb: 'o', body: { id: 'patch' } },
          { dir: 'out', verb: 'f', body: { sf: 'patch', s: 1, ops: [['add', 'main', 'patch', null, { id: 'main', k: 'col', c:
            ['unified', 'split'].flatMap(mode => [1, 1000].map(start => ({ id: mode + start, k: 'diff',
              p: { mode, wrap: false, hunks: [{ oldStart: start, newStart: start, lines }] } }))),
          }]] } },
        ]);
        const host = document.querySelector('.tsp-surface');
        host.style.width = '300px';
        const root = host.shadowRoot;
        const panel = root.querySelector('.cb-main-viewport');
        const left = el => el.getBoundingClientRect().left;
        const offset = el => left(el) - left(el.closest('.cb-dl'));
        const aligned = (a, b) => Math.abs(offset(a) - offset(b)) < 0.5;
        return { panel: panel.scrollWidth === panel.clientWidth,
          gutters: [...root.querySelectorAll('.cb-diff')].flatMap(diff => [...diff.querySelectorAll('.cb-dl:is(.add, .del)')].map((row, i) => {
            const number = row.querySelector('.cb-dg'), context = diff.querySelectorAll('.cb-dl.ctx')[diff.classList.contains('split') ? i : 0];
            const range = document.createRange();
            range.selectNodeContents(number);
            const gap = range.getBoundingClientRect().left - left(row) - 3;
            return { gap, number: aligned(number, context.querySelector('.cb-dg')), code: aligned(row.querySelector('.cb-dt'), context.querySelector('.cb-dt')) };
          })),
          scrolls: Array.from(root.querySelectorAll('.cb-diff-body'), body => {
            body.scrollLeft = 100;
            return body.scrollLeft === 100 && body.scrollWidth > body.clientWidth && body.clientWidth <= 300;
          }) };
      })()`);
      const { gutters, ...geometry } = scroll;
      assert.deepEqual(geometry, { panel: true, scrolls: Array(4).fill(true) });
      assert.equal(gutters.length, 8);
      assert.ok(gutters.every(({ gap, number, code }) => gap >= 4 && number && code), JSON.stringify(gutters));
      console.log("Chromium: unified and split diffs scroll inside a 300px panel");
    }
    if (kinds.includes("text") && kinds.includes("md")) {
      const stable = await evaluate(`(async () => {
        const out = (verb, body) => ({ dir: 'out', verb, body });
        const frame = (s, ops) => out('f', { sf: 'reading', s, ops });
        const rows = Array.from({ length: 160 }, (_, i) => ({ id: 'line-' + i, k: 'text', p: { text: 'Reading row ' + i } }));
        await window.drawRecording([
          out('o', { id: 'reading' }),
          frame(1, [['add', 'main', 'reading', null, { id: 'main', k: 'col', c: [
            ...rows, { id: 'reply', k: 'md', p: { text: '## Stable block\\n\\nTail', stream: true } },
          ] }], ['reveal', 'line-36', 'start']]),
        ]);
        const viewport = document.querySelector('.tsp-surface').shadowRoot.querySelector('.cb-main-viewport');
        const reading = viewport.querySelector('[data-id="line-36"]');
        const reply = viewport.querySelector('[data-id="reply"]');
        const block = reply.querySelector('h2');
        const tick = () => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
        const offset = () => reading.getBoundingClientRect().top - viewport.getBoundingClientRect().top;
        await tick();
        const before = { offset: offset(), scroll: viewport.scrollTop, height: viewport.scrollHeight,
          gap: viewport.scrollHeight - viewport.clientHeight - viewport.scrollTop };
        for (let i = 2; i <= 21; i++) {
          window.recording.accept(frame(i, [['text', 'reply', 'append', '\\n\\nMore words **below**.'], ['text', 'line-159', 'append', ' …more']]));
          await tick();
        }
        return { before, after: { offset: offset(), scroll: viewport.scrollTop, height: viewport.scrollHeight }, sameBlock: !!block && block === reply.querySelector('h2') };
      })()`);
      assert.ok(stable.before.scroll > 0 && stable.after.height > stable.before.height, "The fixture must scroll and grow");
      assert.ok(Math.abs(stable.before.offset) < 1, "The fixture must start at the reading row");
      assert.ok(stable.before.gap > 12, "The reveal must leave the followed end");
      assert.ok(Math.abs(stable.after.offset - stable.before.offset) < 1, "The reading row moved");
      assert.equal(stable.after.scroll, stable.before.scroll);
      assert.equal(stable.sameBlock, true);
      console.log("Chromium: the reading row and the finished Markdown block stayed put", stable);
    }
  }
  return corpusRecords;
}

export async function verifyContent(evaluate) {
  const contentProbe = async (css, prepare = "undefined") => {
    const records = [
      { dir: "out", verb: "o", body: { id: "test" } },
      { dir: "out", verb: "s", body: { sf: "test", name: "test", css } },
      { dir: "out", verb: "f", body: { sf: "test", s: 1, ops: [["add", "main", "test", null, {
        id: "main", k: "col", c: [
          { id: "probe", k: "button", p: { text: "Visible button" } },
          { id: "link", k: "button", p: { text: "Open page", href: "https://example.invalid", actions: { click: "open" } } },
          { id: "hidden", k: "button", p: { text: "Intentionally hidden", hidden: true } },
          { id: "receipt", k: "row", p: { role: "collab.view.fleet.receipt", status: "done" }, c: [
            { id: "head", k: "row", c: [
              { id: "receipt-name", k: "text", p: { role: "collab.view.fleet.receipt.name", text: "@cedar" } },
              { id: "receipt-verb", k: "text", p: { role: "collab.view.fleet.receipt.verb", text: "· turn ended" } },
            ] },
            { id: "acts", k: "row", p: { role: "collab.view.fleet.receipt.acts" }, c: [
              { id: "show", k: "button", p: { text: "Show", actions: { click: "click" } } },
            ] },
          ] },
          { id: "log", k: "col", p: { role: "collab.close.log" }, c: [
            { id: "sizing", k: "text", p: { role: "collab.close.sizing", text: "Planned exit log" } },
            { id: "line", k: "text", p: { text: "Ctrl+C  Exit without waiting" } },
          ] },
        ],
      }]] } },
    ];
    const drawn = await evaluate(`window.drawRecording(${JSON.stringify(records)}, ${JSON.stringify(css)}, false, false, { prepare: ${prepare} })`);
    return drawn.content;
  };
  assert.deepEqual(await contentProbe(""), []);
  for (const change of ["link.removeAttribute('href')", "link.href = 'https://wrong.invalid/'", "link.replaceWith(button)"]) {
    assert.deepEqual(await contentProbe("", `root => {
      const link = root.querySelector('[data-id="link"]');
      const button = document.createElement('button');
      button.dataset.id = link.dataset.id;
      button.textContent = link.textContent;
      ${change};
    }`), [{ id: "link", kind: "button", wrongLink: true }]);
  }
  assert.deepEqual(await contentProbe("", `root => {
    const button = root.querySelector('[data-id="probe"]');
    const link = document.createElement('a');
    link.href = 'https://example.invalid/';
    link.dataset.id = button.dataset.id;
    link.textContent = button.textContent;
    button.replaceWith(link);
  }`), [{ id: "probe", kind: "button", notAButton: true }]);
  assert.deepEqual(await contentProbe('[data-id="probe"] { display: none }'), [
    { id: "probe", kind: "button", hidden: true, label: "Visible button" },
  ]);
  assert.deepEqual(await contentProbe('[data-id="probe"] .cb-btn-label { display: none }'), [
    { id: "probe", kind: "button", label: "Visible button", rendered: "" },
  ]);
  assert.deepEqual(await contentProbe('[data-id="show"] { opacity: 0 }'), [
    { id: "show", kind: "button", hidden: true, label: "Show" },
  ]);
  assert.deepEqual(await contentProbe('[data-id="show"] .cb-btn-label { display: none }'), [
    { id: "show", kind: "button", label: "Show", rendered: "" },
  ]);
  assert.deepEqual(await contentProbe('[data-id="receipt-name"], [data-id="receipt-verb"] { display: none }'), [
    { id: "receipt-name", kind: "text", hidden: true, label: "cedar" },
    { id: "receipt-verb", kind: "text", hidden: true, label: "turn ended" },
  ]);
  const hideSizing = '[data-role="collab.close.sizing"] { visibility: hidden }';
  assert.deepEqual(await contentProbe(hideSizing), []);
  assert.deepEqual(await contentProbe(`${hideSizing} [data-id="line"] { visibility: hidden }`), [
    { id: "line", kind: "text", hidden: true, label: "Ctrl+C  Exit without waiting" },
  ]);
  console.log("Chromium: hidden closing measurements do not hide ordinary text or buttons from the content check");

  const usageProbe = async ({ line = "5-hour limit · 80% · resets at 05:05", reset = "resets at 05:05", value = 0.8, swapNotes = false, hidePercent = false } = {}) => {
    const limits = { id: "usage.limits-Claude", k: "col", c: [
      { id: "usage.limits-Claude.heading", k: "text", p: { text: "Claude", role: "collab.view.usage.stat.label" } },
      { id: "usage.limits-Claude.plan", k: "text", p: { text: "Claude plan · subscription" } },
      { id: "usage.limits-Claude.five_hour", k: "col", p: { usageLimit: { provider: "Claude", window: "5-hour", reset } }, c: [
        { id: "usage.limits-Claude.five_hour.0", k: "text", p: { text: line } },
        { id: "usage.limits-Claude.five_hour.1", k: "meter", p: { value, style: "bar" } },
      ] },
    ] };
    const records = [
      { dir: "out", verb: "o", body: { id: "usage-probe" } },
      { dir: "out", verb: "f", body: { sf: "usage-probe", s: 1, ops: [["add", "layer", "usage-probe", null, { id: "layer", k: "col", c: [
        { id: "usage", k: "overlay", p: { head: "Usage", modal: true, usageLayout: true, end: "usage.end" }, c: [
          { id: "usage.usage-scope", k: "text", p: { text: "USD covers reporting members only" } },
          limits,
          { id: "usage.end", k: "button", p: { text: "esc", aria: "Close", actions: { click: "click" } } },
        ] },
      ] }]] } },
    ];
    // Move the first note line behind the second: only the Overview tab draws the notes.
    const prepare = swapNotes ? "root => { const notes = root.querySelector('.cb-usage-notes > div'); notes.append(notes.firstElementChild); }"
      // Hide only the percent: the provider and the reset stay visible.
      : hidePercent ? "root => { root.querySelector('.cb-usage-limit-caption strong').style.display = 'none'; }" : "undefined";
    return evaluate(`(async () => (await window.drawRecording(${JSON.stringify(records)}, "", false, false, { prepare: ${prepare} })).content)()`);
  };
  assert.deepEqual(await usageProbe(), []);
  const wrong = await usageProbe({ line: "5-hour limit · 1% · resets at 05:05" });
  assert.deepEqual(wrong.map(({ id, label }) => [id, label]), [["usage.limits-Claude.five_hour.0", "5-hour limit · 1% · resets at 05:05"]]);
  const suffix = await usageProbe({ line: "5-hour limit · 1% · resets at 05:05", value: 0.81 });
  assert.deepEqual(suffix.map(({ id, rendered }) => [id, rendered]), [["usage.limits-Claude.five_hour.0", "Claude · 5-hour81% · resets at 05:05"]]);
  const noReset = await usageProbe({ reset: "" });
  assert.deepEqual(noReset.map(({ id, label }) => [id, label]), [["usage.limits-Claude.five_hour.0", "5-hour limit · 80% · resets at 05:05"]]);
  const hidden = await usageProbe({ hidePercent: true });
  assert.deepEqual(hidden.map(({ id, rendered }) => [id, rendered]), [["usage.limits-Claude.five_hour.0", "Claude · 5-hour · resets at 05:05"]]);
  assert.deepEqual(await usageProbe({ swapNotes: true }), [{ id: "usage.limits-Claude", outOfOrder: "usage.limits-Claude.plan" }]);
  console.log("Chromium: the Usage content check catches a wrong or hidden limit percent and a note out of order in one tab");
}

export async function installRecordingPage(evaluate) {
  await evaluate(`(async () => {
    const { mountTsp } = await import('/src/tsp/index.tsx');
    const { memberBar } = await import('/src/tsp/kinds/member-bar.tsx');
    const { Surfaces } = await import('/src/engine/surfaces.ts');
    const { webReplayRoles } = await import('/src/tsp/role-names.ts');
    const { scopeSheet } = await import('/src/tsp/sheet.ts');
    // Collab's recordings draw with the live page's rules for collab's roles.
    const { default: programCss } = await import('/src/pages/program.css?inline');
    const host = document.createElement('main');
    // The first row of framework.html's grid belongs to the demo toolbar.
    host.style.gridRow = '2';
    document.body.replaceChildren(host);
    const tick = () => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
    async function inspectContent(records, root) {
      let surface;
      const replay = new Surfaces({
        update: model => { surface = model; }, close: () => {}, warn: () => {},
      });
      for (const record of records) replay.accept(record);
      // The SDK snapshot can contain an open jobs popup. Open its local Web control too so the probe checks its text.
      const background = root.querySelector('.cb-background-jobs:has(> .cb-background-mark[aria-expanded="false"])');
      if (background && surface.node(background.dataset.id)?.props.open) {
        background.querySelector('.cb-background-mark').click();
        await tick();
      }
      const indexDom = () => new Map(Array.from(root.querySelectorAll('[data-id]'), (element, index) => [element.dataset.id, { element, index }]));
      let dom = indexDom();
      let errors = [];
      const tidy = value => value.replace(/\\s+/g, ' ').trim();
      const visibility = { opacityProperty: true, visibilityProperty: true };
      function drawnText(element) {
        // Scrolling renders content-visibility:auto rows on demand. Check their
        // text too, but do not count hidden descendants as drawn text.
        const walker = document.createTreeWalker(element, NodeFilter.SHOW_TEXT);
        let value = '';
        for (let node; (node = walker.nextNode());) {
          if (node.parentElement?.checkVisibility(visibility)) value += node.data;
        }
        return tidy(value);
      }
      function plain(value) {
        if (typeof value === 'string') return value;
        if (!Array.isArray(value)) return '';
        return value.map(span => typeof span === 'string' ? span
          : !span || /(?:^|\\s)(?:hide|key|icon)(?:\\s|$)/.test(span.s) ? '' : span.t ?? '').join('');
      }
      function inspectLabel(element, id, kind, label, props) {
        if (!element) {
          errors.push({ id, kind, missing: true, label });
          return;
        }
        const acts = element.parentElement;
        const reveal = kind === 'button' && tidy(label) === 'Show' && element.matches('button')
          && !element.checkVisibility(visibility) && matchMedia('(hover: hover)').matches
          && acts?.matches('[data-role="collab.view.fleet.receipt.acts"]')
          && acts.closest('[data-role="collab.view.fleet.receipt"]:not(:hover, :focus-within, [data-status="failed"])')
          && getComputedStyle(acts).opacity === '0';
        const focused = root.activeElement ?? document.activeElement;
        // Check the real button and its label after focus, then restore the resting shot.
        if (reveal) element.focus({ preventScroll: true });
        if (!element.checkVisibility(visibility)) errors.push({ id, kind, hidden: true, label });
        else {
          const rendered = drawnText(element);
          // The page draws Tern's old "esc" close cap as a Close button.
          const closeX = kind === 'button' && tidy(label) === 'esc' && !!element.querySelector('svg')
            && element.getAttribute('aria-label') === 'Close';
          if (!closeX && !rendered.includes(tidy(label))) errors.push({ id, kind, label, rendered });
          if (kind === 'button') {
            const href = props?.actions?.click === 'open' && !props.disabled && props.busy !== true
              && typeof props.href === 'string' && URL.canParse(props.href) ? new URL(props.href) : null;
            if (href?.hostname && (href.protocol === 'http:' || href.protocol === 'https:')) {
              if (!element.matches('a[href]') || element.href !== href.href) errors.push({ id, kind, wrongLink: true });
            } else if (!element.matches('button, [role="button"]')) errors.push({ id, kind, notAButton: true });
          }
        }
        if (reveal && root.activeElement === element) {
          element.blur();
          focused?.focus({ preventScroll: true });
        }
      }
      function visit(id) {
        const node = surface.node(id);
        if (!node || node.props.hidden) return;
        const { element, index } = dom.get(id) ?? {};
        // These wrappers deliberately hide content without removing it from the tree.
        if (element?.closest('.cb-folded, .cb-tool-body[hidden], .cb-agent-kids[hidden], .cb-toast')) return;
        // The compact tray omits its preview, other cards or extra card detail.
        if (element?.closest('.cb-tray.tier-dots .cb-tray-peek, .cb-tray.tier-row :is(.cb-tray-card:not(.line), [data-role="collab.view.tray.meta"])')) return;
        // The composer shows its viewing label only when the tray cannot show it.
        if (element?.closest('[data-role="collab.view.composer.focus"]') && root.querySelector('.cb-tray.viewing:not(.crumb, .tier-dots) .cb-tray-card.viewed')) return;
        let label = plain(node.kind === 'button' || node.kind === 'text' ? node.props.text : node.kind === 'item' ? node.props.label : '');
        // The Web receipt replaces the name and status punctuation with its face and status icon.
        if (element?.matches('[data-role="collab.view.fleet.receipt.name"]')) label = label.replace(/^@/, '');
        if (element?.matches('[data-role="collab.view.fleet.receipt.verb"]')) label = label.replace(/^· /, '');
        // A search row draws the name and the kind as separate spans, without Tern's separator.
        if (element?.querySelector('.cb-inbox-item-author .cb-inbox-item-kind')) label = label.replace(' · ', '');
        // A diff row draws the sign and the source in different columns. Read both.
        const code = element?.matches('[data-diff-row="line"]') && element.querySelector('.cb-dt');
        if (code) {
          const sign = element.querySelector('.cb-dm');
          if (label[0].trim() !== drawnText(sign)) errors.push({ id, kind: node.kind, label, rendered: drawnText(sign) });
          if (label.slice(2).trim()) inspectLabel(code, id, node.kind, label.slice(2));
          return index;
        }
        // Plan rows draw formatted Markdown, not its notation. Check the body without its gutter.
        const planLine = element?.matches('[data-plan-row="line"]') && element.querySelector('.cb-review-line');
        if (planLine) {
          label = label.trimStart();
          if (planLine.querySelector('pre')) label = label.split('\\n').slice(1, -1).join(' ');
          else if (planLine.querySelector('hr')) return index;
          else if (planLine.querySelector('.cb-review-table')) label = label.split('|').map(cell => cell.trim()).join('');
          else label = label.replace(/^(?:#{1,6}|>|[-+*]|\\d+[.)])\\s+/, '').replace(/\\[([^\\]]+)\\]\\([^)]+\\)/g, '$1').replaceAll('**', '').replaceAll(String.fromCharCode(96), '');
          inspectLabel(planLine, id, node.kind, label);
          return index;
        }
        // Usage design B draws a limit row's text as its own caption. Check each part: provider, window, percent and reset.
        const limit = surface.node(node.parent ?? '')?.props.usageLimit;
        const caption = limit && !element && node.kind === 'text' ? dom.get(node.parent)?.element.querySelector('.cb-usage-limit-caption') : null;
        if (caption?.checkVisibility(visibility)) {
          const rendered = drawnText(caption);
          const parts = [limit.provider, ...label.split(' · ').map((part, i) => i ? part : part.replace(/ limit$/, ''))];
          // The percent is the caption's whole drawn strong text, so 1% does not match 81% and a hidden percent fails.
          const strong = caption.querySelector('strong');
          const percent = strong ? drawnText(strong) : '';
          const drawn = part => /^\\d+%$/.test(part) ? part === percent : rendered.includes(part);
          if (parts.some(part => !drawn(tidy(String(part))))) errors.push({ id, kind: node.kind, label, rendered });
          return;
        }
        // The closing log uses this hidden text to size its column. Keep checking its child order.
        const measurement = node.kind === 'text' && node.props.role === 'collab.close.sizing'
          && element?.parentElement?.matches('[data-role="collab.close.log"]') && getComputedStyle(element).visibility === 'hidden';
        if (label.trim() && !node.props.truncate && !node.props.clip && !measurement) inspectLabel(element, id, node.kind, label, node.props);
        const { avatar, end, foot, head, headStart, role } = node.props;
        // A review card draws the title, note and shot first, with the actions at the foot of its detail box.
        const review = node.kind === 'card' && ['collab.view.review.handover', 'collab.view.review.sent-back'].includes(role);
        const start = review ? ['title', 'note', 'shot'].map(key => id + '.' + key)
          : node.kind === 'message' ? [avatar] : node.kind === 'overlay' ? [headStart && id + '.' + headStart, end]
          : node.kind === 'card' ? [head, end] : [];
        const last = review ? [end] : node.kind === 'overlay' ? [foot] : node.kind === 'status' ? node.children.filter(child => {
          const part = surface.node(child);
          return part?.kind === 'seg' && part.props.side === 'right';
        }) : [];
        const order = usageOrder(id, [...start.filter(child => node.children.includes(child)),
          ...node.children.filter(child => !start.includes(child) && !last.includes(child)), ...last.filter(child => node.children.includes(child))]);
        let previous = -1;
        for (const child of order) {
          // A compact tray replaces its full cards with status dots.
          if (element?.matches('.cb-tray.tier-dots') && surface.node(child)?.props.role === 'collab.view.tray.card') continue;
          const current = visit(child);
          if (current === undefined) continue;
          if (current < previous) errors.push({ id, outOfOrder: child });
          previous = current;
        }
        return index;
      }
      // Usage design B draws its head, then the limit strip, then the open tab's sections in this order.
      const usageId = root.querySelector('.cb-usage')?.closest('[data-id]')?.dataset.id;
      const usageSections = ['manage-usage', 'end', 'stats', 'usage-scope', 'days', 'merges', 'members',
        'context-legend', 'contexts', 'performance', 'activity-calendar'];
      function usageOrder(id, order) {
        if (usageId === undefined) return order;
        if (id === usageId) {
          const rank = child => {
            const at = usageSections.indexOf(child.slice(usageId.length + 1));
            return at < 0 ? usageSections.length : at;
          };
          return order.toSorted((a, b) => rank(a) - rank(b));
        }
        // A provider's limit rows go to the strip above its notes.
        if (surface.node(id)?.parent !== usageId) return order;
        const limit = child => !!surface.node(child)?.props.usageLimit;
        return [...order.filter(limit), ...order.filter(child => !limit(child))];
      }
      for (const id of surface.roots) visit(id);
      // Usage mounts only the selected tab. An element passes when some tab draws it.
      // Keep every other error from every tab.
      const tabs = Array.from(root.querySelectorAll('.cb-usage [data-usage-tab]'));
      const selected = tabs.find(tab => tab.getAttribute('aria-selected') === 'true');
      if (tabs.length > 1 && selected) {
        let missing = errors.filter(error => error.missing);
        const kept = new Map(errors.filter(error => !error.missing).map(error => [JSON.stringify(error), error]));
        for (const tab of tabs) {
          if (tab === selected) continue;
          tab.click();
          await tick();
          dom = indexDom();
          errors = [];
          for (const id of surface.roots) visit(id);
          for (const error of errors) if (!error.missing) kept.set(JSON.stringify(error), error);
          const still = new Set(errors.filter(error => error.missing).map(error => error.id));
          missing = missing.filter(error => still.has(error.id));
        }
        selected.click();
        await tick();
        errors = [...missing, ...kept.values()];
      }
      return errors;
    }
    // A probe's prepare(root) can break the drawn page before the content check.
    window.drawRecording = async (records, sheetText, dark = false, reader = false, { liveMemberBar = false, panelWidthKey, prepare } = {}) => {
      window.recording?.dispose();
      let kinds;
      window.recordingSent = [];
      const roles = liveMemberBar ? { 'collab.member-bar': memberBar } : undefined;
      window.recording = mountTsp(host, { dark, reader, roles, panelWidthKey, css: programCss, send: message => {
        window.recordingSent.push(message);
        if (message.verb === 'r' && message.body.r === 'hello') kinds = message.body.kinds;
      } });
      for (const record of records) window.recording.accept(webReplayRoles(record));
      await tick();
      const root = host.querySelector('.tsp-surface')?.shadowRoot;
      if (!root) return null;
      const unsupported = [...root.querySelectorAll('.cb-unsupported')].map(node => node.dataset.kind);
      if (sheetText == null) return unsupported;
      // Check additions in every frame, even when the last frame has removed the node.
      const addedKinds = new Set();
      const added = node => { addedKinds.add(node.k); node.c?.forEach(added); };
      for (const message of records) if (message.dir === 'out' && message.verb === 'f') {
        for (const op of message.body.ops) if (op[0] === 'add') added(op[4]);
      }
      unsupported.push(...[...addedKinds].filter(kind => !kinds?.includes(kind)));
      const scope = root.querySelector('[data-scope]').dataset.scope;
      const report = scopeSheet(sheetText, scope, 0);
      const actual = report.selectors.map(selector => !!root.querySelector(selector));
      const copy = document.createDocumentFragment();
      for (const child of root.children) copy.append(child.cloneNode(true));
      for (const node of copy.querySelectorAll('[data-kind]')) if (/^[\\w-]+$/.test(node.dataset.kind)) node.classList.add('cb-' + node.dataset.kind);
      prepare?.(root);
      return { unsupported, content: await inspectContent(records, root),
        selectors: report.selectors.map((selector, i) => [selector, actual[i] ? 2 : copy.querySelector(selector) ? 1 : 0]), dropped: report.dropped };
    };
  })()`);
}

export async function verifyStandalone({ base, shots, capture, evaluate, send }) {
  assert.deepEqual(await evaluate(`(() => {
    const root = document.querySelector('.tsp-surface').shadowRoot;
    const labels = { station: 'Field station 7', instruments: 'Instruments ready', log: 'No observations yet', footer: 'Readings saved on this device' };
    return Array.from(root.querySelectorAll('[data-id]')).filter(node => Object.hasOwn(labels, node.dataset.id))
      .filter(node => node.textContent.includes(labels[node.dataset.id])).map(node => node.dataset.id);
  })()`), ["station", "instruments", "log", "footer"], "the independent program keeps its text and order");
  assert.equal(await evaluate(`document.querySelector('.tsp-surface').shadowRoot.querySelector('.cb-surface').dataset.mode`), "screen");
  if (shots) await capture("standalone");

  if (process.env.COLLAB_WEB_INSPECTOR === "1") {
    await send("Page.navigate", { url: `${base}/framework.html?corpus` });
    await evaluate(`(async () => {
      for (let i = 0; i < 100 && document.querySelector('#timeline')?.hidden !== false; i++) await new Promise(r => setTimeout(r, 20));
    })()`);
    assert.deepEqual(await evaluate(`(() => {
      const scenes = document.querySelector('#scenes');
      return [scenes.options.length - 1, scenes.value];
    })()`), [31, "group.jsonl"]);
    assert.deepEqual(await evaluate(`(async () => {
      await document.fonts.ready;
      const reader = document.querySelector('.tsp-surface').shadowRoot.querySelector('.cb-reader');
      const style = getComputedStyle(reader);
      return [reader.dataset.mode, style.fontSize, style.lineHeight, style.fontFamily === getComputedStyle(document.body).fontFamily, document.fonts.size];
    })()`), ["inline", "14px", "20px", true, 0], "Collab recordings use local system fonts and the live Reader layout");
    await evaluate(`(() => {
      const scenes = document.querySelector('#scenes');
      scenes.value = 'paper-kite.jsonl';
      scenes.dispatchEvent(new Event('change'));
    })()`);
    const state = async () => evaluate(`(async () => {
      await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
      const frame = document.querySelector('#frame');
      const root = document.querySelector('.tsp-surface')?.shadowRoot;
      return [frame.valueAsNumber, Number(frame.max), !!root?.querySelector('[data-id="main.13.plan"]')];
    })()`);
    let last;
    for (let i = 0; i < 50; i++) {
      last = await state();
      if (last[1] > 1) break;
    }
    assert.ok(last[1] > 1);
    assert.deepEqual(last, [last[1], last[1], true], "the last drawn frame remains after the close record");
    await evaluate(`document.querySelector('#frame').focus()`);
    for (const [key, windowsVirtualKeyCode, expected] of [["Home", 36, [1, last[1], false]], ["End", 35, last]]) {
      await send("Input.dispatchKeyEvent", { type: "rawKeyDown", key, code: key, windowsVirtualKeyCode });
      await send("Input.dispatchKeyEvent", { type: "keyUp", key, code: key, windowsVirtualKeyCode });
      assert.deepEqual(await state(), expected, key);
    }
    console.log("Chromium: the SDK inspector lists all recordings and seeks backward and forward through Paper Kite");
    if (shots) await capture("inspector");
  }
}
