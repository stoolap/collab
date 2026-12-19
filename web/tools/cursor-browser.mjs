import assert from "node:assert/strict";

export async function verifyCursors({ evaluate, send, capture, shots }) {
  const draw = (dark, ...roots) => evaluate(`window.drawKind(${JSON.stringify([
    { dir: "out", verb: "o", body: { id: "cursors", mode: "inline" } },
    { dir: "out", verb: "f", body: { sf: "cursors", s: 1, ops: roots.map(node => ["add", node.id, "cursors", null, node]) } },
  ])}, ${dark}, 0, { reader: true })`);
  const cursor = async (selector, expected, hit = selector) => {
    const { x, y } = await evaluate(`window.centerOf(${JSON.stringify(selector)})`);
    await send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
    const actual = await evaluate(`(() => {
      const el = document.querySelector('.tsp-surface').shadowRoot.elementFromPoint(${x}, ${y});
      return { hit: !!el?.closest(${JSON.stringify(hit)}), cursor: el && getComputedStyle(el).cursor };
    })()`);
    assert.deepEqual(actual, { hit: true, cursor: expected }, selector);
  };
  const message = "layer.inbox.posts.1";
  for (const dark of [false, true]) {
    await draw(dark, { id: "layer", k: "col", c: [{ id: "layer.inbox", k: "overlay",
      p: { head: "My messages", side: "right", role: "collab.inbox" }, c: [{ id: "layer.inbox.posts", k: "list",
        p: { selected: `${message}.off` }, c: [
          { id: message, k: "item", p: { label: "@ann", detail: "Please read the notes", value: "16:42" } },
          { id: `${message}.off`, k: "item", p: { label: "@bob", disabled: true } },
        ] }] }] });
    // The disabled list item already passes pointer events through to its list.
    await cursor(`[data-id="${message}.off"] .cb-item-label`, "default", ".cb-list-slot");
    for (const field of ["label", "detail", "value"]) await cursor(`[data-id="${message}"] .cb-item-${field}`, "pointer");
    if (shots) await capture(`messages-cursor-${dark ? "dark" : "light"}`);
  }
  await draw(false, { id: "layer", k: "col", c: [{ id: "pick", k: "picker",
    p: { title: "Choose a model", preview: "none", items: [
      { id: "one", label: "Available" }, { id: "two", label: "Unavailable", disabled: true },
    ] } }] });
  await cursor('.cb-picker-row[data-v="one"] .cb-picker-txt', "pointer");
  await cursor('.cb-picker-row[data-v="two"] .cb-picker-txt', "default");

  await draw(false, { id: "main", k: "col", c: [{ id: "usage", k: "list", c: [
    { id: "usage.model", k: "item", p: { label: "Usage", value: "100%" } },
  ] }] }, { id: "dock", k: "col", c: [
    { id: "dock.editor", k: "editor", p: { variant: "field", placeholder: "Write a message" } },
    { id: "dock.button", k: "button", p: { text: "Unavailable", disabled: true } },
    { id: "dock.viewing", k: "col", p: { role: "collab.view.editor" }, c: [
      { id: "dock.focus", k: "row", p: { role: "collab.view.composer.focus" }, c: [
        { id: "dock.focus.agent", k: "text", p: { role: "collab.view.composer.agent", text: "@ann" } },
        { id: "dock.focus.exit", k: "text", p: { role: "collab.view.composer.exit", text: "Back" } },
      ] },
    ] },
    { id: "dock.tray", k: "col", p: { role: "collab.view.tray" }, c: [
      { id: "dock.tray.ann", k: "col", p: { role: "collab.view.tray.card", ref: "@ann", item: "agent", status: "running" }, c: [
        { id: "dock.tray.ann.name", k: "text", p: { text: "@ann" } },
      ] },
    ] },
  ] });
  await cursor('[data-id="usage.model"] .cb-item-label', "default");
  await cursor('[data-id="dock.editor"]', "text");
  await cursor('[data-id="dock.button"]', "default");
  await cursor('[data-id="dock.tray.ann.name"]', "pointer");
  await cursor('.cb-tray-main', "pointer");
  await cursor('.cb-tray-tape', "pointer");
  console.log("Chromium: Messages, picker, member tray and disabled controls show the expected cursor at the pointer");
}
