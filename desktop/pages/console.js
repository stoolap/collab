// A terminal tab. xterm.js draws, and the shell runs in the app (src/console.rs). Nothing here keeps or logs what it shows.
import { FitAddon, SearchAddon, Terminal, Unicode11Addon, WebLinksAddon, WebglAddon } from "/console-xterm.js";
import { paint } from "./console-schemes.js";
import { showColors, showFonts, showSettings } from "./console-settings.js";

const { invoke, transformCallback, unregisterCallback } = window.__TAURI_INTERNALS__;
const screen = /** @type {HTMLElement} */ (document.getElementById("console-screen"));
const ended = /** @type {HTMLElement} */ (document.getElementById("console-ended"));
const reason = /** @type {HTMLElement} */ (document.getElementById("console-reason"));
const restart = /** @type {HTMLButtonElement} */ (document.getElementById("console-restart"));
const find = /** @type {HTMLElement} */ (document.getElementById("console-find"));
const query = /** @type {HTMLInputElement} */ (document.getElementById("console-query"));
const count = /** @type {HTMLOutputElement} */ (document.getElementById("console-count"));
const panel = /** @type {HTMLElement} */ (document.getElementById("console-settings"));
const mac = navigator.platform.startsWith("Mac"), windowsBuild = window.collabWindowsBuild;
const encoder = new TextEncoder();
/** The most typed bytes in one call. src/console/session.rs takes at least this much. */
const PIECE = 64 * 1024;
/** The wait before the shell gets the same bytes again, in ms, and the shortest time between two titles. */
const AGAIN = 20, TITLE = 100;
const COLORS = ["black", "red", "green", "yellow", "blue", "magenta", "cyan", "white",
  "brightBlack", "brightRed", "brightGreen", "brightYellow", "brightBlue", "brightMagenta", "brightCyan", "brightWhite"];

const NONE = "#00000000";
/** The colours of what `Find` found: every hit, and the current one with its text. */
let hit = { all: NONE, now: NONE, text: NONE };

/** The scheme on the screen as plain colours: the terminal does not read `color-mix` or `light-dark`. */
function theme() {
  paint(screen, settings.scheme);
  const probe = document.createElement("i"), canvas = document.createElement("canvas");
  canvas.width = canvas.height = 1;
  const pixel = /** @type {CanvasRenderingContext2D} */ (canvas.getContext("2d", { willReadFrequently: true }));
  screen.append(probe);
  /** @param {string} name */
  const color = name => {
    probe.style.color = `var(--console-${name})`;
    pixel.clearRect(0, 0, 1, 1);
    pixel.fillStyle = getComputedStyle(probe).color;
    pixel.fillRect(0, 0, 1, 1);
    return `#${[...pixel.getImageData(0, 0, 1, 1).data].map(part => part.toString(16).padStart(2, "0")).join("")}`;
  };
  const programs = COLORS.map((_, index) => color(String(index)));
  const held = color("scroll-held"), selected = color("selection-text");
  /** @type {Record<string, string | undefined>} */
  const colors = {
    ...Object.fromEntries(COLORS.map((name, index) => [name, programs[index]])),
    background: color("background"), foreground: color("foreground"), cursor: color("cursor"), cursorAccent: color("cursor-text"),
    selectionBackground: color("selection"), selectionForeground: selected === NONE ? undefined : selected,
    scrollbarSliderBackground: color("scroll"), scrollbarSliderHoverBackground: held, scrollbarSliderActiveBackground: held,
    overviewRulerBorder: NONE,
  };
  hit = { all: color("hit"), now: color("hit-now"), text: color("hit-now-text") };
  probe.remove();
  showColors(programs);
  return colors;
}

/** Only a click with the key opens a link, and the app opens only a web address, in the person's browser.
 * @param {MouseEvent} event @param {string} url
 */
function openLink(event, url) {
  if (mac ? event.metaKey : event.ctrlKey) invoke("console_link", { url }).catch(console.error);
}

/** The families of this computer. @type {string[]} */
let fonts = [];
/** The last family that this computer did not have. @type {string | null} */
let missing = null;

async function readFonts() {
  fonts = await invoke("console_fonts").catch(error => { console.error(error); return fonts; });
  showFonts(fonts);
}

