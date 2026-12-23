// Windows draws the title bar. It follows the page's theme choice, and `null` gives it back to the system.
// theme-preference.js reads this mark: the page's color scheme query then reports the choice, not the system.
window.collabWindowTheme = true;
document.addEventListener("DOMContentLoaded", () => {
  const theme = window.collabTheme;
  if (!theme) return;
  const root = document.documentElement;
  const forced = window.matchMedia("(forced-colors: active)");
  /** @param {NativeCall<"windows_caption" | "plugin:window|set_theme">} call */
  const native = (...call) => window.__TAURI_INTERNALS__.invoke(...call).catch(console.error);
  /** @type {CanvasRenderingContext2D | null | undefined} */
  let pixel;
  /** @type {string | undefined} */
  let lastCaption;
  const caption = () => {
    if (root.dataset.windowBackdrop !== "windows") return;
    const { choice } = theme.snapshot();
    /** @type {[number, number, number] | null} */
    let rgb = null;
    if (!forced.matches) {
      if (!pixel) {
        const canvas = document.createElement("canvas");
        canvas.width = canvas.height = 1;
        pixel = canvas.getContext("2d");
        if (!pixel) return;
      }
      // The title bar and the tab row below it are one band.
      pixel.fillStyle = window.getComputedStyle(document.body).backgroundColor;
      pixel.fillRect(0, 0, 1, 1);
      rgb = /** @type {[number, number, number]} */ (Array.from(pixel.getImageData(0, 0, 1, 1).data.slice(0, 3)));
    }
    const key = `${choice}:${rgb}`;
    if (key === lastCaption) return;
    lastCaption = key;
    native("windows_caption", { rgb });
  };
  /** @type {ThemeChoice | undefined} */
  let sent;
  const send = () => {
    const { choice } = theme.snapshot();
    if (choice !== sent) {
      sent = choice;
      native("plugin:window|set_theme", { value: choice === "system" ? null : choice });
    }
    caption();
  };
  for (const query of [forced, window.matchMedia("(prefers-color-scheme: dark)")]) {
    query.addEventListener("change", caption);
  }
  new MutationObserver(caption).observe(root, { attributes: true, attributeFilter: ["data-window-backdrop"] });
  theme.subscribe(send);
  send();
});
