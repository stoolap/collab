// The ready colour schemes of the terminal, from https://github.com/mbadolato/iTerm2-Color-Schemes.
// Their authors and licences are in web/tools/console-schemes-licenses.txt: a new scheme needs its own there.

/** What each colour of a row below is, as console.css names it. The last 16 are the colours that programs use. */
const PARTS = ["background", "foreground", "cursor", "cursor-text", "selection", "selection-text", ...Array.from({ length: 16 }, (_, index) => String(index))];

/** @type {Record<string, string>} */
const ROWS = {
  "Catppuccin Latte": "eff1f5 4c4f69 dc8a78 eff1f5 dc8a78 eff1f5 bcc0cc d20f39 40a02b df8e1d 1e66f5 ea76cb 179299 5c5f77 acb0be e7103f 46b02f e49931 3878f6 ef95d7 19a1a8 6c6f85",
  "Catppuccin Mocha": "1e1e2e cdd6f4 f5e0dc 1e1e2e f5e0dc 1e1e2e 45475a f38ba8 a6e3a1 f9e2af 89b4fa f5c2e7 94e2d5 bac2de 585b70 f7aec2 c2ecbf fcd682 aeccfc f398da b1eae1 a6adc8",
  "Dracula": "282a36 f8f8f2 f8f8f2 282a36 44475a ffffff 21222c ff5555 50fa7b f1fa8c bd93f9 ff79c6 8be9fd f8f8f2 6272a4 ff6e6e 69ff94 ffffa5 d6acff ff92df a4ffff ffffff",
  "Nord": "2e3440 d8dee9 eceff4 282828 eceff4 4c566a 3b4252 bf616a a3be8c ebcb8b 81a1c1 b48ead 88c0d0 e5e9f0 596377 bf616a a3be8c ebcb8b 81a1c1 b48ead 8fbcbb eceff4",
  "One Half Dark": "282c34 dcdfe4 a3b3cc e9ecf1 474e5d dcdfe4 282c34 e06c75 98c379 e5c07b 61afef c678dd 56b6c2 dcdfe4 5d677a e06c75 98c379 e5c07b 61afef c678dd 56b6c2 dcdfe4",
  "One Half Light": "fafafa 383a42 a5b4e5 383a42 bfceff 383a42 383a42 e45649 50a14f c18401 0184bc a626a4 0997b3 bababa 4f525e e06c75 98c379 d8b36e 61afef c678dd 56b6c2 ffffff",
  "Rosé Pine": "191724 e0def4 e0def4 191724 403d52 e0def4 26233a eb6f92 31748f f6c177 9ccfd8 c4a7e7 ebbcba e0def4 6e6a86 eb6f92 31748f f6c177 9ccfd8 c4a7e7 ebbcba e0def4",
  "Rosé Pine Dawn": "faf4ed 575279 575279 faf4ed dfdad9 575279 f2e9e1 b4637a 286983 ea9d34 56949f 907aa9 d7827e 575279 9893a5 b4637a 286983 ea9d34 56949f 907aa9 d7827e 575279",
  "Solarized Dark": "002b36 839496 839496 073642 073642 93a1a1 073642 dc322f 859900 b58900 268bd2 d33682 2aa198 eee8d5 335e69 cb4b16 586e75 657b83 839496 6c71c4 93a1a1 fdf6e3",
  "Solarized Light": "fdf6e3 657b83 657b83 eee8d5 eee8d5 586e75 073642 dc322f 859900 b58900 268bd2 d33682 2aa198 bbb5a2 002b36 cb4b16 586e75 657b83 839496 6c71c4 93a1a1 fdf6e3",
};

/** The app's own colours (console.css), which follow its theme. */
export const COLLAB = "Collab";
/** The same colours, but always those of one theme. @type {Record<string, "light" | "dark">} */
const FIXED = { "Collab Light": "light", "Collab Dark": "dark" };
/** The app's own schemes, then the ready ones. */
export const OWN = [COLLAB, ...Object.keys(FIXED)];
export const NAMES = [...OWN, ...Object.keys(ROWS)];

/** The names of the ready schemes by their background, each group in the order of the alphabet. */
export function groups() {
  /** @type {{ Dark: string[], Light: string[] }} */
  const found = { Dark: [], Light: [] };
  for (const name of Object.keys(ROWS).sort((a, b) => a.localeCompare(b, "en"))) found[textOn(ROWS[name].slice(0, 6)) === "black" ? "Light" : "Dark"].push(name);
  return found;
}

/** What reads better on `color`: black, if its relative luminance (WCAG 2) is over 0.179. @param {string} color Six digits, as in a row. */
export function textOn(color) {
  const [red, green, blue] = [0, 2, 4].map(at => {
    const part = parseInt(color.slice(at, at + 2), 16) / 255;
    return part <= 0.04045 ? part / 12.92 : ((part + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * red + 0.7152 * green + 0.0722 * blue > 0.179 ? "black" : "white";
}

/** Give `screen` the colours of the scheme `name`. A name that is not in `NAMES` is `Collab`.
 * @param {HTMLElement} screen @param {string} name
 */
export function paint(screen, name) {
  for (const part of [...PARTS, "hit-now-text"]) screen.style.removeProperty(`--console-${part}`);
  const colors = Object.hasOwn(ROWS, name) ? ROWS[name].split(" ").map(color => `#${color}`) : Object.hasOwn(FIXED, name) ? own(screen, FIXED[name]) : [];
  colors.forEach((color, index) => screen.style.setProperty(`--console-${PARTS[index]}`, color));
  // On the yellow of a ready scheme, black or white reads better than the scheme's own background and text.
  if (Object.hasOwn(ROWS, name)) screen.style.setProperty("--console-hit-now-text", textOn(colors[PARTS.indexOf("3")].slice(1)));
}

/** The app's colours in `theme`. The styles find them for the whole page only, so it has that theme until they are read: nothing is drawn between.
 * @param {HTMLElement} screen @param {"light" | "dark"} theme
 */
function own(screen, theme) {
  const page = document.documentElement.dataset, now = page.liveTheme, probe = document.createElement("i");
  screen.append(probe);
  page.liveTheme = theme;
  const colors = PARTS.map(part => {
    probe.style.color = `var(--console-${part})`;
    return getComputedStyle(probe).color;
  });
  page.liveTheme = now;
  probe.remove();
  return colors;
}
