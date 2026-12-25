import assert from "node:assert/strict";
import { readKind } from "./kind-browser.mjs";

export async function verifyNarrowTape({ evaluate, send, shots, capture }, { clickKind, harness }) {
  const scene = JSON.stringify(readKind("tape"));
  const root = "document.querySelector('.tsp-surface').shadowRoot";
  const cursor = () => evaluate(`${root}.querySelector('.cb-tape-time').textContent`);
  await send("Emulation.setDeviceMetricsOverride", { width: 360, height: 700, deviceScaleFactor: 1, mobile: false });
  try {
    for (const dark of [false, true]) {
      await evaluate(`drawKind(${scene}, ${dark}, 0, { height: 700 })`);
      const layout = () => evaluate(`(() => {
        const tape = ${root}.querySelector('.cb-tape');
        const rect = el => el.getBoundingClientRect();
        const fits = (inner, outer) => inner.left >= outer.left && inner.right <= outer.right;
        const buttons = [...tape.querySelectorAll('.cb-tape-back, .cb-tape-follow, .cb-tape-fit')];
        const axis = rect(tape.querySelector('.cb-tape-ticks'));
        const labels = [...tape.querySelectorAll('.cb-tape-tick, .cb-tape-ph')].filter(el => el.checkVisibility()).map(rect).sort((a, b) => a.left - b.left);
        const steps = [...tape.querySelectorAll('.cb-tape-call, .cb-tape-cmd')];
        return {
          buttons: buttons.every(el => rect(el).height >= 24 && fits(rect(el), rect(tape)) && [...el.children].every(child => fits(rect(child), rect(el)) && rect(child).top >= rect(el).top && rect(child).bottom <= rect(el).bottom)),
          labels: labels.length > 0 && labels.every((r, i) => fits(r, axis) && (!i || r.left >= labels[i - 1].right)),
          steps: steps.length > 0 && steps.every(el => rect(el).height >= 24 && fits(rect(el), rect(tape))) && rect(steps[0].querySelector('.cb-tape-call-l')).width > 100,
          axis: axis.height >= 24,
        };
      })()`);
      const expected = { buttons: true, labels: true, steps: true, axis: true };
      assert.deepEqual(await layout(), expected, "narrow Tape fits while following live");
      await clickKind(".cb-tape-ticks");
      assert.equal(await cursor(), "Time cursor · 10:00");
      await harness("key", "ArrowRight");
      assert.equal(await cursor(), "Time cursor · 10:30");
      await harness("key", ",");
      assert.equal(await cursor(), "Time cursor · 04:00");
      await clickKind(".cb-tape-call");
      assert.equal(await cursor(), "Time cursor · 00:00");
      await clickKind(".cb-tape-zin");
      assert.deepEqual(await layout(), expected, "narrow Tape fits while zoomed and scrubbed");
      await clickKind(".cb-tape-follow");
      await harness("key", "a");
      assert.deepEqual(await layout(), expected, "the panned axis keeps a time label off the live edge");
      await clickKind(".cb-tape-fit");
      const tap = async selector => {
        const point = await evaluate(`centerOf(${JSON.stringify(selector)})`);
        await send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [point] });
        await send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
        await evaluate("new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))");
      };
      await tap(".cb-tape-ticks");
      assert.equal(await cursor(), "Time cursor · 10:00");
      await tap(".cb-tape-call");
      assert.equal(await cursor(), "Time cursor · 00:00");
      assert.deepEqual(await layout(), expected, "the playhead is fully visible at the start");
      await clickKind(".cb-tape-follow");
      assert.equal(await cursor(), "Time cursor · 20:00");
      await clickKind('.cb-tape-head button[aria-label="Close"][data-tip="Close  Esc"]');
      const exits = () => evaluate("window.kindEvents.filter(e => e.ev === 'action' && e.act === 'fleet.tape' && e.value === 'off').length");
      assert.equal(await exits(), 1);
      await harness("key", "Escape");
      assert.equal(await exits(), 2);
    }
    console.log("Chromium: the narrow Work Tape fits and time and steps respond to mouse, touch, and keyboard in both themes");
    const day = new Date(2026, 11, 20).getTime(), min = 60_000, now = day + 12 * 60 * min;
    const tape = "layer.tape.t", history = `${tape}.history`, members = `${tape}.members`;
    const stages = `${history}.segments`, taskSteps = `${history}.task-steps`, memberStory = `${history}.activity-story`;
    const memberGroup = `${memberStory}.0`;
    const minute = n => now + min * n;
    const period = (stage, from, to, actor, result) => ({ stage, from: minute(from), to: minute(to), actor, result });
    const step = (parent, i, state = "done", target = "src/report.rs", start = minute(-18)) => ({ id: `${parent}.${i}`, k: "col", p: {
      detail: { at: start + 1000 * i, tool: "Read", target, label: `Read ${target}`, state, millis: state === "running" ? null : 5_000, file: true },
    } });
    const story = { task: 17, stages: [{ millis: 28 * min, count: 2 }, { millis: 4 * min, count: 2 }, { millis: 11 * min, count: 2 }, { millis: 2 * min, count: 1 }],
      periods: [period("work", -60, -42, "cedar"), period("check", -42, -38, "", "check-back"), period("work", -38, -28, "cedar"),
        period("review", -28, -22, "pebble", "review-back"), period("review", -20, -15, "pebble", "approved")],
      marks: [{ at: minute(-38), kind: "check-back", finding: "The report check failed." },
        { at: minute(-22), kind: "review-back", actor: "pebble", finding: "Keep the saved report columns in their original order." }], parts: [],
    };
    const group = `${taskSteps}.4`;
    const roster = {
      cedar: { task: 19, last: "Needs your permission", since: now - 6 * min, decision: ["Allow", "permission:32"] },
      finch: { task: 20, last: "Checks the report", since: now - 11 * min },
      maple: { last: "Reads the layout", since: now - 8 * min },
      moss: { last: "Measures the scroll area", since: now - 14 * min },
      reed: { last: "Checks the list", since: now - 19 * min },
      willow: { last: "Captures the dark scene", since: now - 30 * min },
      ash: { idle: true, last: "Posted a message", since: now - 36 * min },
      pebble: { idle: true, last: "Reviewed the proof", since: now - 22 * min },
      pine: { idle: true, last: "Finished a turn", since: now - 47 * min },
    };
    const task = (id, owner, from, to, rest = {}) => ({ id: `${history}.${id}`, k: "col", p: {
      detail: { task: id, owner, title: `Keep the saved report columns in their original order`, from: now + from * min, to: to === undefined ? undefined : now + to * min, ...rest },
    } });
    const frame = { dir: "out", verb: "f", body: { sf: "s1", s: 2, ops: [
      ["set", tape, { detail: "task-timeline" }],
      ["add", members, tape, null, { id: members, k: "col", p: { detail: roster }, c: Object.keys(roster).map(name =>
        ({ id: `${members}.${name}`, k: "avatar", p: { seed: name, text: name, variant: "pixel" } })) }],
      ["add", `${tape}.folder`, tape, null, { id: `${tape}.folder`, k: "text", p: { text: "/project" } }],
      ["add", history, tape, null, { id: history, k: "col", p: { start: day, detail: story }, c: [
        task(17, "cedar", -60, -15, { ticks: [[now - 22 * min, "review-back", "pebble"]] }),
        task(18, "cedar", -45, -43), task(19, "cedar", -44), task(20, "finch", -100, -60, { hasParts: true }), task(21, "finch", -380, -362),
        { id: `${history}.activity`, k: "col", p: { detail: { maple: [[minute(-52) - day, minute(-28) - day]], pine: [[minute(-47) - day, minute(-47) - day]] } } },
        { id: taskSteps, k: "col", c: [{ id: group, k: "col", p: { detail: 22 }, c: [step(group, 0, "failed"), step(group, 1, "running", "/outside/readme"),
          ...Array.from({ length: 18 }, (_, i) => step(group, i + 2))] }] },
      ] }],
    ] } };
    const draw = async (width, dark) => {
      await send("Emulation.setDeviceMetricsOverride", { width, height: 730, deviceScaleFactor: 1, mobile: false });
      await evaluate(`drawKind([...${scene}, ${JSON.stringify(frame)}], ${dark}, 0, { height: 730, fileView: { folder: ${JSON.stringify(`${tape}.folder`)}, provider: {
        list: async () => ({ entries: [{ name: "src", dir: true }], more: 0 }),
        load: async path => { window.tapeFile = path; return { text: 'A saved report.', version: '1' }; },
      } } })`);
    };
    const update = (s, ...ops) => evaluate(`(async () => {
      window.kind.accept(${JSON.stringify({ dir: "out", verb: "f", body: { sf: "s1", s, ops } })});
      await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
    })()`);
    const count = () => evaluate(`${root}.querySelector('.cb-task-tape-count').textContent`);
    await evaluate(`window.savedTapeClock = Date.now; Date.now = () => ${now}`);
    try {
      for (const dark of [false, true]) {
        await draw(1440, dark);
        const blocks = await evaluate(`(() => {
          const tape = ${root}.querySelector('.cb-task-tape');
          return [17, 18, 19].map(id => {
            const block = tape.querySelector('[data-task="' + id + '"]');
            return { label: block.querySelector('.cb-task-tape-no').checkVisibility(), width: block.getBoundingClientRect().width,
              row: block.style.getPropertyValue('--tape-row'), fill: getComputedStyle(block).backgroundColor };
          });
        })()`);
        assert.deepEqual(blocks.map(b => b.label), [true, false, true]);
        assert.ok(blocks[0].width >= 44 && blocks[1].width < 44 && blocks[2].width >= 44);
        assert.deepEqual(blocks.map(b => b.row), ["0", "1", "2"]);
        assert.notEqual(blocks[0].fill, "rgba(0, 0, 0, 0)", "completed blocks have a visible fill");
        assert.notEqual(blocks[0].fill, blocks[2].fill, "an open block uses its own state color");
        assert.equal(await evaluate("window.kindEvents.filter(e => e.act === 'range').length"), 1);
        assert.equal(await count(), "9 members · 4 tasks");
        await clickKind('.cb-task-tape-ranges button:nth-child(3)');
        assert.equal(await count(), "9 members · 5 tasks");
        await clickKind('.cb-task-tape-ranges button:first-child');
        assert.equal(await count(), "9 members · 4 tasks");
        assert.deepEqual(await evaluate("kindEvents.filter(e => e.act === 'stage-window').map(e => e.value)"), [now]);
        await update(3, ["add", stages, history, null, { id: stages, k: "col", p: { start: now, detail: [
          [17, story.periods.map(p => [p.from, p.to, p.stage === "work"])], [18, [[minute(-45), minute(-43), false]]],
        ] } }]);
        assert.deepEqual(await evaluate(`(() => {
          const host = ${root};
          const shown = id => [...host.querySelectorAll('[data-task="' + id + '"] .cb-task-tape-segment')].filter(node => node.checkVisibility());
          const mark = host.querySelector('button[aria-label^="Steps · @maple"]');
          return [shown(17).map(node => node.hasAttribute('data-work')), shown(18).length,
            getComputedStyle(mark, '::before').height, !mark.closest('.cb-task-tape-track').querySelector('[data-task]')];
        })()`), [[true, false, true, false, false], 0, "3px", true]);
        if (shots) await capture(`task-tape-detail-hour-${dark ? "dark" : "light"}`);
        await clickKind('.cb-task-tape-ranges button:nth-child(2)');
        assert.equal(await evaluate(`${root}.querySelectorAll('.cb-task-tape-segment').length`), 0);
        if (shots) await capture(`task-tape-4h-1440-${dark ? "dark" : "light"}`);
        const hover = await evaluate(`centerOf('[data-task="18"]')`);
        await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: hover.x, y: hover.y });
        assert.match(await evaluate(`${root}.querySelector('.cb-task-tape-hint')?.textContent`), /^#18 .* · cedar · worked · 2m$/);
        if (shots && !dark) await capture("task-tape-hover-1440-light");
        await clickKind('[data-task="17"]');
        const detail = selector => evaluate(`${root}.querySelector(${JSON.stringify(selector)})?.textContent`);
        assert.match(await detail('.cb-task-tape-story'), /Review.*@pebble.*sent it back/);
        assert.match(await detail('.cb-task-tape-periods > [data-failed]'), /Check.*failed.*The report check failed/);
        assert.equal(await evaluate(`${root}.querySelectorAll('.cb-task-tape-steps li').length`), 20);
        assert.equal(await detail('.cb-task-tape-steps [data-state="failed"] small'), "failed");
        assert.equal(await detail('.cb-task-tape-steps [data-state="running"] small'), "running");
        assert.equal(await detail('.cb-task-tape-steps [data-state="running"] [role="link"]'), undefined);
        assert.equal(await detail('.cb-task-tape-steps [data-state="running"] > span'), "/outside/readme");
        assert.equal(await detail('.cb-task-tape-steps .cb-file-link'), "src/report.rs");
        assert.equal(await evaluate(`!!${root}.querySelector('.cb-task-tape-member[data-decision="approve"]')`), true);
        await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: 4, y: 4 });
        if (shots) await capture(`task-tape-story-1440-${dark ? "dark" : "light"}`);
        await evaluate(`${root}.querySelector('.cb-task-tape-steps .cb-file-link').focus()`);
        await harness("key", "Enter");
        assert.equal(await evaluate("window.tapeFile"), "src/report.rs");
        await harness("key", "Escape");
        await clickKind('.cb-task-tape-periods > li:last-child > button');
        assert.deepEqual(await evaluate("kindEvents.filter(e => e.act === 'show-all-steps').map(e => e.value)"), [4]);
        await update(4, ...[20, 21].map(i => ["add", `${group}.${i}`, group, null, step(group, i)]));
        assert.equal(await evaluate(`${root}.querySelectorAll('.cb-task-tape-steps li').length`), 22);
        await clickKind('[data-task="17"]');
        assert.deepEqual(await evaluate("kindEvents.filter(e => e.act === 'story').map(e => e.value)"), [17]);
        assert.equal(await evaluate(`${root}.querySelectorAll('.cb-task-tape-steps li').length`), 22);
        await evaluate(`${root}.querySelector('[data-task="17"]').focus()`);
        await harness("key", "Escape");
        await evaluate("new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))");
        assert.deepEqual(await evaluate("window.kindEvents.filter(e => e.act === 'story').map(e => e.value)"), [17, 0]);
        assert.equal(await evaluate(`!!${root}.querySelector('.cb-task-tape-story')`), false);
        const maple = '.cb-task-tape-activity[aria-label^="Steps · @maple"]';
        await evaluate(`${root}.querySelector(${JSON.stringify(maple)}).focus()`);
        await harness("key", "Enter");
        assert.deepEqual(await evaluate("kindEvents.filter(e => e.act === 'activity-story').map(e => e.value)"), [`maple:${minute(-52)}`]);
        await update(5, ["add", memberStory, history, null, { id: memberStory, k: "col", p: {
          detail: { name: "maple", from: minute(-52), to: minute(-28), knownStart: true, meta: "$0.12" },
        }, c: [{ id: memberGroup, k: "col", p: { detail: 22 }, c: Array.from({ length: 20 }, (_, i) => step(memberGroup, i, "done", "src/report.rs", minute(-50))) }] }]);
        assert.match(await detail('.cb-task-tape-story'), /Steps · @maple.*Total 24m.*\$0\.12.*src\/report.rs/);
        if (shots) await capture(`task-tape-member-steps-${dark ? "dark" : "light"}`);
        await clickKind('.cb-task-tape-story > button');
        assert.deepEqual(await evaluate("kindEvents.filter(e => e.act === 'show-all-steps').map(e => e.value)"), [4, 0]);
        await update(6, ...[20, 21].map(i => ["add", `${memberGroup}.${i}`, memberGroup, null, step(memberGroup, i, "done", "src/report.rs", minute(-50))]));
        await clickKind(maple);
        assert.deepEqual(await evaluate("kindEvents.filter(e => e.act === 'activity-story').map(e => e.value)"), [`maple:${minute(-52)}`]);
        assert.equal(await evaluate(`${root}.querySelectorAll('.cb-task-tape-steps li').length`), 22);
        await clickKind('.cb-task-tape-activity[aria-label^="Steps · @pine"]');
        await update(7, ["del", memberGroup], ["set", memberStory, {
          detail: { name: "pine", from: minute(-47), to: minute(-47), knownStart: false },
        }]);
        assert.match(await detail('.cb-task-tape-story'), /Steps · @pine.*Start and duration unavailable/);
        assert.equal(await detail('.cb-task-tape-steps'), undefined);
        if (shots) await capture(`task-tape-member-end-${dark ? "dark" : "light"}`);
        await harness("key", "Escape");
        const live = () => evaluate(`(() => {
          const tape = ${root}.querySelector('.cb-task-tape');
          return { now: !!tape.querySelector('.cb-task-tape-nowline'), pressed: tape.querySelector('.cb-task-tape-live').getAttribute('aria-pressed'),
            boxes: [...tape.querySelectorAll('.cb-task-tape-head button')].map(el => { const { x, y, width, height } = el.getBoundingClientRect(); return [x, y, width, height]; }) };
        })()`);
        const drag = async () => {
          const start = await evaluate("centerOf('.cb-task-tape-axis > div:last-child')");
          await send("Input.dispatchMouseEvent", { type: "mousePressed", button: "left", buttons: 1, clickCount: 1, ...start });
          await send("Input.dispatchMouseEvent", { type: "mouseMoved", button: "left", buttons: 1, x: start.x + 280, y: start.y });
          await send("Input.dispatchMouseEvent", { type: "mouseReleased", button: "left", clickCount: 1, x: start.x + 280, y: start.y });
          await evaluate("new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))");
        };
        const atNow = await live();
        assert.deepEqual([atNow.now, atNow.pressed], [true, "true"]);
        await drag();
        const moved = await live();
        assert.deepEqual([moved.now, moved.pressed], [false, "false"], "drag pans away from Now");
        assert.deepEqual(moved.boxes, atNow.boxes, "the head keeps its place when Live changes");
        if (shots) await capture(`task-tape-moved-1440-${dark ? "dark" : "light"}`);
        await clickKind(".cb-task-tape-live");
        assert.deepEqual(await live(), atNow, "Live brings the window back to Now");
        await drag();
        const resize = async width => {
          await send("Emulation.setDeviceMetricsOverride", { width, height: 730, deviceScaleFactor: 1, mobile: false });
          await evaluate("new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))");
        };
        // Each head button: its name, and whether it is whole in the card and takes the pointer at its corners.
        const head = () => evaluate(`(() => {
          const host = ${root}, tape = host.querySelector('.cb-task-tape');
          const card = (tape.closest('.cb-ov-card') ?? tape).getBoundingClientRect();
          return [...tape.querySelectorAll('.cb-task-tape-head button')].map(el => {
            const box = el.getBoundingClientRect();
            const hit = [[box.left + 3, box.top + 3], [box.right - 3, box.bottom - 3]].every(([x, y]) => el.contains(host.elementFromPoint(x, y)));
            return [el.textContent || el.getAttribute('aria-label'), hit && box.left >= card.left && box.right <= card.right && box.bottom <= card.bottom];
          });
        })()`);
        const usable = names => names.map(name => [name, true]);
        for (const width of [390, 360]) {
          await resize(width);
          assert.deepEqual(await head(), usable(["1 h", "4 h", "Today", "Live", "Close"]), `a moved window keeps Live and Close usable at ${width} px`);
          if (shots && width === 390) await capture(`task-tape-moved-390-${dark ? "dark" : "light"}`);
        }
        await clickKind(".cb-task-tape-live");
        assert.deepEqual(await head(), usable(["1 h", "4 h", "Today", "Close"]), "the narrow list at Now has no Live");
        await resize(1440);
        assert.deepEqual(await live(), atNow, "the narrow Live brings the wide window back to Now");
        await drag();
        await evaluate(`(async () => {
          ${root}.querySelector('.cb-task-tape-grid').dispatchEvent(new WheelEvent('wheel', { deltaX: -10000 }));
          await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
        })()`);
        assert.equal(await count(), "9 members · 0 tasks");
        assert.equal(await evaluate("window.kindEvents.filter(e => e.act === 'range').length"), 1, "pan stays in the browser");
        if (shots) await capture(`task-tape-empty-1440-${dark ? "dark" : "light"}`);

        await draw(390, dark);
        assert.deepEqual(await evaluate(`(() => {
          const tape = ${root}.querySelector('.cb-task-tape');
          return { fits: tape.scrollWidth === tape.clientWidth, ids: [...tape.querySelectorAll('[data-task]')].map(el => el.dataset.task), axis: !!tape.querySelector('.cb-task-tape-axis') };
        })()`), { fits: true, ids: ["19", "18", "17", "20"], axis: false });
        const rows = () => evaluate(`[...${root}.querySelectorAll('.cb-task-tape-member-open b')].map(row => row.textContent)`);
        const active = ["cedar", "finch", "maple", "moss", "reed", "willow"];
        assert.deepEqual(await rows(), active);
        await clickKind('[data-task="17"]');
        assert.equal(await evaluate(`${root}.querySelectorAll('.cb-task-tape-periods > li').length`), 5);
        assert.equal(await evaluate(`${root}.querySelectorAll('.cb-task-tape-steps li').length`), 20);
        await harness("key", "Escape");
        const extra = Array.from({ length: 15 }, (_, i) => task(30 + i, "willow", -90 - 4 * i, -87 - 4 * i));
        await update(3, ...extra.map(node => ["add", node.id, history, null, node]));
        const fold = ".cb-task-tape-idle", phase = dark ? "dark" : "light";
        const foldText = () => evaluate(`${root}.querySelector('${fold}')?.textContent.trim() ?? null`);
        const expanded = () => evaluate(`${root}.querySelector('${fold}').getAttribute('aria-expanded')`);
        assert.equal(await foldText(), "3 idle");
        assert.equal(await expanded(), "false");
        assert.deepEqual(await evaluate(`(() => {
          const scroller = ${root}.querySelector('.cb-task-tape-narrow');
          const now = scroller.querySelector('.cb-task-tape-roster');
          const list = scroller.querySelector('.cb-task-tape-list');
          const lastRow = now.querySelector('.cb-task-tape-member:last-of-type');
          const bottom = el => el.getBoundingClientRect().bottom;
          const top = el => el.getBoundingClientRect().top;
          const onlyOne = getComputedStyle(scroller).overflowY === 'auto' && getComputedStyle(now).overflowY === 'visible' && getComputedStyle(list).overflowY === 'visible';
          const ordered = now.nextElementSibling === list && list.querySelector('h2').textContent === 'Tasks · newest first';
          const allActiveFit = bottom(lastRow) <= bottom(now) && bottom(now) <= bottom(scroller);
          scroller.scrollTop = scroller.scrollHeight;
          const reachesEnd = top(now) < top(scroller) && bottom(list.lastElementChild) <= bottom(scroller) + 1;
          scroller.scrollTop = 0;
          return { onlyOne, ordered, allActiveFit, reachesEnd };
        })()`), { onlyOne: true, ordered: true, allActiveFit: true, reachesEnd: true });
        if (shots) await capture(`task-tape-list-390-folded-${phase}`);
        const sent = () => evaluate("window.kindEvents.filter(e => e.ev === 'action').length");
        const before = await sent();
        await evaluate(`${root}.querySelector('${fold}').focus()`);
        await harness("key", "Enter");
        assert.equal(await expanded(), "true");
        assert.deepEqual(await rows(), [...active, "ash", "pebble", "pine"]);
        assert.equal(await sent(), before, "idle fold asks for no frame");
        if (shots) await capture(`task-tape-list-390-open-${phase}`);
        await clickKind(fold);
        assert.equal(await expanded(), "false");
        const next = { ...roster, pebble: { last: "Reads the report" }, pine: { idle: true, decision: ["Answer", "reply:17:10"] } };
        await update(4, ["set", members, { detail: next }]);
        assert.deepEqual(await rows(), ["cedar", "pine", ...active.slice(1), "pebble"]);
        assert.equal(await foldText(), "1 idle");
        await update(5, ["set", members, { detail: { ...next, ash: { last: "Checks the total" } } }]);
        assert.equal(await foldText(), null);
        assert.equal(await rows().then(names => names.length), 9);
      }
      console.log("Chromium: Work Tape keeps the roster count across ranges; the 390 px view scrolls Now and tasks together and folds idle members locally");
    } finally {
      await evaluate("Date.now = window.savedTapeClock; delete window.savedTapeClock");
    }
  } finally {
    await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
  }
}
