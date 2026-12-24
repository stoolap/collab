import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {test} from 'node:test';
import {runInNewContext} from 'node:vm';

test('tab hover delays the first tip, replaces it immediately, and cancels pending work', () => {
  const window = {}, jobs = new Map(), sent = [];
  let timer = 0;
  runInNewContext(readFileSync(new URL('../pages/tab-hover.js', import.meta.url), 'utf8'), {
    window,
    setTimeout(run, ms) { assert.equal(ms, 1000); jobs.set(++timer, run); return timer; },
    clearTimeout(id) { jobs.delete(id); },
  });
  const tip = window.collabTabHover((...args) => sent.push(args));
  const dwell = () => { for (const [id, run] of jobs) { jobs.delete(id); run(); } };
  tip.enter('alpha');
  tip.enter('alpha');
  tip.refresh();
  assert.equal(jobs.size, 1);
  assert.deepEqual(sent, []);
  tip.enter('beta');
  dwell();
  tip.enter('gamma');
  assert.deepEqual(sent, [[1, 'beta'], [2, 'gamma']]);
  tip.refresh();
  tip.clear();
  tip.enter('alpha');
  tip.clear(true);
  dwell();
  assert.deepEqual(sent, [[1, 'beta'], [2, 'gamma'], [3, 'gamma'], [4, null]]);
  tip.enter('alpha');
  dwell();
  tip.clear(false);
  assert.deepEqual(sent.at(-1), [5, 'alpha']);
});

test('the isolated tip draws one tab as text, not markup', () => {
  const nodes = new Map();
  const window = {};
  const read = name => readFileSync(new URL(`../pages/${name}`, import.meta.url), 'utf8');
  const node = id => nodes.get(id) ?? nodes.set(id, {
    dataset: {}, set innerHTML(_) { assert.fail('must not interpret HTML'); },
  }).get(id);
  const document = {getElementById: node, documentElement: {dataset: {}, classList: {contains: () => true}, toggleAttribute() {}}};
  runInNewContext(`${read('tab-state.js')}\n${read('tab-tip.js')}`, {window, document});
  const name = '"\\</script>\u2028<b>Beta</b>';
  window.collabTabTip({name, dot: 'failed', failed_members: ['<img>'], number: 2, mac: true, dark: true});
  assert.equal(node('tip-name').textContent, name);
  assert.equal(node('tip-status').textContent, 'failed: <img>');
  assert.equal(node('tip-dot').dataset.dot, 'failed');
  assert.equal(node('tip-mod').textContent, '⌘');
  assert.equal(node('tip-digit').textContent, '2');
  assert.equal(document.documentElement.dataset.liveTheme, 'dark');
  window.collabTabTip({name: 'Gamma', dot: null, number: null});
  assert.equal(node('tip-name').textContent, 'Gamma');
  assert.equal(node('tip-state').hidden, true);
  assert.equal(node('tip-keys').hidden, true);
  assert.equal(document.documentElement.dataset.liveTheme, 'light');
});
