import assert from "node:assert/strict";
import { installKindPage, joinKeys, readJsonl, readKind } from "./kind-browser.mjs";

// A wrapped field breaks its lines at spaces and only a word wider than the line inside, wherever the caret is; the keys
// and a click land on the drawn lines.
async function verifyWrappedWords({ engine, evaluate, key, press }) {
  const long = "/a/very/long/path/that/never/ends/and/goes/on/through/many/more/folders/until/it/stops/in/one.txt";
  const text = `please tell them that a preview only needs the one file which you can find in the folder of the last release and that it is ${long} and nothing 👩‍👩‍👧 else at all\n\nthe end`;
  let frame = 1;
  const accept = ops => evaluate(`window.kind.accept(${JSON.stringify({ dir: "out", verb: "f", body: { sf: "s1", s: ++frame, ops } })})`);
  await evaluate(`window.drawKind(${JSON.stringify([
    { dir: "out", verb: "q", body: { q: "hello", v: [1], features: ["edit"] } },
    { dir: "out", verb: "o", body: { id: "s1", mode: "screen" } },
    { dir: "out", verb: "f", body: { sf: "s1", s: 1, ops: [["add", "main", "s1", null, { id: "main", k: "col", p: { typed: 0 }, c: [
      { id: "wrap", k: "editor", p: { text, cursor: 0 } },
    ] }], ["focus", "wrap"]] } },
  ])}, false)`);
  // Each drawn line's first offset and its box, and how far the caret is from the character it is at.
  const drawn = cursor => evaluate(`(() => {
    const field = document.querySelector('main .tsp-surface').shadowRoot.querySelector('[data-id="wrap"]');
    const range = document.createRange(), rows = [], chars = [];
    for (const run of field.querySelectorAll('[data-o]:not([data-pt])')) for (let i = 0; i < run.textContent.length; i++) {
      range.setStart(run.firstChild, i);
      range.setEnd(run.firstChild, i + 1);
      const r = [...range.getClientRects()].at(-1), at = +run.dataset.o + i;
      chars[at] = r;
      if (!rows.length || r.top > rows.at(-1).bottom - 1) rows.push({ at, top: r.top, bottom: r.bottom, left: r.left });
    }
    const caret = field.querySelector('.cb-caret').getBoundingClientRect(), char = chars[${cursor}], scroll = field.querySelector('.cb-ed-scroll');
    return { rows, off: char && [caret.left - char.left, (caret.top + caret.bottom - char.top - char.bottom) / 2], height: caret.height,
      line: parseFloat(getComputedStyle(field).lineHeight), right: field.getBoundingClientRect().right, wide: scroll.scrollWidth - scroll.clientWidth };
  })()`);
  const first = await drawn(0), starts = first.rows.map(row => row.at), path = text.indexOf(long);
  const inPath = at => at > path && at < path + long.length, words = rows => rows.filter(at => !inPath(at));
  for (const at of words(starts).slice(1)) assert.ok(/\s/.test(text[at - 1]), `${engine}: a line starts inside a word: ${at}`);
  assert.ok(starts.some(inPath), `${engine}: the path breaks inside: ${starts}`);
  for (const { index: cursor } of new Intl.Segmenter().segment(text)) {
    await accept([["set", "wrap", { cursor }]]);
    const got = await drawn(cursor), rows = got.rows.map(row => row.at);
    // Firefox breaks a path at a slash, and the caret's box changes which one. No line outside the path before it moves.
    if (engine === "firefox") assert.deepEqual(rows.filter(at => at < path), starts.filter(at => at < path), `the caret at ${cursor} moves no word`);
    else assert.deepEqual(rows, starts, `${engine}: the caret at ${cursor} moves no word`);
    assert.ok(got.wide <= 0 && Math.abs(got.height - got.line) < 1, `the caret at ${cursor}: ${JSON.stringify(got)}`);
    if (text[cursor] !== "\n") assert.ok(got.off.every(off => Math.abs(off) <= 1.5), `${engine}: the caret at ${cursor} is off its character: ${got.off}`);
  }
  const moved = async (cursor, act) => {
    await accept([["set", "wrap", { cursor }], ["set", "main", { typed: await evaluate("window.wrapTyped = (window.wrapTyped ?? 0)") }]]);
    await evaluate("window.kindEvents.length = 0");
    await act();
    const events = (await evaluate("window.kindEvents")).filter(event => event.ev === "edit");
    await evaluate(`window.wrapTyped += ${events.length}`);
    return events.at(-1);
  };
  const goes = async (cursor, act, want, name) => assert.equal((await moved(cursor, act))?.from, want, `${engine}: ${name}`);
  const [, second, third] = starts, [above, line, below] = first.rows;
  await goes(second, () => key("ArrowDown"), third, "↓ from the second line");
  await goes(second, () => key("ArrowUp"), 0, "↑ from the second line");
  await goes(second + 2, () => key("Home"), second, "Home on the second line");
  await goes(second + 2, () => key("End"), third - 1, "End stays on the second line, before the space it wraps at");
  // A line reaches halfway to the next one's box: a point there is on the line it is drawn in.
  const top = (above.bottom + line.top) / 2, bottom = (line.bottom + below.top) / 2, left = line.left + 1, right = first.right - 12;
  for (const [y, part] of [[top + 1, "top"], [(top + bottom) / 2, "middle"], [bottom - 1, "bottom"]]) {
    await goes(0, () => press({ x: left, y }), second, `a click at the second line's start, ${part}`);
    await goes(0, () => press({ x: right, y }), third - 1, `a click at the second line's end, ${part}`);
  }
  // A drag from the first line over the boundary selects to the line under the pointer; Backspace deletes the selection.
  // Each starts at another height, or two of them are a double click.
  for (const [from, to, end] of [[2, { x: right, y: top - 1 }, second - 1], [7, { x: left, y: top + 1 }, second], [12, { x: right, y: bottom - 1 }, third - 1]]) {
    const edit = await moved(5, async () => {
      await press({ x: left, y: above.top + from }, 1, to);
      await key("Backspace");
    });
    assert.deepEqual([edit?.from, edit?.to], [0, end], `${engine}: a drag from the first line to ${end}`);
  }
  console.log(`${engine}: a wrapped field breaks at spaces, a long word inside, and the caret, ↑, ↓, Home, End, a click and a drag keep to its drawn lines`);
}

