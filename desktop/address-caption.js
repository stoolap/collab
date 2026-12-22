// Installed only in Mac address and SSH windows. These navigations always fail.
(() => {
  if (window.top !== window) return;
  let second;
  let sending = false;
  const send = kind => {
    sending = true;
    try { window.location.href = `collab-caption://${kind}/`; }
    finally { sending = false; }
  };
  window.addEventListener("beforeunload", event => {
    if (sending) event.stopImmediatePropagation();
  });

  const region = event => {
    const root = document.documentElement;
    if (!event.isTrusted || event.button !== 0 || root?.dataset.windowControls !== "left") return false;
    const target = event.composedPath()[0];
    if (target?.getAttribute?.("data-tauri-drag-region") === "") return true;
    // While pairing or retrying, there may be no active member bar. The
    // reconnect dialog's backdrop receives the hit instead of the inert bar.
    const reconnect = document.getElementById("reconnect");
    const backdrop = target === reconnect && reconnect?.open;
    const pairing = !root.hasAttribute("data-live-connected") && (target === root || target === document.body || target?.id === "connection");
    if (!backdrop && !pairing) return false;
    const style = getComputedStyle(root);
    return event.clientX >= parseFloat(style.getPropertyValue("--cb-window-controls-inset"))
      && event.clientY < parseFloat(style.getPropertyValue("--cb-window-caption-height"));
  };

  window.addEventListener("mousedown", event => {
    second = undefined;
    if (!region(event)) return;
    if (event.detail === 2) {
      second = [event.clientX, event.clientY];
    } else if (event.detail === 1) {
      event.preventDefault();
      event.stopImmediatePropagation();
      send("drag");
    }
  }, true);
  window.addEventListener("mouseup", event => {
    const down = second;
    second = undefined;
    if (event.detail === 2 && down?.[0] === event.clientX && down[1] === event.clientY && region(event)) {
      event.stopImmediatePropagation();
      send("zoom");
    }
  }, true);
})();
