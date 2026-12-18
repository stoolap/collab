import assert from "node:assert/strict";

export async function verifySheetMotion({ evaluate, send, shots, capture }, { clickKind, harness }) {
  const viewport = width => send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
  const reduced = on => send("Emulation.setEmulatedMedia", { features: on ? [{ name: "prefers-reduced-motion", value: "reduce" }] : [] });
  const inside = body => evaluate(`(async () => {
    const root = document.querySelector('.tsp-surface').shadowRoot;
    const select = s => root.querySelector(s);
    const live = select('.sf-overlay:not(.sf-sheet-exit, .sf-hidden)');
    const exit = select('.sf-sheet-exit');
    const card = (live ?? exit)?.querySelector('.sf-ov-card');
    const view = select('.sf-main-viewport');
    const main = select('.sf-main');
    const dock = select('.sf-dock');
    const parts = [card, live?.querySelector('.sf-ov-dim') ?? exit?.querySelector('.sf-ov-dim'), view, dock].filter(Boolean);
    const moving = () => [...root.querySelectorAll('.sf-ov-card, .sf-ov-dim'), select('.sf-main-area'), dock].flatMap(el => el.getAnimations());
    const box = el => el.getBoundingClientRect();
    const tick = () => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
    ${body}
  })()`);
  const sample = fraction => inside(`
    const list = moving();
    for (const motion of list) { motion.pause(); motion.currentTime = motion.effect.getTiming().duration * ${fraction}; }
    await tick();
    return { duration: card?.getAnimations()[0]?.effect.getTiming().duration,
      dim: parts.find(el => el.classList.contains('sf-ov-dim'))?.getAnimations()[0]?.effect.getTiming().duration,
      matrix: card ? Array.from(getComputedStyle(card).transform.match(/matrix\\(([^)]+)\\)/)?.[1].split(',').map(Number) ?? [1, 0, 0, 1, 0, 0]) : null,
      x: main ? box(main).left : 0, w: main ? box(main).width : 0, dock: box(dock).left, top: view.scrollTop,
      beside: select('.sf-surface').dataset.sheet === 'beside',
      gap: view.scrollHeight - view.scrollTop - view.clientHeight };
  `);
  const finish = () => inside("moving().forEach(a => a.finish()); await tick();");
  const record = (s, ops) => ({ dir: "out", verb: "f", body: { sf: "motion", s, ops } });
  const panel = (props = {}, id = "sheet") => ["add", id, "layer", null, { id, k: "overlay",
    p: { head: "Conversation", end: `${id}.close`, actions: { outside: "dismiss" }, ...props },
    c: [{ id: `${id}.close`, k: "button", p: { text: "Close", actions: { click: "close" } } },
      { id: `${id}.field`, k: "editor", p: { text: "A sheet draft" } },
      ...Array.from({ length: 20 }, (_, i) => ({ id: `${id}.${i}`, k: "text", p: { text: `Panel entry ${i + 1}` } }))],
  }];
  const region = (id, c) => ["add", id, "motion", null, { id, k: "col", c }];
  let sequence = 1;
  const draw = async (...extra) => {
    sequence = 1;
    const records = [{ dir: "out", verb: "o", body: { id: "motion", mode: "inline" } }, record(1, [
      region("main", Array.from({ length: 75 }, (_, i) => ({ id: `line.${i}`, k: "text", p: { text: `${i} ${"A long conversation line. ".repeat(10)}` } }))),
      region("dock", [{ id: "dock.editor", k: "editor", p: { aria: "Composer", text: "Draft", cursor: 5 } }]),
      region("layer", []), ...(extra.length ? extra : [["focus", "dock.editor"]]),
    ])];
    await evaluate(`drawKind(${JSON.stringify(records)}, false, 0, { reader: true })`);
  };
  const apply = (...ops) => evaluate(`(async () => {
    kind.accept(${JSON.stringify(record(++sequence, ops))});
    await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
  })()`);
  const inertExit = async () => {
    assert.deepEqual(await inside(`
      const rect = box(card);
      const hit = root.elementFromPoint(Math.min(innerWidth - 2, rect.left + 10), rect.top + 10);
      return [exit.inert, exit.getAttribute('aria-hidden'), !!exit.querySelector('[role], [data-id]'),
        exit.hasAttribute('data-id'), exit.contains(hit), select('[data-id="dock.editor"]').classList.contains('focused'),
        root.activeElement?.classList.contains('sf-ime')];
    `), [true, "true", false, false, false, true, true]);
  };
  for (const width of [1440, 360]) {
    await viewport(width);
    await draw();
    const before = await sample(1);
    await apply(panel({ side: "right", variant: "inset" }), ["focus", "sheet.field"]);
    const first = await sample(0);
    assert.equal(first.duration, 320);
    assert.ok(first.matrix[4] > 100);
    assert.equal(first.beside, width === 1440);
    assert.ok(Math.abs(first.x - before.x) <= 1 && first.w === before.w, "the transcript does not jump or rewrap on open");
    if (shots) await capture(`sheet-right-${width}-open-start`);
    const middle = await sample(.16);
    assert.ok(middle.matrix[4] > 0 && middle.matrix[4] < first.matrix[4]);
    if (shots) await capture(`sheet-right-${width}-open-middle`);
    await finish();
    const last = await sample(1);
    assert.ok(width === 1440 ? last.x < first.x && last.dock < first.dock : last.x === first.x && last.dock === first.dock);
    assert.ok(last.gap <= 2, "following stays pinned through the final layout");
    const finishStyle = await inside(`
      const style = getComputedStyle(card);
      return { shadow: style.boxShadow, edge: style.borderLeftWidth };
    `);
    assert.match(finishStyle.shadow, /, .+ inset$/, "an inset sheet keeps its shadow and frame even beside the Reader");
    assert.equal(finishStyle.edge, "0px", "an inset sheet has no divider against the Reader");
    if (shots) await capture(`sheet-right-${width}-open-end`);
    await clickKind("sheet.close");
    const events = await evaluate("kindEvents");
    assert.ok(events.some(e => e.act === "close"), JSON.stringify(events));
    assert.ok(await inside("return select('[data-id=\"sheet.field\"]').classList.contains('focused');"), "the closing sheet owns the field before the frame");
    await apply(["del", "sheet"]);
    assert.equal((await sample(0)).duration, 180);
    await inertExit();
    if (shots) await capture(`sheet-right-${width}-close-start`);
    const exiting = await sample(.16);
    assert.ok(exiting.matrix[4] > 0);
    if (shots) await capture(`sheet-right-${width}-close-middle`);
    await finish();
    assert.equal(await inside("return !!exit || !!live;"), false);
    assert.equal((await sample(1)).x, before.x);
    if (shots) await capture(`sheet-right-${width}-close-end`);
  }

  await viewport(1000);
  await draw(panel({ side: "right" }));
  assert.equal((await sample(0)).duration, undefined, "an already-open sheet does not enter on the first draw");
  await clickKind("sheet.field");
  await apply(["focus", "sheet.field"]);
  await harness("key", "Escape");
  const escaped = await evaluate("kindEvents");
  assert.ok(escaped.some(e => e.k === "\x1b" || e.k === "\x1b[27u"), JSON.stringify(escaped));
  await apply(["set", "sheet", { hidden: true }]);
  assert.ok(await inside("return !!exit;"), "hidden uses the same exit as deletion");
  const hidden = await sample(.12);
  await apply(["set", "sheet", { hidden: false }]);
  const reopened = await sample(0);
  assert.ok(Math.abs(reopened.matrix[4] - hidden.matrix[4]) < 2 && await inside("return !exit && !!live;"), "reopen starts from the exit's current position");
  await inside("window.entryMotion = card.getAnimations()[0];");
  await apply(["set", "sheet", { head: "Updated title" }]);
  assert.ok(await inside("return card.getAnimations()[0] === window.entryMotion;"), "an update does not restart an entrance");
  await finish();
  await clickKind("50 150");
  assert.ok((await evaluate("kindEvents")).some(e => e.act === "dismiss"));
  await apply(["del", "sheet"], panel({ side: "left" }, "next"), ["focus", "next.field"]);
  assert.ok((await sample(0)).matrix[4] < -100, "the left sheet enters from the left");
  assert.ok(await inside("return !!exit && select('[data-id=\"next.field\"]').classList.contains('focused');"), "a switch takes explicit focus and the old sheet exits");
  await inside("root.querySelectorAll('.sf-sheet-exit .sf-ov-card').forEach(el => el.getAnimations().forEach(animation => animation.cancel())); await tick();");
  assert.ok(await inside("return !exit;"), "an interrupted exit also cleans up");
  await apply(["del", "next"], panel({ side: "bottom" }));
  assert.ok((await sample(0)).matrix[5] > 100, "the bottom sheet rises");
  await finish();
  await apply(["del", "sheet"], panel({ modal: true }, "modal"));
  const center = await sample(0);
  assert.equal(center.duration, 220);
  assert.equal(center.dim, 200);
  assert.ok(center.matrix[0] < 1);
  await finish();
  assert.ok(await inside("return !root.querySelector('.sf-sheet-exit');"), "a modal does not pause other sheets' exits");
  await draw();
  await apply(panel({ anchor: { node: "line.74" } }));
  assert.equal((await sample(0)).duration, undefined, "a popup anchored to a node does not animate");
  await apply(["del", "sheet"]);
  assert.ok(await inside("return !exit;"));
  await apply(panel({ side: "right" }));
  await sample(.1);
  await apply(["del", "sheet"]);
  assert.ok(await inside("return !!exit && !live;"), "closing while entering leaves just the outgoing image");
  await draw();
  assert.ok(await inside("return !exit && !live;"), "disposing the surface drops an unfinished exit");
  await reduced(true);
  await apply(panel({ side: "left" }));
  const fade = await sample(0);
  assert.equal(fade.duration, 120);
  assert.deepEqual(fade.matrix, [1, 0, 0, 1, 0, 0]);
  await apply(["del", "sheet"]);
  assert.ok(await inside("return !exit && !live;"), "reduced motion closes immediately");
  await reduced(false);
  console.log("Chromium: sheet entrances, inert exits, reopening, focus and reader motion match the open and close paths");
}