/** Only a name of the app's list goes into the style of the page. @param {string | null} name */
async function findFont(name) {
  if (!name || name === missing || fonts.includes(name)) return;
  await readFonts();
  missing = fonts.includes(name) ? null : name;
}

/** The last pair of weights for the active font. @type {{ family: string, normal: number, bold: number } | undefined} */
let weights;

/** Some fonts draw adjacent CSS weights with the same face. Keep the normal weight in that case.
 * @param {string} family @param {number} normal
 */
function boldWeight(family, normal) {
  if (weights?.family === family && weights.normal === normal) return weights.bold;
  let bold = normal + 100;
  if (bold !== 700) {
    const canvas = document.createElement("canvas");
    canvas.width = 96;
    canvas.height = 48;
    const pen = /** @type {CanvasRenderingContext2D} */ (canvas.getContext("2d", { willReadFrequently: true }));
    const pixels = (/** @type {number} */ weight) => {
      pen.clearRect(0, 0, canvas.width, canvas.height);
      pen.font = `${weight} 32px ${family}`;
      pen.fillText("Wg08", 0, 34);
      return pen.getImageData(0, 0, canvas.width, canvas.height).data;
    };
    const plain = pixels(normal);
    if (pixels(bold).every((part, index) => part === plain[index])) bold = 700;
  }
  weights = { family, normal, bold };
  return bold;
}

/** The options of the terminal that the person sets. */
function look() {
  const { font, font_weight, size, line_height } = settings, own = getComputedStyle(document.body).getPropertyValue("--theme-mono");
  // A family with a sign that the terminal's font does not have gets it from the app's own fonts.
  const family = font && fonts.includes(font) ? `"${font.replace(/["\\]/g, "\\$&")}", ${own}` : own;
  // xterm.js multiplies the height of the font's own line, and not its size as CSS does.
  const pen = /** @type {CanvasRenderingContext2D} */ (document.createElement("canvas").getContext("2d"));
  pen.font = `${font_weight} ${size}px ${family}`;
  const { fontBoundingBoxAscent, fontBoundingBoxDescent } = pen.measureText("W");
  return {
    cursorBlink: settings.blink,
    // The panel takes the keys, and the person looks at the cursor behind it.
    cursorInactiveStyle: panel.hidden ? "outline" : settings.cursor,
    cursorStyle: settings.cursor,
    fontFamily: family,
    fontSize: size,
    fontWeight: font_weight,
    fontWeightBold: boldWeight(family, font_weight),
    lineHeight: Math.max(1, size * line_height / (fontBoundingBoxAscent + fontBoundingBoxDescent) || 1),
    scrollback: settings.scrollback,
    theme: theme(),
  };
}

/** A change that comes while the page asks for the settings. @type {ConsoleSettings | undefined} */
let changed;
let change = (/** @type {ConsoleSettings} */ next) => { changed = next; };
addEventListener("collab-console-settings", event => change(/** @type {CustomEvent<ConsoleSettings>} */ (event).detail));
let settings = await invoke("console_settings");
await findFont((changed ?? settings).font);
settings = changed ?? settings;

const term = new Terminal({
  ...look(),
  allowProposedApi: true, // for the widths of Unicode 11
  drawBoldTextInBrightColors: false,
  linkHandler: { activate: openLink },
  logLevel: "off",
  macOptionClickForcesSelection: true, // in a program that takes the mouse; elsewhere the key is Shift
  overviewRuler: { width: 10 },
  // The console of Windows wraps its lines itself after a new size, each version in its way.
  ...windowsBuild !== undefined && { windowsPty: { backend: "conpty", buildNumber: windowsBuild } },
});
const fit = new FitAddon();
term.loadAddon(fit);
term.loadAddon(new Unicode11Addon());
term.unicode.activeVersion = "11";
term.loadAddon(new WebLinksAddon(openLink));
term.open(screen);
drawWithGpu();
window.collabTheme?.subscribe(() => {
  term.options.theme = theme();
  if (!find.hidden) refind();
});
change = async next => {
  settings = next;
  await findFont(next.font);
  if (settings !== next) return;
  Object.assign(term.options, look());
  refit();
  showSettings(settings);
  if (!find.hidden) refind();
};
showSettings(settings);

