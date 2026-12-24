// Run from the leased Vite workspace made by web/deps.sh.
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { corpusScene, installKindPage, routeProjects, withBrowser, withScene } from './browser.mjs';

const [repo, commit, corpus, live, out] = process.argv.slice(2);

const scenes = [
  ['stream', 'message', 'browser-reply', 'Reply'],
  ['stream', 'plan', 'browser-approval-ordinary', 'Check the saved batches'],
  ['stream', 'review', 'browser-review-cards', null, '[data-role="collab.view.review.sent-back"]'],
  ['stream', 'question', 'browser-question-single', null, '[data-role="collab.view.ask"]'],
  ['stream', 'tool-run', 'browser-work-thoughts', null, '.cb-tool .cb-work-line'],
  ['panels', 'diff', 'browser-task-diff', null, '[data-role="collab.view.review.diff"]'],
  ['stream', 'notices', 'browser-notices', 'Saved the export headers'],
  ['top-bar', 'one-member', 'browser-background', null, '.cb-member-capsule'],
  ['composer', 'empty', 'welcome', null, '.cb-dock'],
  ['composer', 'draft', 'composer-suggestions-typed', 'A draft for the group'],
  ['composer', 'commands', 'commands', null, '[data-id="layer.ac"]'],
  ['composer', 'member-pill', 'browser-filter', null, '.cb-dock'],
  ['panels', 'part-task', 'browser-task-edited', null, '.cb-tasks'],
  ['panels', 'task-list-empty', 'browser-task-edited', 'no open tasks'],
  ['panels', 'performance-loading', 'browser-performance', 'Loading performance…'],
  ['panels', 'member-sheet', 'browser-member-sheet-idle', null, '.cb-member-sheet'],
  ['panels', 'inbox-empty', 'empty-inbox', 'Nothing for you yet'],
  ['top-bar', 'task-strip-empty', 'browser-background', null, '[aria-label="Tasks, none"]'],
  ['modals', 'permission', 'browser-permission-command', 'Allow once'],
  ['modals', 'help', 'help', 'Help'],
  ['modals', 'sign-in', 'sign-in', 'ChatGPT'],
  ['modals', 'endpoint', 'endpoint-form', null, '.cb-layer'],
  ['modals', 'quit', 'close', null, '.cb-layer'],
  ['modals', 'closing', 'closing', null, '.cb-layer'],
  ['modals', 'sign-in-form', 'sign-in-form', null, '.cb-layer'],
  ['modals', 'model', 'model', null, '.cb-picker-sheet'],
  ['modals', 'effort', 'effort', null, '.cb-layer'],
  ['modals', 'context', 'context', null, '.cb-picker-sheet'],
  ['modals', 'copy', 'copy', null, '.cb-layer'],
  ['modals', 'rewind', 'rewind', null, '.cb-layer'],
  ['modals', 'steps', 'steps', null, '[data-id="layer.steps"]'],
  ['modals', 'toast', 'browser-notices', null, '.cb-toast-layer > .cb-notice'],
  ['start', 'new-project', 'welcome', null, '.cb-main-viewport'],
  ['start', 'git-identity', 'git-identity', 'Set your Git identity'],
  ['start', 'trust', 'trust', 'Trust it only if'],
];
const sizes = [{ width: 1440, height: 900 }, { width: 390, height: 844 }];
const longTitle = 'Check the layout of a task with a long title in a narrow panel while the parent breadcrumb and the actions remain visible';
const index = [], gaps = [];

function memberCount(recording, count) {
  const long = 'layoutfixturememberx';
  let changed = false;
  const result = recording.toString().replace(/\x1b_tsp;f;([^\x1b]*)\x1b\\/g, (original, body) => {
    const frame = JSON.parse(body);
    const visit = node => {
      if (!node || typeof node !== 'object') return;
      if (node.id === 'layer.member-bar' && Array.isArray(node.c)) {
        let seen = 0;
        node.c = node.c.filter(child => child.p?.item !== 'agent' || ++seen <= count);
        if (seen >= count) changed = true;
      }
      Object.values(node).forEach(visit);
    };
    visit(frame);
    return changed ? `\x1b_tsp;f;${JSON.stringify(frame).replaceAll('cedar', long)}\x1b\\` : original;
  });
  if (!changed) throw Error(`No fixture with ${count} members`);
  return Buffer.from(result);
}

function taskFixture(records, empty) {
  const visit = node => {
    if (!node || typeof node !== 'object') return;
    if (node.id === 'layer.board.tasks' && node.p?.detail?.row) {
      if (empty) {
        delete node.p.selected;
        delete node.p.detail;
        node.c = [];
      } else {
        Object.assign(node.p.detail.row, { title: longTitle, parent: 900 });
      }
    }
    Object.values(node).forEach(visit);
  };
  visit(records);
  return records;
}

