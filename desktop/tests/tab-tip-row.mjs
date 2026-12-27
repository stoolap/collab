import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {createRequire} from 'node:module';
import {test} from 'node:test';

const {JSDOM} = createRequire(`${process.cwd()}/package.json`)('jsdom');
const read = name => readFileSync(new URL(`../pages/${name}`, import.meta.url), 'utf8');

test('the row dismisses a tip on press, tab change or cancellation and never opens it on touch', () => {
  const {window} = new JSDOM(read('tabs.html').replace('<!-- tab-tip -->', read('tab-tip-fragment.html')), {
    runScripts: 'outside-only', pretendToBeVisual: true,
  });
  const {document} = window;
  const jobs = new Map(), calls = [];
  let timer = 0;
  window.setTimeout = run => { jobs.set(++timer, run); return timer; };
  window.clearTimeout = id => jobs.delete(id);
  window.matchMedia = () => ({matches: false, addEventListener() {}});
  window.__TAURI_INTERNALS__ = {invoke(command, args) {
    if (command === 'tab_tip') calls.push(args);
    return Promise.resolve();
  }};
  const probe = document.getElementById('tabs-tip-probe');
  probe.getBoundingClientRect = () => ({width: 117.21875, height: 34.25});
  for (const file of ['tab-state.js', 'tab-tip.js', 'tab-hover.js', 'tabs.js']) window.eval(read(file));
  const alpha = {label: 'alpha', name: 'Alpha', front: true, dot: null};
  const beta = {label: 'beta', name: 'Beta', front: false, dot: 'working'};
  const draw = rows => window.collabTabs({ rows, visible: true, fold: true });
  draw([alpha, beta]);
  const [a, b] = document.getElementById('tabs').children;
  const arialabel = b.firstElementChild.getAttribute('aria-label');
  const pointer = (tab, type, pointerType, relatedTarget = null, options = {}) => {
    const event = new window.MouseEvent(type, {bubbles: true, relatedTarget, ...options});
    tab.dispatchEvent(Object.assign(event, {pointerType, isPrimary: true, pointerId: 1}));
  };
  const dwell = () => { for (const [id, run] of jobs) { jobs.delete(id); run(); } };

  pointer(a, 'pointerenter', 'mouse');
  dwell();
  assert.equal(calls.length, 0, 'disabled by default');
  assert.equal(b.firstElementChild.title, arialabel, 'the browser tip is the fallback');
  window.collabTabTipEnabled(true);
  assert.equal(b.firstElementChild.hasAttribute('title'), false);
  pointer(a, 'pointerenter', 'touch');
  dwell();
  assert.equal(calls.length, 0);

  pointer(a, 'pointerenter', 'pen');
  dwell();
  assert.equal(calls[0].target.label, 'alpha');
  assert.equal(calls[0].target.width, 118);
  assert.equal(calls[0].target.height, 35);
  assert.equal(calls[0].target.dark, false);
  document.documentElement.dataset.liveTheme = 'dark';
  probe.getBoundingClientRect = () => ({width: 359.75, height: 70});
  pointer(a, 'pointerleave', 'pen', b.firstElementChild);
  pointer(b, 'pointerenter', 'pen');
  assert.equal(calls[1].target.label, 'beta', 'the next capsule has no delay');
  assert.equal(calls[1].target.width, 360);
  assert.equal(calls[1].target.dark, true, 'the tip follows the row theme, not the OS theme');
  pointer(b, 'pointerdown', 'pen');
  assert.equal(calls[2].target, null);

  pointer(b, 'pointerenter', 'mouse');
  dwell();
  draw([{...beta, dot: 'finished'}, alpha]);
  assert.equal(document.getElementById('tip-digit').textContent, '1', 'reorder updates the current shortcut');
  assert.equal(document.getElementById('tip-status').textContent, 'task finished');
  draw([{...beta, front: true}, {...alpha, front: false}]);
  assert.equal(calls.at(-1).target, null);
  pointer(a, 'pointerenter', 'mouse');
  window.collabTabTipCancel();
  dwell();
  assert.equal(calls.at(-1).target, null);
  assert.equal(arialabel, 'Beta, working');
  assert.equal(b.firstElementChild.getAttribute('aria-label'), arialabel);
  assert.equal(b.firstElementChild.hasAttribute('title'), false, 'snapshots do not restore the browser tip');

  pointer(a, 'pointerenter', 'mouse');
  dwell();
  const open = a.firstElementChild;
  open.setPointerCapture = () => {};
  pointer(open, 'pointerdown', 'mouse');
  pointer(open, 'pointermove', 'mouse', null, {buttons: 1, clientX: 12});
  assert.equal(a.hasAttribute('data-dragged'), true);
  assert.equal(calls.at(-1).target, null, 'drag closes the visible tip');
  const before = calls.length;
  pointer(b, 'pointerenter', 'mouse');
  dwell();
  assert.equal(calls.length, before, 'no dwell while a drag holds another tab');
  pointer(open, 'pointerup', 'mouse');

  // A terminal has a prompt in the place of the dot. Its tip and its name for a screen reader say what it is.
  draw([{...alpha, front: true}, {label: 'console-1', name: 'vim', terminal: 'Terminal · kite', front: false, dot: null}]);
  const shell = document.getElementById('tabs').children[1];
  assert.equal(document.querySelectorAll('.tab-mark').length, 1);
  assert.equal(shell.firstElementChild.firstElementChild.getAttribute('class'), 'tab-mark');
  assert.equal(shell.querySelector('.tab-name').textContent, 'vim');
  assert.equal(shell.firstElementChild.getAttribute('aria-label'), 'vim, terminal');
  pointer(shell, 'pointerenter', 'mouse');
  dwell();
  assert.equal(document.getElementById('tip-name').textContent, 'Terminal · kite');
  window.close();
});
