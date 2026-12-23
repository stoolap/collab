import assert from "node:assert/strict";
import { visibleContrast } from "./theme-browser.mjs";

export async function verifyTaskProgress({ evaluate, send, capture, shots }, { clickKind }) {
  const root = "document.querySelector('.tsp-surface').shadowRoot";
  const viewport = width => send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 1, mobile: false });
  const measure = selector => evaluate(`(() => {
    const button = ${root}.querySelector(${JSON.stringify(selector)});
    const bar = button.querySelector('.cb-member-task-bars'), edge = bar.getBoundingClientRect();
    return { label: button.textContent.trim(), width: edge.width, parts: [...bar.children].map(part => {
      const { left, right } = part.getBoundingClientRect();
      return [part.dataset.state, Math.max(0, Math.min(edge.right, right) - left)];
    }) };
  })()`);
  const results = [];
  try {
    for (const [width, done, active, pending] of [[1440, 10, 0, 1], [1440, 70, 3, 14], [390, 70, 3, 14],
      [1440, 0, 0, 1], [1440, 20, 1, 3], [1440, 20, 1, 4], [1440, 298, 1, 1]]) {
      await viewport(width);
      const items = [...Array(pending).fill("pending"), ...Array(active).fill("active"), ...Array(done).fill("done")]
        .map((status, i) => ({ id: String(i + 1), text: `Task ${i + 1}`, status }));
      const records = [{ dir: "out", verb: "o", body: { id: "s", mode: "inline" } },
        { dir: "out", verb: "f", body: { sf: "s", s: 1, ops: [
          ["add", "main", "s", null, { id: "main", k: "col", c: [{ id: "main.jobs", k: "background-jobs", p: { states: "p".repeat(12) + "r".repeat(16) + "ff" } }] }],
          ["add", "layer", "s", null, { id: "layer", k: "col", c: [{ id: "bar", k: "col", p: { role: "collab.member-bar" }, c: [
            { id: "bar.tasks", k: "checklist", p: { mode: "topbar", taskLinks: true, phases: [{ id: "tasks", items }] } },
          ] }] }],
        ] } }];
      await evaluate(`drawKind(${JSON.stringify(records)}, false, 0, { reader: true, liveMemberBar: true })`);
      // Give the task column the room it has when the reader is beside a panel.
      if (width === 1440) await evaluate(`${root}.querySelector('.cb-reader').style.setProperty('--cb-reader-left', '240px')`);
      const total = items.length;
      const actual = await measure(".cb-member-task");
      const visible = actual.parts.filter(([, px]) => px > 0);
      const painted = visible.reduce((sum, [, px]) => sum + px, 0);
      console.log(`Chromium: ${width}px, ${done}/${total}: ${actual.width.toFixed(2)}px slot, ${visible.length}/${actual.parts.length} visible, ${painted.toFixed(2)}px painted`);
      if (shots && [11, 87].includes(total)) await capture(`task-progress-${total}-${width}-light`, { x: 0, y: 0, width, height: 150, scale: 1 });
      if (total === 87 && width === 1440) {
        await clickKind(".cb-member-task");
        assert.equal(await evaluate(`${root}.querySelectorAll('.cb-member-checklist .cb-ck-item').length`), total);
      }
      results.push({ actual, total, width, done, active, pending });
    }
    const jobs = await measure(".cb-background-mark");
    console.log(`Chromium: 30 jobs: ${jobs.parts.filter(([, px]) => px > 0).map(([state, px]) => `${state} ${px.toFixed(2)}px`).join(', ')}`);
    for (const { actual, total, width, done, active, pending } of results) {
      const at = `${total} tasks at ${width}px`;
      const states = [["done", done], ["active", active], ["pending", pending]].filter(([, count]) => count);
      assert.equal(actual.label, `${done}/${total}`, at);
      assert.deepEqual(actual.parts.map(([state]) => state), states.flatMap(([state, count]) => Array(total <= 24 ? count : 1).fill(state)), at);
      assert.ok(actual.parts.every(([, px]) => px >= (total > 24 ? 1.99 : Number.EPSILON)), at);
      if (total === 87) {
        const painted = actual.parts.reduce((sum, [, px]) => sum + px, 0);
        assert.ok(Math.abs(actual.parts[0][1] - painted * 70 / 87) <= 2, `${at}: ${JSON.stringify(actual.parts)}`);
        console.log(`Chromium: ${at}: ${actual.parts.map(([state, px]) => `${state} ${px.toFixed(2)}px`).join(', ')}`);
      }
    }
    assert.equal(jobs.label, "16 background · 2 failed");
    assert.deepEqual(jobs.parts.map(([state]) => state), ["done", "active", "failed"]);
    assert.ok(jobs.parts.every(([, px]) => px >= 1.99));
  } finally {
    await viewport(1000);
  }
}

