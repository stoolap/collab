import assert from "node:assert/strict";
import { readdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { readJsonl } from "./kind-browser.mjs";

// Run inside Chromium. Resolve a role from the renderer's markup, not from its
// computed font. This catches a valid measure used on the wrong element too.
function typeErrors(root) {
  const ui = [14, 20, 400], detail = [13, 18, 400], badge = [12, 16, 500];
  const bold = el => el.closest('strong, b, .sf-t-strong, .strong-line');
  const weight = (role, value) => [role[0], role[1], value];
  function role(el) {
    const within = selector => el.closest(selector);
    // These glyphs and data cells use component-specific measures. Do not
    // exempt a whole message, tool, picker, chart, or code card around them.
    if (within('svg title, .av-face, .pk-mark, .sf-tool-st, .sf-in-stepb, .sf-term-clip .tv-mini, .sf-md pre, .sf-code-lines, .sf-diff-lines')) return null;
    if (within('[data-role="collab.word"]')) return [48, 55.2, 700];
    if (within('[data-role="collab.choice.tag"]')) return [13, 20, 600];
    if (within('[data-role="collab.question.heading"], .q-prompt')) return weight(ui, 600);
    // Thought step titles stay muted and regular; bold body spans are separate.
    if (within('[data-chat-part="thought"] .sf-section-head .sf-head')) return ui;
    if (within('.kbd, .sf-badge, .sf-tool-askchip, .sf-tool-exit, .sf-tray-counts, .sf-tray-main-label, .sf-tray-tape, .pk-gc, .sf-tape-live, .sf-tape-badge, .sf-tape-cat, .sf-tape-lg, .sf-tape-sl, .sf-tape-tick')) {
      return within('.sf-tape-tick.now') ? weight(badge, 600) : badge;
    }
    if (within('.sf-md')) {
      const pane = within('.sf-overlay.at-side');
      const thought = within('[data-chat-part="thought"]');
      const note = within('.sf-msg-body > .sf-card.collapsible');
      const base = thought ? ui : pane || note ? [14, 22, 400] : [16, 26, 400];
      const heading = within('h1, h2, h3, h4');
      if (heading?.matches('h1')) return pane ? [19.25, 22 * 30 / 26, 600] : [22, 30, 600];
      if (heading?.matches('h2')) return pane ? [16.625, 22 * 27 / 26, 600] : [19, 27, 600];
      if (within('code')) return [Math.max(12, base[0] * .9), base[1], heading || bold(el) ? 600 : 400];
      if (within('th')) return weight(base, 500);
      return heading || bold(el) ? weight(base, 600) : base;
    }
    if (within('.sf-ed-text')) {
      if (within('.sf-input')) return ui;
      if (within('.sf-overlay.at-side')) return [14, 22, 400];
      if (within('.sf-dock')) return [16, 24, 400];
      return ui;
    }
    if (within('.sf-stat-value')) return [22, 30, 600];
    if (within('.sf-tape-title')) return [19, 27, 600];
    // Tern's notice: the title in the detail size on a body line, the details in the badge size below it.
    if (within('.toast-head')) return [13, 20, 400];
    if (within('.toast-sub')) return [12, 18, 400];
    // Tern's Members preview: a smaller name and small effort and role chips.
    if (within('.pk-pv .sf-agent-name')) return [13, 20, 600];
    if (within('.pk-pv .sf-buttons:is([aria-label="Effort"], [aria-label="Role"]) > .sf-button')) return [12, 18, 500];
    // The approval card's question is medium, as in Tern's chat.
    if (within('.st-ask .sf-tool-title')) return weight(ui, 500);
    if (within('.sf-msg-author, .sf-ov-title, .sf-agent-name, .sf-ck-item.st-active .sf-ck-t, .sf-ck-ph .t, .sf-empty-title, .pk-title .t, .sf-tape-insp-title, .sf-tape-nm, .sf-section-head .sf-head, [data-role="omp.tray.name"], [data-role="omp.fleet.receipt.name"], [data-role="collab.close.title"], [data-role="collab.setup.title"]')) return weight(ui, 600);
    if (within('.sf-stat-label, .sf-ck-pill, .sf-ck-ph .n, .sf-tray-word, .sf-seg.sf-act .sf-seg-t, .pk-scope .meta, .pk-tab .n, .pk-schip, .pk-lv-step')) return weight(detail, 500);
    if (within('.sf-tape-time, .sf-tape-eyebrow, .sf-tape-axis-h, .pk-gl, .pk-sgh')) return weight(detail, 600);
    if (within('.pk-fh')) return weight(badge, 600);
    if (within(`.sf-elapsed, .sf-msg-stamp, .sf-msg-time, .sf-msg-status,
      .sf-tool-time, .sf-tool-meta, .sf-tool-note, .sf-tool-target :is(.dir, .ln, .q, .op), .sf-fold-older,
      .sf-mt-lbl, .sf-mt-total, .pk-count, .pk-title .sub, .sf-in-well, .sf-ov-meta, .sf-agent-summary .time,
      .sf-stat-sub, .sf-ck-note, .sf-field-note, .sf-chart .sum, .sf-seg-t, .sf-tape-key, .pk-fact,
      .sf-tape :is(.sf-tape-meta, .sf-tape-log-n, .sf-tape-n, .sf-tape-mode, .sf-tape-el, .sf-tape-call-d, .sf-tape-insp-meta),
      :is([data-role="omp.tray.doing"], [data-role="omp.tray.model"], [data-role="omp.tray.runs"], [data-role="omp.tray.id"]),
      [data-role="collab.setup.note"], .sf-msg-body > .sf-row[data-id$=".plan"] > .sf-text`)) return detail;
    // The day label shares the width and height of one calendar cell.
    if (within('.sf-chart .rl')) return [12, within('.sf-chart[data-size="sm"]') ? 8 : within('.sf-chart[data-size="lg"]') ? 13 : 11, 400];
    if (within('.sf-chart .ml, [data-role="collab.version"]')) return weight(badge, 400);
    // A card head reads as body text, as in Tern; a strong span in it (a closing note's author) stays bold.
    if (within('.sf-card-head :is(.sf-head, .sf-card-meta)')) return bold(el) ? weight(ui, 600) : ui;
    if (within('.sf-field-t')) return weight(ui, 500);
    if (within('.sf-work-line, .sf-work-head, .sf-tool-target, .sf-tool-title')) return ui;
    if (within('.sf-more, .sf-code-more, .sf-ansi-more, .sf-tape-zv, .sf-button[data-size="sm"]')) return weight(detail, 500);
    if (within('button, [role="button"]')) return weight(ui, 500);
    return bold(el) ? weight(ui, 600) : ui;
  }
  const errors = new Map();
  const walk = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  for (let text; (text = walk.nextNode());) {
    const el = text.parentElement, value = text.data.trim();
    if (!value || el.closest('style') || !el.checkVisibility({ opacityProperty: true, visibilityProperty: true })) continue;
    const expected = role(el);
    if (!expected) continue;
    const s = getComputedStyle(el);
    const got = [parseFloat(s.fontSize), parseFloat(s.lineHeight), Number(s.fontWeight)];
    if (got.every((measure, i) => Math.abs(measure - expected[i]) < .05)) continue;
    const owner = el.closest('[data-id]');
    const element = el.localName + (el.classList.length ? `.${[...el.classList].join('.')}` : '');
    const key = `${owner?.dataset.id ?? ''} ${element}`;
    if (!errors.has(key)) errors.set(key, { element: key.trim(), text: value.slice(0, 45), expected, actual: [s.fontSize, s.lineHeight, s.fontWeight] });
  }
  return [...errors.values()];
}

async function verifyDockTypography(evaluate, send) {
  const records = readJsonl(new URL('../fixtures/dock.jsonl', import.meta.url))
    .filter(record => record.verb !== 'x');
  const roles = [
    ['[data-role="omp.hud.todo"] .t', '13px/18px/500'],
    ['[data-role="omp.hud.todo"] .n', '13px/18px/500'],
    ['[data-role="omp.working.label"]', '14px/20px/400'],
    ['[data-role="omp.hud.progress"] .sf-text', '14px/20px/400'],
    ['[data-role="omp.hud.progress"] .sf-elapsed', '13px/18px/400'],
    ['.sf-dock .sf-ed-ph', '16px/24px/400'],
  ];
  for (const width of [360, 1100]) for (const dark of [false, true]) {
    await send('Emulation.setDeviceMetricsOverride', { width, height: 800, deviceScaleFactor: 1, mobile: false });
    await evaluate(`window.drawRecording(${JSON.stringify(records)}, null, ${dark}, true)`);
    const actual = await evaluate(`(() => {
      const root = document.querySelector('.tsp-surface').shadowRoot;
      return ${JSON.stringify(roles.map(([selector]) => selector))}.map(selector => {
        const el = root.querySelector(selector);
        if (!el?.checkVisibility({ visibilityProperty: true })) return null;
        const style = getComputedStyle(el);
        return [style.fontSize, style.lineHeight, style.fontWeight].join('/');
      });
    })()`);
    for (const [i, [selector, expected]] of roles.entries()) {
      assert.equal(actual[i], expected, `dock ${selector} at ${width}px, ${dark ? 'dark' : 'light'}`);
    }
  }
  console.log('Chromium: dock task, status, checks and composer keep their text roles at 360 and 1100px in both themes');
}

export async function verifyCorpusTypography({ corpus, evaluate, send, shots }) {
  const errors = [];
  let files;
  try {
    await verifyDockTypography(evaluate, send);
    if (!corpus) return;
    files = readdirSync(corpus).filter(name => name.endsWith('.jsonl')).sort();
    assert.ok(files.length, 'SDK corpus: no recordings to check');
    for (const file of files) {
      const name = file.slice(0, -6);
      const records = readJsonl(join(corpus, file)).filter(record => record.verb !== 'x');
      // The SDK exports some scenes in Tern's full-screen mode. Compare the
      // same tree in the live web reader, which always opens inline.
      for (const record of records) if (record.verb === 'o') record.body.mode = 'inline';
      for (const [width, dark] of [[1440, false], [1440, true], [360, false], [360, true]]) {
        await send('Emulation.setDeviceMetricsOverride', { width, height: 800, deviceScaleFactor: 1, mobile: false });
        await evaluate(`window.drawRecording(${JSON.stringify(records)}, null, ${dark}, true)`);
        const actual = await evaluate(`(${typeErrors})(document.querySelector('.tsp-surface').shadowRoot)`);
        if (actual.length) errors.push({ name, width, dark, elements: actual });
      }
    }
  } finally {
    await send('Emulation.setDeviceMetricsOverride', { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
  }
  if (shots) writeFileSync(join(shots, 'text-role-errors.json'), JSON.stringify(errors, null, 2));
  const first = errors[0];
  assert.equal(errors.length, 0, `SDK corpus: text roles${first ? ` (${first.name}, ${first.width}px):\n${first.elements.slice(0, 12).map(row => JSON.stringify(row)).join('\n')}` : ''}`);
  console.log(`Chromium: ${files.length} SDK recordings use the text measures of each role at 360 and 1440px in both themes`);
}
