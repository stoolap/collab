import { memo, useContext, useEffect, useLayoutEffect, useRef, useState, type CSSProperties, type ReactNode, type Ref } from "react";
import { createPortal } from "react-dom";
import { object } from "../../engine";
import { classes, localButton, number, ownClick, pick, plain, text, type NodeView, type Renderers, type Roles } from "../common";
import { splitBlocks } from "../content/markdown-tokens";
import { opener, returnFocus } from "../input/return-focus";
import { useStore } from "../view";
import { BackgroundDetail, BackgroundJobs, BackgroundOwner, BackgroundRow } from "./background-jobs";
import { useClipboard } from "./clipboard";
import denyShortcut from "./deny-shortcut.json";
import { HiddenDiff } from "./diff";
import { FileLink } from "./file-link";
import { markdownBlocks } from "./markdown";
import { ProgressBars } from "./progress-bars";
import { ReviewCapsule } from "./review";
import { useSecondClock } from "./second-clock";
import { spans } from "./text";
import { Icon, Keys, pixelMark, toolIcon } from "./symbols";
import { ChangeCounts, WorkActor, changeCount, preparingWrite, waitingForPermission, workActor } from "./work-meta";
import { clipLines, sameClip, type Clip } from "./layout";
import { fileLocation } from "./project-paths";

const denyTitle = `Deny (${denyShortcut})`;
const records = (value: unknown) => Array.isArray(value) ? value.filter(object) : [];
const formatTime = (ms: number) => ms < 1000 ? `${Math.round(ms)}ms` : ms < 60000
  ? `${(ms / 1000).toFixed(1)}s` : `${Math.floor(ms / 60000)}m ${Math.floor(ms / 1000) % 60}s`;
const agentGlyph: Readonly<Record<string, string>> = { running: "●", done: "✓", failed: "△", aborted: "□" };
// As in Tern: waiting and running items draw a ring in CSS; the others an icon.
const itemIcon: Readonly<Record<string, string>> = { done: "check", dropped: "minus", blocked: "warn" };
const compact = new Intl.NumberFormat("en", { notation: "compact" });

function Clock({ age, took, live, countdown, className }: {
  age?: number; took?: number; live?: boolean; countdown?: number; className: string;
}) {
  const [started, setStarted] = useState(() => ({ age, at: Date.now() }));
  const now = useSecondClock(!!live && age !== undefined);
  if (started.age !== age) setStarted({ age, at: Date.now() });
  const value = live ? age : took ?? age;
  if (value === undefined) return null;
  const elapsed = value + (live ? Math.max(0, now - started.at) : 0);
  return <span role={live ? "timer" : undefined} className={className}>{formatTime(countdown === undefined ? elapsed : Math.max(0, countdown - elapsed))}</span>;
}

function useFold({ node, canAct, emit, press, work }: NodeView, open = false) {
  const initial = !open && node.props.collapsed === true;
  const [fold, setFold] = useState({ initial, closed: initial });
  if (fold.initial !== initial) setFold({ initial, closed: initial });
  const enabled = !!work || node.props.collapsible === true;
  const closed = work ? !work.open : enabled && (fold.initial === initial ? fold.closed : initial);
  const toggle = () => {
    if (work) work.setOpen(node.id, closed);
    if (!canAct()) return;
    if (!work) setFold({ initial, closed: !closed });
    // A read group loads its output from the nested disclosure, not this row.
    if (work && (node.props.collapsible !== true || node.props.preview === "children")) return;
    const key = text(node.props.key);
    emit({ ev: "toggle", collapsed: !closed, ...(key !== undefined && { key }) });
  };
  const events = ownClick(press(current => current.props.collapsible === true ? "toggle" : undefined, toggle));
  return { closed, enabled, events, local: work ? localButton(toggle) : undefined,
    head: enabled && !work ? { role: "button", tabIndex: 0, "aria-expanded": !closed, ...events } : {} };
}

function Badges({ value }: { value: unknown }) {
  return records(value).map((badge, i) => {
    const tip = text(badge.title);
    return <span className="cb-badge" key={i} data-tone={text(badge.tone)} title={tip ? "" : undefined} data-tip={tip} aria-description={tip}>{spans(badge.text)}</span>;
  });
}

const scopesDefault = [
  { id: "once", label: "Only this time" }, { id: "session", label: "For this session" }, { id: "always", label: "Always" },
];

function approvalButton(view: NodeView, look: string, act: string, label: string, scope?: string, title?: string) {
  const resolve = (node: NodeView["node"]) => {
    const current = object(node.props.ask) ? node.props.ask : {};
    if (node.props.status !== "ask" || (node.props.confirm ?? "card") !== (view.node.props.confirm ?? "card") ||
      (act === "always" && (look !== "card" || current.always === false))) return;
    return JSON.stringify([act, current.scope, current.scopes, current[act], current.text, node.props.command, node.props.target, node.props.permission]);
  };
  const handlers = view.press(resolve, () => view.emit({ ev: "action", act, ...(scope !== undefined && { value: scope }) }));
  // The decision card gives a tip that names the key. Enter in the composer does not press its button, so it shows no ⏎.
  return <button type="button" className="cb-button cb-tool-ask-btn" data-variant={act === "allow" ? "primary" : act === "deny" ? "quiet" : title ? "default" : undefined}
    data-size={look === "strip" ? "sm" : undefined} title={title ? "" : undefined} data-tip={title} aria-description={title}
    {...ownClick({ ...handlers, onPointerDown: e => { e.preventDefault(); handlers.onPointerDown(e); } })}>
    <span className="cb-btn-label">{label}</span>{act === "allow" && look !== "strip" && !title && <span aria-hidden="true"><Keys keys="enter" attrs={{ className: "cb-kbd" }} /></span>}</button>;
}