/** Without WebGL, or after its context is lost, the terminal draws with its own elements. */
function drawWithGpu() {
  const gpu = new WebglAddon();
  gpu.onContextLoss(() => gpu.dispose());
  try {
    term.loadAddon(gpu);
  } catch {
    gpu.dispose();
  }
}

function markScroll() { screen.toggleAttribute("data-scrolls", term.buffer.active.baseY > 0); }
term.onWriteParsed(markScroll);
term.onResize(markScroll);

/** The number of the session that this page shows, and of its last start. A late answer of an older one does nothing. */
let id = 0, start = 0;
/** The shell ended, and the page shows how. */
let over = false;

/** The app ends each channel, also that of a session that did not start.
 * @template T @param {(message: T) => void} take
 */
function channel(take) {
  let taken = 0, count = Infinity;
  const callback = transformCallback(/** @param {ChannelMessage<T>} payload */ ({ message, end, index }) => {
    // The end tells the number of messages, and can come before the last of them.
    if (end) count = index;
    else taken++;
    if (taken === count) unregisterCallback(callback);
    if (!end) take(/** @type {T} */ (message));
  });
  return `__CHANNEL__:${callback}`;
}

async function open() {
  const mine = ++start;
  id = 0;
  over = false;
  typed = [];
  clearTimeout(titling);
  title = undefined;
  ended.hidden = true;
  fit.fit();
  /** The app sends a block for each call, so a page that is slow holds the shell back. */
  const next = () => { if (start === mine) invoke("console_next", { id }).catch(console.error); };
  try {
    const opened = await invoke("console_open", {
      rows: term.rows, cols: term.cols,
      output: channel(/** @param {ArrayBuffer} bytes */ bytes => { if (start === mine) term.write(new Uint8Array(bytes), next); }),
      ended: channel(/** @param {ConsoleEnd} end */ end => { if (start === mine) show(end); }),
    });
    if (start !== mine) return;
    id = opened;
    // The window can have changed since.
    resize();
    next();
    send();
  } catch (error) {
    if (start === mine) show({ error: String(error) });
  }
}

/** @param {ConsoleEnd} end */
function show(end) {
  over = true;
  reason.textContent = "error" in end ? `Could not start the shell: ${end.error}`
    : "signal" in end ? `The shell was ended by signal ${end.signal}.` : `The shell ended with exit code ${end.code}.`;
  ended.hidden = false;
  term.write("\x1b[?25l"); // Nothing is behind the cursor any more.
  // The bar takes its height from the terminal, so the last lines stay above it.
  fit.fit();
  term.scrollToBottom();
}

function again() {
  // The last program can have left its modes and its own screen.
  term.reset();
  open();
  term.focus();
}
restart.addEventListener("click", again);
document.getElementById("console-close")?.addEventListener("click", () => { invoke("console_close").catch(console.error); });

/** What the shell did not take yet, in order. @type {Uint8Array[]} */
let typed = [];
let sending = false;

/** @param {Uint8Array} bytes */
function type(bytes) {
  for (let at = 0; at < bytes.length; at += PIECE) typed.push(bytes.subarray(at, at + PIECE));
  send();
}

/** One call at a time: two at once could change places. */
async function send() {
  if (sending || !id) return;
  sending = true;
  const mine = start;
  while (typed.length && start === mine) {
    let count = 1, length = typed[0].length;
    while (count < typed.length && length + typed[count].length <= PIECE) length += typed[count++].length;
    const piece = new Uint8Array(length);
    let at = 0;
    for (const bytes of typed.slice(0, count)) { piece.set(bytes, at); at += bytes.length; }
    try {
      const taken = await invoke("console_input", piece, { headers: { "collab-console": String(id) } });
      if (start !== mine) break;
      if (taken) typed.splice(0, count);
      else await new Promise(done => setTimeout(done, AGAIN));
    } catch {
      // The session closed, and `ended` tells how.
      if (start === mine) typed = [];
    }
  }
  sending = false;
  if (start !== mine) send();
}

term.onData(data => {
  if (!over) type(encoder.encode(data));
  else if (data === "\r") again();
});
// Mouse reports of old programs are bytes, not text.
term.onBinary(data => { if (!over) type(Uint8Array.from(data, char => char.charCodeAt(0))); });