export async function verifyTasksPanel({ evaluate, send, capture, shots }, { clickKind, harness }) {
  const sf = "tasks", layer = "layer", sheet = `${layer}.board`, panel = `${sheet}.tasks`;
  const at = Math.floor(Date.now() / 1000) - 1200;
  const owner = (name, palette) => ({ name, mark: { text: name, seed: name, palette, variant: "pixel" } });
  const cedar = owner("cedar", 3), pine = owner("pine", 1);
  const list = [
    { id: 1, title: "Keep the project’s reading position when a note arrives", state: "work", needsYou: true, plan: 81, owner: cedar, since: at },
    { id: 2, title: "Design the grouped Tasks panel", state: "work", progress: [1, 4], owner: cedar, since: at },
    { id: 3, parent: 2, title: "Show the steps that already finished", state: "work", owner: cedar, since: at, note: "q6 12.5 → 7.25 ms (3)", effort: "high" },
    { id: 4, parent: 2, title: "Measure the quiet state", state: "open", wait: 3, effort: "low" },
    { id: 5, parent: 2, title: "Build the task reader", state: "open", since: at },
    { id: 6, title: "Keep the panel aligned on a narrow screen", state: "review", owner: cedar, reviewer: pine, since: at },
    { id: 8, title: "Check the task commands", state: "check", owner: pine, since: at },
    { id: 10, title: "Run the weekly task audit", state: "scheduled" },
    { id: 11, title: "Confirm the timing targets", state: "open", question: 42, needsYou: true },
    { id: 12, title: "Review the milestone notes", state: "review", needsYou: true, owner: cedar },
    { id: 13, parent: 2, title: "Review the panel design", state: "approved", owner: pine, since: at },
  ];
  const merged = { id: 7, title: "Keep the composer visible (from #181)", state: "merged", owner: pine, since: at };
  const dropped = { id: 9, title: "Remove the unused task (from #99)", state: "dropped", since: at };
  const done = { id: 14, title: "Measure the reader layout", state: "done", owner: cedar, since: at };
  const held = { id: 11, title: "Confirm the timing targets", state: "open", heldReply: 49, releaseBy: "maple" };
  const prRows = [
    { id: 4, title: "Check the release notes", state: "open", wait: 1, prWait: "waits for PR #71 to merge" },
    { id: 5, title: "Update the packaged example", state: "open", wait: 2, prWait: "PR #72 closed without a merge" },
    { id: 8, title: "Publish the reader guide", state: "open", wait: 3, prWait: "PR #73 merged a different commit" },
  ];
  const detail = row => ({
    row, added: at - 780, author: "maple", effortBy: row.effort && "maple", source: 181, role: "writer", branch: { name: "collab/cedar", ahead: row.state === "merged" ? 0 : 2 },
    commit: row.state === "merged" ? "fedcba9876" : undefined,
    stages: ["Added", "In work", "Check", "Review", row.state === "dropped" ? "Dropped" : "Merged"].map((label, i) => ({ label,
      at: i <= (row.state === "merged" ? 4 : row.state === "review" ? 3 : 1) || (i === 4 && row.state === "dropped") ? at - (4 - i) * 60 : null })),
    now: row.state === "work" ? { label: "Edit src/tui/tsp/board.rs", at: at + 60, steps: 41, requests: 38, input: 3_700_000, output: 9000 } : undefined,
    accept: row.state === "merged" ? [
      { line: "Keep `--theme-success-on-tint` with `[redacted]`. Do not render **bold** or <em>HTML</em>." },
      { line: "Wrap `--a-deliberately-long-theme-token-that-does-not-fit-on-a-line-in-a-narrow-panel-without-wrapping` only when needed." },
      { line: "$ cargo nextest run --workspace --all-targets --features example", passed: true },
    ] : [{ line: "Keep the Tern frame the same." }, { line: "$ cargo nextest run" }],
    note: row.state === "merged" ? "Verified with `cargo nextest run`." : undefined,
    handoff: row.state === "dropped" ? "Moved to `#42`." : undefined,
    history: [
      ...(row.state === "merged" ? [{ id: 20, at, sentence: "collab merged it", ref: "fedcba9" }] : []),
      ...(row.id === 3 ? [
        { id: 32, at, sentence: "maple changed the effort", detail: "low → high" },
        { id: 23, at, sentence: "collab recorded a reply and kept the wait" },
        { id: 31, at: at - 300, sentence: "maple set the effort", detail: "low" },
        { id: 30, at: at - 600, sentence: "maple removed the effort", detail: "medium" },
      ] : []),
      { id: 19, actor: "cedar", step: "claim", sentence: "cedar claimed the task", at },
      { id: 18, actor: "maple", step: "task", sentence: "maple added the task from", ref: "#181", at: at - 780 },
      { id: 17, actor: "maple", step: "old.unrecognized", at: at - 780 },
    ],
    parts: row.id === 2 ? list.filter(part => part.parent === 2).map(({ id, parent, title, state, owner, wait, effort }) => ({ id, parent, title, state, owner, wait, effort })) : [],
    editTitle: row.title,
    editAccept: "Keep the Tern frame the same.\n$ cargo nextest run",
    actions: ["export", "copy", ...(row.state === "review" ? ["approve", "send-back"] : row.state === "open" && !row.wait && !row.heldReply ? ["assign"] : []),
      ...(["open", "work"].includes(row.state) ? ["edit", "drop"] : []), ...(["work", "dropped"].includes(row.state) ? ["reopen"] : [])],
  });
  const strip = `${layer}.member-bar.tasks`;
  const checklist = { id: strip, k: "checklist", p: { taskLinks: true, mode: "topbar", phases: [{ id: "tasks", items: [
    { id: "3", status: "active", text: "3 · Show the steps that already finished" },
    { id: "6", status: "active", text: "6 · Keep the panel aligned on a narrow screen" },
  ] }] } };
  const props = { role: "collab.view.tasks", rows: list, finished: [merged, dropped, done], finishedToday: 3, polls: [{ id: "31", question: "Which tasks need a measurement?", voted: "3 of 5" }] };
  const out = (verb, body) => ({ dir: "out", verb, body });
  const recording = (page, many = false, showPanel = true, showHeld = false) => [out("o", { id: sf, mode: "inline" }), out("f", { sf, s: 1, ops: [
    ["add", "main", sf, null, { id: "main", k: "col", c: [{ id: "main.text", k: "text", p: { text: "A quiet conversation" } }] }],
    ["add", layer, sf, null, { id: layer, k: "col", c: [
      { id: `${layer}.member-bar`, k: "col", p: { role: "collab.member-bar" }, c: [checklist] },
      ...(showPanel ? [{ id: sheet, k: "overlay", p: { side: "right", size: "md", aria: "Tasks" }, c: [{ id: panel, k: "col", p: {
        ...props, rows: showHeld === "pr" ? prRows : showHeld ? list.map(row => row.id === held.id ? held : row)
          : many ? [...list, ...Array.from({ length: 26 }, (_, i) => ({ id: 100 + i, state: "open", title: `Open task ${i}` }))] : list,
        ...(page ? { selected: page.row.id, detail: page } : {}),
      } }] }] : []),
    ] }],
  ] })];
  const root = "document.querySelector('.tsp-surface').shadowRoot";
  const wait = () => evaluate("new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))");
  const height = 840;
  const draw = (page, dark = false, many = false, showPanel = true, viewHeight = height, showHeld = false) => evaluate(`drawKind(${JSON.stringify(recording(page, many, showPanel, showHeld))}, ${dark}, 320, { reader: true, liveMemberBar: true, height: ${viewHeight} })`);
  const event = async (act, value) => {
    const last = await evaluate("window.kindEvents.filter(e => e.ev === 'action').at(-1)");
    assert.equal(last?.act, act);
    if (value !== undefined) assert.equal(last.value, value);
  };
  const sendFrame = async (s, selected, value, result = null) => {
    await evaluate(`kind.accept(${JSON.stringify(out("f", { sf, s, ops: [["set", panel, { selected, detail: value, changeResult: result }]] }))})`);
    await wait();
  };

  for (const width of [1440, 390]) {
    for (const dark of [false, true]) {
      const theme = dark ? "dark" : "light";
      const listHeight = 1280;
      await send("Emulation.setDeviceMetricsOverride", { width, height: listHeight, deviceScaleFactor: 1, mobile: false });
      await draw(undefined, dark, false, true, listHeight);
      const groups = await evaluate(`Array.from(${root}.querySelectorAll('.cb-tasks h3, .cb-task-finished'), h => h.textContent)`);
      assert.deepEqual(groups.slice(0, 3), ["Needs you", "In progress", "Polls"]);
      assert.match(groups[3], /Finished/);
      await clickKind('.cb-task-finished');
      await wait();
      const palette = await evaluate(`(() => {
        const root = ${root}, samples = [];
        const report = (${visibleContrast})(root, '.cb-task-chip', samples);
        const row = id => root.querySelector('[data-task-row="' + id + '"]');
        const chip = id => getComputedStyle(row(id).querySelector('.cb-task-chip'));
        const mark = id => getComputedStyle(row(id).querySelector('.cb-task-mark'));
        const fill = id => chip(id).backgroundColor;
        return { ...report, samples, colors: [
          new Set([fill(5), fill(7), fill(9)]).size,
          [13,14].every(id => fill(id) === fill(7) && mark(id).backgroundColor === mark(7).backgroundColor),
          [4,10,11].every(id => fill(id) === fill(9) && chip(id).color === chip(9).color),
          mark(11).borderColor === mark(4).borderColor && mark(11).backgroundColor === mark(11).borderColor,
          mark(11).borderStyle === 'solid', mark(5).borderColor !== mark(4).borderColor,
        ] };
      })()`);
      assert.equal(palette.checked, 14, `${width}px ${theme}: every chip is visible`);
      assert.deepEqual(palette.low, [], `${width}px ${theme}: chip contrast`);
      assert.deepEqual(palette.colors, [3, true, true, true, true, true], `${width}px ${theme}: chip and mark groups`);
      if (width === 1440) console.log(`Chromium: ${theme} task chip contrast ${palette.samples.map(([label, ratio]) => `${label} ${ratio.toFixed(2)}:1`).join(', ')}`);
      if (shots) await capture(`tasks-list-${width}-${theme}`, { x: 0, y: 0, width, height: listHeight, scale: 1 });
      assert.deepEqual(await evaluate(`(() => {
        const mark = id => ${root}.querySelector('[data-task-row="' + id + '"] .cb-task-mark');
        const style = (id, pseudo) => getComputedStyle(mark(id), pseudo);
        return [
          [1, 2, 4, 5, 6, 7, 8, 9].every(id => mark(id).getAttribute('aria-hidden') === 'true' && style(id).animationName === 'none'),
          style(1).backgroundColor !== 'rgba(0, 0, 0, 0)', style(2).borderInlineEndColor === 'rgba(0, 0, 0, 0)',
          style(4).borderStyle, style(5).borderStyle, style(6, '::after').borderRadius, style(8, '::after').borderRadius,
          style(7).borderRadius !== style(5).borderRadius, style(9, '::after').borderRadius,
        ];
      })()`), [true, true, true, "dashed", "solid", "50%", "50%", true, "0px"]);
      await clickKind('.cb-task-filters button:nth-child(2)');
      assert.equal(await evaluate(`${root}.querySelectorAll('[data-task-row]').length`), 6);
      await clickKind('.cb-task-finished');
      assert.equal(await evaluate(`${root}.querySelectorAll('[data-task-row]').length`), 3);
      await send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
      if (shots && width === 1440) await capture(`tasks-needs-you-${width}-${theme}`, { x: 0, y: 0, width, height, scale: 1 });

      const scenes = [["work", list[2]], ["merged", merged], ["dropped", dropped], ...(width === 1440 ? [["review", list[5]], ["parent", list[1]]] : [])];
      for (const [scene, row] of scenes) {
        await draw(detail(row), dark);
        assert.deepEqual(await evaluate(`(() => {
          const scroll = ${root}.querySelector('.cb-tasks-scroll'), track = scroll.querySelector('.cb-task-stages');
          return [scroll.scrollWidth === scroll.clientWidth, track.children.length, track.scrollWidth === track.clientWidth];
        })()`), [true, 5, true], `${width}px ${theme} ${scene}`);
        const final = scene === "merged" || scene === "dropped";
        const activeStage = final ? 4 : scene === "review" ? 3 : 1;
        const reached = i => scene === "dropped" ? i < 2 || i === 4 : i <= activeStage;
        assert.deepEqual(await evaluate(`Array.from(${root}.querySelectorAll('.cb-task-stages li')).map((stage, i, steps) => {
          const dot = getComputedStyle(stage.firstElementChild), line = getComputedStyle(stage, '::after');
          return [stage.getAttribute('aria-current'), dot.backgroundColor === 'rgba(0, 0, 0, 0)',
            stage === steps.at(-1) ? null : line.backgroundColor === dot.backgroundColor,
            getComputedStyle(stage.querySelector('strong')).fontWeight];
        })`), Array.from({ length: 5 }, (_, i) => [!final && i === activeStage ? "step" : null, !reached(i) || (!final && i === activeStage),
          i === 4 ? null : i < activeStage && reached(i) && reached(i + 1), i === activeStage ? "600" : "400"]));
        const history = await evaluate(`Array.from(${root}.querySelectorAll('.cb-task-history li > div'), el => el.textContent)`);
        assert.deepEqual(history, [...(scene === "merged" ? ["collab merged it fedcba9"] : scene === "work" ? ["maple changed the effortlow → high",
          "collab recorded a reply and kept the wait", "maple set the effortlow", "maple removed the effortmedium"] : []),
          "cedar claimed the task", "maple added the task from #181", "maple old.unrecognized"]);
        if (scene === "parent") {
          const part = await evaluate(`${root}.querySelector('[data-task-row="3"]').textContent`);
          assert.match(part, /In work.*cedar/);
          assert.doesNotMatch(part, /no owner/);
        }
        if (scene === "merged" || scene === "dropped" || scene === "work") {
          const presentation = await evaluate(`(() => {
            const root = ${root}, detail = root.querySelector('.cb-task-detail');
            const code = [...detail.querySelectorAll('.cb-task-prose code')];
            const fields = Object.fromEntries([...detail.querySelectorAll('dl > div')].map(el => [el.firstChild.textContent, el.lastChild.textContent]));
            return { title: detail.querySelector('h2').textContent, meta: detail.querySelector('.cb-task-line').textContent,
              fields, code: code.map(el => el.textContent), shortCodeFits: code[0]?.offsetHeight <= parseFloat(getComputedStyle(code[0]).lineHeight) + 1,
              html: !!detail.querySelector('.cb-task-prose em, .cb-task-prose strong'), passed: !!detail.querySelector('[aria-label="Check passed"] svg') };
          })()`);
          assert.equal(presentation.title, scene === "merged" ? "Keep the composer visible" : row.title);
          assert.match(presentation.meta, final ? new RegExp(`${scene} .* ago · added .* ago`) : / in this state · added .* ago/);
          assert.equal(presentation.fields["Added by"], "maple · from #181");
          assert.equal(presentation.fields.Branch, scene === "merged" ? undefined : "collab/cedar · 2 commits ahead");
          assert.equal(presentation.fields.Commit, scene === "merged" ? "fedcba9" : undefined);
          assert.equal(presentation.html, false);
          assert.equal(presentation.passed, scene === "merged");
          if (scene === "work") assert.equal(presentation.fields.Owner, "cedar · writer");
          assert.equal(presentation.fields.Effort, scene === "work" ? "high · maple" : undefined);
          if (scene === "dropped") assert.deepEqual(presentation.code, ["$ cargo nextest run", "#42"]);
          if (scene === "merged") {
            assert.equal(presentation.shortCodeFits, true);
            assert.deepEqual(presentation.code, ["--theme-success-on-tint", "[redacted]",
              "--a-deliberately-long-theme-token-that-does-not-fit-on-a-line-in-a-narrow-panel-without-wrapping",
              "$ cargo nextest run --workspace --all-targets --features example", "cargo nextest run"]);
          }
        }
        if (shots) await capture(`tasks-${scene}-${width}-${theme}`, { x: 0, y: 0, width, height, scale: 1 });
        if (scene === "work") {
          // The hover fill and the focus ring end at the button's edge.
          const crumbs = await evaluate(`(() => {
            const head = ${root}.querySelector('.cb-tasks-head'), edge = head.getBoundingClientRect(), inset = parseFloat(getComputedStyle(head).paddingInlineStart);
            const text = node => { const range = document.createRange(); range.selectNodeContents(node); return range.getBoundingClientRect(); };
            return { height: edge.height, buttons: [...head.querySelectorAll('.cb-task-crumb > button')].map((button, i) => {
              const box = button.getBoundingClientRect(), path = button.querySelector('svg path');
              const stroke = path ? parseFloat(getComputedStyle(path).strokeWidth) * path.getScreenCTM().a / 2 : 0;
              const start = path ? path.getBoundingClientRect().left - stroke : text(button).left;
              const next = text(button.nextElementSibling).left;
              return [start - box.left, box.right - text(button.lastChild.nodeType === 3 && path ? button.lastChild : button).right, start - edge.left - inset, next - box.right];
            }) };
          })()`);
          if (!dark) console.log(`Chromium: ${width}px task crumbs ${JSON.stringify(crumbs)}`);
          assert.equal(crumbs.buttons.length, 2);
          for (const [start, end] of crumbs.buttons) {
            assert.ok(Math.min(start, end) >= 4 && Math.abs(start - end) <= 2, `${width}px ${theme}: crumb fill ${start} and ${end} px`);
          }
          if (shots) {
            for (const [name, n] of [["back", 1], ["parent", 2]]) {
              const point = await evaluate(`(() => { const r = ${root}.querySelectorAll('.cb-task-crumb > button')[${n - 1}].getBoundingClientRect(); return { x: r.x + r.width / 2, y: r.y + r.height / 2 }; })()`);
              await send("Input.dispatchMouseEvent", { type: "mouseMoved", ...point });
              await capture(`tasks-hover-${name}-${width}-${theme}`, { x: 0, y: 0, width, height: 260, scale: 1 });
            }
            await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: 0, y: 0 });
          }
          await clickKind('.cb-tasks button[aria-label="More task actions"]');
          await wait();
          assert.equal(await evaluate(`!!${root}.querySelector('button[aria-label="More task actions"][aria-expanded="true"] svg')`), true);
          if (shots) await capture(`tasks-menu-${width}-${theme}`, { x: 0, y: 0, width, height, scale: 1 });
        }
      }
      await draw(undefined, dark, false, true, height, true);
      const afterReply = await evaluate(`(() => {
        const root = ${root}, row = root.querySelector('[data-task-row="11"]'), chip = row.querySelector('.cb-task-chip');
        return [row.closest('section').querySelector('h3').textContent, chip.dataset.state, chip.textContent,
          row.querySelector('.cb-task-note').textContent, getComputedStyle(chip).backgroundColor === getComputedStyle(root.querySelector('[data-task-row="4"] .cb-task-chip')).backgroundColor];
      })()`);
      assert.deepEqual(afterReply, ["In progress", "wait", "Reply #49 received", "Waits for @maple to release", true]);
      if (shots) await capture(`tasks-held-list-${width}-${theme}`, { x: 0, y: 0, width, height, scale: 1 });
      await draw(detail(held), dark, false, true, height, true);
      const holdDetail = await evaluate(`Array.from(${root}.querySelectorAll('dl > div')).find(el => el.firstChild.textContent === 'Wait').lastChild.textContent`);
      assert.equal(holdDetail, "Waits for @maple to release. To release, run /task-wait 11.");
      if (shots) await capture(`tasks-held-detail-${width}-${theme}`, { x: 0, y: 0, width, height, scale: 1 });
      await draw(undefined, dark, false, true, height, "pr");
      assert.deepEqual(await evaluate(`Array.from(${root}.querySelectorAll('.cb-task-chip'), chip => [chip.textContent, chip.dataset.state, chip.scrollWidth <= chip.clientWidth]).sort()`),
        prRows.map(row => [row.prWait, "wait", true]).sort());
      assert.deepEqual(await evaluate(`Array.from(${root}.querySelectorAll('.cb-tasks h3'), h => h.textContent)`), ["In progress", "Polls"]);
      if (shots) await capture(`tasks-pr-list-${width}-${theme}`, { x: 0, y: 0, width, height, scale: 1 });
      const changed = detail(prRows[2]);
      changed.prWait = { number: 73, url: "https://github.com/fixture/project/pull/73", release: true, commits: ["abc1234", "def5678"] };
      changed.history = [{ id: 24, at, step: "task.wait.pr", sentence: "collab updated the pull request wait" }, ...changed.history];
      await draw(changed, dark, false, true, height, "pr");
      assert.equal(await evaluate(`${root}.querySelector('.cb-task-pr-stage').textContent`), "approved abc1234, merged def5678 · To release, run /task-wait 8.");
      assert.equal(await evaluate(`${root}.querySelector('.cb-task-detail dl a[href$="/pull/73"]').textContent`), "PR #73");
      assert.match(await evaluate(`${root}.querySelector('.cb-task-history').textContent`), /collab updated the pull request wait/);
      if (shots) await capture(`tasks-pr-detail-${width}-${theme}`, { x: 0, y: 0, width, height, scale: 1 });
      if (width === 1440) {
        await draw(undefined, dark, false, false);
        await clickKind('.cb-member-task');
        await wait();
        const link = '.cb-task-strip-link';
        const shot = async state => {
          if (!shots) return;
          const clip = await evaluate(`(() => {
            const { left, top, right, bottom } = ${root}.querySelector('.cb-member-checklist').getBoundingClientRect();
            const x = Math.max(0, Math.floor(left) - 20), y = Math.max(0, Math.floor(top) - 32);
            return { x, y, width: Math.min(innerWidth, Math.ceil(right) + 12) - x, height: Math.ceil(bottom) + 20 - y, scale: 1 };
          })()`);
          await capture(`tasks-topbar-${state}-${width}-${theme}`, clip);
        };
        const entry = await evaluate(`(() => {
          const root = ${root}, button = root.querySelector('${link}'), style = getComputedStyle(button), samples = [];
          const contrast = (${visibleContrast})(root, '${link}', samples);
          return { contrast, samples, label: button.textContent, icons: button.querySelectorAll(':scope > svg[aria-hidden="true"]').length,
            first: button.parentElement.firstElementChild === button, border: style.borderTopWidth, fill: style.backgroundColor,
            linkInk: style.color !== getComputedStyle(button.parentElement).color };
        })()`);
        assert.equal(entry.contrast.checked, 1);
        assert.deepEqual(entry.contrast.low, []);
        assert.deepEqual([entry.label, entry.icons, entry.first, entry.border, entry.fill, entry.linkInk], ['Open Tasks', 2, true, '0px', 'rgba(0, 0, 0, 0)', true]);
        console.log(`Chromium: ${theme} Open Tasks link contrast ${entry.samples[0][1].toFixed(2)}:1`);
        await shot('rest');
        const { x, y } = await evaluate(`window.centerOf('${link}')`);
        await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y });
        assert.notEqual(await evaluate(`getComputedStyle(${root}.querySelector('${link}')).backgroundColor`), entry.fill);
        await shot('hover');
        await clickKind(link);
        await event("tasks");
        await clickKind('.cb-member-task');
        await clickKind('.cb-member-checklist button.cb-ck-item');
        await event("task", 3);
        await clickKind('.cb-member-task');
        await wait();
        await harness('key', 'Tab');
        await evaluate(`${root}.querySelector('${link}').focus()`);
        assert.equal(await evaluate(`${root}.activeElement.matches('${link}:focus-visible')`), true);
        assert.equal(await evaluate(`getComputedStyle(${root}.activeElement).outlineWidth`), '2px');
        await shot('focus');
        await harness('key', 'Enter');
        await event('tasks');
      }
    }
  }

  await draw(undefined, false, true);
  await evaluate(`${root}.querySelector('[data-task-row="109"]').focus()`);
  await harness("key", "ArrowDown");
  const { id, top } = await evaluate(`({ id: Number(${root}.activeElement.dataset.taskRow), top: ${root}.querySelector('.cb-tasks-scroll').scrollTop })`);
  assert.ok(id && id !== 109 && top > 0);
  await harness("key", "Enter");
  await event("detail", id);
  await sendFrame(2, id, detail({ id, title: "Check reading position", state: "work", owner: cedar, since: at }));
  await clickKind('.cb-task-now button');
  await event("tape");
  await clickKind('.cb-tasks-head button[aria-label="Back to Tasks"]');
  await event("back");
  await sendFrame(3, null, null);
  assert.deepEqual(await evaluate(`({ id: Number(${root}.activeElement.dataset.taskRow), top: ${root}.querySelector('.cb-tasks-scroll').scrollTop })`), { id, top });
  await sendFrame(4, 6, detail(list[5]));
  await clickKind('.cb-task-head-actions button:first-child');
  await event("approve");
  await sendFrame(5, 5, detail(list[4]));
  await clickKind('.cb-task-head-actions button:first-child');
  await event("assign");

  const sentBack = detail(list[5]);
  sentBack.row = { ...sentBack.row, state: "work", sentBack: true };
  sentBack.stages[1].at = sentBack.stages[3].at;
  await draw(sentBack);
  assert.match(await evaluate(`${root}.querySelector('.cb-task-stages [aria-current="step"]').textContent`), /^In work/);
  sentBack.stages[1].at = at + 60;
  sentBack.stages[2].at = null;
  await draw(sentBack);
  assert.match(await evaluate(`${root}.querySelector('.cb-task-stages [aria-current="step"]').textContent`), /^In work/);
  assert.deepEqual(await evaluate(`Array.from(${root}.querySelectorAll('.cb-task-stages [data-stage="done"] strong'), el => el.textContent)`), ["Added", "Review"]);

  const button = label => `[data-test-task-button="${label}"]`;
  const click = async label => {
    await evaluate(`Array.from(${root}.querySelectorAll('.cb-tasks button')).find(b => b.textContent.trim() === ${JSON.stringify(label)}).dataset.testTaskButton = ${JSON.stringify(label)}`);
    await clickKind(button(label));
  };
  const more = () => clickKind('.cb-tasks button[aria-label="More task actions"]');
  const query = selector => `${root}.querySelector(${JSON.stringify(selector)})`;
  const change = () => evaluate("window.kindEvents.filter(e => e.act === 'change').at(-1)?.value");
  const type = async (selector, text) => {
    await evaluate(`(() => { const el = ${query(selector)}; el.focus(); el.select(); })()`);
    await harness("commit", text);
  };
  for (const dark of [false, true]) {
    const theme = dark ? "dark" : "light";
    const width = dark ? 390 : 1440;
    await send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
    const work = detail(list[2]);
    await draw(work, dark);
    await click("Edit");
    assert.equal(await evaluate(`${root}.activeElement.tagName`), "INPUT");
    assert.equal(await evaluate(`${query('.cb-task-form button[type="submit"]')}.disabled`), true);
    await harness("key", "Escape");
    assert.equal(await evaluate(`${root}.activeElement.textContent`), "Edit");
    assert.equal(await change(), undefined);
    await click("Edit");
    await type(".cb-task-form input", "Show the steps that finished today");
    const criteria = "List the finished steps.\n$ cargo nextest run";
    await type(".cb-task-form textarea", criteria);
    if (shots) await capture(`tasks-edit-${width}-${theme}`, { x: 0, y: 0, width, height, scale: 1 });
    await click("Save");
    const edit = await change();
    assert.deepEqual(edit, { id: 3, request: edit.request, mode: "edit", title: { base: list[2].title, value: "Show the steps that finished today" },
      accept: { base: work.editAccept, value: criteria } });
    await sendFrame(2, 3, null, { id: 3, request: "old", ok: true, text: "Too late" });
    assert.equal(await evaluate(`${query('.cb-task-form input')}.value`), edit.title.value);
    assert.equal(await evaluate(`${query('.cb-task-form textarea')}.value`), criteria);
    await sendFrame(3, 3, work, { id: 3, request: edit.request, ok: false, text: "The task changed while you edited it." });
    assert.equal(await evaluate(`${query('.cb-task-form [role="alert"]')}.textContent`), "The task changed while you edited it.");
    assert.equal(await evaluate(`${query('.cb-task-form input')}.value`), edit.title.value);
    assert.equal(await evaluate(`${query('.cb-task-form textarea')}.value`), criteria);
    await click("Save");
    const retry = await change();
    assert.notEqual(retry.request, edit.request);
    const edited = detail({ ...list[2], title: edit.title.value });
    edited.accept[0].line = "List the finished steps.";
    edited.editAccept = criteria;
    edited.history.unshift({ id: 20, at, sentence: "maple edited the title and acceptance criteria",
      detail: `Title before: ${list[2].title}\nTitle after: ${edit.title.value}\nCriteria before:\n${work.editAccept}\nCriteria after:\n${criteria}` });
    await sendFrame(4, 3, edited, { id: 3, request: retry.request, ok: true, text: "Edited task 3." });
    assert.equal(await evaluate(`${query(".cb-task-form")} === null`), true);
    assert.equal(await evaluate(`${root}.activeElement.textContent`), "Edit");
    await more();
    await click("Drop");
    await type(".cb-task-form input", "The remaining steps moved to another task.");
    if (shots) await capture(`tasks-drop-${width}-${theme}`, { x: 0, y: 0, width, height, scale: 1 });
    await click("Drop task");
    const refusedDrop = await change();
    await sendFrame(5, 3, null);
    assert.equal(await evaluate(`${query('.cb-task-form input')}.value`), refusedDrop.reason);
    await sendFrame(6, 3, edited, { id: 3, request: refusedDrop.request, ok: false, text: "Try again." });
    assert.equal(await evaluate(`${query('.cb-task-form input')}.value`), refusedDrop.reason);
    assert.equal(await evaluate(`${query('.cb-task-form [role="alert"]')}.textContent`), "Try again.");
    await click("Drop task");
    const drop = await change();
    assert.equal(drop.mode, "drop");
    const dropped = detail({ ...edited.row, state: "dropped" }, "Dropped");
    dropped.note = drop.reason;
    dropped.accept = edited.accept;
    dropped.stages.at(-1).at = at + 60;
    dropped.history = [{ id: 21, at, sentence: "maple dropped it", detail: drop.reason }, ...edited.history];
    await sendFrame(7, 3, dropped, { id: 3, request: drop.request, ok: true, text: "Task 3 dropped." });
    assert.match(await evaluate(`${query(".cb-task-history")}.textContent`), /maple dropped it.*maple edited the title/);
    if (shots) {
      await evaluate(`${query(".cb-task-history")}.scrollIntoView({ block: 'nearest' })`);
      await capture(`tasks-history-${width}-${theme}`, { x: 0, y: 0, width, height, scale: 1 });
    }
    await more();
    assert.doesNotMatch(await evaluate(`${query(".cb-task-menu")}.textContent`), /Drop/);
    await click("Reopen");
    await type(".cb-task-form input", "Check the remaining items.");
    await click("Reopen task");
    const reopen = await change();
    assert.equal(reopen.mode, "reopen");
    const reopened = { ...detail({ ...edited.row, state: "open", owner: undefined }), accept: edited.accept, editAccept: null, handoff: reopen.reason };
    await sendFrame(8, 3, reopened, { id: 3, request: reopen.request, ok: true, text: "Task 3 reopened." });
    await click("Edit");
    assert.equal(await evaluate(`${query(".cb-task-form textarea")}.readOnly`), true);
    assert.match(await evaluate(`${query(".cb-task-form")}.textContent`), /hidden text/);
  }
  await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
  console.log("Chromium: Tasks groups, filter, top bar links, Back position, Work Tape, and task actions with draft, reply and history");
}
