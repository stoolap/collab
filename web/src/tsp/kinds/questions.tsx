import { createContext, useContext, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { object, type Node, type Props } from "../../engine";
import { classes, number, ownClick, pick, text, type NodeView, type Renderers, type Roles } from "../common";
import { Icon, Keys } from "./symbols";
import { DecisionCard } from "./work";

type Answer = string | string[];
type Choice = { value: string; label: string; detail?: string };
type Question = { id: string; prompt: string; description?: string; choices: Choice[]; multi: boolean; required: boolean; other: boolean };
const questionDecision = createContext<{ actions: HTMLElement | null; other?: string; tools?: ReactNode } | null>(null);
const pollDecision = { actions: null };

function useDecisionMember({ node, useNodeValue }: NodeView) {
  return useNodeValue(node.children[0] ?? "", avatar => avatar?.kind === "avatar" ? text(avatar.props.text) : undefined) ?? "";
}

function AskCard(view: NodeView) {
  const [actions, setActions] = useState<HTMLDivElement | null>(null);
  const { node, useNodeValue, child } = view;
  const member = useDecisionMember(view);
  const body = useNodeValue(`${node.id}.body`, n => n?.children);
  const options = body?.find(id => id.startsWith(`${node.id}.body.options`));
  const more = useNodeValue(options ?? "", n => {
    const items = n?.props.items;
    if (Array.isArray(items) && items.length > 1) return `${stepOf(n?.props.step, items.length) + 1} of ${items.length}`;
  });
  const other = body?.find(id => id === `${node.id}.body.other`);
  const error = body?.find(id => id === `${node.id}.body.error`);
  const foot = `${node.id}.foot`;
  const buttons = useNodeValue(foot, n => n?.children) ?? [];
  // These change the picked choice and do not answer the card: they sit beside the question, so the answers fit one line on a phone.
  const tools = buttons.filter(id => id === `${foot}.clear` || id === `${foot}.edit`);
  return <DecisionCard view={view} member={member} request="asks you" more={more} status="Needs your answer" tone="blue"
    error={error && child(error)} actionHost={setActions}
    actions={<div className="cb-row">{buttons.filter(id => !tools.includes(id)).map(id => child(id))}</div>}>
    <questionDecision.Provider value={{ actions, other, tools: tools.length > 0 && tools.map(id => child(id)) }}>
      {body?.map(id => id !== other && id !== error && child(id))}
    </questionDecision.Provider>
  </DecisionCard>;
}

function PollCard(view: NodeView) {
  const { node, child } = view;
  const [, options, why, foot] = node.children;
  const member = useDecisionMember(view);
  const poll = object(node.props.poll) ? node.props.poll : {};
  return <DecisionCard view={view} member={member} request={`opened poll ${number(poll.id) ?? ""}`}
    more={`${number(poll.voted) ?? 0} of ${number(poll.total) ?? 0} voted`} status="Needs your vote" tone="blue"
    actions={foot && child(foot)}>
    <questionDecision.Provider value={pollDecision}>{options && child(options)}</questionDecision.Provider>
    {why && child(why)}
  </DecisionCard>;
}

function questions(value: unknown): Question[] {
  if (!Array.isArray(value)) return [];
  return value.flatMap(record => {
    if (!object(record) || typeof record.id !== "string") return [];
    const choices = (Array.isArray(record.choices) ? record.choices : []).flatMap(item => {
      if (typeof item === "string") return [{ value: item, label: item }];
      if (!object(item) || typeof item.value !== "string") return [];
      return [{ value: item.value, label: text(item.label) ?? item.value, detail: text(item.detail) }];
    });
    return [{ id: record.id, prompt: text(record.prompt) ?? "", description: text(record.description), choices,
      multi: record.multi === true, required: record.required === true, other: record.other === true || object(record.other) }];
  });
}

const answer = (value: unknown): Answer | undefined => Array.isArray(value) ? value.filter((item): item is string => typeof item === "string") : text(value);
const same = (a: unknown, b: unknown) => a === b || (Array.isArray(a) && Array.isArray(b) && a.length === b.length && a.every((v, i) => v === b[i]));
const has = (value: Answer | undefined) => Array.isArray(value) ? value.length > 0 : !!value?.trim();
const stepOf = (value: unknown, len: number) => Math.max(0, Math.min(len - 1, Math.floor(number(value) ?? 0)));

function readQuestion(node: Node, id: string): Props | undefined {
  if (!Array.isArray(node.props.items)) return;
  return node.props.items.find((item): item is Props => object(item) && item.id === id);
}

function OtherSlot({ view, question, active }: { view: NodeView; question: Question; active: boolean }) {
  const host = useRef<HTMLDivElement>(null);
  const remembered = useRef<HTMLElement | undefined>(undefined);
  const id = view.useNodeValue(view.node.id, (self, lookup) => question.other ? self?.children.find(childId => {
    const input = lookup(childId);
    return input?.kind === "input" && input.props.key === `${question.id}.other`;
  }) : undefined);
  useLayoutEffect(() => {
    if (!active || !host.current || !remembered.current?.isConnected) return;
    const root = host.current.getRootNode();
    const focused = root instanceof ShadowRoot || root instanceof Document ? root.activeElement : null;
    if (!focused || focused === document.body || focused.closest(".q-other[hidden]")) remembered.current.focus({ preventScroll: true });
  }, [active]);
  return id ? <div className="q-other" ref={host} hidden={!active} onFocusCapture={e => {
    if (e.target instanceof HTMLElement) remembered.current = e.target;
  }} onBlurCapture={e => {
    if (active && e.relatedTarget && !e.currentTarget.contains(e.relatedTarget)) remembered.current = undefined;
  }}>{view.child(id)}</div> : null;
}

export function Questions(view: NodeView) {
  const { node, attrs, canAct, emit, press } = view;
  const p = node.props;
  const decision = useContext(questionDecision);
  const items = useMemo(() => questions(p.items), [p.items]);
  const variant = pick(p.variant, ["inline", "list"]) ?? "steps";
  const inlineDecision = variant === "inline" && decision !== null;
  const optionRows = variant === "steps" || inlineDecision;
  const initial = stepOf(p.step, items.length);
  const sent = object(p.answers) ? p.answers : undefined;
  const [local, setLocal] = useState(() => ({ sent, initial, step: initial, edits: new Map<string, Answer>() }));
  let state = local;
  if (local.sent !== sent || local.initial !== initial) {
    state = { sent, initial, step: local.initial === initial ? local.step : initial,
      edits: new Map([...local.edits].filter(([id]) => same(local.sent?.[id], sent?.[id]))) };
    setLocal(state);
  }
  const step = stepOf(state.step, items.length);
  const current = items[step];
  if (!current) return <div {...attrs} data-variant={variant} role="form" />;
  const valueOf = (id: string) => state.edits.get(id) ?? answer(sent?.[id]);
  const summary = (item: Question) => {
    const value = valueOf(item.id);
    return (Array.isArray(value) ? value : value === undefined ? [] : [value]).map(v => item.choices.find(choice => choice.value === v)?.label ?? v).join(", ");
  };
  const control = (resolve: (current: Node) => string | undefined, run: () => void) => {
    const handlers = press(resolve, run);
    return ownClick({ ...handlers, onPointerDown: e => { e.preventDefault(); handlers.onPointerDown(e); } });
  };
  const selected = valueOf(current.id);
  const valid = items.every(item => !item.required || has(valueOf(item.id)));
  const answered = items.filter(item => has(valueOf(item.id))).length;
  const choiceControls = <div className="q-choices" role={current.multi ? "group" : "radiogroup"} aria-label={current.prompt}
    // Arrows move the focus between the choices, as in a radio group, and pick nothing; they never reach the program.
    onKeyDown={e => {
      const by = { ArrowDown: 1, ArrowRight: 1, ArrowUp: -1, ArrowLeft: -1 }[e.key];
      if (!by || e.metaKey || e.ctrlKey || e.altKey || e.shiftKey) return;
      const choices = [...e.currentTarget.querySelectorAll<HTMLElement>(".q-choice")];
      const at = choices.indexOf(e.target as HTMLElement);
      if (at < 0) return;
      e.preventDefault();
      e.stopPropagation();
      choices[(at + by + choices.length) % choices.length]?.focus();
    }}>
    {current.choices.map(({ value, label, detail }, i) => {
      const on = Array.isArray(selected) ? selected.includes(value) : selected === value;
      const pressChoice = control(n => {
        const question = readQuestion(n, current.id);
        const choices = Array.isArray(question?.choices) ? question.choices : [];
        return choices.some(choice => choice === value || object(choice) && choice.value === value)
          ? JSON.stringify([n.props.step, current.id, question?.multi, value]) : undefined;
      }, () => {
        const old = Array.isArray(selected) ? selected : selected === undefined ? [] : [selected];
        const next = current.multi ? on ? old.filter(v => v !== value) : [...old, value] : value;
        // Opening the editor does not select an answer. Only a saved Other does.
        if (!decision || value !== "other") setLocal({ ...state, edits: new Map(state.edits).set(current.id, next) });
        emit({ ev: "change", item: current.id, value: next });
      });
      return <button key={value} type="button" className={classes("q-choice", !optionRows && "q-chip", on && "on")}
        role={current.multi ? "checkbox" : "radio"} aria-checked={on} disabled={!!decision?.other} {...pressChoice}>
        {optionRows && <span className={classes("q-mark", current.multi ? "q-box" : "q-dot")} aria-hidden="true">
          {on && (current.multi ? <Icon name="check" /> : <i className="q-pip" />)}</span>}
        <span className="q-text"><span className="q-label">{label}</span>{optionRows && detail && <span className="q-detail">{detail}</span>}</span>
        {on && current.multi && !optionRows && <span className="q-tick" aria-hidden="true"><Icon name="check" /></span>}
        {!inlineDecision && i < 9 && <span className="q-key" aria-hidden="true"><Keys keys={[String(i + 1)]} /></span>}
      </button>;
    })}
  </div>;
  const heading = (item: Question) => <div className="q-head"><span className="q-prompt">
    {variant === "inline" && !inlineDecision && <span className="q-spark"><Icon name="sparkle" /></span>}{item.prompt}{item.required && !decision && <span className="q-req" aria-label="required">*</span>}
    {variant === "inline" && items.length > 1 && <span className="q-count">{step + 1}/{items.length}</span>}</span>
    {item.description && <span className="q-desc">{item.description}</span>}{decision?.tools && <span className="q-tools">{decision.tools}</span>}</div>;
  const footButton = (act: string, label: string, allowed: boolean, primary: boolean, run: () => void) => <button type="button" className="cb-button"
    data-variant={primary ? "primary" : "quiet"} aria-disabled={!allowed || undefined}
    {...control(n => allowed && readQuestion(n, current.id) ? JSON.stringify([act, n.props.step, n.props.answers, current.id]) : undefined, run)}>
    {label}</button>;
  const stepButton = (act: "back" | "skip" | "next", label: string, allowed = true) => footButton(act, label, allowed, act === "next", () => {
    const edits = new Map(state.edits);
    if (act === "skip") edits.set(current.id, current.multi ? [] : "");
    setLocal({ ...state, edits, step: stepOf(step + (act === "back" ? -1 : 1), items.length) });
    emit({ ev: "action", act, item: current.id });
  });
  // The program answers an incomplete send with an error on the decision card, so its button is never off there.
  const submit = () => footButton("submit", text(p.submit) || "Submit", valid || decision !== null, true, () => {
    if (!canAct()) return;
    const values = { ...sent, ...Object.fromEntries(state.edits) };
    emit({ ev: "action", act: "submit", value: values });
  });
  const stepActions = () => <>{step > 0 && stepButton("back", "Back")}{!decision && <span className="q-fill" />}
    {!current.required && step < items.length - 1 && stepButton("skip", "Skip")}
    {step === items.length - 1 ? submit() : stepButton("next", "Next", !current.required || has(selected))}</>;
  if (decision) return <div {...attrs} role="form" data-variant={optionRows ? "steps" : variant}>
    <div className="q-body">{heading(current)}{choiceControls}{decision.other && view.child(decision.other)}</div>
    {!decision.other && decision.actions && createPortal(stepActions(), decision.actions)}
  </div>;
  return <div {...attrs} role="form" data-variant={variant}>
    {variant === "list" ? <><div className="q-body">{items.map((item, i) =>
      <div className={classes("q-q", i === step ? "open" : has(valueOf(item.id)) && "done")} key={item.id} role="group" aria-label={item.prompt}>
        {i === step ? <>{heading(item)}{choiceControls}</> : <button className="q-head" type="button" {...control(n => readQuestion(n, item.id) ? item.id : undefined, () => {
          setLocal({ ...state, step: i }); emit({ ev: "select", item: item.id });
        })}><span className={has(valueOf(item.id)) ? "q-ok" : "q-num"}>{has(valueOf(item.id)) ? <Icon name="check" /> : i + 1}</span>
          <span className="q-prompt">{item.prompt}{item.required && <span className="q-req" aria-label="required">*</span>}</span>
          {has(valueOf(item.id)) && <span className="q-sum">{summary(item)}</span>}</button>}
        {item.other && <OtherSlot view={view} question={item} active={i === step} />}</div>)}</div>
      <div className="q-foot"><span className="q-count">{answered} of {items.length} answered</span><span className="q-fill" />{submit()}</div></> :
      <div className="q-body">
        {variant === "steps" && <div className="q-top"><div className="q-progress" role="progressbar" aria-label="Question progress" aria-valuemin={0}
          aria-valuemax={items.length} aria-valuenow={step + 1}>{items.map((item, i) => <i key={item.id} className={classes("q-seg", i <= step && "on")} />)}</div>
          <span className="q-count">{step + 1} of {items.length}</span></div>}
        {heading(current)}{choiceControls}{items.filter(item => item.other).map(item => <OtherSlot key={item.id} view={view} question={item} active={current.id === item.id} />)}
        {variant === "inline" ? <div className="q-hint">{text(p.hint) ?? [current.choices.length > 0 ? `1–${Math.min(9, current.choices.length)} picks` : "",
          current.other && "or type an answer", !current.required && "skip to leave it"].filter(Boolean).join(" · ")}</div> :
          <div className="q-foot">{stepActions()}</div>}
      </div>}
  </div>;
}

export const questionKinds = {
  questions: { View: Questions, props: ["items", "answers", "step", "variant", "hint", "submit"] },
} satisfies Renderers;

export const questionRoles = {
  "collab.view.ask": { View: AskCard, props: [] },
  "collab.view.poll": { View: PollCard, props: ["poll"] },
} satisfies Roles;
