// A classic head script sets the theme before the connection screen can paint.
(() => {
  "use strict";
  const key = "collab-web.1 theme";
  const readChoice = value => value === "light" || value === "dark" ? value : "system";
  const system = window.matchMedia("(prefers-color-scheme: dark)");
  const colors = document.querySelectorAll('meta[name="theme-color"][data-light][data-dark]');
  const listeners = new Set();
  let storage, choice = "system", current, first;
  try {
    storage = window.localStorage;
    choice = readChoice(storage.getItem(key));
  } catch { /* Keep the choice in this tab if storage is unavailable. */ }

  function update() {
    const dark = choice === "system" ? system.matches : choice === "dark";
    // The Windows desktop window takes the choice (window-theme.js), and then this query reports that
    // choice. Keep the order the system gave there, or the button would skip a theme.
    if (choice === "system" || !first || !window.collabWindowTheme) first = system.matches ? "light" : "dark";
    const next = choice === "system" ? first : choice !== first ? "system" : first === "light" ? "dark" : "light";
    if (current?.choice === choice && current.dark === dark && current.next === next) return;
    if (current?.dark !== dark) {
      const color = dark ? "dark" : "light";
      document.documentElement.dataset.liveTheme = color;
      for (const tag of colors) tag.content = tag.dataset[color];
    }
    current = { choice, dark, next };
    for (const changed of listeners) changed();
  }

  window.collabTheme = {
    snapshot: () => current,
    subscribe(changed) {
      listeners.add(changed);
      return () => { listeners.delete(changed); };
    },
    advance() {
      choice = current.next;
      try { storage?.setItem(key, choice); } catch { /* The choice still applies in this tab. */ }
      update();
    },
  };
  system.addEventListener("change", update);
  window.addEventListener("storage", event => {
    if (event.storageArea !== storage || (event.key !== key && event.key !== null)) return;
    choice = readChoice(event.key === null ? null : event.newValue);
    update();
  });
  update();
})();