/** The wrapped field in one engine, in a window of a phone's width. */
export async function verifyWrappedField(base, engine, browser) {
  const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
  try {
    await page.goto(`${base}/framework.html`);
    const evaluate = expression => page.evaluate(expression);
    await installKindPage({ evaluate });
    await verifyWrappedWords({ engine, evaluate, key: name => page.keyboard.press(name), press: async ({ x, y }, clickCount = 1, to = undefined) => {
      await page.mouse.move(x, y);
      await page.mouse.down({ clickCount });
      if (to) await page.mouse.move(to.x, to.y);
      await page.mouse.up({ clickCount });
    } });
  } finally { await page.close(); }
}

export async function verifyEditing({ evaluate, send }, { harness }) {
  // The real keyboard on a focused button: Enter and Space each send its action once; a busy or disabled button sends nothing.
  {
    const records = readKind("button");
    const keys = [
      { key: "Enter", code: "Enter", windowsVirtualKeyCode: 13, text: "\r" },
      { key: " ", code: "Space", windowsVirtualKeyCode: 32, text: " " },
    ];
    const sent = [];
    for (const id of ["main.variants.default", "main.extras.busy", "main.disabled.0", "main.disabled.1"]) {
      for (const key of keys) {
        await evaluate(`window.drawKind(${JSON.stringify(records)}, false)`);
        await evaluate(`window.focusOn(${JSON.stringify(id)})`);
        await send("Input.dispatchKeyEvent", { type: "keyDown", ...key });
        await send("Input.dispatchKeyEvent", { type: "keyUp", ...key, text: undefined });
        sent.push(...await evaluate("window.kindEvents"));
      }
    }
    const action = { ev: "action", id: "main.variants.default", act: "default", sf: "s1" };
    assert.deepEqual(sent, [action, action], "keyboard");
  }
  console.log("Chromium: Enter and Space on a focused button send one event each; busy and disabled buttons send none");
  await verifyMixedButtonInput({ evaluate, send, harness });
  // Native editing needs the browser's layout: ↑ and ↓ move between drawn lines (soft-wrapped too), a double click
  // selects a word, a drag selects, and typing replaces the selection with one edit.
  {
    const text = "line one\nline two\nline three";
    // The program numbers the inputs it took (`typed`), as collab does: each edit is measured on the edits before it.
    const records = [
      { dir: "out", verb: "q", body: { q: "hello", v: [1], features: ["edit"] } },
      { dir: "out", verb: "o", body: { id: "s1", mode: "screen" } },
      { dir: "out", verb: "f", body: { sf: "s1", s: 1, ops: [["add", "main", "s1", null, { id: "main", k: "col", p: { typed: 0 }, c: [
        { id: "ed", k: "editor", p: { text } },
        { id: "wrap", k: "editor", p: { text: "word ".repeat(60).trim(), cursor: 0, max: { w: "30ch" } } },
        { id: "ro", k: "editor", p: { text: "read only text", readonly: true } },
      ] }], ["focus", "ed"]] } },
    ];
    await evaluate(`window.drawKind(${JSON.stringify(records)}, false)`);
    await harness("key", "ArrowUp");
    await harness("key", "ArrowUp");
    await harness("key", "ArrowUp");
    // ↑ on the first line is the program's key, so the field waits for the frame that has it.
    await evaluate(`window.kind.accept(${JSON.stringify({ dir: "out", verb: "f", body: { sf: "s1", s: 2, ops: [
      ["set", "ed", { cursor: 8 }], ["set", "main", { typed: 3 }]] } })})`);
    await harness("key", "Home");
    // The point inside a word of the drawn text, found the way the browser lays it out.
    const pointAt = (id, offset) => evaluate(`(() => {
      const box = [...document.querySelector('main .tsp-surface').shadowRoot.querySelectorAll('[data-id]')].find(el => el.dataset.id === ${JSON.stringify(id)});
      const run = [...box.querySelectorAll('[data-o]:not([data-pt])')].filter(el => +el.dataset.o <= ${offset}).at(-1);
      const range = document.createRange();
      range.setStart(run.firstChild, ${offset} - run.dataset.o);
      range.setEnd(run.firstChild, ${offset} - run.dataset.o + 1);
      const r = range.getBoundingClientRect();
      return { x: r.x + 1, y: r.y + r.height / 2 };
    })()`);
    const press = async ({ x, y }, clickCount = 1, to = undefined) => {
      await send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
      await send("Input.dispatchMouseEvent", { type: "mousePressed", x, y, button: "left", buttons: 1, clickCount });
      if (to) await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: to.x, y: to.y, button: "left", buttons: 1 });
      await send("Input.dispatchMouseEvent", { type: "mouseReleased", ...(to ?? { x, y }), button: "left", buttons: 0, clickCount });
    };
    const two = await pointAt("ed", 14);
    await press(two);
    await press(two, 2);
    await harness("type", "2");
    await press(await pointAt("ed", 0), 1, await pointAt("ed", 4));
    await harness("key", "Backspace");
    const edit = (from, to, text, cursor, len) => ({ ev: "edit", id: "ed", from, to, text, cursor, len, sf: "s1" });
    assert.deepEqual(joinKeys(await evaluate("window.kindEvents")), [
      edit(17, 17, "", 17, 28), edit(8, 8, "", 8, 28), { k: "\x1b[A" }, edit(0, 0, "", 0, 28),
      edit(14, 14, "", 14, 28), edit(14, 17, "2", 15, 28), edit(0, 0, "", 0, 26), edit(0, 4, "", 0, 26),
    ], "native editing");
    // In a soft-wrapped field, ↓ goes to the next drawn line, not the next paragraph.
    await evaluate(`window.drawKind(${JSON.stringify(records.map(r => r.verb === "f" ? { ...r, body: { ...r.body, ops: [...r.body.ops.slice(0, 1), ["focus", "wrap"]] } } : r))}, false)`);
    await harness("key", "ArrowDown");
    const [down] = await evaluate("window.kindEvents");
    // The text breaks at spaces: the next drawn line starts with a word.
    assert.ok(down.ev === "edit" && down.from > 0 && down.from < 40 && down.from % 5 === 0, `soft-wrapped ↓: ${JSON.stringify(down)}`);
    // Ctrl+C over a selection of the page copies in the browser and sends no key; the next key goes to the program.
    await evaluate("window.kindEvents.length = 0");
    await press(await pointAt("ro", 0), 1, await pointAt("ro", 8));
    assert.equal(await evaluate("document.querySelector('main .tsp-surface').shadowRoot.getSelection().toString()"), "read onl");
    await harness("key", "Meta+c");
    await harness("type", "a");
    assert.deepEqual(joinKeys(await evaluate("window.kindEvents")), [{ k: "a" }], "copy");
    await send("Emulation.setDeviceMetricsOverride", { width: 390, height: 844, deviceScaleFactor: 1, mobile: false });
    await verifyWrappedWords({ engine: "chromium", evaluate, key: name => harness("key", name), press });
    await send("Emulation.clearDeviceMetricsOverride");
  }
  console.log("Chromium: ↑ and ↓ follow drawn lines; a click, a double click and a drag select; Ctrl+C copies a page selection");
  // A screen reader finds the focused field once, by its name, with its drawn text; a secret's text stays out of the tree.
  // Collab's fields, as it draws them, on one surface: the focus moves by frames, the surface is not drawn again.
  {
    let frame = 1;
    const accept = ops => evaluate(`window.kind.accept(${JSON.stringify({ dir: "out", verb: "f", body: { sf: "s1", s: ++frame, ops } })})`)
      .then(() => evaluate("new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))"));
    await evaluate(`window.drawKind(${JSON.stringify([
      { dir: "out", verb: "q", body: { q: "hello", v: [1], features: ["edit"] } },
      { dir: "out", verb: "o", body: { id: "s1", mode: "screen" } },
      { dir: "out", verb: "f", body: { sf: "s1", s: 1, ops: [["add", "main", "s1", null, { id: "main", k: "col", c: [
        { id: "ed", k: "editor", p: { key: "ed", text: "Hello there", sendable: true, placeholder: "Message the group (@name for one member; / for commands)" } },
        { id: "reply", k: "editor", p: { key: "foot", text: "On it", variant: "field", maxLines: 8, sendable: true, placeholder: "Reply to @bob" } },
        { id: "ask", k: "questions", p: { items: [{ id: "a", prompt: "Which city?", choices: ["Ankara"], other: true }] }, c: [
          { id: "other", k: "input", p: { key: "a.other", text: "Kyiv", placeholder: "Type an answer" } }] },
        { id: "apikey", k: "input", p: { key: "input", readonly: true, mono: true, cursor: 8, text: "••••••••", suffix: "19 characters",
          placeholder: "Enter or paste an API key" } },
        { id: "secret", k: "input", p: { text: "hunter2", secret: true } },
      ] }]] } },
    ])}, false)`);
    const fields = async () => {
      const { nodes } = await send("Accessibility.getFullAXTree");
      const prop = (node, name) => node.properties?.find(p => p.name === name)?.value.value;
      const boxes = nodes.filter(node => !node.ignored && ["textbox", "searchbox"].includes(node.role?.value)).map(node => ({
        name: node.name?.value, focused: !!prop(node, "focused"), description: node.description?.value,
        multiline: !!prop(node, "multiline"), readonly: !!prop(node, "readonly") }));
      return { tree: JSON.stringify(nodes), boxes, focused: boxes.filter(box => box.focused) };
    };
    // Each field is one box, the focused one is read from the key box, and no other box keeps its text.
    const check = async (name, want) => {
      const got = await fields();
      assert.equal(got.boxes.length, 5, `${name}: one box per field: ${JSON.stringify(got.boxes)}`);
      // A RegExp description: the field also draws text typed ahead of the program's echo.
      const [focused] = got.focused;
      if (want.description instanceof RegExp) assert.match(focused?.description ?? "", want.description, name);
      assert.deepEqual(got.focused, [{ focused: true, ...want, ...want.description instanceof RegExp && { description: focused?.description } }], name);
      assert.deepEqual(got.boxes.filter(box => box.description !== undefined && !box.focused), [], `${name}: a stale description`);
      return got;
    };
    const typed = async text => {
      await evaluate("window.kindEvents.length = 0");
      await harness("type", text);
      return joinKeys(await evaluate("window.kindEvents"));
    };
    const message = { name: "Message", multiline: true, readonly: false };
    await accept([["focus", "ed"]]);
    await check("main composer", { ...message, description: "Hello there" });
    assert.deepEqual(await typed("x"), [{ k: "x" }], "main composer keys");
    await accept([["focus", "reply"]]);
    await check("message reply", { ...message, description: "On it" });
    assert.deepEqual(await typed("x"), [{ k: "x" }], "message reply keys");
    await accept([["focus", "other"]]);
    await check("question field", { name: "Type an answer", multiline: false, readonly: false, description: "Kyiv" });
    assert.deepEqual(await typed("x"), [{ k: "x" }], "question field keys");
    // Collab keeps the composer focused under its picker; the picker's search names the key box until it closes.
    await accept([["focus", "ed"], ["add", "pick", "main", "secret", { id: "pick", k: "picker", p: { title: "Model", noun: "models", query: "gp",
      size: "md", items: [{ id: "m1", label: "Model one" }] } }]]);
    await check("picker search", { name: "Search models", multiline: false, readonly: false, description: "gp" });
    assert.deepEqual(await typed("t"), [{ k: "t" }], "picker search keys");
    await accept([["del", "pick"]]);
    await check("composer after the picker", { ...message, description: /^Hello there\b/ });
    await accept([["focus", "apikey"]]);
    await check("API key", { name: "Enter or paste an API key", multiline: false, readonly: true, description: "••••••••" });
    assert.deepEqual(await typed("x"), [{ k: "x" }], "API key keys");
    // Collab masks the API key it draws in a readonly field: the key composed there is neither in the tree nor drawn.
    const drawn = () => evaluate("document.querySelector('.tsp-surface').shadowRoot.textContent");
    await evaluate("window.kindEvents.length = 0");
    await harness("preedit", "sk-örnek");
    const keying = await fields();
    assert.ok(!keying.tree.includes("örnek"), "an API key's composed text is in the accessibility tree");
    assert.ok(!(await drawn()).includes("örnek"), "an API key's composed text is drawn");
    assert.ok((await drawn()).includes("•".repeat(16)), "an API key's composed text is drawn as dots");
    await harness("commit", "sk-örnek");
    assert.deepEqual(joinKeys(await evaluate("window.kindEvents")), [{ k: "sk-örnek" }], "an API key's composed text");
    // A secret's text, typed or in an IME composition, never enters the tree; the composed text goes once.
    await accept([["focus", "secret"]]);
    await check("secret", { name: "Password", multiline: false, readonly: false, description: undefined });
    await evaluate("window.kindEvents.length = 0");
    await harness("preedit", "örnek123");
    const composing = await fields();
    assert.ok(!composing.tree.includes("örnek") && !composing.tree.includes("hunter2"), "a secret's composed text is in the accessibility tree");
    await harness("commit", "örnek123");
    assert.deepEqual(joinKeys(await evaluate("window.kindEvents")), [{ k: "örnek123" }], "a secret's composed text");
    // The same IME composition in the composer goes once too.
    await accept([["focus", "ed"]]);
    await check("composer after the secret", { ...message, description: /^Hello there\b/ });
    await evaluate("window.kindEvents.length = 0");
    await harness("preedit", "örnek");
    await harness("commit", "örnek");
    assert.deepEqual(joinKeys(await evaluate("window.kindEvents")), [{ k: "örnek" }], "the composer's composed text");
  }
  console.log("Chromium: collab's five fields are each one box, read by name and text; a secret's typed and composed text stays out of the tree");
}

