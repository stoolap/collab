// WKWebView can reject a cross-site _blank anchor before it asks for a new window.
// Send that gesture through the existing new-window handler without navigating the tab.
(() => {
  /** @param {MouseEvent} event */
  function openLink(event) {
    if (!event.isTrusted || event.defaultPrevented || event.button !== (event.type === "click" ? 0 : 1)) return;
    const link = event.composedPath().find(node => node instanceof HTMLAnchorElement);
    if (!link || link.target.toLowerCase() !== "_blank") return;
    const href = link.getAttribute("href")?.trim();
    if (!href || href.startsWith("#") || link.origin === location.origin) return;
    if ((link.protocol !== "http:" && link.protocol !== "https:") || !link.hostname) return;
    event.preventDefault();
    window.open(link.href, "_blank", "noopener,noreferrer");
  }
  // Prose links stop propagation at the target.
  document.addEventListener("click", openLink, true);
  document.addEventListener("auxclick", openLink, true);
})();