export function DecisionCard({ view, member, request, more, status, tone, children, error, actions, actionHost }: { view: NodeView; member: string; request: string;
  more?: string; status: string; tone: "yellow" | "blue"; children: ReactNode; error?: ReactNode; actions: ReactNode; actionHost?: Ref<HTMLDivElement> }) {
  const avatar = view.node.children[0];
  return <div {...view.attrs} className={classes(view.attrs.className, "cb-decision-card")}>
    <div className="cb-decision-head">{avatar && view.child(avatar)}<strong>@{member}</strong><span>{request}</span>{more && <small>{more}</small>}</div>
    <div className="cb-decision-body">{children}</div>
    {error && <div className="cb-decision-error" role="alert">{error}</div>}
    <div className="cb-decision-band" data-tone={tone}><span className="cb-decision-status">{status}</span><div className="cb-decision-actions" ref={actionHost}>{actions}</div></div>
  </div>;
}

const PermissionDetail = memo(function PermissionDetail({ detail }: { detail: string }) {
  return <div className="cb-md cb-decision-detail">{markdownBlocks(splitBlocks(detail).tokens, false, false)}</div>;
});

function Permission(view: NodeView, permission: Record<string, unknown>) {
  const ask = object(view.node.props.ask) ? view.node.props.ask : {};
  const more = number(permission.more) ?? 0;
  const literal = text(permission.literal);
  const detail = text(permission.detail);
  const request = text(permission.request) ?? "";
  // The project's folder, an empty line, then the message. The folder is one line: the sender escapes a line end in it.
  const post = request === "wants to post to another project" ? /^([^\n]+)\n\n([^]*)$/.exec(literal ?? "") : null;
  return <DecisionCard view={view} member={text(permission.member) ?? ""} request={request}
    more={more > 0 ? `+${more} more` : undefined} status="Needs your permission" tone="yellow" actions={<>
      {approvalButton(view, "card", "deny", "Deny", undefined, denyTitle)}
      {ask.always === true && approvalButton(view, "card", "always", "Always allow", undefined, "Always allow (Ctrl+A)")}
      {approvalButton(view, "card", "allow", "Allow once", undefined, "Allow once (Ctrl+Y)")}
    </>}>
    {post && <pre className="cb-decision-literal cb-decision-target">{post[1]}</pre>}
    {literal && <pre className="cb-decision-literal">{post?.[2] ?? literal}</pre>}
    {detail && <PermissionDetail detail={detail} />}
  </DecisionCard>;
}

function ToolApproval({ view, look }: { view: NodeView; look: string }) {
  const ask = object(view.node.props.ask) ? view.node.props.ask : {};
  const scopes = look === "scopes" ? Array.isArray(ask.scopes) ? records(ask.scopes) : scopesDefault : [];
  const offered = text(ask.scope) ?? text(scopes[0]?.id);
  const [selection, setSelection] = useState({ offered, value: offered });
  if (selection.offered !== offered) setSelection({ offered, value: offered });
  const value = selection.offered === offered ? selection.value : offered;
  const sentScope = scopes.length ? scopes.some(scope => scope.id === value) ? value : offered : text(ask.scope);
  const control = (act: string, label: string) => approvalButton(view, look, act, label, sentScope);
  const question = text(ask.text) ?? (look === "card" ? undefined : look === "strip" ? "Allow this command?" : "Allow this?");
  return <div className={`cb-tool-ask ${look}`}>
    {look === "strip" ? <div className="cb-tool-ask-text">
      <span className="cb-tool-ask-ic" aria-hidden="true"><Icon name="warn" /></span><span>{question}</span>
    </div> : question && <div className="cb-tool-ask-text">{question}</div>}
    {scopes.length > 0 && <div className="cb-tool-scopes" role="radiogroup">{scopes.map(scope => {
      const id = text(scope.id);
      return id !== undefined && <button type="button" key={id} className={classes("cb-tool-scope", sentScope === id && "on")} role="radio" aria-checked={sentScope === id}
        {...ownClick({ onPointerDown: e => e.preventDefault(), onClick: () => { if (view.canAct()) setSelection({ offered, value: id }); } })}>
        <i className="radio" /><span className="label">{text(scope.label) ?? id}</span></button>;
    })}</div>}
    <div className="cb-tool-ask-foot">{control("deny", text(ask.deny) ?? "Deny")}<span className="cb-tool-sp" />
      {look === "card" && ask.always !== false && control("always", text(ask.always) ?? "Always")}{control("allow", text(ask.allow) ?? "Allow")}</div>
  </div>;
}