async function verifyMixedButtonInput({ evaluate, send, harness }) {
  const receipt = readJsonl(new URL("../fixtures/turn-receipt.jsonl", import.meta.url));
  const cases = [
    [readKind("button"), "main.variants.default", "default"],
    [receipt, "main.turn.receipt.acts.show", "peek"],
  ];
  const results = [];
  await send("Emulation.setTouchEmulationEnabled", { enabled: true });
  try {
    const touch = (type, ...touchPoints) => send("Input.dispatchTouchEvent", { type, touchPoints });
    for (const [records, id, act] of cases) {
      await evaluate(`window.drawKind(${JSON.stringify(records)}, false, 0)`);
      await evaluate(`window.focusOn(${JSON.stringify(id)})`);
      await harness("key", "Enter");
      const point = await evaluate(`window.centerOf(${JSON.stringify(id)})`);
      await touch("touchStart", point);
      await touch("touchEnd");
      results.push({ id, events: await evaluate(`(async () => {
        for (let i = 0; i < 30 && window.kindEvents.length < 2; i++) await new Promise(requestAnimationFrame);
        return window.kindEvents;
      })()`) });
    }
  } finally {
    await send("Emulation.setTouchEmulationEnabled", { enabled: false });
  }
  assert.deepEqual(results, cases.map(([, id, act]) => {
    const event = { ev: "action", id, act, sf: "s1" };
    return { id, events: [event, event] };
  }), "Enter and the first touch on the same button each send one action");
  console.log("Chromium: Enter and the next touch each activate the focused button once");
}

