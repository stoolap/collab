import assert from "node:assert/strict";

export async function verifyTasksPanel({ evaluate, send, capture, shots }, { clickKind, harness }) {
  const sf = "tasks", layer = "layer", sheet = `${layer}.board`, panel = `${sheet}.tasks`;
  const at = Math.floor(Date.now() / 1000) - 1200;
  const owner = (name, palette) => ({ name, mark: { text: name, seed: name, palette, variant: "pixel" } });
  const cedar = owner("cedar", 3), pine = owner("pine", 1);
  const list = [
    { id: 1, title: "Keep the project’s reading position when a note arrives", state: "work", needsYou: true, plan: 81, owner: cedar, since: at },
    { id: 2, title: "Design the grouped Tasks panel", state: "work", progress: [1, 3], owner: cedar, since: at },
    { id: 3, parent: 2, title: "Show the steps that already finished", state: "work", owner: cedar, since: at, note: "q6 12.5 → 7.25 ms (3)" },
    { id: 4, parent: 2, title: "Measure the quiet state", state: "open", wait: 3 },
    { id: 5, parent: 2, title: "Build the task reader", state: "open", since: at },
    { id: 6, title: "Keep the panel aligned on a narrow screen", state: "review", owner: cedar, reviewer: pine, since: at },
  ];
  const merged = { id: 7, title: "Keep the composer visible", state: "merged", owner: pine, since: at };
  const detail = (row, end = "Merged") => ({
    row, added: at - 780, author: "maple", source: 181, role: "writer", branch: { name: "collab/cedar", ahead: 2 },
    stages: ["Added", "In work", "Check", "Review", end].map((label, i) => ({ label, at: i <= (row.state === "merged" ? 4 : row.state === "review" ? 3 : 1) ? at - (4 - i) * 60 : null })),
    now: row.state === "work" ? { label: "Edit src/tui/tsp/board.rs", at: at + 60, steps: 41, requests: 38, input: 3_700_000, output: 9000 } : undefined,
    accept: [{ line: "Keep the Tern frame the same." }, { line: "$ cargo nextest run", passed: row.state === "merged" }],
    history: [{ id: 19, actor: "cedar", step: "claim", at }, { id: 18, actor: "maple", step: "task", at: at - 780 }],
    parts: row.id === 2 ? list.filter(part => part.parent === 2).map(({ id, parent, title, state, owner, wait }) => ({ id, parent, title, state, owner, wait })) : [],
    actions: ["export", "copy", ...(row.state === "review" ? ["approve", "send-back"] : row.state === "open" && !row.wait ? ["assign"] : [])],
  });
  const strip = `${layer}.member-bar.tasks`;
  const checklist = { id: strip, k: "checklist", p: { taskLinks: true, mode: "topbar", phases: [{ id: "tasks", items: [
    { id: "3", status: "active", text: "3 · Show the steps that already finished" },
    { id: "6", status: "active", text: "6 · Keep the panel aligned on a narrow screen" },
  ] }] } };
  const props = { role: "collab.view.tasks", rows: list, finished: [merged], finishedToday: 1, polls: [{ id: "31", question: "Which tasks need a measurement?", voted: "3 of 5" }] };
  const out = (verb, body) => ({ dir: "out", verb, body });
  const recording = (page, many = false, showPanel = true) => [out("o", { id: sf, mode: "inline" }), out("f", { sf, s: 1, ops: [
    ["add", "main", sf, null, { id: "main", k: "col", c: [{ id: "main.text", k: "text", p: { text: "A quiet conversation" } }] }],
    ["add", layer, sf, null, { id: layer, k: "col", c: [
      { id: `${layer}.member-bar`, k: "col", p: { role: "collab.member-bar" }, c: [checklist] },
      ...(showPanel ? [{ id: sheet, k: "overlay", p: { side: "right", size: "md", aria: "Tasks" }, c: [{ id: panel, k: "col", p: {
        ...props, rows: many ? [...list, ...Array.from({ length: 26 }, (_, i) => ({ id: 100 + i, state: "open", title: `Open task ${i}` }))] : list,
        ...(page ? { selected: page.row.id, detail: page } : {}),
      } }] }] : []),
    ] }],
  ] })];
  const root = "document.querySelector('.tsp-surface').shadowRoot";
  const wait = () => evaluate("new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))");
  const height = 840;
  const draw = (page, dark = false, many = false, showPanel = true) => evaluate(`drawKind(${JSON.stringify(recording(page, many, showPanel))}, ${dark}, 320, { reader: true, liveMemberBar: true, height: ${height} })`);
  const event = async (act, value) => {
    const last = await evaluate("window.kindEvents.filter(e => e.ev === 'action').at(-1)");
    assert.equal(last?.act, act);
    if (value !== undefined) assert.equal(last.value, value);
  };
  const sendFrame = async (s, selected, value) => {
    await evaluate(`kind.accept(${JSON.stringify(out("f", { sf, s, ops: [["set", panel, { selected, detail: value }]] }))})`);
    await wait();
  };

  for (const width of [1440, 390]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
    for (const dark of [false, true]) {
      const theme = dark ? "dark" : "light";
      await draw(undefined, dark);
      const groups = await evaluate(`Array.from(${root}.querySelectorAll('.cb-tasks h3, .cb-task-finished'), h => h.textContent)`);
      assert.deepEqual(groups.slice(0, 3), ["Needs you", "In progress", "Polls"]);
      assert.match(groups[3], /Finished/);
      if (shots) await capture(`tasks-list-${width}-${theme}`, { x: 0, y: 0, width, height, scale: 1 });
      await clickKind('.cb-task-filters button:nth-child(2)');
      assert.equal(await evaluate(`${root}.querySelectorAll('[data-task-row]').length`), 1);
      if (shots && width === 1440) await capture(`tasks-needs-you-${width}-${theme}`, { x: 0, y: 0, width, height, scale: 1 });

      const scenes = width === 1440 ? [["work", list[2]], ["review", list[5]], ["merged", merged], ["parent", list[1]]] : [["work", list[2]]];
      for (const [scene, row] of scenes) {
        await draw(detail(row), dark);
        assert.deepEqual(await evaluate(`(() => {
          const scroll = ${root}.querySelector('.cb-tasks-scroll'), track = scroll.querySelector('.cb-task-stages');
          return [scroll.scrollWidth === scroll.clientWidth, track.children.length, track.scrollWidth === track.clientWidth];
        })()`), [true, 5, true], `${width}px ${theme} ${scene}`);
        if (scene === "parent") {
          const part = await evaluate(`${root}.querySelector('[data-task-row="3"]').textContent`);
          assert.match(part, /In work.*cedar/);
          assert.doesNotMatch(part, /no owner/);
        }
        if (shots) await capture(`tasks-${scene}-${width}-${theme}`, { x: 0, y: 0, width, height, scale: 1 });
      }
      if (width === 1440) {
        await draw(undefined, dark, false, false);
        await clickKind('.cb-member-task');
        await wait();
        if (shots) await capture(`tasks-topbar-${width}-${theme}`, { x: 0, y: 0, width, height, scale: 1 });
        await clickKind('.cb-task-strip-link');
        await event("tasks");
        await clickKind('.cb-member-task');
        await clickKind('.cb-member-checklist button.cb-ck-item');
        await event("task", 3);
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
  await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
  console.log("Chromium: Tasks groups, filter, top bar links, detail, Back position, Work Tape, Approve and Assign");
}