async function shot(area, name, source, page, theme, target) {
  if (target) {
    await target.waitFor({ timeout: 1800 });
    await target.scrollIntoViewIfNeeded({ timeout: 1800 }).catch(() => {});
    const box = await target.boundingBox();
    if (!box || box.y + box.height <= 0 || box.y >= page.viewportSize().height) throw Error('Target outside viewport');
  }
  await page.mouse.move(0, 0);
  await page.evaluate(async () => { await document.fonts.ready; });
  const size = page.viewportSize();
  const path = `${area}/${name}-${size.width}x${size.height}-${theme}.png`;
  await mkdir(join(out, area), { recursive: true });
  await page.screenshot({ path: join(out, path), animations: 'disabled' });
  index.push({ area, name, source, theme, ...size, path });
}

async function attempt(area, name, theme, size, read) {
  try { await read(); }
  catch (error) {
    gaps.push({ area, name, theme, ...size, reason: error.message.split('\n')[0] });
  }
}

async function chooser(browser, base, size, theme) {
  const page = await browser.newPage({ viewport: size, colorScheme: theme, reducedMotion: 'reduce' });
  page.setDefaultTimeout(3500);
  try {
    const projects = [{ id: 'fixture', name: 'Layout fixture', path: `/fixture/${'long-project-location/'.repeat(4)}paper-kite`,
      status: 'Running', state: 'running', can_stop: true }];
    await page.addInitScript(({ projects }) => {
      const view = new URL(location.href).searchParams.get('view');
      window.__TAURI_INTERNALS__ = {
        transformCallback: () => 1,
        invoke: async command => {
          if (command === 'recent_watch') return;
          if (command !== 'recent_list') throw Error(`Unscripted fixture action ${command}`);
          return { projects: view === 'projects' ? projects : [], addresses: view === 'addresses' ? ['http://127.0.0.1:48123', 'https://example.invalid'] : [],
            version: '0.9.0', show_quit: true, update: { status: 'disabled', actions: [] } };
        },
      };
    }, { projects });
    await routeProjects(page, repo);
    for (const [view, selector] of [['empty', '#project-empty'], ['projects', '#project-rows .project-row'], ['addresses', '#address-rows .project-row']]) {
      await attempt('desktop', `start-${view}`, theme, size, async () => {
        await page.goto(`${base}/projects.html?view=${view}`);
        await shot('desktop', `start-${view}`, 'desktop/pages/projects.*', page, theme, page.locator(selector).first());
      });
    }
    await attempt('desktop', 'address-form', theme, size, async () => {
      await page.locator('#open-address').click();
      await shot('desktop', 'address-form', 'desktop/pages/projects.*', page, theme, page.locator('#address-dialog[open]'));
    });
    await attempt('desktop', 'stop-confirmation', theme, size, async () => {
      await page.goto(`${base}/projects.html?view=projects`);
      await page.locator('.stop-project').click();
      await shot('desktop', 'stop-confirmation', 'desktop/pages/projects.*', page, theme, page.locator('#stop-dialog[open]'));
    });
  } finally { await page.close(); }
}

