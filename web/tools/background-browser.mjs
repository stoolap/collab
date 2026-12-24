import assert from "node:assert/strict";
import { readKind } from "./kind-browser.mjs";

const jobs = "main.stream-activity.background";
const detail = `${jobs}.peek`;
const log = Array.from({ length: 300 }, (_, i) => `line ${i + 1}: compared batch ${i + 1} with the exported headers`).join("\n");
const ci = { id: `${detail}.native`, k: "col", p: { key: "native" }, c: Array.from({ length: 40 }, (_, i) =>
  ({ id: `${detail}.native.job.${i}`, k: "text", p: { key: `job.${i}`, text: `✓ Build step ${i + 1}  21s` } })) };

// The background card, open on one job: a running job's long log, or a finished job's long CI run.
function scene(body) {
  const records = readKind("background-jobs").map(record => structuredClone(record));
  const card = records.at(-1).body.ops[0][4].c[0].c[0];
  card.p = { ...card.p, open: true, states: "prrrrrf" };
  card.c = [{ id: detail, k: "background-detail", p: { key: "peek", label: "@pebble · audit", command: "cargo nextest run --workspace --no-fail-fast",
    ...body.log === undefined ? { status: "done" } : { status: "running", log: body.log } },
  c: [{ id: `${detail}.time`, k: "elapsed", p: { key: "time", age: 61000, format: "short" } }, ...body.ci ? [body.ci] : []] }];
  return records;
}

