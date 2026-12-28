// The panel with the settings of every terminal. A change is saved at once, and the app then gives it to each terminal page (src/console.rs).
import { COLLAB, NAMES, OWN, groups } from "./console-schemes.js";

const { invoke } = window.__TAURI_INTERNALS__;
const panel = /** @type {HTMLFormElement} */ (document.getElementById("console-settings"));
const scheme = /** @type {HTMLSelectElement} */ (document.getElementById("console-scheme"));
const follows = /** @type {HTMLElement} */ (document.getElementById("console-follows"));
const swatches = /** @type {HTMLElement} */ (document.getElementById("console-swatches"));
const font = /** @type {HTMLSelectElement} */ (document.getElementById("console-font"));
const fontWeight = /** @type {HTMLSelectElement} */ (document.getElementById("console-font-weight"));
const size = /** @type {HTMLSelectElement} */ (document.getElementById("console-size"));
const lineHeight = /** @type {HTMLSelectElement} */ (document.getElementById("console-line-height"));
const scrollback = /** @type {HTMLInputElement} */ (document.getElementById("console-scrollback"));
const trouble = /** @type {HTMLElement} */ (document.getElementById("console-settings-error"));

/** @param {HTMLSelectElement} select @param {[value: string, text: string][]} options */
function fill(select, options) {
  select.replaceChildren(...options.map(([value, text]) => new Option(text, value)));
}
fill(scheme, OWN.map(name => [name, name]));
for (const [label, names] of Object.entries(groups())) {
  const group = document.createElement("optgroup");
  group.label = label;
  group.append(...names.map(name => new Option(name)));
  scheme.append(group);
}
fill(size, Array.from({ length: 25 }, (_, index) => [String(8 + index), String(8 + index)]));
fill(lineHeight, Array.from({ length: 11 }, (_, index) => [String((10 + index) / 10), ((10 + index) / 10).toFixed(1)]));
swatches.append(...Array.from({ length: 16 }, () => document.createElement("i")));

/** The settings that the panel shows, with the person's last change. @type {ConsoleSettings} */
let shown;
/** The families in the list. @type {string[] | undefined} */
let listed;

/** @param {string[]} fonts */
export function showFonts(fonts) {
  if (fonts.join("\n") === listed?.join("\n")) return;
  listed = fonts;
  // No family has an empty name.
  fill(font, [["", "Default"], ...fonts.map(name => /** @type {[string, string]} */ ([name, name]))]);
  if (shown) showSettings(shown);
}

/** The 16 colours that programs use. @param {string[]} colors */
export function showColors(colors) {
  swatches.querySelectorAll("i").forEach((swatch, index) => { swatch.style.background = colors[index]; });
}

/** @param {ConsoleSettings} settings */
export function showSettings(settings) {
  shown = settings;
  // A name that is not in its list stays saved until the person chooses another one.
  scheme.value = NAMES.includes(settings.scheme) ? settings.scheme : COLLAB;
  follows.hidden = scheme.value !== COLLAB;
  font.value = settings.font && listed?.includes(settings.font) ? settings.font : "";
  fontWeight.value = String(settings.font_weight);
  size.value = String(settings.size);
  lineHeight.value = String(settings.line_height);
  scrollback.value = settings.scrollback.toLocaleString("en-US");
  for (const input of panel.querySelectorAll("input")) {
    if (input.type === "radio") input.checked = input.value === settings.cursor;
    else if (input.type === "checkbox") input.checked = settings[/** @type {"blink" | "copy_on_select"} */ (input.name)];
  }
}

/** @param {Partial<ConsoleSettings>} settings A field that is not here gets its default. */
async function save(settings) {
  const before = shown;
  shown = { ...shown, ...settings };
  try {
    await invoke("console_save", { settings });
    trouble.hidden = true;
  } catch (error) {
    trouble.textContent = `Could not save the settings: ${error}`;
    trouble.hidden = false;
    showSettings(before);
  }
}

panel.addEventListener("change", event => {
  const field = /** @type {HTMLInputElement | HTMLSelectElement} */ (event.target);
  /** @type {string | number | boolean | null} */
  let value = field.value;
  if (field === font) value = value || null;
  else if (field === fontWeight || field === size || field === lineHeight) value = Number(value);
  // A text without a number changes nothing. The app keeps the number in its range.
  else if (field === scrollback) value = Number(field.value.replace(/\D/g, "").slice(0, 9)) || shown.scrollback;
  else if (field.type === "checkbox") value = /** @type {HTMLInputElement} */ (field).checked;
  save({ ...shown, [field.name]: value });
});
// `Enter` in the number changes it. Nothing here is sent as a form.
panel.addEventListener("submit", event => event.preventDefault());
document.getElementById("console-reset")?.addEventListener("click", () => { save({}); });