const Target = memo(function Target({ kind, value }: { kind: string; value: unknown }) {
  if (typeof value !== "string") return spans(value);
  if (kind === "command") {
    const words = value.match(/"[^"\n]*"|'[^'\n]*'|\$\{[^}\n]*\}|\$\w+|&&|\|\||[|;<>]|\s+|[^\s"'$|;&<>]+|./g) ?? [];
    let program = true;
    return words.map((word, i) => {
      let style: string | undefined;
      if (/^(?:[|;&]+|[<>])$/.test(word)) { style = "op"; program = !/^[<>]$/.test(word); }
      else if (/^["']/.test(word)) { style = "str"; program = false; }
      else if (word.startsWith("$")) { style = "var"; program = false; }
      else if (word.startsWith("-")) style = "flag";
      else if (program && word.trim()) { style = "cmd"; program = false; }
      return style ? <span className={style} key={i}>{word}</span> : word;
    });
  }
  if (kind === "path") {
    const line = fileLocation.exec(value);
    const path = line ? value.slice(0, line.index) : value;
    const split = Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\")) + 1;
    return <FileLink value={value}><span className="dir">{path.slice(0, split)}</span><span className="name">{path.slice(split)}</span>{line && <span className="ln">{line[0]}</span>}</FileLink>;
  }
  if (kind === "pattern" || kind === "query") return <><span className="q">“</span>{value}<span className="q">”</span></>;
  return value;
});

const approvalLabel: Readonly<Record<string, string>> = { once: "Allowed once", session: "Allowed this session", always: "Always allowed", denied: "Denied" };

function CopyToolText({ value, canAct, output = false }: { value: string; canAct: NodeView["canAct"]; output?: boolean }) {
  const { copy, label, write } = useClipboard();
  const action = output ? "Copy output" : "Copy command";
  return <>
    <button type="button" className={classes(output ? "cb-tool-output-copy" : "cb-tool-copy", "cb-icon-action")} aria-label={action} title="" data-tip={action} data-result={copy}
      {...ownClick({ onClick: () => { if (canAct()) write(value); } })}>
      <Icon name={copy === "copied" ? "check" : copy === "failed" ? "x" : "copy"} />
    </button>
    <span className="cb-tool-copy-result" role="status">{label}</span>
  </>;
}

function Tool(view: NodeView) {
  const { node, attrs, children, press, canAct, emit, work, trail } = view;
  const p = node.props;
  const actor = workActor(p.actor);
  const waiting = waitingForPermission(node);
  const notice = p.chatPart === "notice";
  const verdict = notice ? pick(p.reviewState, ["approved", "merged"]) : undefined;
  const merged = verdict === "merged";
  const step = trail !== undefined || actor !== undefined || verdict !== undefined;
  const lead = trail ?? true;
  const status = pick(p.status, ["pending", "running", "done", "error", "cancelled", "ask"]) ?? "pending";
  const live = status === "pending" || status === "running";
  const confirm = pick(p.confirm, ["strip", "scopes"]) ?? "card";
  const target = pick(p.targetKind, ["command", "path", "pattern", "query"]) ?? "text";
  const command = text(p.command) ?? (target === "command" ? text(p.target) : undefined);
  const targetValue = p.target ?? command;
  const headCommand = status === "ask" && confirm === "card" && target === "command" && text(targetValue);
  const summary = headCommand && object(p.ask) ? text(p.ask.text) : undefined;
  const repeatsCommand = !!headCommand && (summary === headCommand || summary?.startsWith(`${headCommand}\n\n`));
  const actions = records(p.tools);
  const showAction = (button: Record<string, unknown>) => typeof button.id === "string" && (!work || button.id !== "toggle");
  const hasActions = actions.some(showAction);
  const approved = pick(p.approved, Object.keys(approvalLabel));
  const deniedOutput = view.useNodeValue(step && status === "error" && approved === "denied" ? `${node.id}.out` : "", item => {
    const value = item?.kind === "ansi" ? text(item.props.text) : undefined;
    return value?.trim() === "Denied" ? value : undefined;
  });
  const inline = p.frame === "inline";
  const preview = object(p.preview) ? p.preview : {};
  const preparing = preparingWrite(node);
  const tail = deniedOutput === undefined ? number(preview.tail) : undefined;
  const limit = deniedOutput === undefined ? tail ?? number(preview.lines) ?? 0 : 0;
  // Opening a folded work row also opens its body, unless it has a line preview.
  const showOutput = deniedOutput === undefined && !limit && (p.preview !== "children" && attrs.className?.includes(" cb-work-open") ||
    target === "command" && attrs.className?.includes(" cb-work-now") && (live || status === "error"));
  const fold = useFold(view, showOutput);
  const body = useRef<HTMLDivElement>(null);
  const mods = useRef<string[]>([]);
  const readMods = (event: { shiftKey: boolean; ctrlKey: boolean; altKey: boolean; metaKey: boolean }) => {
    mods.current = [event.shiftKey && "shift", event.ctrlKey && "ctrl", event.altKey && "alt", event.metaKey && "meta"].filter(key => key !== false);
  };
  // The preview ends at a whole line of the output, which draws its own line height; until measured it falls back to lines of --cb-lh.
  const [clip, setClip] = useState<Clip>();
  const extra = clip?.hidden ?? 0;
  const clamped = fold.closed && limit > 0;
  useLayoutEffect(() => {
    const el = body.current;
    if (!clamped || !el || typeof ResizeObserver === "undefined") return;
    const measure = () => {
      const next = clipLines(el, Math.max(1, Math.floor(limit)), tail !== undefined, 1);
      setClip(prior => sameClip(prior, next));
      if (tail !== undefined) el.scrollTop = el.scrollHeight;
    };
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    for (const child of el.children) observer.observe(child);
    return () => observer.disconnect();
  }, [clamped, tail, limit, node.children]);
  const hidden = fold.closed && !limit && (!!work || p.preview !== "children");
  const hideDiff = useContext(HiddenDiff) || hidden;
  const more = fold.enabled && limit > 0 && extra > 0 && <button type="button" className={classes("cb-more", "cb-tool-more", tail !== undefined && "tail")}
    aria-expanded={!clamped} {...work ? fold.local : fold.events}>
    {clamped ? <><span className="n">{extra} {tail === undefined ? "more" : "earlier"} {extra === 1 ? "line" : "lines"}</span> · Show all <Keys keys="ctrl+o" /></> : "Show less"}
    <Icon name={clamped === (tail === undefined) ? "chevron-down" : "chevron-up"} /></button>;
  const exit = typeof p.exit === "number" && Number.isInteger(p.exit) && p.exit !== 0 ? p.exit : undefined;
  const intent = work && text(p.intent);
  const heading = intent || p.title || (step || work ? text(p.name) ?? "Tool" : undefined);
  const access = text(p.access) ?? (target === "command" ? "execute" : undefined);
  const counts = work && !preparing && (work.added !== 0 || work.removed !== 0) &&
    <span className="cb-fold-stat"><ChangeCounts added={work.added} removed={work.removed} /></span>;
  const verdictHead = verdict && typeof heading === "string" && /^(approved task \d+|merged)\b/.exec(heading)?.[0];
  const title = <span className={classes("cb-tool-title", !!work && "cb-fold-label")} data-access={step ? access : undefined}>
    {verdictHead && typeof heading === "string" ? <><strong>{verdictHead}</strong>{heading.slice(verdictHead.length)}</> : spans(heading)}
  </span>;
  const detail = !notice && !intent && <span className={classes("cb-tool-target", target, repeatsCommand && "in-ask", !!work && "cb-fold-detail")}
    title={text(p.href) ?? (step ? command : undefined)}><Target kind={target} value={targetValue} /></span>;
  const label = actor && [text(actor.text), plain(heading), text(targetValue), waiting && "Needs your permission"].filter(Boolean).join(" · ");
  const pending = preparing || status === "pending";
  const chip = status === "ask" ? "Needs your permission" : approved ? approvalLabel[approved] : status === "cancelled" ? "Cancelled"
    : status === "error" ? (exit === undefined ? "Error" : `exit ${exit}`) : pending ? "Preparing" : undefined;
  const chipTone = status === "ask" ? "ask" : approved === "denied" || status === "error" ? "error"
    : approved ? "allowed" : pending || status === "running" ? "live" : "idle";
  const took = number(p.took), age = number(p.age);
  // A zero-duration result with a state capsule has no elapsed time to show.
  const capsule = trail !== undefined && !!chip;
  const clock = !(capsule && !live && took === 0) && <Clock
    className={classes("cb-tool-time", !capsule && !live && (took ?? age ?? 1000) < 1000 && "fast")}
    age={age} took={took} live={live} />;
  return <div {...attrs} title={text(p.intent)} data-tk={target} data-state={status} data-verdict={verdict}
    className={classes(attrs.className, inline ? "inline" : "card", `st-${status}`, p.expired === true && "expired", fold.enabled && "collapsible", fold.closed && "collapsed",
      hidden && "nopreview", clamped && "clamped", clamped && tail !== undefined && "tail", p.preview === "children" && "clamp-children", status === "ask" && `ask-${confirm}`,
      step && "cb-step-tool")}
    style={{ ...attrs.style, ...(clamped && (!clip || clip.height) && { "--cb-clamp": clip?.height ? `${clip.height}px` : `calc(${Math.floor(limit)} * var(--cb-lh))` }) } as CSSProperties}>
    <div className={classes("cb-tool-head", step && "cb-step-head")} data-state={step ? chipTone : undefined} data-notice={notice ? "" : undefined}
      data-lead={step && lead && actor ? "" : undefined} data-trail={trail !== undefined ? "" : undefined}
      data-solo={step && trail === undefined ? "" : undefined} role={label && !fold.enabled ? "group" : undefined}
      {...!work && fold.head} aria-label={work ? undefined : label}>
      {step && (merged || notice && (!actor || !lead) ? <span className="cb-step-notice" aria-hidden="true"><Icon name={merged ? "git-merge" : "note"} /></span> : <WorkActor actor={actor} lead={lead} />)}
      {work ? <button type="button" className="cb-work-line" aria-expanded={work.open} aria-label={label} {...fold.local}>
        {!step && <span className="cb-fold-icon" data-access={text(p.access)} data-status={status} aria-hidden="true"><Icon name={notice ? "note" : toolIcon(p.name)} /></span>}
        {title}{target !== "path" && <>{detail}{counts}</>}
      </button> : <><span className="cb-tool-ic" aria-hidden="true"><Icon name={notice ? "note" : toolIcon(p.name)} /></span>{title}{detail}</>}
      {work && target === "path" && <>{detail}{counts}</>}
      {Array.isArray(p.meta) && p.meta.map((item, i) => {
        if (step && item === "Preparing") return null;
        const count = preparing ? undefined : changeCount(item, false);
        if (count && (work || !count[0] && !count[1])) return null;
        return <span className="cb-tool-meta" key={i}>{count ? <ChangeCounts added={count[0]} removed={count[1]} /> : spans(item)}</span>;
      })}
      <Badges value={p.badges} />
      {!step && status === "ask" && confirm === "card" && <span className="cb-tool-askchip"><i className="dot" aria-hidden="true" />Needs your approval</span>}
      {!notice && <span className="cb-tool-sp" />}
      {p.note !== undefined && <span className="cb-tool-note">{spans(p.note)}</span>}
      {verdict && <ReviewCapsule state={verdict} />}
      {step ? <>
        {chip && <span className={classes("cb-step-state", exit !== undefined && "cb-tool-exit")} data-tone={chipTone}>{chip}</span>}
        {status === "running" && !chip ? <span className="cb-step-state" data-tone="live"><span className="cb-work-ring" data-running aria-hidden="true" />
          {age === undefined ? "Running" : clock}</span> : status !== "ask" && clock}
      </> : <>
        {exit !== undefined && <span className="cb-chip st-error cb-tool-exit">exit {exit}</span>}{clock}
        {approved && <span className="cb-tool-approved" data-tone={approved === "denied" ? "bad" : "ok"}>{approvalLabel[approved]}</span>}
        {status === "error" && <span className="cb-tool-st" aria-label="Error">⊗</span>}
        {status === "cancelled" && <span className="cb-tool-st" aria-label="Cancelled">⊘</span>}
      </>}
      {fold.enabled && !work && <span className="cb-chev" aria-hidden="true" />}
      {command && !hasActions && <CopyToolText value={command} canAct={canAct} />}
      {hasActions && <span className="cb-tool-acts">{actions.map(button => {
        const id = showAction(button) ? text(button.id) : undefined;
        if (id === undefined) return null;
        const handlers = id === "toggle" ? fold.events : press(current => records(current.props.tools).some(action => action.id === id) ? id : undefined, act => {
          if (act === "copy") {
            const content = command ?? body.current?.innerText;
            if (content) navigator.clipboard?.writeText(content).catch(() => {});
          } else if (act === "select" || act === "activate") emit({ ev: act, item: node.id });
          else if (act !== "open" && act !== "zoom") emit({ ev: "action", act, ...(mods.current.length && { mods: mods.current }) });
        });
        return <button type="button" key={id} className="cb-tool-act" {...ownClick({ ...handlers,
          onKeyUp: e => { readMods(e); handlers.onKeyUp(e); }, onClick: e => { readMods(e); handlers.onClick(e); } })}>
          {text(button.label) ?? id}{button.keys !== undefined && <Keys keys={button.keys} />}</button>;
      })}</span>}
    </div>
    {status === "ask" && !waiting && <ToolApproval view={view} look={confirm} />}
    {tail !== undefined && more}<div className="cb-tool-body" ref={body} hidden={hidden}>
      {deniedOutput !== undefined && !fold.closed && <CopyToolText value={deniedOutput} canAct={canAct} output />}
      <HiddenDiff.Provider value={hideDiff}>{children}</HiddenDiff.Provider></div>{tail === undefined && more}
  </div>;
}

function Agent(view: NodeView) {
  const { node: { props: p }, attrs, children } = view;
  const fold = useFold(view);
  const status = pick(p.status, ["pending", "running", "done", "failed", "aborted", "idle", "parked"]) ?? "pending";
  const running = status === "running";
  const live = running || status === "pending";
  const stats = object(p.stats) ? p.stats : {};
  const model = text(p.model);
  const context = number(stats.context);
  const percent = context === undefined ? undefined : Math.round(context <= 1 ? context * 100 : context);
  const tokens = number(stats.tokens);
  const cost = number(stats.cost) ?? 0;
  const retry = object(p.retry) ? p.retry : undefined;
  const error = text(retry?.error);
  const contextLabel = percent !== undefined ? text(stats.contextLabel) ?? `${percent}% context` : undefined;
  const tool = running && object(p.tool) ? p.tool : undefined;
  return <div {...attrs} className={classes(attrs.className, `st-${status}`, fold.enabled && "collapsible", fold.closed && "collapsed", p.open === true && "open")}
    style={{ ...attrs.style, "--cb-depth": Math.floor(Math.min(number(p.depth) ?? 0, 6)) } as CSSProperties}>
    <div className="cb-agent-row" {...fold.head}>
      <span className="cb-agent-g" aria-label={status}>{agentGlyph[status] ?? "○"}</span>
      <span className="cb-agent-name">{text(p.name)}</span>
      {typeof p.agent === "string" && <span className="cb-badge cb-agent-role">{p.agent}</span>}
      <Badges value={p.badges} />
      <span className="cb-agent-task" title={text(p.task)}>{spans(p.task)}</span>
      <span className="cb-agent-stats">
        {model && <span className="model" title={model}>{typeof p.thinking === "string" && <i className="dot" data-span={p.thinking} />}{model.split("/").at(-1)}</span>}
        {!!number(stats.tools) && <span className="tools">{number(stats.tools)} tools</span>}
        {!!number(stats.requests) && <span className="req">{number(stats.requests)} req</span>}
        {cost > 0 && <span className="cost">{cost < 0.01 ? "<$0.01" : `$${cost.toFixed(2)}`}</span>}
        <span className="cb-agent-summary">
          {running && number(stats.done) !== undefined && <span className="done">{Math.round((number(stats.done) ?? 0) * 100)}%</span>}
          {percent !== undefined ? <span className={classes("cb-agent-meter", percent >= 90 ? "bad" : percent >= 75 && "warn")}
            data-tip={contextLabel} role="meter" aria-label="Context" aria-valuetext={contextLabel}
            aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.min(100, percent)}>
            <i className="fill" style={{ width: `${Math.min(100, percent)}%` }} />
          </span> : tokens !== undefined && <span className="tok">{compact.format(tokens)}</span>}
          <Clock className="time" age={number(stats.age)} took={number(stats.took)} live={live} />
        </span>
      </span>
    </div>
    {retry ? <div className="cb-agent-now"><span className="cb-retry-state">↻ retry {number(retry.attempt)}/{number(retry.max)} in</span>
      <Clock className="time" age={number(retry.age) ?? 0} countdown={number(retry.delay) ?? 0} live />
      {error && <span className="cb-retry-error" tabIndex={0} data-tip={error} aria-description={error}>{error.split(/\r\n?|\n/, 1)[0]}</span>}
    </div>
      : tool && <div className="cb-agent-now"><span className="ic" aria-hidden="true"><Icon name={toolIcon(tool.name)} /></span><span className="tn">{text(tool.name)}</span>
        <span className="intent">{spans(tool.intent)}</span><Clock className="time" age={number(tool.age)} live /></div>}
    {children.length > 0 && <div className="cb-agent-kids" hidden={fold.closed}>{children}</div>}
  </div>;
}

const itemStates = ["pending", "active", "done", "dropped", "blocked"];
const settled = (item: Record<string, unknown>) => item.status === "done" || item.status === "dropped";
const itemsOf = (value: unknown) => records(value).filter(item => typeof item.id === "string");

function Items({ items, target, open }: { items: Record<string, unknown>[]; target?: string; open?: (id: number) => void }) {
  return <div className="cb-ck-items">{items.map(item => {
    const state = pick(item.status, itemStates) ?? "pending";
    const content = <><span className="cb-ck-g" role="img" aria-label={state}>
      {state === "active" ? <i className="dot" /> : <Icon name={itemIcon[state]} />}</span>
      <span className="cb-ck-t">{spans(item.text)}</span>{item.note !== undefined && <span className="cb-ck-note">{spans(item.note)}</span>}</>;
    const id = Number(item.id), className = `cb-ck-item st-${state}`;
    return open && Number.isSafeInteger(id) && id > 0
      ? <button type="button" className={className} key={text(item.id)} {...localButton(() => open(id))}>{content}</button>
      : <div className={className} key={text(item.id)} data-task-target={item.id === target || undefined}>{content}</div>;
  })}</div>;
}

function Ring({ done, total }: { done: number; total: number }) {
  return <svg className="cb-ring" viewBox="0 0 16 16" aria-hidden="true">
    <circle className="tr" cx="8" cy="8" r="6" /><circle className="fl" cx="8" cy="8" r="6" pathLength="1" strokeDasharray={`${total ? done / total : 0} 1`} />
  </svg>;
}

const taskProgressOrder = (state: unknown) => state === "done" ? 0 : state === "active" ? 1 : 2;

export function EmptyTaskStrip() {
  return <span className="cb-member-task" role="group" aria-label="Tasks, none"><Icon name="list-checks" />No tasks</span>;
}

function Checklist({ node, attrs, canAct, emit, press }: NodeView) {
  const p = node.props;
  const mode = pick(p.mode, ["hud", "reminder", "topbar"]) ?? "full";
  const top = mode === "topbar", anchored = top || mode === "hud";
  const links = top && p.taskLinks === true;
  const phases = records(p.phases);
  const target = mode === "full" ? phases.map(phase => text(phase.target)).find(Boolean) : undefined;
  const listRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (target) listRef.current?.querySelector<HTMLElement>("[data-task-target]")?.scrollIntoView?.({ block: "nearest" });
  }, [target]);
  const items = phases.flatMap(phase => itemsOf(phase.items));
  const done = items.filter(settled).length;
  const tasks = top ? items.filter(item => item.status !== "dropped").sort((a, b) => taskProgressOrder(a.status) - taskProgressOrder(b.status)) : [];
  const emptyTop = top && tasks.length === 0;
  const completed = top ? tasks.filter(item => item.status === "done").length : done;
  const [reminderOpen, setReminderOpen] = useState(false);
  const [hudTarget, setHudTarget] = useState<HTMLElement | null>(null);
  const [hoverTarget, setHoverTarget] = useState<HTMLElement | null>(null);
  const hoverEnd = useRef<number>(undefined);
  const pill = useRef<HTMLButtonElement>(null);
  const popup = useRef<HTMLDivElement>(null);
  const store = useStore();
  const surface = anchored && !emptyTop ? hudTarget ?? hoverTarget : null;
  const open = anchored ? !!surface : reminderOpen;
  const [folds, setFolds] = useState<ReadonlyMap<string, boolean>>(() => new Map());
  const current = items.find(item => item.status === "active") ?? items.find(item => (pick(item.status, itemStates) ?? "pending") === "pending");
  const openTasks = (id?: number) => {
    if (!canAct()) return;
    window.clearTimeout(hoverEnd.current);
    setHoverTarget(null);
    setHudTarget(null);
    emit({ ev: "action", act: id === undefined ? "tasks" : "task", value: id });
  };
  const activate = () => {
    const target = pill.current?.closest<HTMLElement>(".cb-surface") ?? null;
    setHoverTarget(null);
    setHudTarget(value => value ? null : target);
    emit({ ev: "activate", item: "hud" });
  };
  const hud = ownClick(press(currentNode => currentNode.props.mode === mode ? "hud" : undefined, activate));
  useEffect(() => () => window.clearTimeout(hoverEnd.current), []);
  useEffect(() => {
    if (!emptyTop) return;
    window.clearTimeout(hoverEnd.current);
    setHoverTarget(null);
    setHudTarget(null);
  }, [emptyTop]);
  useLayoutEffect(() => {
    const button = pill.current, card = popup.current;
    if (!button || !card || !surface) return;
    const scope = surface.getRootNode();
    const from = opener(button);
    const place = () => {
      const frame = surface.getBoundingClientRect(), anchor = button.getBoundingClientRect();
      card.style.bottom = `${frame.bottom - anchor.top + 8}px`;
      card.style.setProperty("--ck-room", `${Math.max(0, anchor.top - frame.top - 16)}px`);
      card.style.maxWidth = `${Math.max(0, anchor.right - frame.left - 8)}px`;
      card.style.right = `${frame.right - anchor.right}px`;
    };
    if (!top) place();
    const dock = button.closest(".cb-dock");
    const sizes = top || typeof ResizeObserver === "undefined" ? undefined : new ResizeObserver(place);
    for (const el of [surface, dock, button]) if (el) sizes?.observe(el);
    const dismiss = () => {
      setHoverTarget(null);
      setHudTarget(null);
      if (hudTarget && canAct()) emit({ ev: "activate", item: "hud" });
    };
    const outside = (event: Event) => {
      const path = event.composedPath();
      if (!path.includes(button) && !path.includes(card)) dismiss();
    };
    const escape = (event: Event) => {
      const key = event as KeyboardEvent;
      if (key.key !== "Escape" || key.isComposing || !key.composedPath().includes(surface)) return;
      key.preventDefault();
      dismiss();
      returnFocus(from, button, store?.keys, card);
    };
    if (!top) scope.addEventListener("scroll", place, true);
    scope.addEventListener("keydown", escape, true);
    surface.ownerDocument.addEventListener("pointerdown", outside, true);
    return () => {
      sizes?.disconnect();
      scope.removeEventListener("scroll", place, true);
      scope.removeEventListener("keydown", escape, true);
      surface.ownerDocument.removeEventListener("pointerdown", outside, true);
    };
  }, [surface, canAct, emit, top, hudTarget]);
  const list = () => phases.map((phase, i) => {
    const id = text(phase.id) ?? "";
    const group = itemsOf(phase.items);
    const count = group.filter(settled).length;
    const complete = group.length > 0 && count === group.length;
    // A lone phase whose title is null draws no header, as in Tern.
    const titled = phases.length !== 1 || (phase.title !== null && phase.title !== undefined);
    const contains = !!target && (id === target || group.some(item => item.id === target));
    const closed = titled && (folds.get(id) ?? (!contains && (typeof phase.collapsed === "boolean" ? phase.collapsed : complete)));
    return <div className={classes("cb-ck-phase", complete && "done", closed && "folded")} key={`${id}:${i}`}>
      {titled && <button className="cb-ck-ph" type="button" aria-expanded={!closed} data-task-target={id === target || undefined} {...localButton(() => {
        if (links && Number.isSafeInteger(Number(id)) && Number(id) > 0) openTasks(Number(id));
        else setFolds(new Map(folds).set(id, !closed));
      })}>
        <Ring done={count} total={group.length} /><span className="t">{spans(phase.title)}</span><span className="n">{count}/{group.length}</span></button>}
      {(!closed || links) && <Items items={group} target={target} open={links ? openTasks : undefined} />}
    </div>;
  });
  if (emptyTop) return <div {...attrs} className={classes(attrs.className, mode)}>{links ?
    <button type="button" className="cb-member-task" data-task-entry aria-label="Open Tasks" {...localButton(() => openTasks())}><Icon name="list-checks" />No tasks</button> : <EmptyTaskStrip />}</div>;
  return <div {...attrs} ref={listRef} className={classes(attrs.className, mode, open && "open")} role="group" aria-label={attrs["aria-label"] ?? `Todos, ${done} of ${items.length} done`}
    onPointerEnter={top ? event => {
      window.clearTimeout(hoverEnd.current);
      if (event.pointerType === "mouse" && !hudTarget) setHoverTarget(event.currentTarget.closest<HTMLElement>(".cb-surface"));
    } : undefined}
    onPointerLeave={top ? () => { hoverEnd.current = window.setTimeout(() => setHoverTarget(null), 160); } : undefined}>
    {anchored ? <><button ref={pill} className={top ? "cb-member-task" : "cb-ck-pill"} type="button" aria-expanded={open}
      aria-label={top ? `Tasks, ${completed}/${tasks.length}` : undefined} {...hud}>
      {top ? <><Icon name="list-checks" /><ProgressBars states={tasks.map(item => text(item.status))} /></> : <><Ring done={done} total={items.length} />
        <span className="t" title={current ? plain(current.text) : undefined}>{current ? spans(current.text) : items.length === done && items.length ? "All done" : "Todos"}</span></>}
      <span className="n">{completed}/{top ? tasks.length : items.length}</span></button>
      {/* Paint the list outside the dock's clip. */}
      {surface && <>{top ? <div ref={popup} className="cb-checklist cb-ck-pop cb-member-checklist">{links && <button type="button" className="cb-link cb-card-link cb-task-strip-link"
        {...localButton(() => openTasks())}><Icon name="list-checks" />Open Tasks<Icon name="open" /></button>}{list()}</div> :
        createPortal(<div ref={popup} className="cb-checklist cb-ck-pop">{list()}</div>, surface)}</>}</> : mode === "reminder" ? <>
      <button className="cb-ck-rh" type="button" aria-expanded={open} {...ownClick({ onClick: () => { if (canAct()) setReminderOpen(!open); } })}>
        <span className="ic" aria-hidden="true"><Icon name="warn" /></span><span className="t">{items.length - done} todos still open</span><span className="n">{spans(p.note)}</span><span className="cb-chev" /></button>
      {open && <Items items={items.filter(item => !settled(item))} />}</> : list()}
  </div>;
}

