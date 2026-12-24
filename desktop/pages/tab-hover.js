// One pending dwell, or one visible tip. Staying inside a capsule does not reset it.
/** @param {(sequence: number, label: string | null) => void} send */
window.collabTabHover = send => {
  /** @type {string | null} */
  let label = null;
  let sequence = 0;
  let open = false;
  let timer = 0;

  /** @param {boolean} [notify] */
  function clear(notify = true) {
    clearTimeout(timer);
    label = null;
    if (open && notify) send(++sequence, null);
    open = false;
  }

  return {
    clear,
    get label() { return label; },
    refresh() { if (open && label !== null) send(++sequence, label); },
    /** @param {string} next */
    enter(next) {
      if (label === next) return;
      label = next;
      clearTimeout(timer);
      if (open) send(++sequence, next);
      else timer = setTimeout(() => {
        open = true;
        send(++sequence, next);
      }, 1000);
    },
  };
};
