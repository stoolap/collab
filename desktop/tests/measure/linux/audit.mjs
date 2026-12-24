// Offline inventory of the controls emitted by Collab's browser fixtures.
// Run from the leased web workspace created by web/deps.sh.
import { mkdir, readFile, readdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { corpusScene, installKindPage, routeProjects, withBrowser, withScene } from './browser.mjs';
import { measure } from './measure.mjs';

const [repo, commit, corpus, live, scratch, out] = process.argv.slice(2);

const viewport = { width: 1440, height: 900 };
const failures = [];
const cssDir = join(repo, 'web/src/tsp/kinds');
const cssFiles = (await readdir(cssDir)).filter(file => file.endsWith('.css'));
const cssText = (await Promise.all(cssFiles.map(file => readFile(join(cssDir, file), 'utf8')))).join('\n');
const cssRoles = [...new Set(Array.from(cssText.matchAll(/\[data-role(\^?=)"([^"]+)"\]/g), m => `${m[1]}${m[2]}`))];
const desktopCss = await readFile(join(repo, 'desktop/pages/projects.css'), 'utf8');
const desktopIds = [...new Set(Array.from(desktopCss.matchAll(/#([a-z][\w-]+)/g), m => m[1]))];
const candidates = 'button, a[href], input:not([type=hidden]), select, textarea, summary, [role=button], [role=link], [role=tab], [role^=menuitem], [role=option], [role=treeitem], [role=switch], [role=checkbox], [role=radio], [role=slider], .cb-act, .cb-perf-member, .cb-usage-members tr[data-expandable], .cb-tray-pip, .cb-tape-label, .cb-tape-span, .cb-tape-cmd, .cb-message[data-variant=flat]';
const areas = [
  ['desktop', 'body:has(main.projects)'],
  ['top-bar', '.cb-member-bar, .cb-member-detail, .cb-member-checklist'],
  ['rail', '.cb-rail'],
  ['tasks', '.cb-tasks'],
  ['performance', '.cb-perf, .cb-usage'],
  ['files-diff', '.cb-file-sheet, .cb-file-viewer, .cb-changes, .cb-diff, [data-role="collab.view.review.task"]'],
  ['member-sheet', '.cb-member-sheet'],
  ['pickers', '.cb-picker, .cb-tray-menu'],
  ['modals', 'dialog, .cb-ov-card, .cb-layer:not(.cb-dock):not(.cb-member-bar) > .cb-overlay'],
  ['composer', '.cb-dock, [data-composer-part]'],
  ['stream', '.cb-reader, .cb-surface'],
];

function controls({ candidates, areas, cssRoles, desktopIds }) {
  const root = document.querySelector('.tsp-surface')?.shadowRoot ?? document;
  const modal = root.querySelector('dialog:modal');
  return [...root.querySelectorAll(candidates)].flatMap((node, index) => {
    const box = node.getBoundingClientRect();
    const style = getComputedStyle(node);
    if (!box.width || !box.height || style.visibility !== 'visible' || (modal && !modal.contains(node))) return [];
    const area = areas.find(([, selector]) => node.closest(selector))?.[0] ?? 'modals';
    const classes = el => {
      const role = el.getAttribute('data-role');
      const styled = role && cssRoles.find(pattern => pattern[0] === '=' ? role === pattern.slice(1) : role.startsWith(pattern.slice(2)));
      return [...el.classList].sort().join('.') + (styled ? `[data-role${styled}]` : '') +
        (area === 'desktop' && desktopIds.includes(el.id) ? `#${el.id}` : '');
    };
    const parents = [];
    for (let cur = node.parentElement; cur && parents.length < 2; cur = cur.parentElement) {
      const context = cur.matches('main.projects') ? 'projects' : classes(cur);
      if (context) parents.push(context);
    }
    const attrs = ['role', 'type', 'data-variant', 'data-tone', 'data-status', 'data-waiting', 'data-state', 'data-expanded', 'data-indent', 'aria-disabled', 'aria-pressed', 'aria-expanded', 'aria-selected'];
    const state = attrs.filter(k => node.hasAttribute(k)).map(k => `${k}=${node.getAttribute(k)}`);
    if (node.matches(':disabled')) state.push('disabled');
    const signature = [area, node.tagName.toLowerCase(), classes(node), parents.join(' > '), state.join(' ')].join('|');
    const name = (node.getAttribute('aria-label') || node.getAttribute('title') || node.textContent).trim().replace(/\s+/g, ' ').slice(0, 80);
    const onScreen = box.top >= 0 && box.bottom <= innerHeight && box.left >= 0 && box.right <= innerWidth;
    const center = root.elementFromPoint((box.left + box.right) / 2, (box.top + box.bottom) / 2);
    const reachable = node.contains(center);
    return [{ index, signature, area, name, id: node.getAttribute('data-id') || node.id, onScreen, reachable }];
  });
}

await withBrowser(repo, async ({ base, browser }) => {
  const report = {};
  const measurements = [];
  const theme = process.env.AUDIT_THEME ?? 'light';
  const plan = new Map();
  if (out) {
    await mkdir(out, { recursive: true });
    const { inventory, commit: inventoryCommit } = JSON.parse(await readFile(join(scratch, 'inventory.json')));
    if (inventoryCommit !== commit) throw new Error(`Inventory belongs to ${inventoryCommit}, not ${commit}`);
    const limit = Number(process.env.AUDIT_LIMIT) || inventory.length;
    const only = process.env.AUDIT_IDS?.split(',').map(Number);
    for (const row of inventory.filter(row => (!process.env.AUDIT_AREA || row.area === process.env.AUDIT_AREA) && (!only || only.includes(row.id))).slice(0, limit)) {
      const choices = Object.entries(row.scenes).flatMap(([scene, controls]) => controls.map(control => ({ scene, ...control })));
      const score = c => Number(c.reachable) * 8 + Number(c.onScreen) * 4 + Number(c.scene.startsWith('live:')) * 2 + Number(Boolean(c.id));
      const best = choices.reduce((a, b) => score(a) >= score(b) ? a : b);
      if (!plan.has(best.scene)) plan.set(best.scene, []);
      plan.get(best.scene).push({ ...best, style: row.style, n: row.id });
    }
  }
  const includes = key => !out || plan.has(key);
  const inventoryArgs = { candidates, areas, cssRoles, desktopIds };
  const inspect = async (page, key) => {
    if (!out) {
      report[key] = await page.evaluate(controls, inventoryArgs);
      console.log(`${key}: ${report[key].length} controls`);
      return;
    }
    const scope = key.startsWith('desktop:') ? page : page.locator('.tsp-surface');
    for (const item of plan.get(key) ?? []) {
      let facts;
      try {
        const locate = async () => {
          const now = await page.evaluate(controls, inventoryArgs);
          return now.find(c => c.index === item.index && c.signature === item.style) ??
            now.find(c => c.name === item.name && c.signature === item.style) ?? now.find(c => c.signature === item.style);
        };
        let itemMatch = await locate();
        if (!itemMatch && key === 'live:paper-kite-member-bar-failed.tsp') {
          const capsule = scope.locator('.cb-member-capsule[data-status="failed"]').first();
          if (await capsule.getAttribute('aria-expanded') === 'false') await capsule.click();
          itemMatch = await locate();
        }
        if (!itemMatch) throw new Error('style not present in representative state');
        facts = await measure(page, scope.locator(candidates).nth(itemMatch.index), out, `${item.n}-${theme}`);
      } catch (error) { facts = { error: error.message.split('\n')[0] }; }
      measurements.push({ ...item, theme, ...facts });
      console.log(`${key} #${item.n}: ${facts.error ?? (facts.issue.join('') || 'no automatic flag')}`);
    }
  };
  const gestureScenes = Object.keys(JSON.parse(await readFile(join(process.cwd(), 'fixtures/corpus-gestures.json'))));
  const sceneNames = new Set([...gestureScenes, ...(await readdir(corpus)).filter(file => file.endsWith('.jsonl')).map(file => file.slice(0, -6))]);
  const kindPage = await browser.newPage({ viewport, reducedMotion: 'reduce', colorScheme: theme });
  await kindPage.goto(`${base}/framework.html`);
  await installKindPage({ evaluate: code => kindPage.evaluate(code) });
  const draw = (scene, width = viewport.width) => kindPage.evaluate(({ records, dark, width }) => {
    document.querySelector('main').style.width = `${width}px`;
    return window.drawKind(records, dark, 0, { reader: true, rail: true, liveMemberBar: true, height: 900 });
  }, { records: corpusScene(corpus, scene), dark: theme === 'dark', width });
  for (const scene of sceneNames) {
    const key = `corpus:${scene}`;
    if (!includes(key)) continue;
    await draw(scene);
    await inspect(kindPage, key);
  }
  const tasks = kindPage.locator('.cb-tasks');
  if (['corpus:task-actions', 'corpus:task-edit-disabled', 'corpus:task-edit-ready'].some(includes)) {
    await draw('browser-task-edited');
    await tasks.getByRole('button', { name: 'More task actions' }).click();
    await inspect(kindPage, 'corpus:task-actions');
    await tasks.getByRole('button', { name: 'Edit', exact: true }).click();
    await tasks.getByRole('button', { name: 'Save', exact: true }).waitFor();
    await inspect(kindPage, 'corpus:task-edit-disabled');
    await tasks.getByRole('textbox', { name: 'Title', exact: true }).fill('Audit the local dashboard without changing the project.');
    await inspect(kindPage, 'corpus:task-edit-ready');
  }
  if (includes('corpus:performance-narrow')) {
    await kindPage.setViewportSize({ width: 390, height: 900 });
    await draw('browser-performance', 390);
    await inspect(kindPage, 'corpus:performance-narrow');
  }
  await kindPage.close();
  for (const file of (await readdir(live)).filter(file => file.endsWith('.tsp'))) {
    if (!includes(`live:${file}`)) continue;
    const bytes = await readFile(join(live, file));
    if (!bytes.includes('\x1b_tsp;o;')) continue; // Delta for the owning browser family.
    try { await withScene(browser, base, bytes, page => inspect(page, `live:${file}`), theme); }
    catch (error) {
      failures.push({ scene: file, reason: error.message });
      console.warn(`${file}: ${error.message.split('\n')[0]}`);
    }
  }
  if (includes('live:project-files') || includes('live:file-viewer')) await withScene(browser, base,
    await readFile(join(live, 'paper-kite-member-bar-closed.tsp')), async (page, reader) => {
    await reader.locator('[data-id="dock.line.bar.extras.folder"]').click();
    const readme = reader.getByRole('treeitem', { name: 'README.md' });
    await readme.waitFor();
    await inspect(page, 'live:project-files');
    await page.route('**/file', route => route.fulfill({ contentType: 'text/plain', body: '# Paper Kite\n\nFixture file.\n' }));
    await readme.click();
    await reader.locator('dialog.cb-file-viewer').waitFor();
    await inspect(page, 'live:file-viewer');
  }, theme);
  if (includes('live:member-card') || includes('live:rail-expanded')) await withScene(browser, base,
    await readFile(join(live, 'paper-kite-member-bar-closed.tsp')), async (page, reader) => {
    await reader.locator('.cb-member-capsule[data-status="running"]').first().click();
    await reader.locator('.cb-member-detail').waitFor();
    await inspect(page, 'live:member-card');
    await reader.getByRole('button', { name: 'Expand toolbar' }).click();
    await reader.getByRole('button', { name: 'Collapse toolbar' }).waitFor();
    await inspect(page, 'live:rail-expanded');
  }, theme);

  const start = await browser.newPage({ viewport, colorScheme: theme, reducedMotion: 'reduce' });
  start.setDefaultTimeout(5000);
  start.on('pageerror', error => console.warn(`desktop fixture: ${error.message}`));
  const projects = ['running', 'stopped', 'missing', 'starting', 'stopping', 'attention'].map(state => ({
    id: state, state, name: `${state} paper-kite`, path: `/fixture/${'long-project-location/'.repeat(4)}paper-kite`, status: state, can_stop: state === 'running',
  }));
  await start.addInitScript(({ projects }) => {
    const view = new URL(location.href).searchParams.get('view');
    window.__TAURI_INTERNALS__ = {
      transformCallback: () => 1,
      invoke: async cmd => {
        if (cmd === 'recent_watch') return;
        if (cmd !== 'recent_list') throw Error(`Unexpected desktop fixture action: ${cmd}`);
        return {
          projects: view === 'empty' ? [] : projects,
          addresses: view === 'empty' ? [] : ['http://127.0.0.1:48123', 'https://example.invalid'],
          version: '0.9.0', show_quit: true,
          update: { status: 'ready', version: '0.9.0', actions: ['check', 'install', 'cancel', 'relaunch'] },
          terminal_cli: { key: 'audit', lines: ['Use Collab in the terminal.'], title: 'Terminal command', detail: 'Use the installed command.', action: 'undo' },
        };
      },
    };
  }, { projects });
  await routeProjects(start, repo);
  await start.goto(`${base}/projects.html?view=empty`);
  await start.locator('#project-empty').waitFor();
  await inspect(start, 'desktop:empty');
  await start.goto(`${base}/projects.html`);
  await start.locator('button.stop-project').waitFor();
  await inspect(start, 'desktop:populated');
  await start.locator('#terminal-cli-help').click();
  await inspect(start, 'desktop:terminal-cli-help');
  await start.locator('#terminal-cli-dismiss').click();
  await inspect(start, 'desktop:terminal-cli-dismissed');
  await start.locator('#open-address').click();
  await inspect(start, 'desktop:address-disabled');
  await start.locator('#address-field').fill('http://127.0.0.1:48123');
  await inspect(start, 'desktop:address-ready');
  await start.locator('#address-cancel').click();
  await start.locator('button.stop-project').click();
  await inspect(start, 'desktop:stop-dialog');
  if (out) {
    await writeFile(join(out, `measure-${theme}.json`), JSON.stringify({ commit, measurements, failures }, null, 2));
  } else {
    await writeFile(join(scratch, 'inventory-raw.json'), JSON.stringify(report, null, 2));
    const styles = new Map();
    for (const [scene, controls] of Object.entries(report)) {
      for (const { signature, ...control } of controls) {
        if (!styles.has(signature)) styles.set(signature, {});
        (styles.get(signature)[scene] ??= []).push(control);
      }
    }
    const inventory = [...styles].sort(([a], [b]) => a.localeCompare(b)).map(([style, scenes], i) => {
      const sceneCounts = Object.entries(scenes).map(([scene, instances]) => [scene, instances.length]);
      return {
        id: i + 1, style, area: style.split('|')[0],
        mostInOneScene: Math.max(...sceneCounts.map(([, count]) => count)),
        fixtureInstances: sceneCounts.reduce((sum, [, count]) => sum + count, 0), scenes,
      };
    });
    await writeFile(join(scratch, 'inventory.json'), JSON.stringify({ commit, inventory, failures }, null, 2));
  }
});