export async function verifyBackgroundDetail({ evaluate, send, shots, capture }, { clickKind, harness }) {
  const root = "document.querySelector('.tsp-surface').shadowRoot";
  const look = () => evaluate(`(() => {
    const pop = ${root}.querySelector('.cb-background-pop'), head = pop.querySelector('.cb-background-head'), body = pop.querySelector('.cb-background-body');
    const command = pop.querySelector('.cb-background-command');
    const rect = el => el.getBoundingClientRect(), last = body.firstElementChild.lastElementChild ?? body.firstElementChild;
    return { pop: rect(pop).toJSON(), head: rect(head).top, popScroll: pop.scrollTop, scrolls: body.scrollHeight > body.clientHeight + 20,
      atEnd: body.scrollHeight - body.scrollTop - body.clientHeight < 2, bodyBottom: rect(body).bottom, lastBottom: rect(last).bottom,
      headFits: head.scrollWidth <= head.clientWidth, command: command.clientHeight >= Math.min(command.scrollHeight, 2 * parseFloat(getComputedStyle(command).lineHeight)) - 1 };
  })()`);
  const mark = () => evaluate(`(() => {
    const el = ${root}.querySelector('.cb-background-mark'), label = el.lastElementChild;
    const probe = el.appendChild(document.createElement('span'));
    const colors = Object.fromEntries(['muted', 'error', 'accent', 'success'].map(tone => {
      probe.style.color = 'var(--theme-' + tone + ')';
      return [getComputedStyle(probe).color, tone];
    }));
    probe.remove();
    const ink = node => node && colors[getComputedStyle(node).color];
    return { text: label.textContent, icon: ink(el.querySelector('svg')), label: ink(label), failed: ink(label.querySelector('.cb-background-failures')),
      segments: Array.from(el.querySelectorAll('.cb-member-task-bars i'), i => colors[getComputedStyle(i).backgroundColor]) };
  })()`);
  const scrollBody = to => evaluate(`${root}.querySelector('.cb-background-body').scrollTop = ${to}`);
  const viewport = (width, height) => send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
  // The mark sits at the window's foot, as the stream's last row does; then its card opens above it.
  const draw = async (records, dark, height) => {
    await evaluate(`drawKind(${JSON.stringify(records)}, ${dark}, 0, { height: ${height} })`);
    await evaluate(`${root}.querySelector('[data-id="main.stream-activity"]').style.marginBlockStart = '${height - 120}px'`);
    await clickKind(".cb-background-mark");
  };
  const events = () => evaluate("window.kindEvents.filter(event => event.ev === 'action').map(event => event.act)");
  try {
    for (const [width, height] of [[390, 844], [1440, 900]]) for (const dark of [false, true]) {
      const where = `${width}px ${dark ? "dark" : "light"}`;
      await viewport(width, height);
      for (const [name, body] of [["log", { log }], ["ci", { ci }]]) {
        await draw(scene(body), dark, height);
        assert.deepEqual(await mark(), { text: "5 background · 1 failed", icon: "muted", label: "muted", failed: "error",
          segments: ["success", ...Array(5).fill("accent"), "error"] }, `background mark uses one color per state (${where})`);
        const open = await look();
        assert.ok(open.pop.top >= 0 && open.pop.left >= 0 && open.pop.right <= width && open.pop.bottom <= height,
          `the card stays in the window (${name}, ${where}): ${JSON.stringify(open.pop)}`);
        assert.ok(open.scrolls && open.headFits, `the ${name} overflows its own box and the head fits one line (${where})`);
        assert.ok(open.command, `the command keeps its lines, up to two (${name}, ${where})`);
        if (name === "log") assert.ok(open.atEnd, `the log opens at its end (${where})`);
        await scrollBody(name === "log" ? 0 : 1e6);
        const moved = await look();
        assert.equal(moved.head, open.head, `the head stays put while the ${name} scrolls (${where})`);
        assert.equal(moved.popScroll, 0, `only the body scrolls (${name}, ${where})`);
        if (name === "ci") assert.ok(moved.atEnd && moved.lastBottom <= moved.bodyBottom + 0.5, `the last CI job comes into view (${where})`);
        if (shots) await capture(`background-detail-${name}-${width}-${dark ? "dark" : "light"}`);
      }
    }
    // A member's own run: named a run in the mark, its counter and a sentence in place of a log, and only Back.
    for (const [width, height] of [[390, 844], [1440, 900]]) for (const dark of [false, true]) {
      const where = `${width}px ${dark ? "dark" : "light"}`;
      const records = scene({ log: "142/2849\nCollab shows only the progress of this run." });
      const card = records.at(-1).body.ops[0][4].c[0].c[0];
      Object.assign(card.p, { runs: 1, states: "rf" });
      Object.assign(card.c[0].p, { label: "@pebble · run", command: "cargo nextest run", run: true });
      await viewport(width, height);
      await draw(records, dark, height);
      assert.deepEqual(await mark(), { text: "1 run · 1 background · 1 failed", icon: "muted", label: "muted", failed: "error",
        segments: ["accent", "accent", "error"] }, `the mark names the run apart (${where})`);
      const open = await look();
      assert.ok(open.pop.left >= 0 && open.pop.right <= width && open.headFits && !open.scrolls, `the run fits its card (${where})`);
      assert.deepEqual(await evaluate(`(() => {
        const mark = ${root}.querySelector('.cb-background-mark').getBoundingClientRect();
        return [mark.right <= ${width}, Array.from(${root}.querySelectorAll('.cb-background-head button'), el => el.getAttribute('aria-label'))];
      })()`), [true, ["Back to the list"]], `the mark fits and a run has no Stop (${where})`);
      if (shots) await capture(`background-run-${width}-${dark ? "dark" : "light"}`);
    }
    // Keyboard: Stop acts on Enter, Tab moves to Back and shows its tooltip, and Space acts on it.
    await viewport(390, 844);
    await draw(scene({ log }), false, 844);
    await evaluate(`${root}.querySelector('.cb-background-head [aria-label="Stop job"]').focus()`);
    await harness("key", "Enter");
    await harness("key", "Tab");
    assert.equal(await evaluate(`${root}.activeElement?.getAttribute('aria-label')`), "Back to jobs");
    assert.equal(await evaluate(`${root}.activeElement.querySelector('[role=tooltip]').checkVisibility()`), true, "focus shows the tooltip");
    await send("Input.dispatchKeyEvent", { type: "keyDown", key: " ", code: "Space", windowsVirtualKeyCode: 32, text: " " });
    await send("Input.dispatchKeyEvent", { type: "keyUp", key: " ", code: "Space", windowsVirtualKeyCode: 32 });
    assert.deepEqual((await events()).filter(act => act !== "background.open"), ["background.stop", "background.back"]);
  } finally {
    await viewport(1000, 700);
    await evaluate("document.querySelector('main').style.height = '700px'");
  }
  console.log("Chromium: background job detail scrolls its log and CI run under a fixed head, at 390 and 1440 px, and acts from the keyboard");
}
