import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

function gestures(evaluate, send) {
  // Tern's harness key commands, made with the real keyboard and IME. The harness names Ctrl `Meta` and Super `Control`.
  const harness = async (command, text) => {
    if (command === "type") {
      for (const ch of text) await send("Input.dispatchKeyEvent", { type: "keyDown", key: ch, text: ch, unmodifiedText: ch });
      return;
    }
    if (command === "preedit") return send("Input.imeSetComposition", { text, selectionStart: text.length, selectionEnd: text.length });
    if (command === "commit") return send("Input.insertText", { text });
    assert.equal(command, "key");
    const parts = text.split("+"), name = parts.pop();
    const mods = { Alt: 1, Meta: 2, Control: 4, Shift: 8 };
    const modifiers = parts.reduce((sum, part) => sum + mods[part], 0);
    const named = { Enter: 13, Tab: 9, Escape: 27, Backspace: 8, Delete: 46, Home: 36, End: 35, PageUp: 33, PageDown: 34,
      ArrowLeft: 37, ArrowUp: 38, ArrowRight: 39, ArrowDown: 40 };
    const letter = name.length === 1;
    const key = letter && modifiers & 8 ? name.toUpperCase() : name;
    const event = { key, code: letter ? `Key${name.toUpperCase()}` : name, windowsVirtualKeyCode: named[name] ?? name.toUpperCase().charCodeAt(0), modifiers };
    const text_ = name === "Enter" ? "\r" : letter && !(modifiers & 7) ? key : undefined;
    await send("Input.dispatchKeyEvent", { type: text_ ? "keyDown" : "rawKeyDown", ...event, text: text_ });
    await send("Input.dispatchKeyEvent", { type: "keyUp", ...event });
  };
  const makeGesture = async line => {
    const [gesture, id] = line.split(/ (.*)/s);
    if (gesture !== "click" && gesture !== "dblclick" && gesture !== "menu") return harness(gesture, id);
    const { x, y } = await evaluate(`window.centerOf(${JSON.stringify(id)})`);
    await send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
    const [button, buttons] = gesture === "menu" ? ["right", 2] : ["left", 1];
    for (let clickCount = 1; clickCount <= (gesture === "dblclick" ? 2 : 1); clickCount++) {
      await send("Input.dispatchMouseEvent", { type: "mousePressed", x, y, button, buttons, clickCount });
      await send("Input.dispatchMouseEvent", { type: "mouseReleased", x, y, button, buttons: 0, clickCount });
    }
  };
  return { harness, makeGesture, clickKind: target => makeGesture(`click ${target}`) };
}

export async function installKindPage({ evaluate, send }) {
  await evaluate(`(async () => {
    const { mountTsp } = await import('/src/tsp/index.tsx');
    const { memberBar } = await import('/src/tsp/kinds/member-bar.tsx');
    const { webReplayRoles } = await import('/src/tsp/role-names.ts');
    const { webSelector } = await import('/src/tsp/sheet.ts');
    const host = document.createElement('main');
    host.style.height = '700px';
    document.body.replaceChildren(host);
    const tick = () => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
    window.drawKind = async (records, dark, settle = 300, { height, reader = false, imagePath, roles, fileView, rail, liveMemberBar, numbered = false, programStyle = false } = {}) => {
      let frame = Math.max(0, ...records.filter(record => record.verb === 'f').map(record => record.body.s));
      // collab writes the number of the last input it took. This program changes no text, so its answer ends
      // each prediction. It leaves edits unanswered: the next key is then measured on the edited text.
      const answer = typed => window.kind.accept({ dir: 'out', verb: 'f', body: { sf: 's1', s: ++frame, ops: [['set', 'main', { typed }]] } });
      window.kind?.dispose();
      window.kindEvents = [];
      if (height !== undefined) host.style.height = height + 'px';
      // Key bytes join the events as {k}, in the order they went, as the Tern recorder writes them.
      if (liveMemberBar) roles = { ...roles, 'collab.member-bar': memberBar };
      const css = programStyle ? (await import('/src/pages/program.css?inline')).default : undefined;
      window.kind = mountTsp(host, { dark, reader, imagePath, roles, fileView, rail, css, send: msg => {
        if (msg.verb === 'e' && !['ack', 'resize', 'visible', 'motion', 'theme'].includes(msg.body.ev)) window.kindEvents.push(msg.body);
        else if (msg.verb === 'k') window.kindEvents.push({ k: msg.body.data });
        if (msg.typed !== undefined && msg.body.ev !== 'edit') queueMicrotask(() => answer(msg.typed));
      } });
      for (const record of records) window.kind.accept(webReplayRoles(record));
      if (numbered) answer(0);
      await tick();
      // Entry fades (a field's note) end before a shot.
      if (settle) await new Promise(r => setTimeout(r, settle));
    };
    const root = () => host.querySelector('.tsp-surface').shadowRoot;
    const element = id => [...root().querySelectorAll('[data-id]')].find(el => el.dataset.id === id);
    // A gesture names a node id, a CSS selector (Tern's recordings name Tern's classes), or a point
    // in Tern's window, whose layer starts at 11,50.
    window.centerOf = target => {
      const point = target.match(/^(\\d+) (\\d+)$/);
      const layer = root().querySelector('.cb-layer').getBoundingClientRect();
      if (point) return { x: layer.x + Number(point[1]) - 11, y: layer.y + Number(point[2]) - 50 };
      const el = /^[.[]/.test(target) ? root().querySelector(webSelector(target)) : element(target);
      if (!el) throw new Error("No element " + target);
      // As Tern's harness does, a target out of its scroller's view (a tray card) comes into view first.
      el.scrollIntoView({ block: "nearest", inline: "nearest" });
      const rect = el.getBoundingClientRect();
      // A hidden element has its center at 0,0: the pointer would go to another element.
      if (!rect.width || !rect.height) throw new Error("Not drawn: " + target + " in a window of " + innerWidth + "x" + innerHeight);
      return { x: rect.x + rect.width / 2, y: rect.y + rect.height / 2 };
    };
    window.focusOn = id => element(id).focus();
  })()`);
  return gestures(evaluate, send);
}

// The bytes of keys read in one chunk or in several are the same input.
export const joinKeys = events => events.reduce((all, event) => {
  if (event.k !== undefined && all.at(-1)?.k !== undefined) all.at(-1).k += event.k;
  else all.push({ ...event });
  return all;
}, []);
export const fixtures = new URL("../fixtures/kinds/", import.meta.url);
export const readLines = path => readFileSync(path, "utf8").trim().split("\n");
export const readJsonl = path => readLines(path).map(JSON.parse);
export const readKind = kind => readJsonl(new URL(`${kind}.jsonl`, fixtures)).filter(record => record.dir === "out");

// Tests may inspect a Tern record before the browser maps its roles for replay.
const [ternRolePrefix] = readLines(new URL("../src/tsp/role-prefixes.txt", import.meta.url)).map(line => line.trim());
export const ternRole = name => ternRolePrefix + name;
