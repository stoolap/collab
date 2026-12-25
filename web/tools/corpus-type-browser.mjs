import assert from "node:assert/strict";
import { readdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { readJsonl } from "./kind-browser.mjs";

// Run inside Chromium. Resolve a role from the renderer's markup, not from its
// computed font. This catches a valid measure used on the wrong element too.
function typeErrors(root) {
  const ui = [14, 20, 400], detail = [13, 18, 400], badge = [12, 16, 500];
  const bold = el => el.closest('strong, b, .cb-t-strong, .strong-line');
  const weight = (role, value) => [role[0], role[1], value];
  function role(el) {
    const within = selector => el.closest(selector);
    // These glyphs and data cells use component-specific measures. Do not
    // exempt a whole message, tool, picker, chart, or code card around them.
    if (within('svg title, .av-face, .cb-picker-mark, .cb-tool-st, .cb-in-stepb, .cb-term-clip .tv-mini, .cb-md pre, .cb-code-lines, .cb-diff-lines')) return null;
    // Match the start roles in program.css: start word/title, compose line,
    // stream activity prose, and detail labels and values.
    if (within('.cb-host :is([data-role="collab.setup"], [data-role="collab.setup.dialog"], [data-role="collab.setup.dialog.wide"])')) {
      const prose = [15, 22, 400];
      const dialog = within('[data-role="collab.setup.dialog"], [data-role="collab.setup.dialog.wide"]');
      if (within('[data-role="collab.word"]')) return [20, 24, 700];
      if (within('[data-role="collab.setup.title"]')) return [18, 24, 600];
      if (within('.cb-field-lbl, [data-role="collab.trust.place"]')) return dialog ? weight(ui, 500) : weight(detail, 600);
      if (dialog && within('[data-role="collab.version"]')) return [13, 22, 400];
      if (within('[data-role="collab.version"], [data-role="collab.setup.context"], [data-role="collab.setup.project"], [data-role="collab.setup.note"], [data-role="collab.trust.place"] + .cb-text, [data-role="collab.setup.provider.state"]')) return detail;
      if (within('[data-role="collab.setup.provider.name"], [data-role="collab.setup.notice.title"]')) return weight(prose, 600);
      if (within('[data-role="collab.setup.notice.detail"]')) return [12, 16, 400];
      if (within('[data-id$=".body.when"]')) return weight(prose, 600);
      if (within('[data-role="collab.brand.body"] > .cb-text, [data-role="collab.view.dialog.choices"] + .cb-text, [data-role="collab.setup.notice"] > .cb-text')) return prose;
      if (dialog && within('.cb-text')) return prose;
      if (dialog && within('a.cb-button .cb-btn-label')) return weight(ui, 500);
    }
    // The closing page's title and notice are the start dialog's.
    if (within('[data-role="collab.close"] > [data-role="collab.setup.title"]')) return [18, 24, 600];
    if (within('[data-role="collab.close"] [data-role="collab.setup.notice"]')) {
      if (within('[data-role="collab.setup.notice.detail"]')) return [12, 16, 400];
      return [15, 22, within('[data-role="collab.setup.notice.title"]') ? 600 : 400];
    }
    // A picker's notice keeps the list's text size.
    if (within('.cb-picker-notice [data-role="collab.setup.notice.title"]')) return weight(ui, 600);
    if (within('.cb-picker-notice [data-role="collab.setup.notice.detail"]')) return [12, 16, 400];
    if (within('[data-role="collab.word"]')) return [48, 55.2, 700];
    if (within('[data-role="collab.help.caption"]')) return [11, 20, 400];
    if (within('[data-role="collab.help.title"]')) return [18, 24, 600];
    if (within('[data-role="collab.help.intro"], [data-role="collab.help.detail"]')) return [12, 15, 400];
    if (within('[data-role="collab.help.summary"]')) return [14, 17, 400];
    if (within('[data-role="collab.choice.tag"]')) return [13, 20, 600];
    if (within('[data-role="collab.question.heading"], .q-prompt')) return weight(ui, 600);
    if (within('[data-role="collab.view.plan.approval"] > .cb-text')) return weight(detail, 600);
    if (within('.cb-decision-status, [data-role="collab.view.composer.watch"] > .cb-text')) return [13, 20, 600];
    if (within('.cb-decision-head small, .cb-inbox-item-kind, .cb-inbox-item-time')) return [12, 20, 400];
    if (within('.cb-decision-literal, .cb-inbox-item-preview, .cb-handover-title, .cb-img-card')) return detail;
    if (within('.cb-decision-card .q-detail, [data-composer-part="bar"] [data-composer-part="suggestions"] .cb-sug-text')) return [13, 20, 500];
    if (within('.cb-inbox-item-name')) return within('.cb-inbox-item-new') ? weight(ui, 600) : ui;
    if (within('.cb-inbox-item-tag')) return [11, 16, 600];
    if (within('.cb-inbox-item-count, .cb-member-sheet [data-role="collab.view.tray.role"]')) return [11, 16, 400];
    if (within('.cb-member-detail-heading')) return weight(badge, 600);
    if (within('.cb-member-sheet .cb-member-detail-foot')) return weight(badge, 400);
    if (within('.cb-step-name, .cb-work-head-line > strong, .cb-review-card > .cb-step-head > strong')) return weight(ui, 600);
    // A folded thought shows a quiet label. Opening it restores the heading weight.
    if (within('.cb-thought-label, .cb-thought-label + .cb-head, .cb-thinking-head')) return ui;
    if (within('[data-chat-part="thought"] .cb-section-head .cb-head')) return weight(ui, 600);
    if (within('.kbd, .cb-badge, .cb-tool-askchip, .cb-tool-exit, .cb-tray-counts, .cb-tray-main-label, .cb-tray-tape, .cb-picker-gc, .cb-tape-live, .cb-tape-badge, .cb-tape-cat, .cb-tape-lg, .cb-tape-sl, .cb-tape-tick')) {
      return within('.cb-tape-tick.now') ? weight(badge, 600) : badge;
    }
    if (within('.cb-md')) {
      const pane = within('.cb-overlay.at-side');
      const thought = within('[data-chat-part="thought"]');
      const note = within('.cb-msg-body > .cb-card.collapsible');
      const base = within('.cb-decision-detail, .cb-review-note') ? detail : thought ? ui : pane || note ? [14, 22, 400] : [16, 26, 400];
      const heading = within('h1, h2, h3, h4');
      if (heading?.matches('h1')) return pane ? [19.25, 22 * 30 / 26, 600] : [22, 30, 600];
      if (heading?.matches('h2')) return pane ? [16.625, 22 * 27 / 26, 600] : [19, 27, 600];
      if (within('code')) return [Math.max(12, base[0] * .9), base[1], heading || bold(el) ? 600 : 400];
      if (within('th')) return weight(base, 500);
      return heading || bold(el) ? weight(base, 600) : base;
    }
    if (within('.cb-ed-text')) {
      if (within('.cb-input')) return ui;
      if (within('.cb-overlay.at-side')) return [14, 22, 400];
      if (within('.cb-editor[data-variant="field"]:not(.mono)')) return ui;
      if (within('.cb-dock')) return [16, 24, 400];
      return ui;
    }
    if (within('.cb-stat-value')) return [22, 30, 600];
    if (within('.cb-window-head :is(.cb-ov-title, .cb-tape-title, .cb-img-title, .cb-file-location, .cb-task-crumb strong, .cb-review-title)')) return weight(ui, 600);
    if (within('.cb-notice-time')) return [10.5, 15, 400];
    if (within('.cb-notice-caption')) return [10.5, 15, within('.cb-notice-copied-line') ? 400 : 600];
    if (within('.cb-notice-preview')) return [12.5, 17, 400];
    if (within('.cb-notice-more')) return [11, 16, 400];
    // Tern's Members preview: a smaller name and small effort and role chips.
    if (within('.cb-picker-pv .cb-agent-name')) return [13, 20, 600];
    if (within('.cb-picker-pv .cb-buttons:is([aria-label="Effort"], [aria-label="Role"]) > .cb-button')) return [12, 18, 500];
    // The approval card's question is medium, as in Tern's chat.
    if (within('.st-ask:not(.cb-step-tool) .cb-tool-title')) return weight(ui, 500);
    if (within('.cb-step-state')) return [12, 20, 600];
    // A trail verdict names its step in bold, as the drawing's verb.
    if (within('.cb-tool[data-verdict] strong')) return weight(ui, 600);
    if (within('.cb-step-head :is(.cb-tool-title, .cb-fold-label)')) return within('[data-notice]') ? ui : weight(ui, 600);
    // Usage (design B): tabs and plan links are regular in the bold head; data rows use the detail size.
    const narrow = matchMedia('(max-width: 640px)').matches;
    if (within('.cb-usage-tabs [role="tab"]')) {
      const size = narrow && within('.cb-usage-tabs:has([data-usage-tab="Performance"])') ? 13 : 14;
      return [size, 20, within('[aria-selected="true"]') ? 600 : 400];
    }
    if (within('.cb-usage-plan')) return [narrow ? 13 : 14, 20, 400];
    if (within('.cb-usage-limit-caption')) return bold(el) ? weight(detail, 600) : detail;
    if (within('.cb-usage-cost .sum, .cb-usage-members th')) return weight(detail, 600);
    if (within('.cb-usage-member-button')) return weight(ui, 600);
    if (within('.cb-usage-notes')) return [13, 20, bold(el) || within('[data-role="collab.view.usage.stat.label"]') ? 600 : 400];
    if (within('.cb-usage-reported, .cb-usage-member-context, .cb-usage-member-route, .cb-usage-token-label, .cb-perf :is(.cb-perf-note, small, .cb-perf-yesterday)')) return [13, 20, 400];
    // A link-like button reads as body text; a segment shows its pressed state in weight.
    if (within('.cb-usage-top button')) return ui;
    if (within('.cb-perf-period button')) return within('[aria-pressed="true"]') ? weight(ui, 600) : ui;
    // Task detail: a subtitle, detail-size facts and stages, an uppercase section label.
    if (within('.cb-task-detail h2')) return [14 * 1.1875, 20, 600];
    if (within('.cb-task-crumb > button, .cb-task-head-actions button')) return ui;
    if (within('.cb-tasks h3')) return [12, 20, 600];
    if (within('.cb-task-chip')) return [13, 20, 600];
    // A2 review windows read the theme's text roles, so the check follows a theme change.
    const theme = name => getComputedStyle(el).getPropertyValue(`--theme-${name}`).trim();
    const px = name => parseFloat(theme(name));
    const activity = [px('stream-activity-size'), px('stream-activity-line')];
    // The capsule: the state and the line target of a review window or a trail verdict.
    if (within('.cb-review-state, .cb-review-target')) return [px('badge-size'), px('detail-line'), 600];
    // The Plan lines and the Diff rows and notes.
    if (within('.cb-review-subject-body')) return weight(ui, 600);
    if (within('.cb-review-counts, .cb-review-file-head :is(.cb-count-add, .cb-count-del)')) return detail;
    if (within('.cb-review-gutter')) {
      return [px('badge-size'), activity[1], bold(el) || within('[data-plan-row="line"]:has(+ [data-plan-row="note"])') ? 600 : 400];
    }
    if (within('.cb-review-heading')) return [px('subtitle-size'), activity[1], 600];
    if (within('.cb-review-code')) return [px('code-size'), px('code-line'), 400];
    // Inline code is sized in em of its Plan line.
    if (within('.cb-review-line code')) return [activity[0] * parseFloat(theme('inline-code-size')), activity[1], 400];
    const tableHead = '[data-plan-row="line"]:has(+ [data-plan-row="line"] .cb-review-table-divider) .cb-review-table';
    if (within('.cb-review-line')) return weight(activity, bold(el) || within(tableHead) ? 600 : 400);
    if (within('.cb-dl, .cb-dsep')) {
      return [px('code-size'), px('code-line'), within('.cb-dg') && within('[data-diff-row="line"]:has(+ [data-diff-row="note"])') ? 600 : 400];
    }
    if (within(':is([data-plan-row="note"], [data-diff-row="note"]) .cb-item-label')) return weight(activity, 400);
    if (within(':is([data-role="collab.view.review.plan"], [data-role="collab.view.review.task"]) .cb-ov-foot .cb-text')) return [px('detail-size'), ui[1], 400];
    if (within('.cb-task-line, .cb-task-history, .cb-task-stages')) {
      return [13, 20, bold(el) && !within('.cb-task-stages li:not([aria-current], [data-stage="finished"], [data-stage="dropped"]) > strong') ? 600 : 400];
    }
    if (within('.cb-member-name')) return weight(detail, 600);
    if (within('.cb-member-task')) return within('button') ? weight(detail, 500) : detail;
    if (matchMedia('(width > 480px)').matches && within('[data-role="collab.view.stream.activity"]')) {
      if (within(':is([data-role="collab.view.working"], [data-role="collab.view.hud.progress"]) > .cb-elapsed')) return [14, 22, 400];
      if (within('[data-role="collab.view.working.label"], [data-role="collab.view.working.sep"], [data-role="collab.view.hud.progress"] > .cb-text')) return [15, 22, 400];
      if (within('.cb-background-mark')) return [15, 22, 500];
    }
    if (within('.cb-background-mark')) return weight(ui, 500);
    if (within('.cb-msg-author, .cb-ov-title, .cb-agent-name, .cb-ck-item.st-active .cb-ck-t, .cb-ck-ph .t, .cb-empty-title, .cb-picker-title .t, .cb-tape-insp-title, .cb-tape-nm, .cb-section-head .cb-head, [data-role="collab.view.tray.name"], [data-role="collab.view.fleet.receipt.name"], [data-role="collab.close.title"], [data-role="collab.setup.title"]')) return weight(ui, 600);
    if (within('.cb-stat-label, .cb-ck-pill, .cb-ck-ph .n, .cb-tray-word, .cb-seg.cb-act .cb-seg-t, .cb-picker-scope .meta, .cb-picker-tab .n, .cb-picker-schip, .cb-picker-lv-step')) return weight(detail, 500);
    if (within('.cb-tape-time, .cb-tape-eyebrow, .cb-tape-axis-h, .cb-picker-gl, .cb-picker-sgh')) return weight(detail, 600);
    if (within('.cb-picker-fh')) return weight(badge, 600);
    if (within(`.cb-elapsed, .cb-msg-stamp, .cb-msg-time, .cb-msg-status, .cb-msg-quote,
      .cb-tool-time, .cb-tool-meta, .cb-tool-note, .cb-tool-target :is(.dir, .ln, .q, .op), .cb-fold-older,
      .cb-mt-lbl, .cb-mt-total, .cb-picker-count, .cb-picker-title .sub, .cb-in-well, .cb-ov-meta, .cb-agent-summary .time,
      .cb-stat-sub, .cb-ck-note, .cb-field-note, .cb-chart .sum, .cb-seg-t, .cb-tape-key, .cb-picker-fact,
      .cb-tape :is(.cb-tape-meta, .cb-tape-log-n, .cb-tape-n, .cb-tape-mode, .cb-tape-el, .cb-tape-call-d, .cb-tape-insp-meta),
      :is([data-role="collab.view.tray.doing"], [data-role="collab.view.tray.model"], [data-role="collab.view.tray.runs"], [data-role="collab.view.tray.id"]),
      [data-role="collab.setup.note"], .cb-msg-body > .cb-row[data-id$=".plan"] > .cb-text`)) return detail;
    if (within('.cb-chart .lgi, [data-role="collab.view.context-legend"] > button')) return detail;
    // The day label shares the width and height of one calendar cell.
    if (within('.cb-chart .rl')) return [12, within('.cb-chart[data-size="sm"]') ? 8 : within('.cb-chart[data-size="lg"]') ? 13 : 11, 400];
    if (within('.cb-chart .ml, [data-role="collab.version"]')) return weight(badge, 400);
    // A card head reads as body text, as in Tern; a strong span in it (a closing note's author) stays bold.
    if (within('.cb-card:not(.collapsible) > .cb-card-head > .cb-head')) return weight(ui, 600);
    if (within('.cb-card-head :is(.cb-head, .cb-card-meta)')) return bold(el) ? weight(ui, 600) : ui;
    if (within('.cb-field-t')) return weight(ui, 500);
    if (within('.cb-work-line, .cb-work-head, .cb-tool-target, .cb-tool-title')) return ui;
    if (within('[data-role="collab.view.plan.approval"] .cb-button[data-size="sm"]')) return [14, 18, 500];
    if (within('.cb-more, .cb-code-more, .cb-ansi-more, .cb-tape-zv, .cb-button[data-size="sm"], .q-tools .cb-button')) return weight(detail, 500);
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
    ['[data-role="collab.view.hud.todo"] .t', '13px/18px/500'],
    ['[data-role="collab.view.hud.todo"] .n', '13px/18px/500'],
    ['[data-role="collab.view.working.label"]', '14px/20px/400'],
    ['[data-role="collab.view.hud.progress"] .cb-text', '14px/20px/400'],
    ['[data-role="collab.view.hud.progress"] .cb-elapsed', '13px/18px/400'],
    ['.cb-dock .cb-ed-ph', '16px/24px/400'],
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
        await evaluate(`window.drawRecording(${JSON.stringify(records)}, null, ${dark}, true, { liveMemberBar: true })`);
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
