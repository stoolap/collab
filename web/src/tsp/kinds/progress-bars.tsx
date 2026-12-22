// Callers supply states in display order. The map keeps the first occurrence of each state.
export function ProgressBars({ states }: { states: readonly (string | undefined)[] }) {
  const counts = states.length > 24 ? new Map<string | undefined, number>() : undefined;
  if (counts) for (const state of states) counts.set(state, (counts.get(state) ?? 0) + 1);
  return <span className="cb-member-task-bars" aria-hidden="true" data-grouped={counts ? true : undefined}>
    {counts ? Array.from(counts, ([state, count], i) => <i key={i} data-state={state} style={{ flexGrow: count }} />)
      : states.map((state, i) => <i key={i} data-state={state} />)}
  </span>;
}
