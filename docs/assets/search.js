// Search the guides in this browser. The query leaves neither the page nor its address.
const LIMIT = 12;
const opener = document.querySelector(".search-open");
const dialog = document.querySelector(".search");
const input = dialog.querySelector("input");
const status = dialog.querySelector(".search-status");
const list = dialog.querySelector(".search-results");
const mac = /Mac|iPhone|iPad/.test(navigator.userAgent);
let index;
let selected = -1;

opener.querySelector("kbd").textContent = mac ? "⌘K" : "Ctrl K";
opener.classList.add("is-ready");

// Each word must be in the entry. A match in a heading counts more than one in the text.
function find(words) {
  const found = [];
  for (const entry of index) {
    const page = entry.page.toLowerCase();
    const heading = entry.heading.toLowerCase();
    const text = entry.text.toLowerCase();
    let score = 0;
    for (const word of words) {
      const points = (heading.includes(word) ? 10 : 0) + (page.includes(word) ? (heading ? 4 : 12) : 0) + (text.includes(word) ? 1 : 0);
      if (!points) { score = 0; break; }
      score += points;
    }
    if (words.length > 1 && text.includes(words.join(" "))) score += 5;
    if (score) found.push({ entry, score });
  }
  return found.sort((a, b) => b.score - a.score).slice(0, LIMIT).map(({ entry }) => entry);
}

// Text nodes and <mark> elements only: neither the query nor the index is read as HTML.
function marked(tag, text, words) {
  const node = document.createElement(tag);
  const lower = text.toLowerCase();
  let at = 0;
  while (at < text.length) {
    let start = -1;
    let word = "";
    for (const w of words) {
      const i = lower.indexOf(w, at);
      if (i >= 0 && (start < 0 || i < start || (i === start && w.length > word.length))) [start, word] = [i, w];
    }
    if (start < 0) break;
    const mark = document.createElement("mark");
    mark.textContent = text.slice(start, start + word.length);
    node.append(text.slice(at, start), mark);
    at = start + word.length;
  }
  node.append(text.slice(at));
  return node;
}

function excerpt(text, words) {
  const lower = text.toLowerCase();
  const first = Math.min(...words.map(word => lower.indexOf(word)).filter(i => i >= 0));
  let start = first === Infinity ? 0 : Math.max(0, first - 50);
  if (start) start = text.indexOf(" ", start) + 1;
  const cut = text.lastIndexOf(" ", start + 160);
  const end = start + 160 < text.length && cut > start ? cut : start + 160;
  return `${start ? "… " : ""}${text.slice(start, end)}${end < text.length ? " …" : ""}`;
}

function select(i) {
  const options = list.children;
  options[selected]?.setAttribute("aria-selected", "false");
  selected = i;
  const option = options[i];
  if (option) {
    option.setAttribute("aria-selected", "true");
    option.scrollIntoView({ block: "nearest" });
    input.setAttribute("aria-activedescendant", option.id);
  } else {
    input.removeAttribute("aria-activedescendant");
  }
}

function show() {
  const words = [...new Set(input.value.toLowerCase().split(/\s+/).filter(Boolean))];
  const results = index && words.length ? find(words) : [];
  list.replaceChildren(...results.map((entry, i) => {
    const link = document.createElement("a");
    link.id = `search-result-${i}`;
    link.href = entry.url + (entry.id && `#${entry.id}`);
    link.setAttribute("role", "option");
    link.tabIndex = -1;
    const place = document.createElement("small");
    place.textContent = entry.heading ? `${entry.group} / ${entry.page}` : entry.group;
    link.append(place, marked("strong", entry.heading || entry.page, words), marked("span", excerpt(entry.text, words), words));
    return link;
  }));
  list.scrollTop = 0;
  input.setAttribute("aria-expanded", String(results.length > 0));
  select(results.length ? 0 : -1);
  if (!index) return;
  if (!words.length) status.textContent = "Type a word from a guide.";
  else if (!results.length) status.textContent = `No results for “${input.value.trim()}”.`;
  else status.textContent = results.length === LIMIT ? `First ${LIMIT} results` : results.length === 1 ? "1 result" : `${results.length} results`;
}

async function open() {
  if (dialog.open) return;
  dialog.showModal();
  input.select();
  if (index) return;
  status.textContent = "Loading…";
  try {
    const response = await fetch(dialog.dataset.index);
    if (!response.ok) throw new Error(response.status);
    index = await response.json();
    show();
  } catch {
    status.textContent = "Search did not load. Close it and try again.";
  }
}

opener.onclick = open;
dialog.querySelector("button").onclick = () => dialog.close();
// The dialog has no padding, so its own box is hit only through the backdrop.
dialog.onclick = event => { if (event.target === dialog) dialog.close(); };
list.onclick = event => { if (event.target.closest("a") && !event.metaKey && !event.ctrlKey && !event.shiftKey) dialog.close(); };
input.oninput = show;
input.onkeydown = event => {
  // The Enter and the arrows that choose a word in an input method are not ours.
  if (event.isComposing) return;
  const count = list.children.length;
  if (event.key === "ArrowDown" && count) select((selected + 1) % count);
  else if (event.key === "ArrowUp" && count) select((selected + count - 1) % count);
  else if (event.key === "Enter" && count) list.children[selected].click();
  else return;
  event.preventDefault();
};
export function searchShortcut(event) {
  if (!(mac ? event.metaKey : event.ctrlKey) || event.shiftKey || event.altKey || event.key.toLowerCase() !== "k") return;
  event.preventDefault();
  if (dialog.open) {
    dialog.close();
    return;
  }
  const frame = event.currentTarget !== window && event.currentTarget.frameElement;
  if (frame) {
    const control = event.composedPath()[0];
    // The modal cannot restore focus to a control in another document.
    dialog.addEventListener("close", () => {
      if (dialog.open || !frame.isConnected) return;
      control.focus?.({ preventScroll: true });
      if (document.activeElement !== frame) frame.contentDocument?.querySelector("[data-play]")?.focus({ preventScroll: true });
    }, { once: true });
  }
  void open();
}
addEventListener("keydown", searchShortcut);