function Block({ attrs, node, child, useNodeValue }: NodeView) {
  const p = node.props;
  const raw = useNodeValue(node.id, (current, lookup) => {
    let lastAnsi: string | undefined;
    for (const id of current?.children ?? []) {
      if (id === "raw" || id.endsWith(".raw")) return id;
      if (lookup(id)?.kind === "ansi") lastAnsi = id;
    }
    return lastAnsi;
  });
  const rawText = useNodeValue(raw ?? "", current => text(current?.props.text));
  const native = node.children.find(id => id !== raw);
  const [showRaw, setShowRaw] = useState(false);
  const selected = showRaw ? raw ?? native : native ?? raw;
  const isRaw = selected === raw;
  const running = p.state === "running";
  const exit = typeof p.exit === "number" && Number.isInteger(p.exit) && p.exit !== 0 ? p.exit : undefined;
  const took = number(p.took) ?? 0;
  const lens = text(p.lens);
  const lensIcon = lens?.split(/[. ]/)[0] === "git" ? "git" : "cpu";
  const label = text(p.line) ?? text(p.cmd);
  return <div {...attrs} className={classes(attrs.className, !running && exit !== undefined && "failed")}
    data-role={attrs["data-role"] ?? (lens ? `lens.${lens}` : undefined)} data-state={running ? "running" : "done"} data-view={isRaw ? "raw" : "native"}>
    <div className="cb-block-bar"><span className="cb-block-lens" title={text(p.cmd)}><span className="cb-block-ic" aria-hidden="true"><Icon name={lensIcon} /></span><span className="lbl">{label}</span></span>
      {native && raw && <div className="cb-block-seg" role="group" aria-label="Output">
        <button type="button" className={classes("cb-block-opt", !isRaw && "on")} aria-pressed={!isRaw} {...ownClick({ onClick: () => setShowRaw(false) })}>Native</button>
        <button type="button" className={classes("cb-block-opt", isRaw && "on")} aria-pressed={isRaw} {...ownClick({ onClick: () => setShowRaw(true) })}>Raw</button></div>}
      {rawText && <button type="button" className="cb-block-copy" aria-label="Copy output" {...ownClick({ onClick: () => {
        navigator.clipboard?.writeText(rawText.replace(/\u001b\[[0-?]*[ -/]*[@-~]/g, "")).catch(() => {});
      } })}>Copy</button>}
    </div>
    <div className="cb-block-body">{selected && child(selected)}</div>
    {!running && (exit !== undefined || took > 1000) && <div className="cb-block-foot">
      {exit !== undefined && <span className="cb-badge" data-tone="error">exit {exit}</span>}{took > 1000 && <span className="cb-block-took">{formatTime(took)}</span>}</div>}
  </div>;
}

export const work = {
  tool: { props: ["name", "title", "target", "targetKind", "meta", "badges", "note", "expired", "exit", "status", "age", "took", "at", "intent", "access", "actor", "reviewState",
    "frame", "collapsible", "collapsed", "preview", "command", "tools", "confirm", "ask", "approved", "permission"], View: (view: NodeView) => {
      const { permission, status } = view.node.props;
      return status === "ask" && view.trail === undefined && object(permission) ? Permission(view, permission) : <Tool {...view} />;
    } },
  agent: { props: ["name", "agent", "badges", "task", "status", "model", "thinking", "stats", "tool", "retry", "depth", "collapsible", "collapsed", "open"], View: Agent },
  "background-jobs": { props: ["open", "states", "runs"], View: BackgroundJobs, ownClick: true },
  "background-detail": { props: ["label", "status", "command", "path", "exitCode", "log", "run"], View: BackgroundDetail, ownClick: true },
  checklist: { props: ["phases", "mode", "note", "taskLinks"], View: Checklist },
  block: { props: ["cmd", "line", "cwd", "lens", "state", "exit", "took", "age"], View: Block },
} satisfies Renderers;
function Receipt({ node, attrs, children: [head, ...details] }: NodeView) {
  const status = pick(node.props.status, ["done", "stopped", "failed"]);
  const actor = workActor(node.props.actor);
  return <div {...attrs} data-status={status}>
    <div className="cb-receipt-summary">
      {status && <span className="cb-receipt-marks" aria-hidden="true">
        <Icon name={status === "done" ? "check-circle" : status === "failed" ? "x" : "square"} />
        {actor && pixelMark(actor, "cb-receipt-face")}
      </span>}
      {head}
    </div>
    {details.length > 0 && <div className="cb-receipt-details">{details}</div>}
  </div>;
}

function ReceiptLabel({ node, attrs }: NodeView) {
  return <span {...attrs}>{text(node.props.text)?.replace(/^(@|· )/, "")}</span>;
}

export const workRoles = {
  "collab.view.background.row": { View: BackgroundRow, props: [] },
  "collab.view.background.owner": { View: BackgroundOwner, props: ["text"] },
  "collab.view.fleet.receipt": { View: Receipt, props: ["ref", "status", "actor"] },
  "collab.view.fleet.receipt.name": { View: ReceiptLabel, props: [] },
  "collab.view.fleet.receipt.verb": { View: ReceiptLabel, props: [] },
} satisfies Roles;
