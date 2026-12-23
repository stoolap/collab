allowNativeMenus => {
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
  document.body.append(panel);
  const selection = window.getSelection();
  try {
    const click = (id, select, prevented, inside = true) => {
      const target = panel.querySelector(`#${id}`);
      selection.removeAllRanges();
      if (select) selection.selectAllChildren(panel.querySelector(`#${select}`));
      const box = select && inside ? selection.getRangeAt(0).getClientRects()[0] : target.getBoundingClientRect();
      const event = new MouseEvent("contextmenu", {
        bubbles: true, cancelable: true, composed: true, button: 2,
        clientX: inside ? (box.left + box.right) / 2 : box.right - 1,
        clientY: (box.top + box.bottom) / 2,
      });
      target.dispatchEvent(event);
      if (event.defaultPrevented !== prevented) throw Error(`Wrong context menu decision for ${id}`);
    };
    click("blank", null, true);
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
    return "ok";
  } finally {
    selection.removeAllRanges();
    panel.remove();
  }
}