export async function verifyComposerActions({ capture, evaluate, send, shots }) {
  // The two composer roles send the same action Tern records, even when Stop has no text.
  for (const [width, dark] of [[360, false], [360, true], [1100, false], [1100, true]]) {
    await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: dark ? 2 : 1, mobile: false });
    const boxes = [];
    for (const [name, kind, face] of [["Stop", "text", { text: "" }], ["Send", "kbd", { keys: ["enter"] }]]) {
      const id = `dock.bar.${name.toLowerCase()}`;
      const records = [
        { dir: "out", verb: "o", body: { id: "s1", mode: "inline" } },
        { dir: "out", verb: "f", body: { sf: "s1", s: 1, ops: [["add", "dock", "s1", null,
          { id: "dock", k: "col", c: [{ id: "dock.line", k: "col", p: { role: "collab.view.editor" }, c: [
            { id: "dock.ed", k: "editor", p: { text: "A draft" } },
            { id: "dock.bar", k: "row", p: { role: "collab.view.composer.bar", align: "center" }, c: [
              { id: "dock.bar.extras", k: "status", p: { role: "collab.view.composer.extras", grow: 1, transparent: true }, c: [
                { id: "folder", k: "seg", p: { text: "project", icon: "folder" } },
                { id: "messages", k: "seg", p: { text: "messages", icon: "inbox" } },
                { id: "help", k: "seg", p: { text: "Help", side: "right", icon: "keyboard" } },
              ] },
              { id, k: kind, p: { ...face, role: `collab.view.composer.${name.toLowerCase()}`, actions: { click: "click" } } },
            ] }] }] }]] } },
      ];
      await send("Input.dispatchMouseEvent", { type: "mouseMoved", x: 1, y: 1 });
      await evaluate(`window.drawKind(${JSON.stringify(records)}, ${dark}, 0, { height: 700, reader: true })`);
      const point = await evaluate(`window.centerOf(${JSON.stringify(id)})`);
      const target = `document.querySelector('.tsp-surface').shadowRoot.querySelector('[data-id="${id}"]')`;
      const button = await evaluate(`(() => {
        const root = document.querySelector('.tsp-surface').shadowRoot;
        const target = ${target};
        const rect = target.getBoundingClientRect();
        const composer = target.closest('[data-composer-part="composer"]').getBoundingClientRect();
        const mark = target.querySelector('.cb-btn-ic').getBoundingClientRect();
        const style = getComputedStyle(target);
        const square = getComputedStyle(target.querySelector('.cb-btn-ic'), '::before');
        const midY = r => r.top + r.height / 2;
        const round = Math.round;
        const luminance = rgb => rgb.match(/\\d+/g).map(value => {
          const c = Number(value) / 255;
          return c <= .04045 ? c / 12.92 : ((c + .055) / 1.055) ** 2.4;
        }).reduce((sum, channel, i) => sum + channel * [.2126, .7152, .0722][i], 0);
        const colors = [style.color, style.backgroundColor].map(luminance).sort((a, b) => b - a);
        const hit = root.elementFromPoint(${point.x}, ${point.y});
        return {
          face: [target.tagName, target.getAttribute('aria-label'), rect.width, rect.height, style.borderRadius, target.contains(hit)],
          insets: [round(composer.right - rect.right), round(composer.bottom - rect.bottom)],
          mark: [round(mark.left + mark.width / 2 - ${point.x}), round(midY(mark) - ${point.y})],
          square: [square.width, square.height, square.borderRadius, square.backgroundColor === style.color],
          glyph: (glyph => glyph && [glyph.width, glyph.height, glyph.left + glyph.width / 2 - rect.left - rect.width / 2, midY(glyph) - midY(rect)])(
            target.querySelector('.cb-btn-ic svg')?.getBoundingClientRect()),
          background: style.backgroundColor,
          contrast: (colors[0] + .05) / (colors[1] + .05),
          centered: [...root.querySelectorAll('[data-composer-part="extras"] .cb-seg')].every(seg =>
            Math.abs(midY(seg.getBoundingClientRect()) - midY(rect)) <= 1),
          box: [rect.toJSON(), composer.toJSON(), root.querySelector('.cb-editor').getBoundingClientRect().toJSON()],
          fits: composer.left >= 0 && composer.right <= innerWidth && document.documentElement.scrollWidth <= innerWidth,
        };
      })()`);
      const scene = `${name} at ${width}px ${dark ? "dark" : "light"}`;
      assert.deepEqual(button.face, ["BUTTON", name, 36, 36, "50%", true], scene);
      assert.deepEqual(button.insets, [10, 10], scene);
      assert.deepEqual(button.mark, [0, 0], scene);
      if (name === "Send") assert.deepEqual(button.glyph, [16, 16, 0, 0], scene);
      if (name === "Stop") {
        assert.deepEqual(button.square, ["11px", "11px", "2px", true], scene);
        assert.equal(button.background, dark ? "rgb(202, 209, 217)" : "rgb(31, 35, 40)", scene);
      }
      assert.ok(button.centered && button.fits && button.contrast >= 4.5, scene);
      boxes.push(button.box);
      if (shots && process.env.COMPOSER_ACTION_SHOTS === "1") {
        await send("Emulation.setDeviceMetricsOverride", { width, height: 700, deviceScaleFactor: 2, mobile: false });
        await capture(`composer-${name.toLowerCase()}-${width}-${dark ? "dark" : "light"}`);
      }
      const event = { ev: "action", id, act: "click", sf: "s1" };
      await send("Input.dispatchMouseEvent", { ...point, type: "mouseMoved" });
      assert.ok(await evaluate(`(async () => {
        const target = ${target};
        for (let i = 0; i < 12; i++) {
          await new Promise(requestAnimationFrame);
          if (getComputedStyle(target).backgroundColor !== ${JSON.stringify(button.background)}) return true;
        }
        return false;
      })()`), `${scene} highlights on hover`);
      const mouse = type => send("Input.dispatchMouseEvent", { ...point, type, button: "left", clickCount: 1 });
      await mouse("mousePressed");
      assert.equal(await evaluate(`getComputedStyle(${target}).scale`), "0.98", `${scene} on press`);
      await mouse("mouseReleased");
      assert.deepEqual(await evaluate("window.kindEvents"), [event], `${name} by mouse`);
      // A press gives the surface the keys in a timer of its own: the button takes the focus after it.
      await evaluate("new Promise(resolve => setTimeout(resolve))");
      await evaluate(`window.focusOn(${JSON.stringify(id)})`);
      for (const type of ["keyDown", "keyUp"])
        await send("Input.dispatchKeyEvent", { type, key: "Enter", code: "Enter", windowsVirtualKeyCode: 13 });
      assert.deepEqual(await evaluate("window.kindEvents"), [event, event], `${name} by Enter`);
      assert.ok(await evaluate(`${target}.matches(':focus')`), `${scene} retains keyboard focus`);
      await evaluate(`(async () => {
        window.kind.accept(${JSON.stringify({ dir: "out", verb: "f", body: { sf: "s1", s: 2, ops: [["set", id, { actions: {} }]] } })});
        await new Promise(requestAnimationFrame);
      })()`);
      assert.deepEqual(await evaluate(`[${target}.disabled, getComputedStyle(${target}).opacity]`), [true, "0.45"], `${scene} disabled`);
      await mouse("mousePressed");
      await mouse("mouseReleased");
      assert.deepEqual(await evaluate("window.kindEvents"), [event, event], `${scene} disabled does not send`);
    }
    assert.deepEqual(boxes[0], boxes[1], `Stop and Send do not shift the composer at ${width}px`);
  }
  await send("Emulation.setDeviceMetricsOverride", { width: 1000, height: 700, deviceScaleFactor: 1, mobile: false });
  console.log("Chromium: at 360 and 1100 px, Stop and Send share an inset 36px circle with an 11px square and a 16px icon; both have a name, contrast and one action per press");
}

