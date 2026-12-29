import { Fragment, useCallback, useEffect, useId, useMemo, useState, type ButtonHTMLAttributes, type CSSProperties, type ReactNode } from "react";
import { object } from "../../engine";
import { number, text, type NodeView } from "../common";
import { useStore } from "../view";
import { short } from "./chart";
import { performanceRange, type PerformancePeriod } from "./performance-period";
import { AwardStar, Icon, pixelMark } from "./symbols";

const tokensPerTask = "Tokens per finished task";
const usdPerTask = "USD per finished task";
const columns = ["Member", "Merged", "First pass", "Sent back", "Claim → merge", tokensPerTask, usdPerTask, "Reviews"] as const;
const columnHelp: Partial<Record<typeof columns[number], string>> = {
  [tokensPerTask]: "Period input and output tokens divided by finished tasks.",
  [usdPerTask]: "Period reported USD divided by finished tasks.",
};
const periods = [1, 7, 30] as const;
const records = (value: unknown) => object(value) ? value : {};
const data = (node: NodeView["node"] | undefined) => node?.props.performance;
const memberOfDay = (node: NodeView["node"] | undefined) => node?.props.memberOfDay;
const count = (value: unknown) => number(value)?.toLocaleString() ?? "—";
const tokens = (value: unknown) => number(value) === undefined ? "—" : short(value as number);
const dollars = (value: unknown) => number(value) === undefined ? "—" : `$${(value as number).toFixed(2)}`;
const percent = (value: unknown) => number(value) === undefined ? "—" : `${Math.round((value as number) * 100)}%`;
const ratio = (n: unknown, d: unknown) => typeof n === "number" && typeof d === "number" && d > 0 ? n / d : undefined;
const duration = (value: unknown) => {
  const ms = number(value);
  if (ms === undefined) return "—";
  if (ms < 60_000) return `${(ms / 1000).toFixed(1)} s`;
  const min = Math.round(ms / 60_000);
  return min < 60 ? `${min} min` : `${Math.floor(min / 60)} h ${min % 60} min`;
};
const dayFormat = new Intl.DateTimeFormat(undefined, { month: "short", day: "numeric" });

function member(value: unknown) {
  const entry = records(value), work = records(entry.work), usage = records(entry.usage);
  const name = text(entry.name) ?? "";
  const total = typeof usage.input === "number" && typeof usage.output === "number" ? usage.input + usage.output : undefined;
  const merged = number(work.merged) || undefined;
  // Known dollars over all its tasks would be too low a mean.
  const unpriced = usage.priceUnknown === true;
  return { name, mark: records(entry.mark), role: text(entry.role), left: entry.left === true, work, usage, total, unpriced,
    values: [undefined, merged, ratio(work.firstPass, merged), number(work.sentBack), number(work.medianMs),
      ratio(total, work.finished), unpriced ? undefined : ratio(usage.reportedUsd, work.finished), number(work.reviews)] };
}

function Stats({ items }: { items: readonly [string, ReactNode, ReactNode?][] }) {
  return <dl className="cb-perf-stats">{items.map(([label, value, note]) => <div key={label}>
    <dt>{label}</dt><dd>{value}{note && <small>{note}</small>}</dd>
  </div>)}</dl>;
}

function Details({ row }: { row: ReturnType<typeof member> }) {
  const { work, usage, total, unpriced, values } = row;
  return <>
    <h3>Work</h3><Stats items={[
      ["Merged tasks", count(values[1])], ["First pass", values[2] === undefined ? "—" : `${count(work.firstPass)} of ${count(values[1])}`, "Approved at first review"],
      ["Claim → merge", duration(work.medianMs), <>Median · longest {duration(work.longestMs)}</>],
      ["Dropped · given back", `${count(work.dropped)} · ${count(work.givenBack)}`],
    ]} />
    <h3>Tokens and cost</h3><Stats items={[
      ["Tokens", `${tokens(usage.input)} in · ${tokens(usage.output)} out`, <>Cached {percent(ratio(usage.cached, usage.input))}</>],
      ["Requests", count(usage.requests), <>{count(usage.turns)} turns · {duration(usage.meanRequestMs)} per request</>],
      ["Tokens / turn", tokens(ratio(total, usage.turns)), "Mean"],
      ["Reported USD", dollars(usage.reportedUsd), unpriced ? "Turns at another API address: price not known" : <>{dollars(values[6])} per finished task</>],
    ]} />
    {usage.retained === true && <p className="cb-perf-note">Some request records were removed by retention.</p>}
  </>;
}

