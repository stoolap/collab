import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {test} from 'node:test';
import {runInNewContext} from 'node:vm';

test('the isolated tip draws one tab as text, not markup', () => {
  const nodes = new Map();
  const window = {};
  const read = name => readFileSync(new URL(`../${name}`, import.meta.url), 'utf8');
  const node = id => nodes.get(id) ?? nodes.set(id, {
    dataset: {}, set innerHTML(_) { assert.fail('must not interpret HTML'); },
  }).get(id);
  const document = {getElementById: node, documentElement: {style: {}, toggleAttribute() {}}};
  runInNewContext(`${read('tab-state.js')}\n${read('tab-tip.js')}`, {window, document});
  const name = '"\\</script>\u2028<b>Beta</b>';
  window.collabTabTip({name, dot: 'failed', failed_members: ['<img>'], number: 2, mac: true});
  assert.equal(node('tip-name').textContent, name);
  assert.equal(node('tip-status').textContent, 'failed: <img>');
  assert.equal(node('tip-dot').dataset.dot, 'failed');
  assert.equal(node('tip-mod').textContent, '⌘');
  assert.equal(node('tip-digit').textContent, '2');
  window.collabTabTip({name: 'Gamma', dot: null, number: null});
  assert.equal(node('tip-name').textContent, 'Gamma');
  assert.equal(node('tip-state').hidden, true);
  assert.equal(node('tip-keys').hidden, true);
});