await withBrowser(repo, async ({ base, browser }) => {
  await mkdir(out, { recursive: true });
  for (const theme of ['light', 'dark']) for (const size of sizes) {
    console.log(`${size.width}x${size.height} ${theme}`);
    const page = await browser.newPage({ viewport: size, reducedMotion: 'reduce', colorScheme: theme });
    try {
      await page.goto(`${base}/framework.html`);
      await installKindPage({ evaluate: code => page.evaluate(code) });
      for (const [area, name, scene, text, selector] of scenes) {
        const source = scene === 'browser-member-sheet-idle' ? `${scene}-${size.width}` : scene;
        await attempt(area, name, theme, size, async () => {
          let records = corpusScene(corpus, source);
          if (name === 'tool-run') records = [records.find(record => record.verb === 'o'), records.find(record => record.verb === 'f')];
          if (name === 'part-task' || name === 'task-list-empty') records = taskFixture(records, name === 'task-list-empty');
          await page.evaluate(({ records, theme, size }) => {
            document.querySelector('main').style.width = `${size.width}px`;
            return window.drawKind(records, theme === 'dark', 100, { reader: true, rail: true, liveMemberBar: true, height: size.height });
          }, { records, theme, size });
          const surface = page.locator('.tsp-surface');
          const target = text ? surface.getByText(text).first() : surface.locator(selector).first();
          if (name === 'part-task') await target.getByText(longTitle, { exact: true }).waitFor({ timeout: 1800 });
          await shot(area, name, source, page, theme, target);
        });
      }
    } finally { await page.close(); }
    for (const [area, name, source, selector] of [
      ['stream', 'poll', 'paper-kite-poll-empty', '[data-role="collab.view.poll"]'],
      ['top-bar', 'member-card', 'paper-kite-member-bar-closed', '.cb-member-detail'],
      ['top-bar', 'task-list', 'paper-kite-member-bar-closed', '.cb-member-checklist'],
      ['top-bar', 'member-five', 'paper-kite-member-bar-overflow', '.cb-member-bar'],
      ['top-bar', 'member-ten', 'paper-kite-member-bar-overflow', '.cb-member-bar'],
      ['top-bar', 'member-running', 'paper-kite-member-bar-closed', '.cb-member-capsule[data-status="running"]'],
      ['top-bar', 'member-waiting', 'paper-kite-member-bar-waiting', '.cb-member-bar'],
      ['top-bar', 'member-failed', 'paper-kite-member-bar-failed', '.cb-member-bar'],
      ['top-bar', 'task-strip-full', 'paper-kite-member-bar-closed', '.cb-member-task[aria-expanded]'],
      ['rail', 'rail', 'paper-kite-rail-first', '.cb-rail:visible'],
      ['rail', 'rail-expanded', 'paper-kite-rail-first', '.cb-rail:visible'],
      ['panels', 'files', 'paper-kite-member-bar-closed', '.cb-file-sheet'],
      ['panels', 'files-empty', 'paper-kite-member-bar-closed', '.cb-file-note'],
      ['panels', 'task-list-full', 'paper-kite-tasks', '.cb-tasks'],
      ['panels', 'performance', 'paper-kite-usage-tabs-open', '.cb-perf-member'],
      ['panels', 'performance-empty', 'paper-kite-usage-tabs-open', '.cb-perf-note'],
      ['composer', 'mention-picker', 'paper-kite-avatars-mention', '[data-id="layer.ac"]'],
      ['composer', 'shell-draft', 'paper-kite-member-bar-closed', '[data-role="collab.view.composer.to"]'],
      ['connection', 'lost', 'paper-kite-member-bar-closed', '#reconnect'],
    ]) {
      await attempt(area, name, theme, size, async () => {
        let recording = await readFile(join(live, `${source}.tsp`));
        if (name === 'member-five' || name === 'member-ten') recording = memberCount(recording, name === 'member-five' ? 5 : 10);
        const performance = name === 'performance' || name === 'performance-empty';
        const spend = 'layer.spend', perf = `${spend}.performance`;
        let sequence = Math.max(0, ...[...recording.toString().matchAll(/\x1b_tsp;f;([^\x1b]*)\x1b\\/g)].map(([, frame]) => JSON.parse(frame).s));
        const send = (socket, ops) => socket.send(Buffer.from(`\x1b_tsp;f;${JSON.stringify({ sf: 's1', s: ++sequence, ops })}\x1b\\`));
        let peer;
        await withScene(browser, base, recording, async (page, reader) => {
          await page.setViewportSize(size);
          if (name === 'member-five' || name === 'member-ten') {
            const count = await reader.locator('.cb-member-capsule').count();
            if (count !== (name === 'member-five' ? 5 : 10) || !await reader.locator('[data-member="layoutfixturememberx"]').count()) {
              throw Error(`Fixture rendered ${count} members or lacked the 20-character name`);
            }
          }
          if (name === 'member-card') await reader.locator('.cb-member-capsule[data-status="running"]').first().click({ timeout: 3000 });
          if (name === 'task-list') await reader.locator('.cb-member-task[aria-expanded]').first().click({ timeout: 3000 });
          if (name === 'rail-expanded') await reader.getByRole('button', { name: 'Expand toolbar' }).click({ timeout: 3000 });
          if (name === 'files' || name === 'files-empty') {
            if (name === 'files-empty') await page.route('**/files', route => route.fulfill({ json: { entries: [], more: 0 } }));
            await reader.locator('[data-id="dock.line.bar.extras.folder"]').click({ timeout: 3000 });
          }
          if (name === 'shell-draft') {
            await reader.locator('[data-composer-part="composer"] .cb-editor').click({ timeout: 3000 });
            await page.keyboard.insertText('$ printf fixture');
            await reader.getByText('Shell', { exact: true }).waitFor({ timeout: 2000 });
          }
          if (performance) {
            const tab = reader.getByRole('tab', { name: 'Performance' });
            if (await tab.getAttribute('aria-selected') !== 'true') await tab.click();
            if (name === 'performance-empty') {
              await reader.getByText('No member records for this period.').waitFor({ timeout: 3000 });
            }
          }
          if (name === 'lost') await peer.close({ code: 4002 });
          await shot(area, name, source, page, theme, (name === 'lost' ? page : reader).locator(selector).first());
        }, theme, 1, { onConnect(socket) {
          peer ??= socket;
          if (performance && !recording.includes(`"id":"${perf}"`)) {
            send(socket, [['add', perf, spend, null, { id: perf, k: 'col', p: { performance: { state: 'idle' } } }]]);
          }
        }, onAction(event, socket) {
          if (!performance || event.act !== 'usage-performance' || !event.value) return;
          const members = name === 'performance-empty' ? [] : [{ name: 'cedar', role: 'writer', work: { merged: 8, firstPass: 6, days: [0, 1, 0, 3, 1, 2, 1] } }];
          const data = { ...event.value, state: 'ready', members, team: { merged: members.length ? 8 : 0, firstPass: members.length ? 6 : 0 } };
          send(socket, [['set', perf, { performance: data }]]);
        } });
      });
    }
    await chooser(browser, base, size, theme);
  }
});
await writeFile(join(out, 'web-index.json'), JSON.stringify(index.map(row => ({ ...row, commit })), null, 2));
await writeFile(join(out, 'web-gaps.json'), JSON.stringify(gaps, null, 2));
console.log(`${index.length} captures, ${gaps.length} gaps`);