function MemberName({ name, mark }: { name: string; mark: Record<string, unknown> }) {
  return <>{pixelMark(mark)}<strong>{name}</strong></>;
}

function DayBars({ values }: { values: unknown }) {
  if (!Array.isArray(values) || !values.some(value => number(value))) return null;
  const scale = Math.max(...values.map(value => number(value) ?? 0));
  return <span className="cb-perf-bars" aria-hidden="true">{values.map((value, i) =>
    <i key={i} style={{ height: `${(number(value) ?? 0) / scale * 100}%` }} />)}</span>;
}

export function Performance({ id, period, setPeriod, useNodeValue, button }: {
  id: string; period: PerformancePeriod; setPeriod(period: PerformancePeriod): void; useNodeValue: NodeView["useNodeValue"];
  button(click: () => void): ButtonHTMLAttributes<HTMLButtonElement>;
}) {
  const store = useStore();
  const [dayStart, setDayStart] = useState(() => performanceRange(1).from);
  const range = useMemo(() => performanceRange(period, new Date(dayStart)), [period, dayStart]);
  useEffect(() => {
    // The member bar owns the single local-midnight timer.
    const changeDay = () => setDayStart(performanceRange(1).from);
    window.addEventListener("performance-day", changeDay);
    return () => window.removeEventListener("performance-day", changeDay);
  }, []);
  const request = useCallback(() => store.emit({ ev: "action", id, act: "usage-performance", value: range }), [store, id, range]);
  useEffect(request, [request]);
  const response = useNodeValue(`${id}.performance`, data);
  const snapshot = records(response);
  const matches = snapshot.period === period && snapshot.from === range.from && snapshot.until === range.until;
  const state = matches ? snapshot.state : "loading";
  // Keep a focused row mounted during a work refresh of this exact period, never for the previous period.
  const ready = state === "ready" || (matches && state === "loading" && snapshot.dataFrom === range.from && snapshot.dataUntil === range.until);
  const team = records(snapshot.team);
  const day = records(useNodeValue("layer.member-bar", memberOfDay));
  const today = records(day.today), yesterday = text(records(day.yesterday).name), winner = text(today.name);
  const [[column, ascending], setSort] = useState<[number, boolean]>([1, false]);
  const [open, setOpen] = useState<string>();
  const helpId = useId();
  const sort = (index: number) => setSort(([last, asc]) => [index, last === index ? !asc : index === 0]);
  const sorted = useMemo(() => {
    const compare = (a: ReturnType<typeof member>, b: ReturnType<typeof member>) => {
      const av = a.values[column], bv = b.values[column];
      const name = a.name.localeCompare(b.name);
      if (!column) return ascending ? name : -name;
      return av === undefined ? (bv === undefined ? name : 1) : bv === undefined ? -1 : (ascending ? av - bv : bv - av) || name;
    };
    return Array.isArray(snapshot.members) ? snapshot.members.map(member).filter(row => row.name).sort(compare) : [];
  }, [snapshot.members, column, ascending]);
  // Older frames provide team ratios too, but divide them by merges.
  const hasFinishedCounts = sorted.some(row => number(row.work.finished) !== undefined);
  const leftOut = sorted.filter(row => row.unpriced).map(row => `@${row.name}`).join(", ");
  const date = dayFormat.formatRange(range.from, range.until - 1);
  const perDay = ratio(team.merged, period);
  return <section className="cb-perf" aria-label="Performance" aria-busy={ready && state === "loading" || undefined}>
    <div className="cb-perf-period">
      <div role="group" aria-label="Performance period">{periods.map(days =>
        <button key={days} type="button" aria-pressed={days === period} {...button(() => {
          if (days !== period) { setPeriod(days); setOpen(undefined); }
        })}>
          {days === 1 ? "Today" : `${days} days`}
        </button>)}</div>
      <span>{date} · from task, review and request records</span>
    </div>
    {!ready ? <div className="cb-perf-period">
      <p className="cb-perf-note" role="status">{state === "stopped" ? "Performance load stopped." :
        state === "invalid" || state === "error" ? "Performance data unavailable." : "Loading performance…"}</p>
      {(state === "stopped" || state === "error") && <button type="button" {...button(request)}>Retry</button>}
    </div> : <>
      <Stats items={[
        ["Merged tasks", count(team.merged), perDay === undefined ? undefined : `${perDay.toLocaleString(undefined, { maximumFractionDigits: perDay < 0.1 ? 2 : 1 })} a day`],
        ["First pass", percent(ratio(team.firstPass, team.merged)), "Approved at first review"],
        ["Claim → merge", duration(team.medianMs), "Median"],
        ["Tokens per task", tokens(hasFinishedCounts ? team.tokensPerTask : undefined),
          team.cachedShare == null ? "Finished tasks" : `Finished tasks · ${percent(team.cachedShare)} cached`],
        ["USD per task", dollars(hasFinishedCounts ? team.usdPerTask : undefined),
          leftOut ? `Finished tasks · leaves out ${leftOut}: price not known` : "Finished tasks · reporting members"],
      ]} />
      {(winner || yesterday) && <div className="cb-perf-winner" data-empty={!winner || undefined}>
        {winner ? <><AwardStar /><MemberName name={winner} mark={sorted.find(row => row.name === winner)?.mark ?? {}} />
          <span>Member of the day · {count(today.merged)} tasks merged, {count(today.firstPass)} approved at first review</span></>
          : <span>No member of the day yet</span>}
        {yesterday && <span className="cb-perf-yesterday">Yesterday: {yesterday}</span>}
      </div>}
      {sorted.length === 0 ? <p className="cb-perf-note">No member records for this period.</p> : <>
        <div className="cb-perf-narrow-sort">
          <label>Sort by <select value={column} onChange={event => sort(Number(event.target.value))}>
            {columns.map((label, i) => <option key={label} value={i}>{label}</option>)}
          </select></label>
          <button type="button" {...button(() => sort(column))}>{ascending ? "Ascending ↑" : "Descending ↓"}</button>
          <details><summary>Column help</summary>
            {Object.entries(columnHelp).map(([label, help]) => <p key={label}><strong>{label}:</strong> {help}</p>)}
          </details>
        </div>
        <div className="cb-perf-table"><table aria-label="Member performance">
          <thead><tr>{columns.map((label, i) => <th key={label} scope="col" aria-label={label} aria-sort={i === column ? (ascending ? "ascending" : "descending") : undefined}>
            <button type="button" data-tip={columnHelp[label]} aria-describedby={columnHelp[label] ? `${helpId}-${i}` : undefined}
              {...button(() => sort(i))}>{label.slice(0, label.lastIndexOf(" ") + 1)}<span>{label.slice(label.lastIndexOf(" ") + 1)}
                {i === column && <span aria-hidden="true">{ascending ? " ↑" : " ↓"}</span>}</span></button>
            {columnHelp[label] && <span id={`${helpId}-${i}`} hidden>{columnHelp[label]}</span>}
          </th>)}</tr></thead>
          <tbody>{sorted.map(row => {
            const { name, mark, role, left, work, values } = row;
            const expanded = open === name, toggle = () => setOpen(expanded ? undefined : name);
            const reviewsBack = ratio(work.reviewsBack, work.reviews);
            const metrics = [<><DayBars values={work.days} />{count(values[1])}</>, <>
              {values[2] !== undefined && <span className="cb-perf-pass" data-low={values[2] < 0.5 || undefined} style={{ "--pass": Math.min(values[2], 1) } as CSSProperties} />}{percent(values[2])}
            </>, <>{count(values[3])}{number(work.checkBack) ? <small> · {count(work.checkBack)} check</small> : null}</>, duration(values[4]),
              tokens(values[5]), row.unpriced ? <small>price not known</small> : dollars(values[6]), <>{count(values[7])}{reviewsBack !== undefined && <small> · {percent(reviewsBack)} back</small>}</>];
            return <Fragment key={name}>
              <tr className="cb-perf-member" data-expanded={expanded || undefined} onClick={toggle}>
                <th scope="row"><button type="button" aria-expanded={expanded} {...button(toggle)}><Icon name={expanded ? "chevron-down" : "chevron-right"} />
                  <MemberName name={name} mark={mark} />{name === winner && <AwardStar label="Member of the day" />}
                  {role && <small>{role}</small>}{left && <small>Left</small>}
                </button></th>
                {metrics.map((metric, i) => <td key={columns[i + 1]}><span className="cb-perf-mobile-label" aria-hidden="true">{columns[i + 1]}</span>{metric}</td>)}
              </tr>
              {expanded && <tr className="cb-perf-details"><td colSpan={columns.length}><Details row={row} /></td></tr>}
            </Fragment>;
          })}</tbody>
        </table></div>
      </>}
      <p className="cb-perf-note">— means not recorded or no tasks to count. USD is shown only where costs were reported.</p>
    </>}
  </section>;
}
