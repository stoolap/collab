// The app gives this local page one tab. The page makes no request.
const tipName = /** @type {HTMLElement} */ (document.getElementById("tip-name"));
const tipKeys = /** @type {HTMLElement} */ (document.getElementById("tip-keys"));
const tipMod = /** @type {HTMLElement} */ (document.getElementById("tip-mod"));
const tipDigit = /** @type {HTMLElement} */ (document.getElementById("tip-digit"));
const tipState = /** @type {HTMLElement} */ (document.getElementById("tip-state"));
const tipDot = /** @type {HTMLElement} */ (document.getElementById("tip-dot"));
const tipStatus = /** @type {HTMLElement} */ (document.getElementById("tip-status"));

window.collabTabTip = ({ name, dot, failed_members, number, mac, dark, shadow }) => {
  const root = document.documentElement;
  root.style.colorScheme = dark ? "dark" : "light";
  root.toggleAttribute("data-shadow", shadow);
  tipName.textContent = name;
  tipKeys.hidden = number == null;
  tipMod.textContent = mac ? "⌘" : "Ctrl";
  tipDigit.textContent = number == null ? "" : String(number);
  tipState.hidden = !dot;
  tipDot.dataset.dot = dot ?? "";
  tipStatus.textContent = window.collabTabState({ dot, failed_members }) ?? "";
};
