allowNativeMenus => {
  const selection = window.getSelection();
  const composed = Object.getOwnPropertyDescriptor(Selection.prototype, "getComposedRanges");
  const check = parent => {
    const panel = document.createElement("section");
    panel.style = "position:fixed;z-index:99999;top:90px;left:60px";
    panel.innerHTML = `
      <p id="blank">Blank area</p>
      <p><span id="selected">Ordinary selected text</span></p>
      <p><a id="link" href="#link">A link</a></p>
      <p id="picture">Image <img id="image" alt="image" width="40" height="20"></p>
      <p><input id="field" value="Editable text"><textarea id="textarea">Editable text</textarea></p>
      <p contenteditable><span id="editable">Editable span</span></p>
      <p id="composer" role="textbox">Drawn composer</p>
      <div id="card" data-role="collab.view.tray.card">Tray task card</div>`;
    parent.append(panel);
    const click = (id, select, prevented, inside = true) => {
      const target = panel.querySelector(`#${id}`);
      selection.removeAllRanges();
      const range = document.createRange();
      if (select) {
        range.selectNodeContents(panel.querySelector(`#${select}`));
        selection.setBaseAndExtent(range.startContainer, range.startOffset, range.endContainer, range.endOffset);
        if (!selection.toString()) throw Error(`Nothing is selected for ${id}`);
      }
      const box = select && inside ? range.getClientRects()[0] : target.getBoundingClientRect();
      const event = new MouseEvent("contextmenu", {
        bubbles: true, cancelable: true, composed: true, button: 2,
        clientX: inside ? (box.left + box.right) / 2 : box.right - 1,
        clientY: (box.top + box.bottom) / 2,
      });
      target.dispatchEvent(event);
      if (event.defaultPrevented !== prevented) throw Error(`Wrong context menu decision for ${id} in ${parent.nodeName}`);
    };
    click("blank", null, true);
    click("selected", null, true);
    click("selected", "selected", !allowNativeMenus);
    click("blank", "selected", true, false);
    click("link", null, true);
    click("link", "link", true);
    click("image", null, true);
    click("image", "picture", true);
    click("composer", null, true);
    for (const id of ["field", "textarea", "editable"]) click(id, null, !allowNativeMenus);
    let sawCard = false;
    panel.addEventListener("contextmenu", event => {
      sawCard = event.target.id === "card" && event.defaultPrevented;
    });
    click("card", null, true);
    if (!sawCard) throw Error("The task card did not receive the contextmenu event");
    return click;
  };
  const host = document.createElement("div");
  try {
    check(document.body);
    // The project page draws its messages in a shadow root.
    document.body.append(host);
    const click = check(host.attachShadow({ mode: "open" }));
    if (composed) {
      const engine = value => Object.defineProperty(Selection.prototype, "getComposedRanges", { ...composed, value });
      // Older WebKit takes ShadowRoot arguments instead of an options object.
      engine(function (...roots) {
        if (!roots.every(root => root instanceof ShadowRoot)) throw new TypeError("Expected ShadowRoot arguments");
        return composed.value.call(this, { shadowRoots: roots });
      });
      click("selected", "selected", !allowNativeMenus);
      click("blank", "selected", true, false);
      // Without the function the selection is not known, and no menu opens.
      engine(undefined);
      click("selected", "selected", true);
    }
    return "ok";
  } finally {
    if (composed) Object.defineProperty(Selection.prototype, "getComposedRanges", composed);
    selection.removeAllRanges();
    host.remove();
    document.body.querySelector(":scope > section:has(#selected)")?.remove();
  }
}
