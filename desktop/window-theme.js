// Windows draws the window's frame and its menu. They follow the page's theme choice, and `null` gives them back to the system.
// theme-preference.js reads this mark: the page's color scheme query then reports the choice, not the system.
window.collabWindowTheme = true;
// window-buttons.js reads this one. The row draws the window's buttons only on Windows.
window.collabWindowButtons = true;
document.addEventListener("DOMContentLoaded", () => {
  const theme = window.collabTheme;
  if (!theme) return;
  /** @type {ThemeChoice | undefined} */
  let sent;
  const send = () => {
    const { choice } = theme.snapshot();
    if (choice === sent) return;
    sent = choice;
    window.__TAURI_INTERNALS__.invoke("plugin:window|set_theme", { value: choice === "system" ? null : choice }).catch(console.error);
  };
  theme.subscribe(send);
  send();
});
