/** Centre a card in the visible stream, above the decision cards and composer. */
export function placeFlowCard(card: HTMLElement, shadow: ShadowRoot | null | undefined) {
  const view = shadow?.querySelector(".cb-main-viewport");
  const dock = shadow?.querySelector(".cb-reader > .cb-dock");
  if (!view) return;
  const place = () => {
    const { top, left, bottom, width } = view.getBoundingClientRect();
    const end = Math.min(bottom, dock?.getBoundingClientRect().top ?? bottom);
    card.style.setProperty("--flow-width", `${Math.max(0, width - 16)}px`);
    card.style.setProperty("--flow-center", `${left + width / 2}px`);
    card.style.setProperty("--flow-top", `${Math.max(top, (top + end - card.offsetHeight) / 2)}px`);
  };
  card.hidden = false;
  place();
  const layout = new ResizeObserver(place);
  layout.observe(view);
  if (dock) layout.observe(dock);
  layout.observe(card);
  return () => layout.disconnect();
}
