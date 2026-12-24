// The tip window and the row's ruler draw the same text. Neither draw makes a request.
const tipName = /** @type {HTMLElement} */ (document.getElementById("tip-name"));
const tipKeys = /** @type {HTMLElement} */ (document.getElementById("tip-keys"));
const tipMod = /** @type {HTMLElement} */ (document.getElementById("tip-mod"));
const tipDigit = /** @type {HTMLElement} */ (document.getElementById("tip-digit"));
const tipState = /** @type {HTMLElement} */ (document.getElementById("tip-state"));
const tipDot = /** @type {HTMLElement} */ (document.getElementById("tip-dot"));
const tipStatus = /** @type {HTMLElement} */ (document.getElementById("tip-status"));

window.collabTabTip = ({ name, dot, failed_members, number, mac, dark, shadow }) => {
  const root = document.documentElement;
  if (root.classList.contains("tip-window")) {
    root.dataset.liveTheme = dark ? "dark" : "light";
    root.toggleAttribute("data-shadow", shadow);
  }
  tipName.textContent = name;
  tipKeys.hidden = number == null;
  tipMod.textContent = mac ? "⌘" : "Ctrl";
  tipDigit.textContent = number == null ? "" : String(number);
  tipState.hidden = !dot;
  tipDot.dataset.dot = dot ?? "";
  tipStatus.textContent = window.collabTabState({ dot, failed_members }) ?? "";
};
