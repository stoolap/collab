// Windows draws the title bar. It follows the page's theme choice, and `null` gives it back to the system.
// theme-preference.js reads this mark: the page's color scheme query then reports the choice, not the system.
window.collabWindowTheme = true;
document.addEventListener("DOMContentLoaded", () => {
  const theme = window.collabTheme;
  if (!theme) return;
  const root = document.documentElement;
  const forced = window.matchMedia("(forced-colors: active)");
  const native = (command, args) => window.__TAURI_INTERNALS__.invoke(command, args).catch(console.error);
  let pixel, lastCaption;
  const caption = () => {
    if (root.dataset.windowBackdrop !== "windows") return;
    const { choice, dark } = theme.snapshot();
    let rgb = null;
    if (!forced.matches) {
      const style = window.getComputedStyle(root);
      const base = style.getPropertyValue(dark ? "--theme-mica-base-dark" : "--theme-mica-base-light");
      if (!base) return;
      if (!pixel) {
        const canvas = document.createElement("canvas");
        canvas.width = canvas.height = 1;
        pixel = canvas.getContext("2d");
        if (!pixel) return;
      }
      pixel.fillStyle = base;
      pixel.fillRect(0, 0, 1, 1);
      pixel.fillStyle = style.backgroundColor;
      pixel.fillRect(0, 0, 1, 1);
      rgb = Array.from(pixel.getImageData(0, 0, 1, 1).data.slice(0, 3));
    }
    const key = `${choice}:${rgb}`;
    if (key === lastCaption) return;
    lastCaption = key;
    native("windows_caption", { rgb });
  };
  let sent;
  const send = () => {
    const { choice } = theme.snapshot();
    if (choice !== sent) {
      sent = choice;
      native("plugin:window|set_theme", { value: choice === "system" ? null : choice });
    }
    caption();
  };
  for (const query of [forced, window.matchMedia("(prefers-reduced-transparency: reduce)"), window.matchMedia("(prefers-color-scheme: dark)")]) {
    query.addEventListener("change", caption);
  }
  new MutationObserver(caption).observe(root, { attributes: true, attributeFilter: ["data-window-backdrop"] });
  theme.subscribe(send);
  send();
});
