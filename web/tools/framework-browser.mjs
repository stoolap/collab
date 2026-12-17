// CHROMIUM=/path/to/chrome sh web/browser.sh [http://127.0.0.1:PORT] [corpus-dir shot-dir [kind ...]]
// READER_SHOTS=1 captures inline corpus recordings in Reader at two widths and in both themes.
// PALETTE_SHOTS=1 checks the palette and captures both themes. Pass the SDK corpus and shot directory.
// Without an address, start Vite in this process. No automation package or live account is needed.
import assert from "node:assert/strict";
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { launchChromium, onInterrupt } from "./chromium.mjs";
import { imagesReady, verifyImages, verifyPreview } from "./image-browser.mjs";
import { verifyMemberHeader, verifyPanelStreams } from "./member-browser.mjs";
import { ownedCwd } from "./owned-directory.mjs";
import { pageFault } from "./page-faults.mjs";
import { verifyRoleLayouts } from "./role-browser.mjs";
import { verifyPalette } from "./theme-browser.mjs";

const args = process.argv.slice(2);
let base = args[0]?.includes("://") ? args.shift() : undefined;
const [corpusArg, shotsArg, ...kinds] = args;
const caller = process.env.COLLAB_WEB_BROWSER_CALLER || process.cwd();
const corpus = corpusArg && resolve(caller, corpusArg);
const shots = shotsArg && resolve(caller, shotsArg);
const ownWork = ownedCwd(7, "..");
const corpusRecords = new Map();
const requests = [], faults = [];
let vite, browser, closing;
function close() {
  return closing ??= (async () => {
    try { await Promise.all([browser?.close(), vite?.close()]); }
    finally { ownWork?.remove(); }
  })();
}
const offInterrupt = onInterrupt(close);
run: try {
  if (base) assert.match(base, /^http:\/\/127\.0\.0\.1:\d+$/);
  else {
    const { createServer } = await import("vite");
    vite = await createServer({ clearScreen: false, server: { host: "127.0.0.1", port: 0 } });
    await vite.listen();
    base = `http://127.0.0.1:${vite.httpServer.address().port}`;
    console.log(`Vite: ${base}`);
  }
  const corpusGestures = JSON.parse(readFileSync(new URL("../fixtures/corpus-gestures.json", import.meta.url), "utf8"));
  // Keep the profile next to the web root so pruning can recover it after SIGKILL.
  browser = launchChromium({ profileRoot: ownWork?.path, timeout: 60000, onEvent(message) {
    if (message.method === "Network.requestWillBeSent") requests.push(message.params.request.url);
    const fault = pageFault(message);
    if (fault) faults.push(fault);
  } });
  const send = await browser.page();
  const evaluate = async expression => {
    const result = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
    if (result.exceptionDetails) throw new Error(result.exceptionDetails.exception?.description ?? result.exceptionDetails.text);
    return result.result.value;
  };
  const capture = async name => {
    const { data } = await send("Page.captureScreenshot", { format: "png" });
    writeFileSync(join(shots, `${name}.png`), Buffer.from(data, "base64"));
  };
  // Block even a regression's requests before they leave the process. Count the attempts below.
  await send("Network.enable");
  await send("Log.enable");
  await send("Runtime.enable");
  // Chromium checks ARIA, as a screen reader would find it, only while its accessibility tree is on.
  await send("Accessibility.enable");
  await send("Network.setBlockedURLs", { urls: ["*tsp-test-load*"] });
  await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
  await send("Page.navigate", { url: `${base}/framework.html` });
  await evaluate(`(async () => { for (let i = 0; i < 100 && !document.querySelector(".tsp-surface"); i++) await new Promise(r => setTimeout(r, 20)); })()`);
  assert.deepEqual(await evaluate(`(() => {
    const root = document.querySelector('.tsp-surface').shadowRoot;
    const labels = { station: 'Field station 7', instruments: 'Instruments ready', log: 'No observations yet', footer: 'Readings saved on this device' };
    return Array.from(root.querySelectorAll('[data-id]')).filter(node => Object.hasOwn(labels, node.dataset.id))
      .filter(node => node.textContent.includes(labels[node.dataset.id])).map(node => node.dataset.id);
  })()`), ["station", "instruments", "log", "footer"], "the independent program keeps its text and order");
  assert.equal(await evaluate(`document.querySelector('.tsp-surface').shadowRoot.querySelector('.sf-surface').dataset.mode`), "screen");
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
      const reader = document.querySelector('.tsp-surface').shadowRoot.querySelector('.sf-reader');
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

  const result = await evaluate(`(async () => {
    const { mountTsp } = await import('/src/tsp/index.tsx');
    const { Replay } = await import('/src/engine/replay.ts');
    const { scopeSheet } = await import('/src/tsp/sheet.ts');
    const host = document.createElement('main');
    const outside = document.createElement('div');
    outside.className = 'probe';
    document.body.replaceChildren(outside, host);
    const sent = [];
    const tsp = mountTsp(host, { dark: false, send: msg => sent.push(msg.body) });
    const out = (verb, body) => tsp.accept({ dir: 'out', verb, body });
    const attach = id => {
      out('o', { id });
      out('f', { sf: id, s: 1, ops: [['add', 'main', id, null, { id: 'main', k: 'col', c: [
        { id: 'node', k: 'col', p: { class: 'probe', actions: { click: 'next' } }, c: [
          { id: 'inner', k: 'empty', p: { class: 'inner', title: '<script>window.scriptRan=true</script>' } },
          { id: 'divider', k: 'row', p: { gap: 'md', align: 'end' }, c: [{ id: 'spacer', k: 'spacer', p: { size: 'lg' } }] },
        ] },
      ] }]] });
    };
    const tick = () => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
    const root = id => host.querySelector('[data-tsp-surface="' + id + '"]').shadowRoot;
    const probe = id => root(id).querySelector('.probe');
    const prop = (id, key) => getComputedStyle(probe(id)).getPropertyValue(key);
    const sheet = (sf, name, css) => out('s', { sf, name, css });
    const missing = '/tsp-test-load';
    const escaped = 'u' + String.fromCharCode(92) + '72 l(' + missing + ')';
    attach('one'); attach('two');
    sheet('one', 'a', '@import "' + missing + '"; @font-face {font-family: Bad; src:url(' + missing + ')} ' +
      '@keyframes pulse{to{opacity:.8}} .probe,:is(.absent,.missing) {animation:pulse 1s; position:fixed; color:rgb(20,30,40);' +
      'background-image:url(' + missing + '); --unsafe:' + escaped + '; --images:image-set("' + missing + '" 1x);' +
      '@media (min-width: 1px) { & > .inner { padding-left: 19px; position: var(--pos); } } }');
    await tick();
    const sanitized = { position: prop('one','position'), image: prop('one','background-image'), custom: prop('one','--unsafe'),
      nested: getComputedStyle(root('one').querySelector('.inner')).position,
      row: getComputedStyle(root('one').querySelector('.sf-row')).gap,
      spacer: root('one').querySelector('.sf-spacer').getBoundingClientRect().height };
    sheet('one', 'b', '.probe{color:rgb(21,31,41)}');
    sheet('one', 'a', '@keyframes pulse{to{opacity:.7}} .probe{animation:pulse 1s; color:red; @media (min-width: 1px) { & > .inner { padding-left: 19px } } }');
    sheet('two', 'a', '@keyframes pulse{to{opacity:.4}} .probe{animation-name:pulse}');
    await tick();
    const styled = { color: prop('one','color'), other: prop('two','color'), outside: getComputedStyle(outside).color,
      animation: [prop('one','animation-name'), prop('two','animation-name')],
      nested: getComputedStyle(root('one').querySelector('.inner')).paddingLeft,
      script: !!window.scriptRan || !!root('one').querySelector('script') };
    let hidden = false;
    Object.defineProperty(document, 'hidden', { configurable:true, get: () => hidden });
    const visible = () => document.dispatchEvent(new Event('visibilitychange'));
    hidden = true; visible();
    sheet('one', 'b', '.probe{color:rgb(22,32,42)}');
    const unseen = prop('one', 'color');
    hidden = false; visible();
    await tick();
    const shown = prop('one','color');
    sheet('one', 'b', null);
    await tick();
    const removed = prop('one','color');
    const first = probe('one');
    first.dispatchEvent(new PointerEvent('pointerdown', { bubbles:true, composed:true }));
    out('x', { id:'one' });
    attach('one');
    await tick();
    probe('one').dispatchEvent(new MouseEvent('click', { bubbles:true, detail:1 }));
    const reopened = { sheets: root('one').adoptedStyleSheets.length, actions: sent.filter(event => event.ev === 'action').length };
    const rejected = sent.filter(event => event.ev === 'error').map(event => event.msg);
    tsp.dispose();
    host.style.height = '480px';
    const screen = mountTsp(host, { reader: true, send() {} });
    screen.accept({ dir: 'out', verb: 'o', body: { id: 'layout', mode: 'screen' } });
    screen.accept({ dir: 'out', verb: 'f', body: { sf: 'layout', s: 1, ops: [
      ['add', 'main', 'layout', null, { id: 'main', k: 'col', p: { gap: 'none', hidden: true, class: 'ignored' }, c: [
        { id: 'split', k: 'split', p: { dir: 'col', grow: 1 }, c: [
          { id: 'card', k: 'card', p: { icon: 'check' } },
          { id: 'section', k: 'section', p: { head: 'Details' }, c: [{ id: 'line', k: 'rule', p: { label: 'Ready' } }] },
        ] },
      ] }],
      ['add', 'dock', 'layout', null, { id: 'dock', k: 'col', c: [
        { id: 'footer', k: 'spacer', p: { size: 'lg' } }, { id: 'extra', k: 'spacer', p: { size: 'lg' } },
      ] }],
    ] } });
    await tick();
    const layout = root('layout');
    const height = selector => layout.querySelector(selector).getBoundingClientRect().height;
    const css = selector => getComputedStyle(layout.querySelector(selector));
    const dimensions = { view: height('.sf-main-viewport'), split: height('.sf-split'), dock: height('.sf-dock'),
      gaps: ['main', 'dock', 'layer'].map(id => css('.sf-' + id).rowGap),
      cardPadding: css('.sf-card.nohead .sf-card-body').padding, cardGap: css('.sf-card-body').gap,
      sectionGap: css('.sf-section-body').gap, splitPadding: css('.sf-split-body').padding };
    screen.accept({ dir: 'out', verb: 'f', body: { sf: 'layout', s: 2, ops: Array.from({ length: 30 }, (_, i) => {
      const id = 'line-' + i;
      return ['add', id, 'main', null, { id, k: 'spacer', p: { size: 'lg' } }];
    }) } });
    const widths = [];
    for (const width of [360, 900]) {
      host.style.width = width + 'px';
      await tick();
      const view = layout.querySelector('.sf-main-viewport');
      view.scrollTop = 0;
      const rect = selector => layout.querySelector(selector).getBoundingClientRect();
      const surface = rect('.sf-surface'), dock = rect('.sf-dock'), layer = rect('.sf-layer');
      const first = rect('.sf-main > :first-child'), scroller = rect('.sf-main-viewport');
      widths.push({
        inset: [first.left - surface.left, surface.right - scroller.right, first.top - scroller.top],
        dock: [dock.left - surface.left, surface.bottom - dock.bottom, dock.top - scroller.bottom],
        layer: [layer.left - surface.left, layer.top - surface.top, surface.bottom - layer.bottom],
        scrolls: view.scrollHeight > view.clientHeight && view.scrollWidth === view.clientWidth,
      });
    }
    screen.dispose();
    host.style.height = '';
    host.style.width = '';
    delete document.hidden;
    function inspectContent(records, root) {
      let surface;
      const replay = new Replay({ kinds: {}, roles: [], pending: { kinds: {}, roles: [] } }, {
        update: model => { surface = model; }, close: () => {}, warn: () => {},
      });
      for (const record of records) replay.accept(record);
      const nodes = Array.from(root.querySelectorAll('[data-id]'));
      const dom = new Map(nodes.map((element, index) => [element.dataset.id, { element, index }]));
      const errors = [];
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
      function visit(id) {
        const node = surface.node(id);
        if (!node || node.props.hidden) return;
        const { element, index } = dom.get(id) ?? {};
        // These wrappers deliberately hide content without removing it from the tree.
        if (element?.closest('.sf-folded, .sf-tool-body[hidden], .sf-agent-kids[hidden], .sf-toast')) return;
        // The compact tray omits its preview, other cards or extra card detail.
        if (element?.closest('.sf-tray.tier-dots .sf-tray-peek, .sf-tray.tier-row :is(.sf-tray-card:not(.line), [data-role="omp.tray.meta"])')) return;
        // The composer shows its viewing label only when the tray cannot show it.
        if (element?.closest('[data-role="omp.composer.focus"]') && root.querySelector('.sf-tray.viewing:not(.crumb, .tier-dots) .sf-tray-card.viewed')) return;
        const label = plain(node.kind === 'button' || node.kind === 'text' ? node.props.text : node.kind === 'item' ? node.props.label : '');
        if (label.trim() && !node.props.truncate && !node.props.clip) {
          if (!element) errors.push({ id, kind: node.kind, missing: true, label });
          else if (!element.checkVisibility(visibility)) errors.push({ id, kind: node.kind, hidden: true, label });
          else {
            const rendered = drawnText(element);
            if (!rendered.includes(tidy(label))) errors.push({ id, kind: node.kind, label, rendered });
            if (node.kind === 'button' && !element.matches('button, [role="button"]')) errors.push({ id, kind: node.kind, notAButton: true });
          }
        }
        const { avatar, end, foot } = node.props;
        // These slots place named children outside the normal body order.
        const slots = node.kind === 'message' ? [avatar] : node.kind === 'overlay' ? [end, foot] : [];
        const order = [slots[0], ...node.children.filter(child => !slots.includes(child)), slots[1]].filter(child => node.children.includes(child));
        let previous = -1;
        for (const child of order) {
          // A compact tray replaces its full cards with status dots.
          if (element?.matches('.sf-tray.tier-dots') && surface.node(child)?.props.role === 'omp.tray.card') continue;
          const current = visit(child);
          if (current === undefined) continue;
          if (current < previous) errors.push({ id, outOfOrder: child });
          previous = current;
        }
        return index;
      }
      for (const id of surface.roots) visit(id);
      return errors;
    }
    window.drawRecording = async (records, sheetText, dark = false, reader = false) => {
      window.recording?.dispose();
      let kinds;
      window.recording = mountTsp(host, { dark, reader, send: message => {
        if (message.verb === 'r' && message.body.r === 'hello') kinds = message.body.kinds;
      } });
      for (const record of records) window.recording.accept(record);
      await tick();
      const root = host.querySelector('.tsp-surface')?.shadowRoot;
      if (!root) return null;
      const unsupported = [...root.querySelectorAll('.sf-unsupported')].map(node => node.dataset.kind);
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
      for (const node of copy.querySelectorAll('[data-kind]')) if (/^[\\w-]+$/.test(node.dataset.kind)) node.classList.add('sf-' + node.dataset.kind);
      return { unsupported, content: inspectContent(records, root),
        selectors: report.selectors.map((selector, i) => [selector, actual[i] ? 2 : copy.querySelector(selector) ? 1 : 0]), dropped: report.dropped };
    };
    return { styled, unseen, shown, removed, reopened, rejected, sanitized, dimensions, widths };
  })()`);
  assert.equal(result.styled.color, "rgb(21, 31, 41)");
  assert.notEqual(result.styled.color, result.styled.other);
  assert.notEqual(result.styled.color, result.styled.outside);
  assert.equal(result.styled.nested, "19px");
  assert.equal(result.styled.script, false);
  assert.deepEqual(result.sanitized, { position: "static", image: "none", custom: "", nested: "static", row: "10px", spacer: 20 });
  assert.deepEqual(result.dimensions, { view: 416, split: 404, dock: 44, gaps: ["16px", "4px", "normal"],
    cardPadding: "10px 12px", cardGap: "8px", sectionGap: "8px", splitPadding: "10px 12px" });
  for (const width of result.widths) {
    assert.deepEqual(width, { inset: [10, 10, 6], dock: [10, 10, 0], layer: [10, 10, 10], scrolls: true });
  }
  assert.equal(new Set(result.styled.animation).size, 2);
  assert.ok(result.styled.animation.every(name => name.startsWith("sf")));
  assert.equal(result.unseen, result.styled.color);
  assert.equal(result.shown, "rgb(22, 32, 42)");
  assert.equal(result.removed, "rgb(255, 0, 0)");
  assert.deepEqual(result.reopened, { sheets: 0, actions: 0 });
  assert.equal(result.rejected.length, 1);
  for (const reason of ["@import", "@font-face", "position", "background-image", "--unsafe", "--images"]) assert.ok(result.rejected[0].includes(reason), reason);
  assert.deepEqual(requests.filter(url => url.includes("tsp-test-load")), []);
  await verifyPanelStreams(evaluate);
  await verifyMemberHeader(evaluate);
  if (process.env.PALETTE_SHOTS === "1") {
    assert.ok(corpus && shots, "PALETTE_SHOTS needs the SDK corpus and screenshot directory");
    await verifyPalette({ corpus, base, capture, evaluate, send });
    break run;
  }
  const contentProbe = async css => {
    const records = [
      { dir: "out", verb: "o", body: { id: "test" } },
      { dir: "out", verb: "s", body: { sf: "test", name: "test", css } },
      { dir: "out", verb: "f", body: { sf: "test", s: 1, ops: [["add", "main", "test", null, {
        id: "main", k: "col", c: [
          { id: "probe", k: "button", p: { text: "Visible button" } },
          { id: "hidden", k: "button", p: { text: "Intentionally hidden", hidden: true } },
        ],
      }]] } },
    ];
    const drawn = await evaluate(`window.drawRecording(${JSON.stringify(records)}, ${JSON.stringify(css)})`);
    return drawn.content;
  };
  assert.deepEqual(await contentProbe(""), []);
  assert.deepEqual(await contentProbe('[data-id="probe"] { display: none }'), [
    { id: "probe", kind: "button", hidden: true, label: "Visible button" },
  ]);
  assert.deepEqual(await contentProbe('[data-id="probe"] .sf-btn-label { display: none }'), [
    { id: "probe", kind: "button", label: "Visible button", rendered: "" },
  ]);
  console.log("Chromium: scope, nested styles, animation names, CSS rejection, visibility, deletion and close/reopen passed");
  console.log("Chromium: screen split, dock, padding and gaps passed", result.dimensions);

  const receipt = readFileSync(new URL("../fixtures/turn-receipt.jsonl", import.meta.url), "utf8").trim().split("\n").map(JSON.parse);
  for (const width of [1100, 360]) for (const dark of [false, true]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height: 420, deviceScaleFactor: 1, mobile: false });
    const layout = await evaluate(`(async () => {
      await window.drawRecording(${JSON.stringify(receipt)}, null, ${dark}, true);
      const root = document.querySelector('main .tsp-surface').shadowRoot;
      const part = (suffix = '') => root.querySelector('[data-role="omp.fleet.receipt' + suffix + '"]');
      const box = node => node.getBoundingClientRect();
      const card = box(part()), head = box(part('.head')), line = box(part('.line'));
      const show = box(part('.acts').querySelector('button'));
      const name = box(part('.name')), verb = box(part('.verb')), meta = box(part('.meta'));
      return {
        spaced: follows(name, verb) && follows(verb, meta),
        startsTogether: name.top < show.bottom && name.bottom > show.top,
        sameLine: Math.abs(name.top - verb.top) <= 1 && Math.abs(verb.top - meta.top) <= 1,
        fits: head.right < show.left && Math.abs(show.right - card.right) <= 1 && card.right <= ${width},
        changesBelow: line.height > 0 && line.top >= Math.max(head.bottom, show.bottom),
        theme: getComputedStyle(root.querySelector('.sf-surface')).colorScheme,
      };
      function follows(a, b) { return b.top >= a.bottom || b.left > a.right; }
    })()`);
    if (shots) await capture(`turn-receipt-${width}-${dark ? "dark" : "light"}`);
    assert.equal(layout.theme, dark ? "dark" : "light");
    assert.ok(layout.spaced && layout.startsTogether && layout.fits && layout.changesBelow && (width === 360 || layout.sameLine),
      `${width}px ${dark ? "dark" : "light"} turn receipt: ${JSON.stringify(layout)}`);
  }
  console.log("Chromium: turn receipt gaps, Show alignment and file line passed at 1100 and 360 pixels");

  for (const width of [360, 768, 1100, 1920]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height: 440, deviceScaleFactor: 1, mobile: false });
    const reader = await evaluate(`(async () => {
      const region = (id, c) => ['add', id, 'reader', null, { id, k: 'col', c }];
      const text = (id, value) => ({ id, k: 'text', p: { text: value } });
      const records = [
        { dir: 'out', verb: 'o', body: { id: 'reader', role: 'demo.chat' } },
        { dir: 'out', verb: 'f', body: { sf: 'reader', s: 1, ops: [
          region('main', [text('prose', 'A message'), text('second', 'Another message'),
            { id: 'source', k: 'code', p: { text: 'fn main() {}' } }]),
          region('dock', [
            { id: 'permission', k: 'tool', p: { title: 'Run', status: 'ask', ask: { text: 'A long permission\\n'.repeat(80) } } },
            { id: 'composer', k: 'col', p: { role: 'omp.editor' }, c: [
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
      const main = rect('.sf-main'), editor = rect('[data-id="entry"]'), bar = rect('[data-id="bar"]');
      const dock = rect('.sf-dock'), button = rect('.sf-tool-ask-btn'), summary = item('.sf-tool-ask-text');
      return { width: main.width, aligned: Math.abs(main.left + main.right - editor.left - editor.right) <= 2,
        gap: getComputedStyle(item('.sf-main')).rowGap,
        barBottom: bar.bottom <= dock.bottom, bottomGap: rect('.sf-surface').bottom - rect('[data-composer-part="composer"]').bottom,
        editor: editor.height, scroll: summary.scrollHeight > summary.clientHeight && summary.clientHeight > 0,
        allow: button.height > 0 && button.bottom < editor.top,
        spill: item('.sf-main-viewport').scrollWidth > item('.sf-main-viewport').clientWidth,
        prose: font('[data-id="prose"]'), input: font('[data-id="entry"]'), code: font('[data-id="source"]') };
    })()`);
    assert.equal(reader.gap, "20px");
    assert.ok(width >= 1100 ? reader.width === 880 : reader.width < width);
    assert.ok(reader.aligned && reader.editor > 0 && reader.barBottom && reader.scroll && reader.allow && !reader.spill, JSON.stringify(reader));
    assert.equal(reader.bottomGap, 10, "short window keeps room for the permission and draft");
    if (shots && (width === 360 || width === 1100)) {
      await capture(`composer-permission-${width}-light`);
      await evaluate(`(() => { document.querySelector('.tsp-surface').shadowRoot.querySelector('.sf-surface').dataset.theme = 'dark'; })()`);
      await capture(`composer-permission-${width}-dark`);
    }
    assert.equal(reader.prose, reader.input);
    assert.match(reader.prose, /system-ui/);
    assert.match(reader.code, /monospace/);
  }
  await evaluate(`window.recording.dispose(); document.querySelector('main').style.width = document.querySelector('main').style.height = ''`);
  await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
  console.log("Chromium: Reader alignment, fixed composer, permission scrolling and typography passed at four widths");

  // #26916's dock as collab draws it (fixtures/dock.jsonl): four checks, the status row with a long task, eleven
  // members and a suggestion, with the tray at its start, scrolled into the middle and at its end. The checks
  // stand at 51.7s, 1m 20s, 10m 20s and 12h 05m. The composer views a member and goes back at the same width:
  // the Main column narrows the strip, and the cards fit it again.
  const ages = { c2066: 51_700, c2080: 80_000, c2083: 620_000, c2075: 43_500_000 };
  const aged = node => {
    if (!node || typeof node !== "object") return;
    const check = /^dock\.checks\.(c\d+)\.time$/.exec(node.id ?? "");
    if (check) node.p.stopped = ages[check[1]];
    const member = /^dock\.tray\.(fable|web1|opus)\.head\.time$/.exec(node.id ?? "");
    if (member) node.p.stopped = { fable: 59_900, web1: 85_000, opus: 3_723_000 }[member[1]];
    if (node.id === "dock.tray.fable.meta.stats") Object.assign(node.p, { value: 1, label: "100%" });
    if (node.id === "dock.tray.fable.meta.runs.0") node.p.text = "TyPQ gypq çığ";
    Object.values(node).forEach(aged);
  };
  const dockRecords = readFileSync(new URL("../fixtures/dock.jsonl", import.meta.url), "utf8").trim().split("\n").map(JSON.parse)
    .filter(record => record.verb !== "x");
  dockRecords.forEach(aged);
  dockRecords.find(record => record.verb === "f").body.ops.push(["focus", "dock.line.ed"]);
  const composerFocus = `(() => {
    const root = document.querySelector('.tsp-surface').shadowRoot;
    const composer = root.querySelector('[data-composer-part="composer"]');
    return [root.activeElement?.matches('textarea.sf-ime'), getComputedStyle(composer).outlineStyle];
  })()`;
  const viewing = (s, on) => JSON.stringify({ dir: "out", verb: "f", body: { sf: "s1", s, ops: [on
    ? ["add", "dock.focus", "dock.line", null, { id: "dock.focus", k: "row", p: { role: "omp.composer.focus" }, c: [
      { id: "dock.focus.agent", k: "text", p: { role: "omp.composer.agent", text: "@luna" } },
      { id: "dock.focus.exit", k: "text", p: { role: "omp.composer.exit", text: "Back" } }] }]
    : ["del", "dock.focus"]] } });
  for (const width of [360, 768, 1100, 1920]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
    await evaluate(`window.drawRecording(${JSON.stringify(dockRecords)}, null, false, true)`);
    if (width === 1100) {
      const point = await evaluate(`(() => {
        const root = document.querySelector('.tsp-surface').shadowRoot;
        const editor = root.querySelector('.sf-editor').getBoundingClientRect();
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
      const pill = root.querySelector('[data-role="omp.hud.todo"] .sf-ck-pill');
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
      const label = root.querySelector('[data-id="dock.tray.fable.meta.runs.0"]');
      const card = label.closest('.sf-tray-card');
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
      const pill = root.querySelector('[data-role="omp.hud.todo"] .sf-ck-pill');
      pill.click();
      await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
      const card = root.querySelector('.sf-ck-pop');
      const pop = card.getBoundingClientRect(), label = pill.getBoundingClientRect();
      const max = () => parseFloat(getComputedStyle(card).maxHeight);
      const capped = max() === 420;
      card.style.setProperty('--theme-task-list-height', '40px');
      const themed = max() === 40;
      card.style.setProperty('--theme-task-list-height', '10000px');
      const placed = max() === parseFloat(card.style.getPropertyValue('--ck-room')) && max() < 700;
      card.style.removeProperty('--theme-task-list-height');
      return { inside: pop.left >= 0 && pop.right <= innerWidth && pop.top >= 0, above: pop.bottom <= label.top,
        capped, themed, placed };
    })()`);
    assert.deepEqual(await openList(), { inside: true, above: true, capped: true, themed: true, placed: true }, `task list at ${width}px`);
    if (shots) {
      await capture(`dock-${width}-open-dark`);
      await evaluate(`window.drawRecording(${JSON.stringify(dockRecords)}, null, false, true)`);
      await openList();
      await capture(`dock-${width}-open`);
    }
  }
  for (const dark of [false, true]) {
    await evaluate(`window.drawRecording(${JSON.stringify(dockRecords)}, null, ${dark}, true)`);
    const colors = await evaluate(`(async () => {
      const extras = 'dock.line.bar.extras';
      window.recording.accept({ dir: 'out', verb: 'f', body: { sf: 's1', s: 2, ops: [
        ['set', extras + '.unread', { text: [{ t: 'messages · 1 new', s: 'warning' }], tone: 'warning' }],
        ['add', extras + '.restart', extras, null, { id: extras + '.restart', k: 'seg',
          p: { text: 'Code is newer', icon: 'repeat', tone: 'success', side: 'right' } }],
      ] } });
      await new Promise(r => requestAnimationFrame(r));
      const root = document.querySelector('.tsp-surface').shadowRoot;
      const color = (suffix, part) => getComputedStyle(root.querySelector('[data-id="' + extras + suffix + '"] ' + part)).color;
      const gray = color('.crew', '.sf-seg-t');
      return { neutral: ['.sf-seg-t', '.sf-seg-ic'].every(part => color('.restart', part) === gray),
        semantic: color('.unread', '.sf-seg-ic') === gray && color('.unread', '.sf-run') !== gray };
    })()`);
    assert.deepEqual(colors, { neutral: true, semantic: true }, `composer bar in ${dark ? "dark" : "light"} mode`);
  }
  await send("Emulation.setDeviceMetricsOverride", { width: 1100, height: 700, deviceScaleFactor: 1, mobile: false });
  for (const dark of [false, true]) {
    await evaluate(`window.drawRecording(${JSON.stringify(dockRecords)}, null, ${dark}, true)`);
    const point = await evaluate(`(() => {
      const root = document.querySelector('.tsp-surface').shadowRoot;
      const b = root.querySelector('.sf-tray-card').getBoundingClientRect();
      return { x: b.left + b.width / 2, y: b.top + b.height / 2 };
    })()`);
    if (shots) await capture(`tray-start-${dark ? "dark" : "light"}`);
    for (const type of ["mousePressed", "mouseReleased"])
      await send("Input.dispatchMouseEvent", { ...point, type, button: "left", clickCount: 1 });
    const selected = await evaluate(`(() => {
      const root = document.querySelector('.tsp-surface').shadowRoot;
      const card = root.querySelector('.sf-tray-card[aria-selected="true"]');
      const meter = card?.querySelector('.sf-mt-lbl');
      return { card: card?.dataset.id, fill: card && getComputedStyle(card).backgroundColor,
        meter: meter?.textContent, inset: meter && Math.round(card.getBoundingClientRect().right - meter.getBoundingClientRect().right) };
    })()`);
    assert.equal(selected.card, "dock.tray.fable");
    assert.notEqual(selected.fill, "rgba(0, 0, 0, 0)");
    assert.deepEqual([selected.meter, selected.inset], ["100%", 12], "the whole label sits 12 px inside the separator");
    if (shots) await capture(`tray-selected-${dark ? "dark" : "light"}`);
  }
  const scrollbars = () => evaluate(`(() => {
    const root = document.querySelector('.tsp-surface').shadowRoot;
    const surface = root.querySelector('.sf-surface');
    const probe = surface.appendChild(document.createElement('i'));
    probe.style.color = 'var(--theme-scroll-thumb)';
    const thumb = getComputedStyle(probe).color;
    probe.remove();
    const all = [surface, ...surface.querySelectorAll('*')];
    return {
      color: getComputedStyle(surface).scrollbarColor, thumb,
      inherited: all.every(el => getComputedStyle(el).scrollbarColor === getComputedStyle(surface).scrollbarColor),
      wide: all.filter(el => !['thin', 'none'].includes(getComputedStyle(el).scrollbarWidth)).map(el => el.className),
      gutter: getComputedStyle(root.querySelector('.sf-main-viewport')).scrollbarGutter,
    };
  })()`);
  await evaluate(`window.drawRecording(${JSON.stringify(dockRecords)}, null, false, true)`);
  const light = await scrollbars();
  await evaluate(`(() => { document.querySelector('.tsp-surface').shadowRoot.querySelector('.sf-surface').dataset.theme = 'dark'; })()`);
  const dark = await scrollbars();
  for (const bars of [light, dark]) {
    assert.ok(bars.color === `${bars.thumb} rgba(0, 0, 0, 0)` && bars.inherited && !bars.wide.length &&
      bars.gutter === "stable both-edges", `themed thin scrollbars: ${JSON.stringify(bars)}`);
  }
  assert.notEqual(light.thumb, dark.thumb, "the scrollbar thumb follows a theme change at once");
  await send("Emulation.setEmulatedMedia", { features: [{ name: "forced-colors", value: "active" }] });
  const forced = await scrollbars();
  await send("Emulation.setEmulatedMedia", { features: [] });
  assert.equal(forced.color, "auto", `forced colors keep the browser's scrollbar: ${JSON.stringify(forced)}`);
  console.log("Chromium: thin themed scrollbars with a clear track in light and dark, browser bars under forced colors");
  async function dockAt(width, member, at) {
      const dock = await evaluate(`(async () => {
        const root = document.querySelector('.tsp-surface').shadowRoot;
        const box = el => el.getBoundingClientRect();
        const role = name => root.querySelector('[data-role="' + name + '"]');
        const inside = (outer, inner) => inner.left >= outer.left - 1 && inner.right <= outer.right + 1;
        const strip = root.querySelector('.sf-tray-strip');
        const far = strip.scrollWidth - strip.clientWidth;
        strip.scrollLeft = ${JSON.stringify(at)} === 'start' ? 0 : ${JSON.stringify(at)} === 'end' ? far : far / 2;
        for (let i = 0; i < 3; i++) await new Promise(r => requestAnimationFrame(r));
        await new Promise(r => setTimeout(r, 100));
        const composer = box(root.querySelector('[data-composer-part="composer"]'));
        const edges = [...root.querySelector('.sf-dock').children].filter(el => box(el).width > 0 && !el.matches('.sf-tray:not(.tier-dots)'))
          .map(el => [el.dataset.role, Math.round(box(el).left - composer.left), Math.round(box(el).right - composer.right)])
          .filter(([, l, r]) => Math.abs(l) > 1 || Math.abs(r) > 1);
        const activity = role('omp.hud.activity');
        const row = box(activity);
        const spaced = [...role('omp.working').children].map(box);
        const gaps = spaced.slice(1).map((b, i) => Math.round(b.left - spaced[i].right));
        const pill = activity.querySelector('.sf-ck-pill');
        const shown = [activity.querySelector('.sf-elapsed'), role('omp.working.label'), pill.querySelector('.n')]
          .every(el => box(el).width > 0 && inside(row, box(el)));
        const checks = [...root.querySelectorAll('[data-role="omp.hud.progress"]')];
        const bars = checks.map(check => box(check.children[1]));
        const times = checks.map(check => check.lastElementChild).map(el => el.scrollWidth > el.clientWidth ? 'cut ' + el.textContent : el.textContent);
        const tray = root.querySelector('.sf-tray'), trayBox = box(tray);
        const lane = box(strip);
        const fade = parseFloat(getComputedStyle(strip).getPropertyValue('--sf-tray-fade'));
        const cards = [...strip.children].map(card => [card, box(card)]);
        const whole = cards.filter(([, b]) => b.left >= lane.left - 1 && b.right <= lane.right + 1);
        const faded = whole.filter(([, b]) => tray.classList.contains('more-l') && b.left < lane.left + fade - 1
          || tray.classList.contains('more-r') && b.right > lane.right - fade + 1).length;
        const padded = whole.flatMap(([card, b]) => {
          const pad = getComputedStyle(card);
          const room = { left: b.left + parseFloat(pad.paddingLeft), right: b.right - parseFloat(pad.paddingRight) };
          return [...card.querySelectorAll('[data-role^="omp.tray."], .sf-mt-lbl')].filter(el => box(el).width > 0 && !inside(room, box(el)))
            .map(el => el.dataset.role ?? el.textContent);
        });
        const segments = [...tray.querySelectorAll('.sf-tray-segs > i')];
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
        const tinted = [...strip.querySelectorAll('.sf-tray-card[data-tone]:not([data-tone="neutral"], [data-tone="muted"])')].flatMap(card => {
          const probe = card.appendChild(document.createElement('i'));
          probe.style.color = 'var(--tc)';
          const tone = getComputedStyle(probe).color;
          probe.remove();
          return [...card.querySelectorAll('.sf-text:not([data-tone])')].filter(text => getComputedStyle(text).color === tone)
            .map(text => card.dataset.tone + ' ' + (text.dataset.role ?? text.textContent));
        });
        // Tern's task label: frameless, at most 320px or half the row, clear of the status at its left; its name
        // is cut, never hidden, and its count stays whole.
        const label = box(pill), look = getComputedStyle(pill), title = pill.querySelector('.t'), count = pill.querySelector('.n');
        const task = { wide: label.width <= Math.min(320, row.width / 2) + 0.5, clear: label.left >= box(role('omp.hud.status')).right,
          frame: look.borderTopWidth + ' ' + look.backgroundColor, name: box(title).width > 0, count: count.scrollWidth <= count.clientWidth };
        const caret = root.querySelector('.sf-caret'), hint = root.querySelector('.sf-ed-ph');
        const view = root.querySelector('.sf-main-viewport'), dockEl = root.querySelector('.sf-dock');
        return { edges, gaps: new Set(gaps).size === 1 && gaps[0] > 0, shown, cut: pill.querySelector('.t').title,
          inRow: [...activity.querySelectorAll('[data-role="omp.working"] > *, .sf-ck-pill, .sf-ck-pill > *')].every(el => box(el).width === 0 || inside(row, box(el))),
          bars: new Set(bars.map(b => Math.round(b.left) + ':' + Math.round(b.right))).size, whole: whole.length > 0, faded, padded,
          times, memberTimes: ['fable', 'web1', 'opus'].map(time), wrongShade, tinted, task,
          main: ${member} ? box(root.querySelector('.sf-tray-main')).width > 0 && lane.left > box(tray).left + 1
            : getComputedStyle(root.querySelector('.sf-tray-main')).display === 'none' && Math.round(lane.left) === Math.round(box(tray).left) + 1,
          layered: Math.abs(trayBox.left - composer.left - 8) <= 1 && Math.abs(composer.right - trayBox.right - 8) <= 1
            && parseFloat(getComputedStyle(root.querySelector('[data-composer-part="composer"]')).borderTopLeftRadius) > 10
            && trayBox.bottom > composer.top,
          bottom: Math.round(box(root.querySelector('.sf-surface')).bottom - composer.bottom),
          stop: getComputedStyle(role('omp.composer.stop')).borderRadius,
          well: getComputedStyle(root.querySelector('.sf-editor')).backgroundColor, caret: box(caret).right <= box(hint).left,
          spill: view.scrollWidth > view.clientWidth || dockEl.scrollWidth > dockEl.clientWidth || document.documentElement.scrollWidth > innerWidth };
      })()`);
      assert.deepEqual(dock, { edges: [], gaps: true, shown: true, inRow: true,
        cut: "1 · Canlı web sayfasında mesajlardaki görseller yüklenmiyor: sayfa kuralı (CSP) data: adreslerini reddediyor (from #26771)",
        bars: 1, times: ["51.7s", "1m 20s", "10m 20s", "12h 05m"], tinted: [], whole: true, faded: 0, padded: [], main: true, layered: true,
        memberTimes: ["59.9s", "1m", "1h 02m"], wrongShade: [],
        task: { wide: true, clear: true, frame: "0px rgba(0, 0, 0, 0)", name: true, count: true },
        bottom: width === 360 ? 10 : 20, stop: "50%",
        well: "rgba(0, 0, 0, 0)", caret: true, spill: false },
        `dock at ${width}px, ${member ? "viewing a member" : "main"}, tray at its ${at}`);
  }
  await evaluate(`window.recording.dispose()`);
  await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
  console.log("Chromium: the raised composer, inset tray, status and checks fit at four widths; Tab and mouse focus differ");

  if (corpus && shots && process.env.READER_SHOTS === "1") {
    for (const name of ["group", "mcp-ask", "paper-kite-permission"]) {
      const file = `${name}.jsonl`;
      if (!readdirSync(corpus).includes(file)) continue;
      const records = readFileSync(join(corpus, file), "utf8").trim().split("\n").map(JSON.parse).filter(record => record.verb !== "x");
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
    // Capture the settled frame, not an animation a headless browser just started.
    await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-reduced-motion", value: "reduce" }] });
    const used = new Map();
    const contentErrors = [];
    const files = readdirSync(corpus).filter(file => file.endsWith(".jsonl")).sort();
    for (const name of [...files.map(file => file.slice(0, -6)), ...Object.keys(corpusGestures).filter(name => corpusGestures[name].frame)]) {
      const { source = name, frame } = corpusGestures[name] ?? {};
      const file = `${source}.jsonl`;
      const records = readFileSync(join(corpus, file), "utf8").trim().split("\n").map(JSON.parse).filter(record => record.verb !== "x");
      if (frame) {
        const index = records.findIndex(record => record.dir === "out" && record.verb === "f" && record.body.s === frame);
        assert.notEqual(index, -1, `${name}: no frame ${frame}`);
        records.length = index + 1;
      }
      const css = records.find(record => record.verb === "s")?.body.css;
      assert.equal(typeof css, "string", `${file}: no stylesheet`);
      const draw = dark => evaluate(`window.drawRecording(${JSON.stringify(records)}, ${JSON.stringify(css)}, ${dark})`);
      const result = await draw(false);
      for (const [selector, matched] of result.selectors) {
        const key = selector.replace(/\[data-scope="sf\d+"\]/g, "[surface]");
        used.set(key, Math.max(used.get(key) ?? 0, matched));
      }
      assert.deepEqual(result.dropped, [], `${file}: rejected stylesheet rules`);
      assert.deepEqual(result.unsupported, [], `${file}: unsupported nodes`);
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
      const records = readFileSync(new URL(`../fixtures/kinds/${kind}.jsonl`, import.meta.url), "utf8").trim().split("\n").map(JSON.parse).filter(record => record.verb !== "x");
      for (const dark of [false, true]) {
        const unsupported = await evaluate(`window.drawRecording(${JSON.stringify(records)}, null, ${dark})`);
        assert.ok(unsupported && !unsupported.includes(kind), `Fixture did not draw ${kind}`);
        if (kind === "image") await imagesReady(evaluate, ".sf-img-frame, .av-face img", 4);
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
        return { text: label.textContent, tag: label.localName, literal: root.querySelector('.sf-lt').textContent === code,
          inserted: !!root.querySelector('img, script'), ran: window.codeRan };
      })()`);
      assert.deepEqual(output, { text: "inert link", tag: "span", literal: true, inserted: false, ran: false });
      assert.ok(!requests.some(url => url.includes("tsp-test-load.invalid/ansi")), "ANSI and code must not request external resources");
      console.log("Chromium: ANSI links do not load resources and code stays literal");
    }
    if (kinds.includes("diff")) {
      const scroll = await evaluate(`(async () => {
        const lines = ['-' + 'old'.repeat(70), '+' + 'new'.repeat(70)];
        await window.drawRecording([
          { dir: 'out', verb: 'o', body: { id: 'patch' } },
          { dir: 'out', verb: 'f', body: { sf: 'patch', s: 1, ops: [['add', 'main', 'patch', null, { id: 'main', k: 'col', c:
            ['unified', 'split'].map(mode => ({ id: mode, k: 'diff', p: { mode, wrap: false, hunks: [{ lines }] } })),
          }]] } },
        ]);
        const host = document.querySelector('.tsp-surface');
        host.style.width = '300px';
        const root = host.shadowRoot;
        const panel = root.querySelector('.sf-main-viewport');
        return { panel: panel.scrollWidth === panel.clientWidth,
          scrolls: Array.from(root.querySelectorAll('.sf-diff-body'), body => {
            body.scrollLeft = 100;
            return body.scrollLeft === 100 && body.scrollWidth > body.clientWidth && body.clientWidth <= 300;
          }) };
      })()`);
      assert.deepEqual(scroll, { panel: true, scrolls: [true, true] });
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
          ] }]]),
        ]);
        const viewport = document.querySelector('.tsp-surface').shadowRoot.querySelector('.sf-main-viewport');
        const reading = viewport.querySelector('[data-id="line-36"]');
        const reply = viewport.querySelector('[data-id="reply"]');
        const block = reply.querySelector('h2');
        const tick = () => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
        const offset = () => reading.getBoundingClientRect().top - viewport.getBoundingClientRect().top;
        viewport.scrollTop = 620;
        await tick();
        const before = { offset: offset(), scroll: viewport.scrollTop, height: viewport.scrollHeight };
        for (let i = 2; i <= 21; i++) {
          window.recording.accept(frame(i, [['text', 'reply', 'append', '\\n\\nMore words **below**.'], ['text', 'line-159', 'append', ' …more']]));
          await tick();
        }
        return { before, after: { offset: offset(), scroll: viewport.scrollTop, height: viewport.scrollHeight }, sameBlock: !!block && block === reply.querySelector('h2') };
      })()`);
      assert.ok(stable.before.scroll > 0 && stable.after.height > stable.before.height, "The fixture must scroll and grow");
      assert.ok(Math.abs(stable.after.offset - stable.before.offset) < 1, "The reading row moved");
      assert.equal(stable.after.scroll, stable.before.scroll);
      assert.equal(stable.sameBlock, true);
      console.log("Chromium: the reading row and the finished Markdown block stayed put", stable);
    }
  }

  const flow = await evaluate(`(async () => {
    const { mountTsp } = await import('/src/tsp/index.tsx');
    const host = document.createElement('main');
    host.style.width = '640px';
    document.body.replaceChildren(host);
    const sent = [];
    const tsp = mountTsp(host, { send: ({ body }) => {
      if (body.ev === 'ack') sent.push([body.s, host.firstChild.shadowRoot.querySelector('[data-id="line"]').textContent]);
      else if (body.r === 'hello' || body.ev === 'resize') sent.push(body.cols);
    } });
    const accept = (verb, body) => tsp.accept({ dir: 'out', verb, body });
    const tick = () => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
    accept('q', { q: 'hello', v: [1] });
    accept('o', { id: 's' });
    accept('f', { sf: 's', s: 1, ops: [['add', 'line', 's', null, { id: 'line', k: 'text', p: { text: 'first' } }]] });
    accept('f', { sf: 's', s: 2, ops: [['set', 'line', { text: 'second' }]] });
    await tick();
    host.style.width = '320px';
    await tick();
    tsp.dispose();
    return sent;
  })()`);
  assert.ok(flow[0] > 0 && flow[3] < flow[0], "host resize changes columns");
  assert.deepEqual([flow[1], flow[2]], [flow[0], [2, "second"]], "ACK follows the batched DOM commit");
  console.log("Chromium: hello and resize report pane width; a batched draw returns credit once");

  // Each kind fixture with recorded Tern gestures: the real mouse makes them and the web sends what Tern sent.
  const fixtures = new URL("../fixtures/kinds/", import.meta.url);
  await evaluate(`(async () => {
    const { mountTsp } = await import('/src/tsp/index.tsx');
    const host = document.createElement('main');
    host.style.height = '700px';
    document.body.replaceChildren(host);
    const tick = () => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
    window.drawKind = async (records, dark, settle = 300, { height, reader = false } = {}) => {
      window.kind?.dispose();
      window.kindEvents = [];
      if (height !== undefined) host.style.height = height + 'px';
      // Key bytes join the events as {k}, in the order they went, as the Tern recorder writes them.
      window.kind = mountTsp(host, { dark, reader, send: msg => {
        if (msg.verb === 'e' && !['ack', 'resize', 'visible', 'motion', 'theme'].includes(msg.body.ev)) window.kindEvents.push(msg.body);
        else if (msg.verb === 'k') window.kindEvents.push({ k: msg.body.data });
      } });
      for (const record of records) window.kind.accept(record);
      await tick();
      // Entry fades (a field's note) end before a shot.
      if (settle) await new Promise(r => setTimeout(r, settle));
    };
    const root = () => host.querySelector('.tsp-surface').shadowRoot;
    const element = id => [...root().querySelectorAll('[data-id]')].find(el => el.dataset.id === id);
    // A gesture names a node id, a CSS selector, or a point in Tern's window, whose layer starts at 11,50.
    window.centerOf = target => {
      const point = target.match(/^(\\d+) (\\d+)$/);
      const layer = root().querySelector('.sf-layer').getBoundingClientRect();
      if (point) return { x: layer.x + Number(point[1]) - 11, y: layer.y + Number(point[2]) - 50 };
      const el = /^[.[]/.test(target) ? root().querySelector(target) : element(target);
      if (!el) throw new Error("No element " + target);
      // As Tern's harness does, a target out of its scroller's view (a tray card) comes into view first.
      el.scrollIntoView({ block: "nearest", inline: "nearest" });
      const rect = el.getBoundingClientRect();
      return { x: rect.x + rect.width / 2, y: rect.y + rect.height / 2 };
    };
    window.focusOn = id => element(id).focus();
  })()`);
  // The bytes of keys read in one chunk or in several are the same input.
  const joinKeys = events => events.reduce((all, event) => {
    if (event.k !== undefined && all.at(-1)?.k !== undefined) all.at(-1).k += event.k;
    else all.push({ ...event });
    return all;
  }, []);
  const readKind = kind => readFileSync(new URL(`${kind}.jsonl`, fixtures), "utf8").trim().split("\n").map(JSON.parse)
    .filter(record => record.dir === "out");
  const paint = async (kind, dark, selector, read) => {
    await evaluate(`window.drawKind(${JSON.stringify(readKind(kind))}, ${dark})`);
    return evaluate(`(${read})(document.querySelector('.tsp-surface').shadowRoot, ${JSON.stringify(selector)})`);
  };
  for (const dark of [false, true]) {
    const { diff, highlighted } = await paint("item", dark, ".sf-item-label", (root, selector) => {
      const labels = ["main.add", "main.del"].map(id => root.querySelector(`[data-id="${id}"] ${selector}`));
      const diff = labels.map(label => {
        const sign = getComputedStyle(label.firstElementChild);
        return { color: sign.color, font: sign.fontFamily, normal: getComputedStyle(label).color };
      });
      return { diff, highlighted: [...labels[0].querySelectorAll("mark")].map(mark => mark.textContent).join("") };
    });
    const warning = await paint("seg", dark, '[data-id="dock.bar.spans"] .sf-seg-t', (root, selector) => {
      const label = root.querySelector(selector);
      return [getComputedStyle(label.lastElementChild).color, getComputedStyle(label).color];
    });
    if (shots) await capture(`kind-seg${dark ? "-dark" : ""}`);
    const statFont = await paint("stats", dark, '[data-id="main.four"] .sf-stat-value .sf-t-mono', (root, selector) =>
      getComputedStyle(root.querySelector(selector)).fontFamily);
    const meterColors = await paint("meter", dark, '[data-id="main.bars.parts.m"] .sf-mt-part', (root, selector) =>
      [...root.querySelectorAll(selector)].map(part => getComputedStyle(part).backgroundColor));
    assert.notEqual(diff[0].color, diff[1].color, "diff signs use distinct addition and removal colors");
    for (const sign of diff) {
      assert.notEqual(sign.color, sign.normal, "diff signs are not the default label color");
      assert.match(sign.font, /monospace/, "diff signs use a monospace font");
    }
    assert.notEqual(warning[0], warning[1], "a warning span in seg has its own color");
    assert.match(statFont, /monospace/, "a stat value uses the shared mono style");
    assert.equal(meterColors[1], diff[0].color, "the success meter fill and ins span share a palette");
    assert.equal(new Set(meterColors).size, 3, "meter parts keep distinct token colors");
    assert.equal(highlighted, "changed line", "list search highlights a match across formatted spans");
  }
  console.log("Chromium: rich spans keep the diff colors, mono and segment warning in both themes");
  // Tern's harness key commands, made with the real keyboard and IME. The harness names Ctrl `Meta` and Super `Control`.
  const harness = async (command, text) => {
    if (command === "type") {
      for (const ch of text) await send("Input.dispatchKeyEvent", { type: "keyDown", key: ch, text: ch, unmodifiedText: ch });
      return;
    }
    if (command === "preedit") return send("Input.imeSetComposition", { text, selectionStart: text.length, selectionEnd: text.length });
    if (command === "commit") return send("Input.insertText", { text });
    assert.equal(command, "key");
    const parts = text.split("+"), name = parts.pop();
    const mods = { Alt: 1, Meta: 2, Control: 4, Shift: 8 };
    const modifiers = parts.reduce((sum, part) => sum + mods[part], 0);
    const named = { Enter: 13, Tab: 9, Escape: 27, Backspace: 8, Delete: 46, Home: 36, End: 35, PageUp: 33, PageDown: 34,
      ArrowLeft: 37, ArrowUp: 38, ArrowRight: 39, ArrowDown: 40 };
    const letter = name.length === 1;
    const key = letter && modifiers & 8 ? name.toUpperCase() : name;
    const event = { key, code: letter ? `Key${name.toUpperCase()}` : name, windowsVirtualKeyCode: named[name] ?? name.toUpperCase().charCodeAt(0), modifiers };
    const text_ = name === "Enter" ? "\r" : letter && !(modifiers & 7) ? key : undefined;
    await send("Input.dispatchKeyEvent", { type: text_ ? "keyDown" : "rawKeyDown", ...event, text: text_ });
    await send("Input.dispatchKeyEvent", { type: "keyUp", ...event });
  };
  const makeGesture = async line => {
    const [gesture, id] = line.split(/ (.*)/s);
    if (gesture !== "click" && gesture !== "dblclick" && gesture !== "menu") return harness(gesture, id);
    const { x, y } = await evaluate(`window.centerOf(${JSON.stringify(id)})`);
    await send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
    const [button, buttons] = gesture === "menu" ? ["right", 2] : ["left", 1];
    for (let clickCount = 1; clickCount <= (gesture === "dblclick" ? 2 : 1); clickCount++) {
      await send("Input.dispatchMouseEvent", { type: "mousePressed", x, y, button, buttons, clickCount });
      await send("Input.dispatchMouseEvent", { type: "mouseReleased", x, y, button, buttons: 0, clickCount });
    }
  };
  const checked = [];
  const clickKind = async target => {
    const { x, y } = await evaluate(`window.centerOf(${JSON.stringify(target)})`);
    await send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
    await send("Input.dispatchMouseEvent", { type: "mousePressed", x, y, button: "left", buttons: 1, clickCount: 1 });
    await send("Input.dispatchMouseEvent", { type: "mouseReleased", x, y, button: "left", buttons: 0, clickCount: 1 });
  };
  if (kinds.includes("image")) await verifyPreview({ evaluate, send, click: clickKind, harness, capture });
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
      const pill = root.querySelector('.sf-ck-pill');
      const pop = root.querySelector('.sf-ck-pop');
      return { open: pill.getAttribute('aria-expanded') === 'true', above: !!pop &&
        pop.getBoundingClientRect().bottom <= pill.getBoundingClientRect().top,
        scrolls: !!pop && pop.scrollHeight > pop.clientHeight };
    })()`);
    await clickKind(".sf-ck-pill");
    if (shots) await capture(`task-hud-${width}`);
    assert.deepEqual(await state(), { open: true, above: true, scrolls: width === 360 }, `task list stays above its label at ${width}px`);
    await clickKind(".sf-ck-pill");
    assert.equal((await state()).open, false, "second click closes the task list");
    await clickKind(".sf-ck-pill");
    assert.equal((await state()).open, true, "reopen the task list before Escape");
    await harness("key", "Escape");
    assert.equal((await state()).open, false, "Escape closes the task list");
    await clickKind(".sf-ck-pill");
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
      return { focus: root.activeElement?.dataset.id, notice: !!root.querySelector('.sf-toast-layer .toast') };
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
    await clickKind(".sf-toast-layer .toast button");
    assert.deepEqual((await evaluate("window.kindEvents")).at(-1),
      { ev: "action", act: "open", id: "dock.footer.notice", sf: "s1" }, "the preserved notice action still works");
  }
  console.log("Chromium: the task HUD closes like Tern; notices retain their action without taking focus from sheets");
  for (const [width, height] of [[360, 640], [1000, 440], [1440, 440], [1920, 700]]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
    const out = (verb, body) => ({ dir: "out", verb, body });
    const frame = (s, ops) => out("f", { sf: "s1", s, ops });
    const draw = draft => [out("q", { q: "hello", v: [1], app: "tests", features: ["edit", "send"] }), out("o", { id: "s1", mode: "inline" }), frame(1, [
      ["add", "dock", "s1", null, { id: "dock", k: "col", c: [
        ...(width === 360 && draft.length > 100 ? [{ id: "dock.permission", k: "tool", p: { title: "Run", status: "ask",
          ask: { text: "A long permission prompt\n".repeat(80) } } }] : []),
        { id: "dock.line", k: "col", p: { role: "omp.editor" }, c: [
          { id: "dock.line.ed", k: "editor", p: { text: draft, cursor: draft.length, maxLines: 12, sendable: true } },
          { id: "dock.line.bar", k: "row", p: { role: "omp.composer.bar" }, c: [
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
    const render = draft => evaluate(`window.drawKind(${JSON.stringify(draw(draft))}, false, 0, { height: ${height}, reader: true })`);
    const layout = () => evaluate(`(async () => {
      await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
      const root = document.querySelector('.tsp-surface').shadowRoot;
      const scroll = root.querySelector('.sf-ed-scroll');
      const line = parseFloat(getComputedStyle(scroll).lineHeight);
      const dock = root.querySelector('.sf-dock').getBoundingClientRect();
      const bar = root.querySelector('[data-id="dock.line.bar"]').getBoundingClientRect();
      const card = root.querySelector('.sf-ov-card').getBoundingClientRect();
      const layer = root.querySelector('.sf-layer').getBoundingClientRect();
      const first = root.querySelector('[data-id="layer.tasks.first"]').getBoundingClientRect();
      const caret = scroll.querySelector('.sf-caret').getBoundingClientRect();
      const visible = scroll.getBoundingClientRect();
      const pane = root.querySelector('.sf-surface');
      const css = getComputedStyle(pane);
      // The point of the dock under the panel's middle.
      const hit = root.elementFromPoint(card.x + card.width / 2, dock.y + dock.height / 2);
      const beside = pane.dataset.sheet === 'beside';
      return { line, pane: pane.clientHeight - parseFloat(css.paddingTop) - parseFloat(css.paddingBottom),
        height: visible.height, inner: scroll.scrollHeight, fits: bar.bottom <= dock.bottom + 1,
        beside, card: card.height, full: Math.abs(card.top - layer.top) <= 1 && Math.abs(card.bottom - layer.bottom) <= 1,
        // Beside, nothing of the dock is under the panel. Over, the panel draws and takes presses over the dock.
        clear: beside ? card.left >= dock.right - 1 : !!hit?.closest('.sf-ov-card'),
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
      const focused = () => evaluate(`document.querySelector('.tsp-surface').shadowRoot.querySelector('.sf-editor.focused')?.dataset.id ?? null`);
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
      assert.equal(await evaluate(`document.querySelector('.tsp-surface').shadowRoot.querySelector('[data-id="dock.line.ed"] .sf-ed-text').textContent`), "ab",
        "the half-typed draft stays");
      await harness("type", "c");
      assert.deepEqual((await evaluate("window.kindEvents")).at(-1), { k: "c" });
      await harness("key", "Backspace");
      const under = (await evaluate("window.kindEvents")).slice(before);
      assert.ok(under.length === 2 && under.every(event => "k" in event), `the covered selection edits nothing: ${JSON.stringify(under)}`);
      assert.equal(await evaluate(`document.querySelector('.tsp-surface').shadowRoot.querySelector('[data-id="dock.line.ed"] .sf-ed-text').textContent`), "ab");
      await send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
      assert.ok((await layout()).beside);
      assert.equal(await focused(), "dock.line.ed", "the composer keeps the focus beside the panel again");
      await harness("type", "d");
      const edited = (await evaluate("window.kindEvents")).at(-1);
      assert.ok(edited.ev === "edit" && edited.id === "dock.line.ed" && edited.text === "d" && edited.from === 0 && edited.to === 2, `beside the panel again, typing edits the draft: ${JSON.stringify(edited)}`);
    }
    if (width === 1440) {
      let seq = 1;
      const echo = (text, cursor = text.length) => evaluate(`window.kind.accept(${JSON.stringify(frame(++seq, [["set", "dock.line.ed", { text, cursor }]]))})`);
      const lastFieldEvent = () => evaluate(`window.kindEvents.filter(e => e.id === "dock.line.ed").at(-1)`);
      await render("");
      await harness("type", "ab");
      await echo("a");
      await harness("type", "c");
      assert.deepEqual(await lastFieldEvent(), { ev: "edit", id: "dock.line.ed", from: 2, to: 2, text: "c", cursor: 3, len: 2, sf: "s1" },
        "a partial echo keeps the edit that the app has not drawn yet");
      await echo("abc");
      await harness("key", "Enter");
      await echo("");
      await harness("key", "Enter");
      await harness("type", "d");
      assert.equal((await lastFieldEvent()).len, 0, "the first edit after send uses an empty draft");
      await harness("key", "Enter");
      assert.deepEqual(await evaluate(`window.kindEvents.filter(e => e.ev === "send").map(e => e.text)`), ["abc", "d"],
        "the next message contains only its own text; a second Enter cannot repeat the first");
      seq = 1;
      await render("");
      await harness("commit", "abc");
      await echo("abc");
      await harness("key", "Enter");
      await harness("key", "Enter");
      await echo("");
      await harness("key", "Enter");
      assert.deepEqual(await evaluate(`window.kindEvents.filter(e => e.ev === "send").map(e => e.text)`), ["abc"],
        "a cleared draft cannot resurrect a previously echoed edit");
      seq = 1;
      await render("");
      await harness("type", "ab");
      await harness("key", "Backspace");
      await echo("a");
      await echo("ab");
      await harness("key", "Enter");
      assert.deepEqual(await evaluate(`window.kindEvents.filter(e => e.ev === "send").map(e => e.text)`), ["a"],
        "a repeated echo cannot acknowledge the later Backspace before its turn");
    }
    for (const [count, draft] of [[1, ""], [3, "a\nb\nc"], [40, Array.from({ length: 40 }, () => "Line").join("\n")]]) {
      await render(draft);
      const state = await layout();
      assert.ok(Math.abs(state.height - Math.min(count * state.line, 12 * state.line, state.pane * .4)) <= 1,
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
    assert.ok(await evaluate(`Boolean(document.querySelector('.tsp-surface').shadowRoot.querySelector('.sf-dock.sf-covered'))`),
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
      const view = root.querySelector('[data-id="${thread}"] .sf-scroll-view');
      ${body}
    })()`);
    // The scroll event comes a frame later: the reply after it arrives once the reader has left the end.
    await inside("view.scrollTop -= 52; await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));");
    const newer = message(10, true);
    await evaluate(`window.kind.accept(${JSON.stringify(frame(2, [["add", newer.id, thread, null, newer]]))})`);
    const reading = await inside(`
      const jump = root.querySelector('.sf-scroll-jump');
      const field = root.querySelector('[data-id="layer.inbox.foot"]');
      return { label: jump.textContent, below: jump.getBoundingClientRect().top >= view.getBoundingClientRect().bottom - 1,
        caret: field.querySelector('.sf-caret').getBoundingClientRect().right,
        hint: field.querySelector('.sf-ed-ph').getBoundingClientRect().left };
    `);
    if (shots) await capture(`reader-reply-${width}${dark ? "-dark" : ""}`);
    await clickKind(".sf-scroll-jump");
    const end = await inside(`
      const last = view.lastElementChild.getBoundingClientRect();
      const viewport = view.getBoundingClientRect();
      return { gap: view.scrollHeight - view.scrollTop - view.clientHeight,
        lastVisible: last.bottom <= viewport.bottom + 1 && last.bottom > viewport.top,
        jump: !!root.querySelector('.sf-scroll-jump') };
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
      const view = root.querySelector('.sf-main-viewport');
      const box = selector => root.querySelector(selector)?.getBoundingClientRect().toJSON();
      return { view: box('.sf-main-viewport'), main: box('.sf-main'), dock: box('[data-id="dock.editor"]'),
        card: box('[data-id="layer.side"] > .sf-ov-card'), row: box('[data-id="main.19"]'), layer: box('.sf-layer'),
        beside: root.querySelector('.sf-surface').dataset.sheet === 'beside',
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
    await evaluate(`(() => {
      const root = document.querySelector('.tsp-surface').shadowRoot;
      const view = root.querySelector('.sf-main-viewport');
      view.scrollTop += root.querySelector('[data-id="main.19"]').getBoundingClientRect().top - view.getBoundingClientRect().top;
    })()`);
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
  await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
  if (corpus && shots) {
    const present = new Set(readdirSync(corpus));
    for (const [scene, target, expected] of [
      ["model", ".pk-esc", { ev: "action", id: "layer.model", act: "close", sf: "s1" }],
      ["spend", "layer.spend.context-menu.context-members.0.0", { ev: "change", id: "layer.spend.context-menu.context-members.0.0", value: "0", checked: true, name: "member", sf: "s1" }],
      ["endpoint-form", "layer.endpoints.end", { ev: "action", id: "layer.endpoints.end", act: "click", sf: "s1" }],
    ]) {
      if (!present.has(`${scene}.jsonl`)) continue;
      const records = readFileSync(join(corpus, `${scene}.jsonl`), "utf8").trim().split("\n").map(JSON.parse)
        .filter(record => record.dir === "out" && record.verb !== "x");
      await evaluate(`window.drawKind(${JSON.stringify(records)}, false)`);
      await capture(`notice-${scene}`);
      await clickKind(target);
      assert.deepEqual((await evaluate("window.kindEvents")).at(-1), expected, `notice over recorded ${scene}`);
    }
  }
  for (const file of readdirSync(new URL("events/", fixtures)).filter(name => name.endsWith(".gestures"))) {
    const kind = file.slice(0, -".gestures".length);
    const records = readKind(kind);
    await evaluate(`window.drawKind(${JSON.stringify(records)}, false)`);
    if (shots) await capture(`kind-${kind}`);
    for (const line of readFileSync(new URL(`events/${file}`, fixtures), "utf8").trim().split("\n")) {
      await makeGesture(line);
    }
    const tern = readFileSync(new URL(`events/${kind}.events`, fixtures), "utf8").trim().split("\n").map(JSON.parse);
    assert.deepEqual(joinKeys(await evaluate("window.kindEvents")), joinKeys(tern), kind);
    checked.push(`${kind} ${tern.length}`);
    if (shots) {
      await evaluate(`window.drawKind(${JSON.stringify(records)}, true)`);
      await capture(`kind-${kind}-dark`);
    }
  }
  console.log(`Chromium: the real mouse and keyboard send Tern's recorded events and key bytes (${checked.join(", ")})`);
  {
    // The live web's reader. Over the dock at 900px, a press outside the side sheet sends `close` and
    // still reaches the dock or the conversation, as in Tern. Beside the conversation at 1400px, the dock
    // is the composer's: its button sends only its own action, and the sheet stays open.
    // (Narrower, the gestures' targets are under the sheet, whose card takes the press.)
    const records = readKind("side");
    const tern = readFileSync(new URL("events/side.events", fixtures), "utf8").trim().split("\n").map(JSON.parse);
    const dockPress = tern.findIndex(event => event.id === "dock.go");
    assert.equal(tern[dockPress - 1]?.act, "close", "Tern closes the sheet before the dock button's action");
    for (const width of [900, 1400]) {
      await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
      await evaluate(`window.drawKind(${JSON.stringify(records)}, false, 0, { height: 700, reader: true })`);
      const beside = await evaluate(`document.querySelector('.tsp-surface').shadowRoot.querySelector('.sf-surface').dataset.sheet === 'beside'`);
      assert.equal(beside, width === 1400, `the side sheet sits ${width === 1400 ? "beside" : "over"} the conversation at ${width}px`);
      for (const line of readFileSync(new URL("events/side.gestures", fixtures), "utf8").trim().split("\n")) await makeGesture(line);
      const expected = beside ? tern.filter((_, i) => i !== dockPress - 1) : tern;
      assert.deepEqual(joinKeys(await evaluate("window.kindEvents")), joinKeys(expected), `side sheet in the reader at ${width}px`);
    }
    await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
    console.log("Chromium: in the reader, a side sheet's outside press matches Tern's recording over the dock (900px); beside it (1400px) the dock keeps it open");
  }
  if (corpusRecords.size) {
    for (const [name, { gestures, events }] of Object.entries(corpusGestures)) {
      const records = corpusRecords.get(name);
      assert.ok(records, `${name}: missing SDK recording`);
      await evaluate(`window.drawKind(${JSON.stringify(records)}, false)`);
      for (const line of gestures) await makeGesture(line);
      assert.deepEqual(joinKeys(await evaluate("window.kindEvents")), joinKeys(events), name);
    }
    console.log("Chromium: the SDK screen corpus matches Tern's recorded mouse and keyboard events");
  }
  {
    const folder = new URL("../fixtures/tray-keyboard/", import.meta.url);
    const read = name => readFileSync(new URL(name, folder), "utf8").trim().split("\n");
    const records = read("tray.jsonl").map(JSON.parse);
    const keys = read("keys.txt");
    await evaluate(`window.drawKind(${JSON.stringify(records)}, false)`);
    for (const line of keys) await harness("key", line.slice(4));
    assert.deepEqual(joinKeys(await evaluate("window.kindEvents")), read("keys.events").map(JSON.parse), "tray keyboard");
    const selection = await evaluate(`(() => {
      const root = document.querySelector('.tsp-surface').shadowRoot;
      return [root.querySelector('.sf-tray-card[aria-selected=true]')?.dataset.id,
        root.querySelector('[data-key-selected]')?.dataset.id];
    })()`);
    assert.deepEqual(selection, ["done", "wren"]);
    if (shots) {
      await capture("tray-keyboard");
      await evaluate(`window.drawKind(${JSON.stringify(records)}, true)`);
      for (const line of keys) await harness("key", line.slice(4));
      await capture("tray-keyboard-dark");
    }
    console.log("Chromium: tray keyboard navigation and finished rows match Tern");
  }
  // The two composer roles send the same action Tern records, even when Stop has no text.
  for (const width of [360, 1000]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
    for (const [name, kind, face] of [["Stop", "text", { text: "" }], ["Send", "kbd", { keys: ["enter"] }]]) {
      const id = `dock.bar.${name.toLowerCase()}`;
      const records = [
        { dir: "out", verb: "o", body: { id: "s1", mode: "screen" } },
        { dir: "out", verb: "f", body: { sf: "s1", s: 1, ops: [["add", "dock", "s1", null,
          { id: "dock", k: "col", c: [{ id: "dock.bar", k: "row", p: { align: "center" }, c: [
            { id: "dock.bar.label", k: "text", p: { text: "Group composer", grow: 1 } },
            { id, k: kind, p: { ...face, role: `omp.composer.${name.toLowerCase()}`, actions: { click: "click" } } },
          ] }] }]] } },
      ];
      await evaluate(`window.drawKind(${JSON.stringify(records)}, false)`);
      const point = await evaluate(`window.centerOf(${JSON.stringify(id)})`);
      const button = await evaluate(`(() => {
        const root = document.querySelector('.tsp-surface').shadowRoot;
        const target = root.querySelector('[data-id="${id}"]');
        const rect = target.getBoundingClientRect();
        const hit = root.elementFromPoint(${point.x}, ${point.y});
        return [target.tagName, target.getAttribute('aria-label'), rect.width >= 24 && rect.height >= 24, target.contains(hit)];
      })()`);
      assert.deepEqual(button, ["BUTTON", name, true, true], `${name} at ${width}px`);
      const event = { ev: "action", id, act: "click", sf: "s1" };
      for (const type of ["mousePressed", "mouseReleased"])
        await send("Input.dispatchMouseEvent", { ...point, type, button: "left", clickCount: 1 });
      assert.deepEqual(await evaluate("window.kindEvents"), [event], `${name} by mouse`);
      await evaluate(`window.focusOn(${JSON.stringify(id)})`);
      for (const type of ["keyDown", "keyUp"])
        await send("Input.dispatchKeyEvent", { type, key: "Enter", code: "Enter", windowsVirtualKeyCode: 13 });
      assert.deepEqual(await evaluate("window.kindEvents"), [event, event], `${name} by Enter`);
    }
  }
  console.log("Chromium: Stop and Send are visible, named and hit-testable at 360 and 1000 px; mouse and Enter send one action each");
  // Overlay placement, a picker window's `range`, and the `reveal` and `scroll` operations on Chromium's layout.
  {
    const open = { dir: "out", verb: "o", params: {}, body: { id: "s1", mode: "screen" } };
    const frame = (s, ops) => ({ dir: "out", verb: "f", params: {}, body: { sf: "s1", s, ops } });
    const text = (id, t) => ({ id, k: "text", p: { text: t } });
    const lines = (prefix, n) => Array.from({ length: n }, (_, i) => text(`${prefix}.${i}`, `line ${i}`));
    const boxes = `(ids => Object.fromEntries(ids.map(id => {
      const root = document.querySelector('.tsp-surface').shadowRoot;
      const el = /^[.[]/.test(id) ? root.querySelector(id) : [...root.querySelectorAll('[data-id]')].find(e => e.dataset.id === id);
      const r = el.getBoundingClientRect();
      return [id, { top: r.top, bottom: r.bottom, left: r.left, cls: el.className, scroll: el.scrollTop }];
    })))`;
    const card = id => `[data-id="${id}"] > .sf-ov-card`;
    // A popup sits 4 px under its node, 8 px inside the layer, follows the node, and flips over a node at the bottom.
    await evaluate(`window.drawKind(${JSON.stringify([open, frame(1, [
      ["add", "main", "s1", null, { id: "main", k: "col", c: [text("main.target", "target")] }],
      ["add", "dock", "s1", null, { id: "dock", k: "col", c: [text("dock.0", "dock line")] }],
      ["add", "layer", "s1", null, { id: "layer", k: "col", c: [
        { id: "layer.down", k: "overlay", p: { anchor: { node: "main.target" }, head: "Down" }, c: [text("layer.down.0", "below")] },
        { id: "layer.up", k: "overlay", p: { anchor: { node: "dock.0" } }, c: lines("layer.up", 3) },
      ] }],
    ])])}, false)`);
    let at = await evaluate(`${boxes}(["main.target", "dock.0", ".sf-layer", ${JSON.stringify(card("layer.down"))}, ${JSON.stringify(card("layer.up"))}])`);
    const down = at[card("layer.down")], up = at[card("layer.up")];
    assert.equal(down.top, at["main.target"].bottom + 4);
    assert.equal(down.left, at[".sf-layer"].left + 8);
    assert.ok(!down.cls.includes("above"));
    assert.ok(up.cls.includes("above"));
    assert.equal(up.bottom, at["dock.0"].top - 4);
    await evaluate(`window.kind.accept(${JSON.stringify(frame(2, [["add", "main.first", "main", "main.target", text("main.first", "a new first line")]]))})`);
    await new Promise(r => setTimeout(r, 200));
    at = await evaluate(`${boxes}(["main.target", ${JSON.stringify(card("layer.down"))}])`);
    assert.equal(at[card("layer.down")].top, at["main.target"].bottom + 4, "The popup did not follow its node");
    console.log("Chromium: a popup sits under its node, follows it, and flips over a node at the bottom");

    // Tern 0.9.59 sent `range` 66..126 for this window in its 939 px layer; the web's layer is as tall here.
    await evaluate(`document.querySelector('main').style.height = '959px'`);
    const items = Array.from({ length: 20 }, (_, i) => ({ id: `r${i + 100}`, label: `row ${i + 100}` }));
    await evaluate(`window.drawKind(${JSON.stringify([open, frame(1, [["add", "layer", "s1", null, { id: "layer", k: "col", c: [
      { id: "layer.w", k: "picker", p: { title: "Window", noun: "rows", size: "lg", preview: "none", items, order: items.map(item => item.id), window: { at: 100, size: 500 }, selected: "r105" } },
    ] }]])])}, false)`);
    assert.deepEqual(await evaluate("window.kindEvents"), [{ ev: "range", id: "layer.w", from: 66, to: 126, sf: "s1" }]);
    await evaluate(`document.querySelector('main').style.height = '700px'`);
    console.log("Chromium: a picker window asks for the range Tern asked for");

    // `reveal` scrolls main's viewport to a node, and a dock list only within itself; `scroll` pages the nearest scroller.
    await evaluate(`window.drawKind(${JSON.stringify([open, frame(1, [
      ["add", "main", "s1", null, { id: "main", k: "col", c: lines("main", 120) }],
      ["add", "dock", "s1", null, { id: "dock", k: "col", c: [{ id: "dock.list", k: "list", p: { max: { lines: 3 } }, c: Array.from({ length: 20 }, (_, i) => ({ id: `dock.list.${i}`, k: "item", p: { label: `item ${i}` } })) }] }],
    ])])}, false)`);
    const viewport = ".sf-main-viewport", list = ".sf-list-scroll";
    const before = await evaluate(`${boxes}([${JSON.stringify(viewport)}, ${JSON.stringify(list)}])`);
    await evaluate(`window.kind.accept(${JSON.stringify(frame(2, [["reveal", "main.10", "start"]]))})`);
    at = await evaluate(`${boxes}([${JSON.stringify(viewport)}, "main.10"])`);
    assert.ok(Math.abs(at["main.10"].top - at[viewport].top) < 1, "reveal start did not bring the node to the top");
    const revealed = at[viewport].scroll;
    await evaluate(`window.kind.accept(${JSON.stringify(frame(3, [["scroll", "main.10", "page-down"]]))})`);
    at = await evaluate(`${boxes}([${JSON.stringify(viewport)}])`);
    const paged = at[viewport].scroll;
    assert.ok(paged > revealed + 100, "scroll page-down did not page main");
    await evaluate(`window.kind.accept(${JSON.stringify(frame(4, [["reveal", "dock.list.15", "nearest"]]))})`);
    at = await evaluate(`${boxes}([${JSON.stringify(viewport)}, ${JSON.stringify(list)}, "dock.list.15"])`);
    assert.equal(at[viewport].scroll, paged, "a reveal in the dock moved main");
    assert.ok(at[list].scroll > before[list].scroll && at["dock.list.15"].bottom <= at[list].bottom + 1 && at["dock.list.15"].top >= at[list].top - 1, "reveal did not scroll the dock list to the item");
    await evaluate(`window.kind.accept(${JSON.stringify(frame(5, [["scroll", "dock.list.15", "start"]]))})`);
    at = await evaluate(`${boxes}([${JSON.stringify(list)}])`);
    assert.equal(at[list].scroll, 0);
    // The surface's first frame adds the node and reveals it, in the same call as `o`: the node stays in place
    // after the first draw and after main's viewport settles, which otherwise pins to the bottom.
    await evaluate(`window.drawKind(${JSON.stringify([open, frame(1, [
      ["add", "main", "s1", null, { id: "main", k: "col", c: lines("main", 120) }],
      ["reveal", "main.10", "start"],
    ])])}, false)`);
    await new Promise(r => setTimeout(r, 300));
    at = await evaluate(`${boxes}([${JSON.stringify(viewport)}, "main.10"])`);
    assert.ok(at[viewport].scroll > 0 && Math.abs(at["main.10"].top - at[viewport].top) < 1, "the first frame's reveal did not hold");
    console.log("Chromium: reveal and scroll move main's viewport and a dock list as Tern documents, from the first frame on");
  }

  // A scroll event can arrive after the next frame has already grown the document.
  {
    const follow = async () => {
      const { mountTsp } = await import("/src/tsp/index.tsx");
      const host = document.createElement("main");
      host.style.cssText = "position:fixed;inset:0;background:white";
      document.body.append(host);
      const tsp = mountTsp(host, { send() {} });
      const out = (verb, body) => tsp.accept({ dir: "out", verb, body });
      const wait = ms => new Promise(resolve => setTimeout(resolve, ms));
      const draw = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      const gaps = {};
      try {
        for (const [interval, count] of [[0, 180], [5, 200], [100, 30]]) {
          let s = 0;
          const frame = ops => out("f", { sf: "follow", s: ++s, ops });
          out("o", { id: "follow", mode: "inline", role: "omp.session" });
          frame([["add", "main", "follow", null, { id: "main", k: "col", c: [
            { id: "log", k: "scroll", p: { stick: "end", max: { h: "6lines" } }, c: [] },
            { id: "ansi", k: "ansi", p: { follow: true, max: { h: "6lines" }, text: "Start of output" } },
          ] }]]);
          await draw();
          const root = host.querySelector(".tsp-surface").shadowRoot;
          const views = [".sf-main-viewport", ".sf-scroll-view", "[data-id=ansi]"].map(sel => root.querySelector(sel));
          const worst = [0, 0, 0];
          for (let i = 0; i < count; i++) {
            const line = `Message ${i} with some words in it.`;
            frame([
              ["add", `m${i}`, "main", null, { id: `m${i}`, k: "text", p: { text: line } }],
              ["add", `l${i}`, "log", null, { id: `l${i}`, k: "text", p: { text: line } }],
              ["text", "ansi", "append", `\n${line}`],
            ]);
            await wait(interval);
            if (i % 10 === 9) {
              await draw();
              for (const [n, el] of views.entries()) worst[n] = Math.max(worst[n], el.scrollHeight - el.clientHeight - el.scrollTop);
            }
          }
          gaps[interval] = worst;
          out("x", { id: "follow" });
          await draw();
        }
        return gaps;
      } finally { tsp.dispose(); host.remove(); }
    };
    const gaps = await evaluate(`(${follow})()`);
    console.log("Chromium: largest following gaps (main, stick, ansi)", gaps);
    for (const [interval, positions] of Object.entries(gaps)) {
      assert.ok(positions.every(gap => gap <= 2), `${interval} ms frames lost the end: ${positions.join(", ")} px`);
    }
  }

  {
    const out = (verb, body) => ({ dir: "out", verb, body });
    let s = 0;
    const frame = ops => out("f", { sf: "follow", s: ++s, ops });
    const rows = Array.from({ length: 100 }, (_, i) => ({ id: `row${i}`, k: "text", p: { text: `History row ${i}` } }));
    await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 2, mobile: false });
    await evaluate(`window.drawKind(${JSON.stringify([
      out("o", { id: "follow", mode: "inline" }), frame([
        ["add", "main", "follow", null, { id: "main", k: "col", c: rows }],
        ["add", "dock", "follow", null, { id: "dock", k: "col", c: [
          { id: "composer", k: "col", p: { composerPart: "composer" }, c: [
            { id: "draft", k: "editor", p: { text: "Send this", sendable: true, variant: "field" } },
          ] },
        ] }], ["focus", "draft"],
      ]),
    ])}, false, 300, { reader: true })`);
    await evaluate(`void (window.followView = document.querySelector('.tsp-surface').shadowRoot.querySelector('.sf-main-viewport'))`);
    const tick = () => evaluate(`new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))`);
    const settle = async () => { await new Promise(r => setTimeout(r, 300)); await tick(); };
    const apply = async ops => { await evaluate(`window.kind.accept(${JSON.stringify(frame(ops))})`); await tick(); };
    const top = () => evaluate("followView.scrollTop");
    const gap = () => evaluate("followView.scrollHeight - followView.clientHeight - followView.scrollTop");
    const end = async label => {
      const distance = await gap();
      assert.ok(distance <= 2, `${label}: ${distance} px from the end`);
      assert.ok(await evaluate("followView.hasAttribute('data-following')"), `${label}: following is off`);
    };
    const key = async (key, code = key, modifiers = 0) => {
      const windowsVirtualKeyCode = { ArrowUp: 38, Home: 36, End: 35, PageUp: 33, Enter: 13, " ": 32 }[key];
      for (const type of ["keyDown", "keyUp"]) await send("Input.dispatchKeyEvent", { type, key, code, modifiers, windowsVirtualKeyCode,
        text: type === "keyDown" && key === " " ? key : undefined });
    };
    const focus = async target => evaluate(`followView${target === "draft" ? ".getRootNode().querySelector('.sf-ime')" : ""}.focus({ preventScroll: true })`);
    const wheel = async deltaY => {
      await send("Input.dispatchMouseEvent", { type: "mouseWheel", x: 400, y: 400, deltaX: 0, deltaY });
      await settle();
    };
    const preserves = async label => {
      const before = await top();
      assert.ok((await gap()) > 2, `${label} must leave the end`);
      assert.equal(await evaluate("followView.hasAttribute('data-following')"), false, `${label} must stop following`);
      await apply([["text", "row99", "append", "\nNew line while reading"]]);
      assert.equal(await top(), before, `${label} must keep the reading position`);
    };

    await end("first frame follows");
    const beforeClamp = await top();
    await evaluate(`followView.style.cssText = 'height:900px;flex:none'`);
    await tick();
    const clamped = { top: await top(), gap: await gap(), following: await evaluate("followView.hasAttribute('data-following')") };
    console.log("Chromium: native clamp without a selection", { beforeClamp, ...clamped });
    assert.ok(clamped.top < beforeClamp && clamped.gap <= 2 && clamped.following, "layout clamps the position without unpinning");
    await evaluate(`followView.style.cssText = ''`);
    await tick();
    await end("the viewport follows again after the clamp");

    const selected = await evaluate(`(() => {
      const range = document.createRange();
      range.selectNodeContents(followView.querySelector('[data-id="row98"]'));
      const selection = followView.getRootNode().getSelection();
      selection.removeAllRanges();
      selection.addRange(range);
      return selection.toString();
    })()`);
    assert.equal(selected, "History row 98");
    await apply([["del", "row0"], ["text", "row99", "append", "\n" + "Streamed line\n".repeat(8)]]);
    assert.equal(await evaluate("followView.getRootNode().getSelection().toString()"), selected, "following keeps the text selection");
    const selectionGap = await gap();
    await evaluate("followView.getRootNode().getSelection().removeAllRanges()");
    await apply([["scroll", "row99", "end"]]);

    await apply([["text", "row99", "append", "\nMore lines".repeat(12)]]);
    await end("one expanding message follows");
    await apply([["add", "approval", "dock", "composer", { id: "approval", k: "text", p: { text: "Approval\n".repeat(10) } }]]);
    await end("a growing dock follows");
    assert.ok(await evaluate(`followView.querySelector('[data-id="row99"]').getBoundingClientRect().bottom <=
      followView.getBoundingClientRect().bottom + 1`), "the dock does not cover the final line");
    if (shots) await capture("following-with-approval");
    await apply([["del", "approval"]]);
    await end("a shrinking dock follows");
    const initialHeight = await evaluate("followView.scrollHeight");
    await evaluate(`for (const el of followView.querySelectorAll('.sf-text')) { el.style.fontSize = '20px'; el.style.lineHeight = '30px'; }`);
    await tick();
    assert.ok(await evaluate("followView.scrollHeight") > initialHeight, "font metrics changed");
    await end("font metrics change follows");
    await evaluate(`followView.style.cssText = 'height:500px;flex:none'`);
    await tick();
    await end("viewport resize follows");
    await evaluate(`followView.style.cssText = ''`);
    await tick();

    const { targetId } = await send("Target.createTarget", { url: "about:blank" });
    try {
      await send("Target.activateTarget", { targetId });
      await evaluate("new Promise(r => setTimeout(r, 100))");
      if (await evaluate("document.hidden")) {
        await evaluate(`window.kind.accept(${JSON.stringify(frame([["text", "row99", "append", "\nWhile hidden".repeat(8)]]))})`);
        await send("Page.bringToFront");
        await tick();
        assert.equal(await evaluate("document.hidden"), false);
        await end("messages received in a hidden tab follow on return");
        console.log("Chromium: messages received in a hidden tab follow on return");
      } else {
        console.log("Chromium: this build does not hide background tabs; visibility check skipped");
      }
    } finally {
      await send("Target.closeTarget", { targetId });
    }

    await wheel(-400);
    await preserves("wheel");
    if (shots) await capture("following-while-reading");
    // A frame can commit between the native arrival at the bottom and the scroll handler.
    await evaluate(`followView.addEventListener('scroll', function atBottom(e) {
      if (!e.isTrusted || followView.scrollHeight - followView.clientHeight - followView.scrollTop > 2) return;
      followView.removeEventListener('scroll', atBottom, true);
      window.kind.accept({dir:'out',verb:'f',body:{sf:'follow',s:++window.followSeq,ops:${JSON.stringify([
        ["text", "row99", "append", "\nResumed by wheel".repeat(8)], ["focus", "draft"],
      ])}}});
    }, true)`);
    await evaluate(`window.followStream = setInterval(() => window.kind.accept({dir:'out',verb:'f',body:{sf:'follow',s:++window.followSeq,ops:[['text','row99','append','\\nLive line']]}}), 30); window.followSeq = ${s};`);
    await wheel(10000);
    s = await evaluate("clearInterval(window.followStream); window.followSeq");
    const arrivalGap = await gap();
    assert.ok(selectionGap <= 2 && arrivalGap <= 2,
      `selection and first wheel arrival at 30 ms must follow: ${selectionGap}, ${arrivalGap} px from the end`);
    await end("the first wheel arrival in a 30 ms stream");

    for (const [button, code, modifiers] of [["PageUp"], ["ArrowUp"], ["Home"], [" ", "Space", 8]]) {
      await focus("main");
      await key(button, code, modifiers);
      await settle();
      await preserves(button === " " ? "Shift+Space" : button);
      await key("End");
      await settle();
      await end(`End resumes after ${button}`);
    }

    const thumb = await evaluate(`(() => {
      const rect = followView.getBoundingClientRect();
      const width = followView.offsetWidth - followView.clientWidth;
      return { x: Math.round(rect.right - width / 2), y: Math.round(rect.bottom - followView.clientHeight ** 2 / followView.scrollHeight / 2), width };
    })()`);
    assert.ok(thumb.width > 0, "the test must have a native scrollbar");
    await send("Input.dispatchMouseEvent", { type: "mousePressed", x: thumb.x, y: thumb.y, button: "left", buttons: 1, clickCount: 1 });
    await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: thumb.x, y: thumb.y - 100, button: "left", buttons: 1 });
    await send("Input.dispatchMouseEvent", { type: "mouseReleased", x: thumb.x, y: thumb.y - 100, button: "left", clickCount: 1 });
    await settle();
    await preserves("scrollbar drag");
    await wheel(10000);

    await send("Emulation.setTouchEmulationEnabled", { enabled: true });
    try {
      await send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [{ x: 400, y: 250 }] });
      for (const y of [275, 300, 325, 350]) {
        await send("Input.dispatchTouchEvent", { type: "touchMove", touchPoints: [{ x: 400, y }] });
        await tick();
      }
      // Do not let a fling affect the reading-position check.
      await settle();
      await send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
      await settle();
      await preserves("touch scroll");
    } finally { await send("Emulation.setTouchEmulationEnabled", { enabled: false }); }
    await wheel(10000);
    await focus("draft");
    await key("PageUp");
    await settle();
    await preserves("PageUp from composer");
    await apply([["set", "composer", { stay: true }]]);
    await key("Enter");
    await preserves("Return in a stay composer");
    await apply([["set", "composer", { stay: false }]]);
    await key("Enter", "Enter", 8);
    await preserves("Shift+Return from composer");
    await key("Enter");
    await tick();
    await end("plain Return resumes before the submitted message arrives");
    await apply([["text", "row99", "append", "\nSubmitted message"]]);
    await end("plain Return keeps following after the submitted message arrives");
    if (shots) await capture("following-after-return");
    await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
    console.log("Chromium: following survives message, dock and font reflow; wheel, scrollbar, touch and keys preserve Tern behavior");
  }
  // A clamped message preview passes the top edge of a view that follows the end, and the view holds
  // still in every frame. A work line keeps its name on one line beside a long command.
  {
    const out = (verb, body) => ({ dir: "out", verb, body });
    const rows = Array.from({ length: 30 }, (_, i) => ({ id: `row${i}`, k: "text", p: { text: `History row ${i}` } }));
    const tool = (id, title, target) => ({ id, k: "tool", p: { role: "omp.tool.bash", name: "bash", frame: "inline", status: "done", title, at: 750, took: 1,
      target, targetKind: "command", access: "execute", collapsible: true, collapsed: true, preview: "children" } });
    const command = `set -eu; d=/tmp/collab/web3/2065; ffmpeg -hide_banner -loglevel error -y -i "$d/tern/hud-open.png" -i "$d/deferred/task-hud-1000.png" ${"-i /tmp/x.png ".repeat(8)}`;
    await evaluate(`window.drawKind(${JSON.stringify([
      out("o", { id: "edge", mode: "screen" }), out("f", { sf: "edge", s: 1, ops: [
        ["add", "main", "edge", null, { id: "main", k: "col", c: [...rows,
          { id: "note", k: "message", p: { author: "@cedar", chatPart: "reply", side: "start" }, c: [
            { id: "note.fold", k: "card", p: { head: "Closing note", collapsible: true, collapsed: true, preview: { lines: 2 } }, c: [
              { id: "note.fold.t", k: "md", p: { text: "A saved report is compared.\n\nThe generator keeps every header.\n\nThe result matches." } }] }] },
          tool("w1", "@web3 · Bash", command), tool("w2", "@opus · Bash", "ls"), tool("w3", `@${"long-member-name-".repeat(6)} · Bash`, command),
          { id: "reply", k: "text", p: { text: "The last message." } }] }],
        ["add", "dock", "edge", null, { id: "dock", k: "col", c: [{ id: "draft", k: "editor", p: { text: "", variant: "field" } }] }],
      ] }),
    ])}, false)`);
    const walk = await evaluate(`(async () => {
      const view = document.querySelector('.tsp-surface').shadowRoot.querySelector('.sf-main-viewport');
      const frame = () => new Promise(r => requestAnimationFrame(r));
      const spacer = view.firstElementChild.appendChild(document.createElement('div'));
      const worst = { gap: 0, moved: 0 };
      try {
        for (let h = 0; h <= view.clientHeight; h += 3) {
          spacer.style.height = h + 'px';
          await frame(); await frame();
          const heights = [];
          for (let i = 0; i < 3; i++) { await frame(); heights.push(view.scrollHeight); }
          worst.gap = Math.max(worst.gap, view.scrollHeight - view.clientHeight - view.scrollTop);
          worst.moved = Math.max(worst.moved, Math.max(...heights) - Math.min(...heights));
        }
      } finally { spacer.remove(); }
      return worst;
    })()`);
    assert.ok(walk.gap <= 2 && walk.moved === 0, `a clamped preview at the top edge moved the followed end: ${JSON.stringify(walk)}`);
    for (const width of [360, 1400]) {
      await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
      const lines = await evaluate(`new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r))).then(() => {
        const root = document.querySelector('.tsp-surface').shadowRoot;
        const right = root.querySelector('.sf-main').getBoundingClientRect().right;
        return [...root.querySelectorAll('.sf-work-line')].map(line => ({ text: line.textContent.slice(0, 24),
          height: Math.round(line.getBoundingClientRect().height), over: Math.round(line.getBoundingClientRect().right - right),
          name: Math.round(line.querySelector('.sf-fold-label').getBoundingClientRect().height) }));
      })`);
      assert.equal(lines.length, 3, "three work lines");
      for (const line of lines) {
        assert.ok(line.height === lines[1].height && line.name < 2 * lines[1].name && line.over <= 0, `${width} px: ${JSON.stringify(line)} beside ${JSON.stringify(lines[1])}`);
      }
    }
    await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
    console.log("Chromium: a clamped preview at the top edge keeps the followed end still; work line names stay on one line at 360 and 1400 px");
  }
  // A short pane: the tray's cards shrink to one line, then to dots, and the transcript keeps 200 px.
  {
    const records = readFileSync(new URL("tray.jsonl", fixtures), "utf8").trim().split("\n").map(JSON.parse).filter(record => record.dir === "out");
    const tiers = [];
    // At 260 px no tray leaves 200 px: the dots leave the transcript what the pane has.
    for (const [height, tier, room] of [[400, "full", 200], [300, "row", 200], [260, "dots", 150]]) {
      await evaluate(`document.querySelector('main').style.height = '${height}px'`);
      await evaluate(`window.drawKind(${JSON.stringify(records)}, false)`);
      const drawn = await evaluate(`(() => {
        const root = document.querySelector('main .tsp-surface').shadowRoot;
        const tray = root.querySelector('[data-id="dock.tray"]');
        const strip = tray.querySelector('.sf-tray-cards')?.getBoundingClientRect();
        const back = tray.querySelector('.sf-tray-main.live');
        const label = back?.querySelector('.sf-tray-main-label').getBoundingClientRect();
        const mainVisible = !!(label?.height && label.top >= strip.top && label.bottom <= strip.bottom);
        return { tier: tray.className.match(/tier-(\\w+)/)[1], transcript: root.querySelector('.sf-main-viewport').clientHeight, mainVisible };
      })()`);
      assert.equal(drawn.tier, tier, `tray at ${height} px: ${JSON.stringify(drawn)}`);
      assert.ok(drawn.transcript >= room, `transcript ${drawn.transcript} px at ${height} px`);
      if (tier === "row") assert.ok(drawn.mainVisible, "Main fits inside the one-line tray while viewing a member");
      if (shots) await capture(`kind-tray-${height}`);
      tiers.push(`${height} px: ${tier}, transcript ${drawn.transcript} px`);
    }
    await evaluate(`document.querySelector('main').style.height = '700px'`);
    console.log(`Chromium: a short pane folds the tray (${tiers.join("; ")})`);
  }
  // The real keyboard on a focused button: Enter and Space each send its action once; a busy or disabled button sends nothing.
  {
    const records = readFileSync(new URL("button.jsonl", fixtures), "utf8").trim().split("\n").map(JSON.parse).filter(record => record.dir === "out");
    const keys = [
      { key: "Enter", code: "Enter", windowsVirtualKeyCode: 13, text: "\r" },
      { key: " ", code: "Space", windowsVirtualKeyCode: 32, text: " " },
    ];
    const sent = [];
    for (const id of ["main.variants.default", "main.extras.busy", "main.disabled.0", "main.disabled.1"]) {
      for (const key of keys) {
        await evaluate(`window.drawKind(${JSON.stringify(records)}, false)`);
        await evaluate(`window.focusOn(${JSON.stringify(id)})`);
        await send("Input.dispatchKeyEvent", { type: "keyDown", ...key });
        await send("Input.dispatchKeyEvent", { type: "keyUp", ...key, text: undefined });
        sent.push(...await evaluate("window.kindEvents"));
      }
    }
    const action = { ev: "action", id: "main.variants.default", act: "default", sf: "s1" };
    assert.deepEqual(sent, [action, action], "keyboard");
  }
  console.log("Chromium: Enter and Space on a focused button send one event each; busy and disabled buttons send none");
  // Native editing needs the browser's layout: ↑ and ↓ move between drawn lines (soft-wrapped too), a double click
  // selects a word, a drag selects, and typing replaces the selection with one edit.
  {
    const text = "line one\nline two\nline three";
    const records = [
      { dir: "out", verb: "q", body: { q: "hello", v: [1], features: ["edit"] } },
      { dir: "out", verb: "o", body: { id: "s1", mode: "screen" } },
      { dir: "out", verb: "f", body: { sf: "s1", s: 1, ops: [["add", "main", "s1", null, { id: "main", k: "col", c: [
        { id: "ed", k: "editor", p: { text } },
        { id: "wrap", k: "editor", p: { text: "word ".repeat(60).trim(), cursor: 0, max: { w: "30ch" } } },
        { id: "ro", k: "editor", p: { text: "read only text", readonly: true } },
      ] }], ["focus", "ed"]] } },
    ];
    await evaluate(`window.drawKind(${JSON.stringify(records)}, false)`);
    await harness("key", "ArrowUp");
    await harness("key", "ArrowUp");
    await harness("key", "ArrowUp");
    await harness("key", "Home");
    // The point inside a word of the drawn text, found the way the browser lays it out.
    const pointAt = (id, offset) => evaluate(`(() => {
      const box = [...document.querySelector('main .tsp-surface').shadowRoot.querySelectorAll('[data-id]')].find(el => el.dataset.id === ${JSON.stringify(id)});
      const run = [...box.querySelectorAll('[data-o]:not([data-pt])')].filter(el => +el.dataset.o <= ${offset}).at(-1);
      const range = document.createRange();
      range.setStart(run.firstChild, ${offset} - run.dataset.o);
      range.setEnd(run.firstChild, ${offset} - run.dataset.o + 1);
      const r = range.getBoundingClientRect();
      return { x: r.x + 1, y: r.y + r.height / 2 };
    })()`);
    const press = async ({ x, y }, clickCount = 1, to = undefined) => {
      await send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
      await send("Input.dispatchMouseEvent", { type: "mousePressed", x, y, button: "left", buttons: 1, clickCount });
      if (to) await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: to.x, y: to.y, button: "left", buttons: 1 });
      await send("Input.dispatchMouseEvent", { type: "mouseReleased", ...(to ?? { x, y }), button: "left", buttons: 0, clickCount });
    };
    const two = await pointAt("ed", 14);
    await press(two);
    await press(two, 2);
    await harness("type", "2");
    await press(await pointAt("ed", 0), 1, await pointAt("ed", 4));
    await harness("key", "Backspace");
    const edit = (from, to, text, cursor, len) => ({ ev: "edit", id: "ed", from, to, text, cursor, len, sf: "s1" });
    assert.deepEqual(joinKeys(await evaluate("window.kindEvents")), [
      edit(17, 17, "", 17, 28), edit(8, 8, "", 8, 28), { k: "\x1b[A" }, edit(0, 0, "", 0, 28),
      edit(14, 14, "", 14, 28), edit(14, 17, "2", 15, 28), edit(0, 0, "", 0, 26), edit(0, 4, "", 0, 26),
    ], "native editing");
    // In a soft-wrapped field, ↓ goes to the next drawn line, not the next paragraph.
    await evaluate(`window.drawKind(${JSON.stringify(records.map(r => r.verb === "f" ? { ...r, body: { ...r.body, ops: [...r.body.ops.slice(0, 1), ["focus", "wrap"]] } } : r))}, false)`);
    await harness("key", "ArrowDown");
    const [down] = await evaluate("window.kindEvents");
    // The text breaks anywhere, as Tern's does: the next drawn line starts inside a word.
    assert.ok(down.ev === "edit" && down.from > 0 && down.from < 40, `soft-wrapped ↓: ${JSON.stringify(down)}`);
    // Ctrl+C over a selection of the page copies in the browser and sends no key; the next key goes to the program.
    await evaluate("window.kindEvents.length = 0");
    await press(await pointAt("ro", 0), 1, await pointAt("ro", 8));
    assert.equal(await evaluate("document.querySelector('main .tsp-surface').shadowRoot.getSelection().toString()"), "read onl");
    await harness("key", "Meta+c");
    await harness("type", "a");
    assert.deepEqual(joinKeys(await evaluate("window.kindEvents")), [{ k: "a" }], "copy");
  }
  console.log("Chromium: ↑ and ↓ follow drawn lines; a click, a double click and a drag select; Ctrl+C copies a page selection");
  // A screen reader finds the focused field once, by its name, with its drawn text; a secret's text stays out of the tree.
  // Collab's fields, as it draws them, on one surface: the focus moves by frames, the surface is not drawn again.
  {
    let frame = 1;
    const accept = ops => evaluate(`window.kind.accept(${JSON.stringify({ dir: "out", verb: "f", body: { sf: "s1", s: ++frame, ops } })})`)
      .then(() => evaluate("new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))"));
    await evaluate(`window.drawKind(${JSON.stringify([
      { dir: "out", verb: "q", body: { q: "hello", v: [1], features: ["edit"] } },
      { dir: "out", verb: "o", body: { id: "s1", mode: "screen" } },
      { dir: "out", verb: "f", body: { sf: "s1", s: 1, ops: [["add", "main", "s1", null, { id: "main", k: "col", c: [
        { id: "ed", k: "editor", p: { key: "ed", text: "Hello there", sendable: true, placeholder: "Message the group (@name for one member; / for commands)" } },
        { id: "reply", k: "editor", p: { key: "foot", text: "On it", variant: "field", maxLines: 8, sendable: true, placeholder: "Reply to @bob" } },
        { id: "ask", k: "questions", p: { items: [{ id: "a", prompt: "Which city?", choices: ["Ankara"], other: true }] }, c: [
          { id: "other", k: "input", p: { key: "a.other", text: "Kyiv", placeholder: "Type an answer" } }] },
        { id: "apikey", k: "input", p: { key: "input", readonly: true, mono: true, cursor: 8, text: "••••••••", suffix: "19 characters",
          placeholder: "Enter or paste an API key" } },
        { id: "secret", k: "input", p: { text: "hunter2", secret: true } },
      ] }]] } },
    ])}, false)`);
    const fields = async () => {
      const { nodes } = await send("Accessibility.getFullAXTree");
      const prop = (node, name) => node.properties?.find(p => p.name === name)?.value.value;
      const boxes = nodes.filter(node => !node.ignored && ["textbox", "searchbox"].includes(node.role?.value)).map(node => ({
        name: node.name?.value, focused: !!prop(node, "focused"), description: node.description?.value,
        multiline: !!prop(node, "multiline"), readonly: !!prop(node, "readonly") }));
      return { tree: JSON.stringify(nodes), boxes, focused: boxes.filter(box => box.focused) };
    };
    // Each field is one box, the focused one is read from the key box, and no other box keeps its text.
    const check = async (name, want) => {
      const got = await fields();
      assert.equal(got.boxes.length, 5, `${name}: one box per field: ${JSON.stringify(got.boxes)}`);
      // A RegExp description: the field also draws text typed ahead of the program's echo.
      const [focused] = got.focused;
      if (want.description instanceof RegExp) assert.match(focused?.description ?? "", want.description, name);
      assert.deepEqual(got.focused, [{ focused: true, ...want, ...want.description instanceof RegExp && { description: focused?.description } }], name);
      assert.deepEqual(got.boxes.filter(box => box.description !== undefined && !box.focused), [], `${name}: a stale description`);
      return got;
    };
    const typed = async text => {
      await evaluate("window.kindEvents.length = 0");
      await harness("type", text);
      return joinKeys(await evaluate("window.kindEvents"));
    };
    const message = { name: "Message", multiline: true, readonly: false };
    await accept([["focus", "ed"]]);
    await check("main composer", { ...message, description: "Hello there" });
    assert.deepEqual(await typed("x"), [{ k: "x" }], "main composer keys");
    await accept([["focus", "reply"]]);
    await check("message reply", { ...message, description: "On it" });
    assert.deepEqual(await typed("x"), [{ k: "x" }], "message reply keys");
    await accept([["focus", "other"]]);
    await check("question field", { name: "Type an answer", multiline: false, readonly: false, description: "Kyiv" });
    assert.deepEqual(await typed("x"), [{ k: "x" }], "question field keys");
    // Collab keeps the composer focused under its picker; the picker's search names the key box until it closes.
    await accept([["focus", "ed"], ["add", "pick", "main", "secret", { id: "pick", k: "picker", p: { title: "Model", noun: "models", query: "gp",
      size: "md", items: [{ id: "m1", label: "Model one" }] } }]]);
    await check("picker search", { name: "Search models", multiline: false, readonly: false, description: "gp" });
    assert.deepEqual(await typed("t"), [{ k: "t" }], "picker search keys");
    await accept([["del", "pick"]]);
    await check("composer after the picker", { ...message, description: /^Hello there\b/ });
    await accept([["focus", "apikey"]]);
    await check("API key", { name: "Enter or paste an API key", multiline: false, readonly: true, description: "••••••••" });
    assert.deepEqual(await typed("x"), [{ k: "x" }], "API key keys");
    // Collab masks the API key it draws in a readonly field: the key composed there is neither in the tree nor drawn.
    const drawn = () => evaluate("document.querySelector('.tsp-surface').shadowRoot.textContent");
    await evaluate("window.kindEvents.length = 0");
    await harness("preedit", "sk-örnek");
    const keying = await fields();
    assert.ok(!keying.tree.includes("örnek"), "an API key's composed text is in the accessibility tree");
    assert.ok(!(await drawn()).includes("örnek"), "an API key's composed text is drawn");
    assert.ok((await drawn()).includes("•".repeat(16)), "an API key's composed text is drawn as dots");
    await harness("commit", "sk-örnek");
    assert.deepEqual(joinKeys(await evaluate("window.kindEvents")), [{ k: "sk-örnek" }], "an API key's composed text");
    // A secret's text, typed or in an IME composition, never enters the tree; the composed text goes once.
    await accept([["focus", "secret"]]);
    await check("secret", { name: "Password", multiline: false, readonly: false, description: undefined });
    await evaluate("window.kindEvents.length = 0");
    await harness("preedit", "örnek123");
    const composing = await fields();
    assert.ok(!composing.tree.includes("örnek") && !composing.tree.includes("hunter2"), "a secret's composed text is in the accessibility tree");
    await harness("commit", "örnek123");
    assert.deepEqual(joinKeys(await evaluate("window.kindEvents")), [{ k: "örnek123" }], "a secret's composed text");
    // The same IME composition in the composer goes once too.
    await accept([["focus", "ed"]]);
    await check("composer after the secret", { ...message, description: /^Hello there\b/ });
    await evaluate("window.kindEvents.length = 0");
    await harness("preedit", "örnek");
    await harness("commit", "örnek");
    assert.deepEqual(joinKeys(await evaluate("window.kindEvents")), [{ k: "örnek" }], "the composer's composed text");
  }
  console.log("Chromium: collab's five fields are each one box, read by name and text; a secret's typed and composed text stays out of the tree");
  // `el`: its forms submit nothing, its text and dropped attributes run nothing and load nothing.
  {
    const records = readFileSync(new URL("el.jsonl", fixtures), "utf8").trim().split("\n").map(JSON.parse).filter(record => record.dir === "out");
    await evaluate(`(() => {
      window.ran = [];
      window.alert = () => window.ran.push("alert");
      document.addEventListener("submit", () => window.ran.push("submit"), true);
      window.addEventListener("beforeunload", () => window.ran.push("unload"));
    })()`);
    await evaluate(`window.drawKind(${JSON.stringify(records)}, false)`);
    const href = await evaluate("location.href");
    for (const id of ["main.unsafe", "main.form.go", "main.form.inner.go", "main.form.l.t"]) {
      const { x, y } = await evaluate(`window.centerOf(${JSON.stringify(id)})`);
      await send("Input.dispatchMouseEvent", { type: "mousePressed", x, y, button: "left", buttons: 1, clickCount: 1 });
      await send("Input.dispatchMouseEvent", { type: "mouseReleased", x, y, button: "left", buttons: 0, clickCount: 1 });
    }
    await new Promise(r => setTimeout(r, 300));
    const found = await evaluate(`(() => {
      const root = document.querySelector('.tsp-surface').shadowRoot;
      return { ran: window.ran, forms: root.querySelectorAll('form, script, [onclick], [style*="url"], [href], [src]').length,
        types: [...root.querySelectorAll('button.sf-el')].map(b => b.type) };
    })()`);
    assert.deepEqual(found, { ran: [], forms: 0, types: ["button", "button", "button"] }, "el");
    assert.equal(await evaluate("location.href"), href);
    assert.deepEqual(requests.filter(url => url.includes("example.invalid")), [], "el must not request external resources");
    assert.deepEqual((await evaluate("window.kindEvents")).map(e => e.act ?? e.id), ["submit", "inner", "main.form.l.in"], "el events");
  }
  console.log("Chromium: el forms submit nothing; its text and dropped attributes run and load nothing");
  // A newly opened meter already reports its value. Its bar must paint that share on the first draw.
  {
    const values = [0, 70, 80, 100];
    const records = [
      { dir: "out", verb: "o", body: { id: "meters", mode: "screen" } },
      { dir: "out", verb: "f", body: { sf: "meters", s: 1, ops: [["add", "main", "meters", null,
        { id: "main", k: "col", c: values.map(value => ({ id: `meter-${value}`, k: "meter",
          p: { value: value / 100, thresholds: { warn: 0.7, bad: 0.9 } } })) }]] } },
    ];
    for (const dark of [false, true]) {
      const fills = await evaluate(`(async () => {
        await window.drawKind(${JSON.stringify(records)}, ${dark}, 0);
        const root = document.querySelector('.tsp-surface').shadowRoot;
        return [...root.querySelectorAll('.sf-mt-track')].map(track => {
          const fill = track.querySelector('.sf-mt-fill');
          const { width, height } = track.getBoundingClientRect();
          for (const animation of fill.getAnimations()) { animation.pause(); animation.currentTime = 0; }
          return { width, height, filled: 100 * fill.getBoundingClientRect().width / width,
            clip: getComputedStyle(fill).clipPath, ink: getComputedStyle(fill).backgroundColor };
        });
      })()`);
      assert.equal(fills.length, values.length);
      for (const [i, { width, height, filled, clip, ink }] of fills.entries()) {
        const label = `${values[i]}% meter on first draw (${dark ? "dark" : "light"})`;
        assert.ok(width > 0 && height > 0 && Math.abs(filled - values[i]) < 0.1, label);
        if (values[i] > 0) {
          assert.equal(clip, "none", label);
          assert.notEqual(ink, "rgba(0, 0, 0, 0)", label);
        }
      }
    }
  }
  console.log("Chromium: 0%, 70%, 80% and 100% meters paint their full share on the first draw in both themes");
  // Measure and motion kinds at a wide and a narrow window: sizes that do not depend on the font, as Tern 0.9.59's
  // layout of the same fixtures gives them. Widths beside text vary with the font, so they get a few pixels.
  {
    const sizes = async (kind, selector) => {
      const records = readFileSync(new URL(`${kind}.jsonl`, fixtures), "utf8").trim().split("\n").map(JSON.parse).filter(record => record.dir === "out");
      await evaluate(`window.drawKind(${JSON.stringify(records)}, false)`);
      return evaluate(`[...document.querySelector('main .tsp-surface').shadowRoot.querySelectorAll(${JSON.stringify(selector)})]
        .map(el => { const r = el.getBoundingClientRect(); return [Math.round(r.width), Math.round(r.height), Math.round(r.y)]; })`);
    };
    const near = (got, want, slack, what) => assert.ok(got.length === want.length && got.every((v, i) => Math.abs(v - want[i]) <= slack), `${what}: ${got} vs ${want}`);
    for (const [width, tern] of [[1000, { plots: [924, 978, 702], fill: 237, rows: 1 }],
      [420, { plots: [344, 398, 122], fill: 63, rows: 2 }]]) {
      await send("Emulation.setDeviceMetricsOverride", { width, height: 1000, deviceScaleFactor: 1, mobile: false });
      const tracks = await sizes("meter", ".sf-mt-track");
      near(tracks.map(t => t[1]), [4, 6, 10, 4, 6, 6], 0, "meter track heights");
      const trackRoom = await evaluate(`Array.from(document.querySelector('main .tsp-surface').shadowRoot.querySelectorAll('.sf-mt-track, .sf-mt-wave'), track => {
        const meter = track.parentElement;
        const gap = parseFloat(getComputedStyle(meter).columnGap);
        const labels = [...meter.children].filter(child => child !== track);
        return Math.max(40, meter.getBoundingClientRect().width - labels.reduce((sum, child) => sum + child.getBoundingClientRect().width + gap, 0));
      })`);
      const shapes = await sizes("meter", ".sf-mt-ring, .sf-mt-blocks, .sf-mt-wave");
      near([...tracks.map(t => t[0]), shapes.at(-1)[0]], trackRoom, 1, `meter tracks and wave fit the room left by the current font at ${width}`);
      near([...shapes.slice(0, -1).flatMap(s => s.slice(0, 2)), shapes.at(-1)[1]], [24, 24, 98, 18, 38, 10, 16], 0, `meter shapes at ${width}`);
      const chart = await sizes("chart", ".c, .plot, .ring");
      const [line, area, steps, ring] = chart.slice(-4);
      near([...chart[0].slice(0, 2), line[1], area[1], steps[1], ...ring.slice(0, 2)], [8, 8, 60, 60, 60, 76, 76], 0, `chart shapes at ${width}`);
      near([line[0], area[0], steps[0]], tern.plots, 6, `chart widths beside labels at ${width}`);
      const progress = await sizes("progress", ".fill");
      near([progress[5][0], progress[5][1]], [tern.fill, 4], 2, `indeterminate fill at ${width}`);
      const tiles = await sizes("stats", '[data-id="main.four"] .sf-stat');
      assert.equal(new Set(tiles.map(t => t[2])).size, tern.rows, `stats rows at ${width}`);
      near((await sizes("effort", ".sf-effort")).flatMap(s => s.slice(0, 2)), Array(20).fill(14), 0, "effort");
    }
    await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 1000, deviceScaleFactor: 1, mobile: false });
    // Under reduced motion nothing in these kinds moves; with motion, each of them runs its own.
    const moving = async kind => {
      await sizes(kind, "*");
      return evaluate("document.querySelector('main .tsp-surface').shadowRoot.getAnimations().filter(a => a.playState === 'running').length");
    };
    const kinds = ["spinner", "shimmer", "progress", "meter", "chart", "effort"];
    const running = [];
    for (const kind of kinds) running.push(await moving(kind));
    assert.ok(running.slice(0, 3).every(n => n > 0), `animations with motion: ${running}`);
    // A value set after the first draw: with motion it eases to the new value, under reduced motion it is there at once.
    const updates = async () => {
      const changes = [["meter", "main.shapes.blocks", { value: 0.9 }], ["meter", "main.bars.md.m", { value: 0.2 }],
        ["chart", "main.bars", { series: [{ value: 9 }, { value: 1 }, { value: 4 }, { value: 2 }, { value: 6 }] }], ["progress", "main.part", { value: 0.9 }]];
      const found = [];
      for (const [kind, id, props] of changes) {
        await sizes(kind, "*");
        // the arrival animations end first: only what the update starts is counted
        await new Promise(r => setTimeout(r, 1500));
        found.push(await evaluate(`(async () => {
          window.kind.accept({ dir: "out", verb: "f", params: {}, body: { sf: "s1", s: 99, ops: [["set", ${JSON.stringify(id)}, ${JSON.stringify(props)}]] } });
          await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
          return document.querySelector('main .tsp-surface').shadowRoot.getAnimations().filter(a => a.playState === 'running').length;
        })()`));
      }
      return found;
    };
    const eased = await updates();
    assert.ok(eased.every(n => n > 0), `transitions after an update with motion: ${eased}`);
    await send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-reduced-motion", value: "reduce" }] });
    const still = [];
    for (const kind of kinds) still.push(await moving(kind));
    const updated = await updates();
    await send("Emulation.setEmulatedMedia", { features: [] });
    assert.deepEqual(still, [0, 0, 0, 0, 0, 0], "reduced motion");
    assert.deepEqual(updated, [0, 0, 0, 0], "reduced motion after an update");
  }
  console.log("Chromium: meter, chart, progress, stats and effort sizes match Tern's layout at 1000 and 420 px; reduced motion stills every kind, also after an update");
  // A field sends no events of its own: only its look is compared.
  for (const kind of shots ? ["field"] : []) {
    const records = readFileSync(new URL(`${kind}.jsonl`, fixtures), "utf8").trim().split("\n").map(JSON.parse).filter(record => record.dir === "out");
    for (const dark of [false, true]) {
      await evaluate(`window.drawKind(${JSON.stringify(records)}, ${dark})`);
      await capture(`kind-${kind}${dark ? "-dark" : ""}`);
    }
  }
  // The hostile sheet above sends an `@import` on purpose: Chromium drops it with a warning, and the program hears it as dropped.
  assert.deepEqual(faults.filter(fault => !fault.startsWith("javascript warning: @import rules are not allowed here.")), [],
    "the page logged a refused load, an accessibility warning or an error");
} finally {
  await close();
  offInterrupt();
}
