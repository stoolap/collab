// A terminal tab. xterm.js draws, and the shell runs in the app (src/console.rs). Nothing here keeps or logs what it shows.
import { FitAddon, Terminal, Unicode11Addon, WebLinksAddon, WebglAddon } from "/console-xterm.js";

const { invoke, transformCallback, unregisterCallback } = window.__TAURI_INTERNALS__;
const screen = /** @type {HTMLElement} */ (document.getElementById("console-screen"));
const ended = /** @type {HTMLElement} */ (document.getElementById("console-ended"));
const reason = /** @type {HTMLElement} */ (document.getElementById("console-reason"));
const restart = /** @type {HTMLButtonElement} */ (document.getElementById("console-restart"));
const mac = navigator.platform.startsWith("Mac");
const encoder = new TextEncoder();
/** The most typed bytes in one call. src/console/session.rs takes at least this much. */
const PIECE = 64 * 1024;
/** The wait before the shell gets the same bytes again, in ms, and the shortest time between two titles. */
const AGAIN = 20, TITLE = 100;
const COLORS = ["black", "red", "green", "yellow", "blue", "magenta", "cyan", "white",
  "brightBlack", "brightRed", "brightGreen", "brightYellow", "brightBlue", "brightMagenta", "brightCyan", "brightWhite"];

/** The scheme of console.css as plain colours: the terminal does not read `color-mix` or `light-dark`. */
function theme() {
  const probe = document.createElement("i"), canvas = document.createElement("canvas");
  canvas.width = canvas.height = 1;
  const paint = /** @type {CanvasRenderingContext2D} */ (canvas.getContext("2d", { willReadFrequently: true }));
  document.body.append(probe);
  /** @param {string} name */
  const color = name => {
    probe.style.color = `var(--console-${name})`;
    paint.clearRect(0, 0, 1, 1);
    paint.fillStyle = getComputedStyle(probe).color;
    paint.fillRect(0, 0, 1, 1);
    return `#${[...paint.getImageData(0, 0, 1, 1).data].map(part => part.toString(16).padStart(2, "0")).join("")}`;
  };
  const colors = Object.fromEntries(COLORS.map((name, index) => [name, color(String(index))]));
  const background = color("background"), held = color("scroll-held");
  Object.assign(colors, {
    background, foreground: color("foreground"), cursor: color("cursor"), cursorAccent: background, selectionBackground: color("selection"),
    scrollbarSliderBackground: color("scroll"), scrollbarSliderHoverBackground: held, scrollbarSliderActiveBackground: held,
    overviewRulerBorder: "#00000000",
  });
  probe.remove();
  return colors;
}

/** Only a click with the key opens a link, and the app opens only a web address, in the person's browser.
 * @param {MouseEvent} event @param {string} url
 */
function openLink(event, url) {
  if (mac ? event.metaKey : event.ctrlKey) invoke("console_link", { url }).catch(console.error);
}

const FONT = getComputedStyle(document.body).getPropertyValue("--theme-mono"), SIZE = 13, LINE = 1.2;

/** xterm.js multiplies the height of the font's own line, and not its size as CSS does. */
function lineHeight() {
  const paint = /** @type {CanvasRenderingContext2D} */ (document.createElement("canvas").getContext("2d"));
  paint.font = `${SIZE}px ${FONT}`;
  const { fontBoundingBoxAscent, fontBoundingBoxDescent } = paint.measureText("W");
  return Math.max(1, SIZE * LINE / (fontBoundingBoxAscent + fontBoundingBoxDescent) || 1);
}

const term = new Terminal({
  allowProposedApi: true, // for the widths of Unicode 11
  cursorBlink: false,
  cursorStyle: "block",
  drawBoldTextInBrightColors: false,
  fontFamily: FONT,
  fontSize: SIZE,
  fontWeightBold: 600,
  lineHeight: lineHeight(),
  linkHandler: { activate: openLink },
  logLevel: "off",
  overviewRuler: { width: 10 },
  scrollback: 10_000,
  theme: theme(),
});
const fit = new FitAddon();
term.loadAddon(fit);
term.loadAddon(new Unicode11Addon());
term.unicode.activeVersion = "11";
term.loadAddon(new WebLinksAddon(openLink));
term.open(screen);
drawWithGpu();
window.collabTheme?.subscribe(() => { term.options.theme = theme(); });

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
let fitting = 0;
new ResizeObserver(() => {
  cancelAnimationFrame(fitting);
  fitting = requestAnimationFrame(() => { if (screen.clientWidth && screen.clientHeight) fit.fit(); });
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
term.attachCustomKeyEventHandler(event => {
  const key = event.key.toLowerCase();
  if (mac || !event.ctrlKey || !event.shiftKey || event.altKey || event.metaKey || (key !== "c" && key !== "v")) return true;
  if (key === "c" && event.type === "keydown") {
    event.preventDefault();
    if (term.hasSelection()) document.execCommand("copy");
  }
  // WebKitGTK pastes for the other key itself.
  return false;
});

// The selection is not one of the document. Without this answer the browser has nothing to copy.
document.addEventListener("beforecopy", event => { if (term.hasSelection()) event.preventDefault(); });
document.addEventListener("paste", event => {
  event.preventDefault();
  event.stopPropagation();
  // An escape in the text could end a bracketed paste, and the shell would then run the rest.
  const text = event.clipboardData?.getData("text/plain").replaceAll("\x1b", "");
  if (text && !over) term.paste(text);
}, { capture: true });

addEventListener("focus", () => term.focus());
term.focus();
open();