export async function verifyFlow(evaluate) {
  const flow = await evaluate(`(async () => {
    const { mountTsp } = await import('/src/tsp/index.tsx');
    const host = document.createElement('main');
    host.style.width = '640px';
    document.body.replaceChildren(host);
    const sent = [];
    const tsp = mountTsp(host, { send: ({ body }) => {
      if (body.ev === 'ack') sent.push([body.s, host.firstChild.shadowRoot.querySelector('[data-id="line"]').textContent]);
      else if (body.r === 'hello' || body.ev === 'resize') sent.push(body.cols);
    } });
    const accept = (verb, body) => tsp.accept({ dir: 'out', verb, body });
    const tick = () => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
    accept('q', { q: 'hello', v: [1] });
    accept('o', { id: 's' });
    accept('f', { sf: 's', s: 1, ops: [['add', 'line', 's', null, { id: 'line', k: 'text', p: { text: 'first' } }]] });
    accept('f', { sf: 's', s: 2, ops: [['set', 'line', { text: 'second' }]] });
    await tick();
    host.style.width = '320px';
    await tick();
    tsp.dispose();
    return sent;
  })()`);
  assert.ok(flow[0] > 0 && flow[3] < flow[0], "host resize changes columns");
  assert.deepEqual([flow[1], flow[2]], [flow[0], [2, "second"]], "ACK follows the batched DOM commit");
  console.log("Chromium: hello and resize report pane width; a batched draw returns credit once");
}