function resize() {
  if (id && !over) invoke("console_resize", { id, rows: term.rows, cols: term.cols }).catch(console.error);
}
term.onResize(resize);
/** A page that is not drawn has no size. It gets one, and this call, when it is. */
function refit() { if (screen.clientWidth && screen.clientHeight) fit.fit(); }
let fitting = 0;
new ResizeObserver(() => {
  cancelAnimationFrame(fitting);
  fitting = requestAnimationFrame(refit);
}).observe(screen);

/** The title that waits for its time. @type {string | undefined} */
let title;
let titling = 0;
term.onTitleChange(text => {
  // A program can send titles without end. Only the last one of each while goes to the row.
  if (title === undefined) titling = setTimeout(() => {
    const last = title ?? "";
    title = undefined;
    if (id && !over) invoke("console_title", { id, title: last }).catch(console.error);
  }, TITLE);
  title = text.slice(0, 1000);
});

// On macOS the Edit menu has ⌘C and ⌘V. On Linux `Ctrl+C` belongs to the shell, so both keys take Shift too.
// On Windows they work without it as well, and `Ctrl+C` belongs to the shell only when nothing is selected.
term.attachCustomKeyEventHandler(event => {
  const key = event.key.toLowerCase(), plain = !event.shiftKey;
  if (mac || !event.ctrlKey || event.altKey || event.metaKey || (key !== "c" && key !== "v")) return true;
  if (plain && (windowsBuild === undefined || key === "c" && !term.hasSelection())) return true;
  if (key === "c" && event.type === "keydown") {
    event.preventDefault();
    if (term.hasSelection()) document.execCommand("copy");
    // The same key again interrupts the command.
    if (plain) term.clearSelection();
  }
  // The browser pastes for the other key itself.
  return false;
});

/** The main button went down in the terminal, and not on its scrollbar, so its release ends a selection of the person. */
let selecting = false;
document.addEventListener("mousedown", event => {
  const { button, target } = event;
  selecting = button === 0 && target instanceof Element && screen.contains(target) && !target.closest(".scrollbar");
}, { capture: true });
// On the window, so that xterm.js ended the selection first. The browser lets a page copy only while it handles the person's own event.
addEventListener("mouseup", event => {
  if (!selecting || event.button !== 0) return;
  selecting = false;
  // Empty rows must not take the place of what the clipboard has.
  if (settings.copy_on_select && term.getSelection().trim()) document.execCommand("copy");
});

/** The most hits that the terminal tints and counts. */
const HITS = 1000;
let finder = newFinder();
/** The parts of the current hit: one for each row. @type {{ dispose(): void }[]} */
let filled = [];

function newFinder() {
  const addon = new SearchAddon({ highlightLimit: HITS });
  term.loadAddon(addon);
  addon.onDidChangeResults(showHits);
  return addon;
}

/** @param {{ resultIndex: number, resultCount: number }} results */
function showHits({ resultIndex, resultCount }) {
  const all = resultCount < HITS ? String(resultCount) : `${HITS}+`;
  count.textContent = !resultCount ? "No results" : resultIndex < 0 ? all : `${resultIndex + 1} of ${all}`;
  unfill();
  // The search selects the current hit. The fill covers the selection, and it changes the colour of the text too.
  const at = resultCount ? term.getSelectionPosition() : undefined;
  if (!at) return;
  const { baseY, cursorY } = term.buffer.active;
  for (let y = at.start.y; y <= at.end.y; y++) {
    const x = y === at.start.y ? at.start.x : 0, width = (y === at.end.y ? at.end.x : term.cols) - x;
    if (width <= 0) continue;
    const marker = term.registerMarker(y - baseY - cursorY);
    const part = term.registerDecoration({ marker, x, width, layer: "top", backgroundColor: hit.now, foregroundColor: hit.text });
    // The marker goes last: xterm.js finds a decoration by the line of its marker.
    filled.push(...part ? [part] : [], marker);
  }
}

function unfill() {
  for (const part of filled) part.dispose();
  filled = [];
}

/** While the person types, the current hit stays the last one that still fits: the newest output comes first.
 * @param {"next" | "previous" | "typed"} step
 */
function search(step) {
  if (!query.value) {
    finder.clearDecorations();
    unfill();
    term.clearSelection();
    count.textContent = "";
    return;
  }
  const options = { incremental: step === "typed", decorations: { matchBackground: hit.all, matchOverviewRuler: NONE, activeMatchColorOverviewRuler: NONE } };
  if (step === "next") finder.findNext(query.value, options);
  else finder.findPrevious(query.value, options);
}

