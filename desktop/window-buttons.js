// Minimize, Maximize and Close at the right end of the row. Only the Windows window has them: window-theme.js runs only there and sets this mark.
if (window.collabWindowButtons) {
  const { invoke } = window.__TAURI_INTERNALS__;
  const root = document.documentElement;
  const maximize = /** @type {HTMLElement} */ (document.getElementById("maximize"));
  root.dataset.windowControls = "right";
  /** @type {HTMLElement} */ (document.getElementById("window-buttons")).hidden = false;
  /** @param {HTMLElement | null} element @param {NativeArgs["window_button"]["button"]} button */
  const onClick = (element, button) => {
    // The keyboard stays in the project's page.
    element?.addEventListener("mousedown", event => event.preventDefault());
    element?.addEventListener("click", () => { invoke("window_button", { button }).catch(console.error); });
  };
  onClick(document.getElementById("minimize"), "minimize");
  onClick(maximize, "maximize");
  onClick(document.getElementById("close-window"), "close");

  // A press can move the window away from the pointer. WebView2 then keeps `:hover` until the pointer comes back, so the
  // color follows this mark.
  /** @type {Element | null | undefined} */
  let hovered;
  /** @param {Element | null} [button] */
  const hover = button => {
    if (button === hovered) return;
    hovered?.removeAttribute("data-hover");
    hovered = button;
    if (!button) return;
    button.toggleAttribute("data-hover", true);
    invoke("window_hover").catch(console.error);
  };
  // The page gets a move also when only the window moved. The place on the screen tells whether the pointer did.
  let x = NaN, y = NaN;
  window.addEventListener("pointermove", event => {
    if (event.screenX === x && event.screenY === y) return;
    x = event.screenX;
    y = event.screenY;
    hover(event.target instanceof Element ? event.target.closest("#window-buttons > button") : null);
  }, true);
  root.addEventListener("pointerleave", () => hover());

  // src/tabs/buttons.rs calls this when one of the two changes, and when the window moves under the pointer.
  window.collabWindow = (maximized, active) => {
    hover();
    root.toggleAttribute("data-inactive", !active);
    maximize.toggleAttribute("data-restore", maximized);
    maximize.title = maximize.ariaLabel = maximized ? "Restore" : "Maximize";
  };
}
