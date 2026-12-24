// AppKit applies the theme to this window, not to the whole app.
window.collabWindowTheme = true;
document.addEventListener("DOMContentLoaded", () => {
  const theme = window.collabTheme;
  if (!theme) return;
  /** @type {ThemeChoice | undefined} */
  let sent;
  const send = () => {
    const { choice } = theme.snapshot();
    if (choice === sent) return;
    sent = choice;
    window.__TAURI_INTERNALS__.invoke("macos_appearance", { dark: choice === "system" ? null : choice === "dark" }).catch(console.error);
  };
  theme.subscribe(send);
  send();
});