/** Tint the hits again: their colours or the output changed. */
function refind() {
  finder.clearDecorations();
  search("typed");
}

function openFind() {
  // The panel covers the same corner.
  hideSettings();
  if (find.hidden) {
    find.hidden = false;
    refind();
  }
  query.focus();
  query.select();
}

function closeFind() {
  find.hidden = true;
  finder.clearDecorations();
  unfill();
  term.focus();
}

query.addEventListener("input", () => search("typed"));
find.addEventListener("keydown", event => {
  if (event.isComposing) return;
  if (event.key === "Escape") closeFind();
  else if (event.key === "Enter" && event.target === query) search(event.shiftKey ? "previous" : "next");
  else return;
  event.preventDefault();
});
document.getElementById("console-previous")?.addEventListener("click", () => search("previous"));
document.getElementById("console-next")?.addEventListener("click", () => search("next"));
document.getElementById("console-find-close")?.addEventListener("click", closeFind);

function openSettings() {
  if (!find.hidden) closeFind();
  if (panel.hidden) {
    panel.hidden = false;
    term.options.cursorInactiveStyle = settings.cursor;
    // The person can have a new font since the last time.
    readFonts();
  }
  panel.focus();
}

function hideSettings() {
  panel.hidden = true;
  term.options.cursorInactiveStyle = "outline";
}

function closeSettings() {
  hideSettings();
  term.focus();
}
panel.addEventListener("keydown", event => {
  if (event.isComposing || event.key !== "Escape") return;
  event.preventDefault();
  closeSettings();
});
document.getElementById("console-settings-close")?.addEventListener("click", closeSettings);

/** Only the line of the cursor stays. A program with its own screen draws that itself. */
function clear() {
  if (term.buffer.active.type !== "normal") return;
  unfill();
  // The search keeps the lines that it read for a while, and does not see that they go.
  finder.dispose();
  term.clear();
  term.clearSelection();
  finder = newFinder();
  markScroll();
  if (!find.hidden) search("typed");
}

document.addEventListener("keydown", event => {
  const held = mac ? event.metaKey && !event.ctrlKey && !event.shiftKey : event.ctrlKey && event.shiftKey && !event.metaKey;
  const key = event.key.toLowerCase(), act = key === "f" ? openFind : mac && key === "k" ? clear : mac && key === "," ? openSettings : undefined;
  if (!held || event.altKey || !act) return;
  event.preventDefault();
  event.stopPropagation();
  act();
}, { capture: true });

screen.addEventListener("contextmenu", event => {
  event.preventDefault();
  // A program that takes the mouse got the click. With Shift the click is the terminal's, as in the selection.
  if (event.shiftKey || term.modes.mouseTrackingMode === "none") invoke("console_menu", { selection: term.hasSelection() }).catch(console.error);
});

// The rows of that menu, and `Select All` of the macOS menu bar. The system copies and pastes itself.
addEventListener("collab-console", event => {
  const action = /** @type {CustomEvent<string>} */ (event).detail, field = document.activeElement;
  if (action === "find") openFind();
  else if (action === "clear") clear();
  else if (action === "settings") openSettings();
  else if (action === "select-all") field instanceof HTMLInputElement ? field.select() : term.selectAll();
});

// The selection is not one of the document. Without this answer the browser has nothing to copy.
document.addEventListener("beforecopy", event => { if (!(event.target instanceof HTMLInputElement) && term.hasSelection()) event.preventDefault(); });
document.addEventListener("paste", event => {
  if (event.target instanceof HTMLInputElement) return;
  event.preventDefault();
  event.stopPropagation();
  // The shell gets a paste only where it gets the keys: not from the panel, nor from a button of `Find`.
  if (over || !screen.contains(document.activeElement)) return;
  // An escape in the text could end a bracketed paste, and the shell would then run the rest.
  const text = event.clipboardData?.getData("text/plain").replaceAll("\x1b", "");
  if (text) term.paste(text);
}, { capture: true });

addEventListener("focus", () => { if (document.activeElement !== query && !panel.contains(document.activeElement)) term.focus(); });
term.focus();
open();
