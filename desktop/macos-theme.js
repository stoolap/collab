(() => {
  // AppKit applies the theme to this window, not to the whole app.
  window.collabWindowTheme = true;
  const native = (command, args) => window.__TAURI_INTERNALS__.invoke(command, args).catch(console.error);
  window.collabMacRail = expanded => native("macos_rail", {
    expanded,
    animate: !window.matchMedia("(prefers-reduced-motion: reduce)").matches,
  });
  document.addEventListener("DOMContentLoaded", () => {
    const theme = window.collabTheme;
    if (!theme) return;
    let sent;
    const send = () => {
      const { choice } = theme.snapshot();
      if (choice === sent) return;
      sent = choice;
      native("macos_appearance", { dark: choice === "system" ? null : choice === "dark" });
    };
    theme.subscribe(send);
    send();
  });
})();
