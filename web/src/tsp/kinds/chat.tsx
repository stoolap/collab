import { type ReactNode, useId, useLayoutEffect, useRef, useState } from "react";
import { object, type Node } from "../../engine";
import { classes, localButton, number, ownClick, pick, text, type NodeView, type Renderers } from "../common";
import { revealFocus } from "../effects";
import { composerPart } from "../parts";
import { useClipboard } from "./clipboard";
import { clipLines, sameClip, type Clip } from "./layout";
import { Icon, Keys, suggestionMagic } from "./symbols";
import { visibleText } from "./text";

const records = (value: unknown) => Array.isArray(value) ? value.filter(object) : [];
const nameOf = (value: string) => value.replace(/[._-]/g, " ").replace(/^./, ch => ch.toUpperCase());
const actionIcons: Readonly<Record<string, string>> = { copy: "copy", retry: "history", regenerate: "history", refresh: "history", edit: "list", share: "send", rewind: "history" };

function messageText(node: Node, lookup: (id: string) => Node | undefined): string {
  if (node.kind === "avatar" || node.props.hidden === true || node.props.secret === true) return "";
  const own = visibleText(node.props.spans ?? node.props.text);
  return own || node.children.map(id => {
    const child = lookup(id);
    return child ? messageText(child, lookup) : "";
  }).filter(Boolean).join("\n");
}

function MessageCopy({ id, label, icon, press, lookup }: {
  id: string; label: string; icon?: string; press: NodeView["press"]; lookup: (id: string) => Node | undefined;
}) {
  const { copy, label: result, write } = useClipboard();
  const handlers = press(current => records(current.props.actions).some(item => item.act === "copy") ? "copy" : undefined, () => {
    const current = lookup(id);
    if (current) write((text(current.props.replyHead) ?? "") + messageText(current, lookup));
  });
  return <>
    <button type="button" className="cb-msg-act cb-icon-action" data-act="copy" title="" data-tip={result ?? label} aria-label={label} aria-description={result} {...ownClick(handlers)}>
      <span className="cb-msg-act-ic" aria-hidden="true"><Icon name={copy === "copied" ? "check" : copy === "failed" ? "x" : icon} /></span>
    </button>
    <span className="cb-msg-copy-result" role="status">{result}</span>
  </>;
}

function ClosingNote({ children }: { children: ReactNode }) {
  const id = useId();
  const body = useRef<HTMLDivElement>(null);
  const reveal = useRef<Element | null>(null);
  const [clip, setClip] = useState<Clip>();
  const [open, setOpen] = useState(false);
  useLayoutEffect(() => {
    const el = body.current;
    if (!el || typeof ResizeObserver === "undefined") return;
    // Measure the full body, not the clip. Opening the note does not change what is measured.
    const observer = new ResizeObserver(() => {
      const next = clipLines(el, 4);
      setClip(prior => sameClip(prior, next));
    });
    observer.observe(el);
    return () => observer.disconnect();
  }, []);
  useLayoutEffect(() => {
    if (!open) return;
    if (reveal.current) revealFocus(reveal.current);
    reveal.current = null;
  }, [open]);
  const hidden = clip?.hidden ?? 0;
  return <>
    <div className="cb-note-clip" id={id} style={{ maxHeight: open ? undefined : clip?.height }} onFocus={event => {
      if (open || clip?.height === undefined) return;
      // A clipped link or button is still in the tab order. Reveal it without moving focus.
      if (event.target.getBoundingClientRect().bottom > event.currentTarget.getBoundingClientRect().bottom) {
        reveal.current = event.target;
        setOpen(true);
      }
    }}>
      <div ref={body}>{children}</div>
    </div>
    {hidden > 0 && <button type="button" className="cb-more" aria-expanded={open} aria-controls={id} {...localButton(() => setOpen(!open))}>
      {open ? "Show less" : `${hidden} more ${hidden === 1 ? "line" : "lines"}`}<Icon name={open ? "chevron-up" : "chevron-down"} />
    </button>}
  </>;
}

export function Message(view: NodeView) {
  const { node, attrs, useNodeValue, child, emit, press } = view;
  const p = node.props;
  const approvalPending = p.approvalPending === true;
  const variant = approvalPending ? "bubble" : pick(p.variant, ["bubble", "flat"]) ?? "auto";
  const side = p.side === "end" ? "end" : "start";
  const continued = p.continued === true;
  const bubbleEnd = side === "end" && variant !== "flat";
  const avatar = node.children.find(id => id === p.avatar);
  const showAvatar = !!avatar && !bubbleEnd && !continued;
  const authors = !continued && !bubbleEnd;
  const time = text(p.time);
  const quote = p.forMe === true ? text(p.replyQuote) : undefined;
  const body = node.children.filter(id => id !== avatar);
  const lookup = useNodeValue(node.id, (_, read) => read);
  const [local, setLocal] = useState(() => ({ source: p.reactions, flips: new Map<string, boolean>() }));
  let flips = local.flips;
  const reactions = records(p.reactions);
  if (local.source !== p.reactions) {
    const previous = new Map(records(local.source).map(r => [r.text, r.on === true]));
    flips = new Map(reactions.flatMap(r => typeof r.text === "string" && previous.get(r.text) === (r.on === true) && local.flips.has(r.text)
      ? [[r.text, local.flips.get(r.text)!] as const] : []));
    setLocal({ source: p.reactions, flips });
  }
  const actions = records(p.actions);
  const status = text(p.status) ?? (bubbleEnd ? time : undefined);
  return <article {...attrs} data-variant={variant} data-side={side}
    className={classes(attrs.className, continued && "continued", showAvatar && "has-av", p.reveal === "always" && "reveal",
      p.pending === true && "pending", p.forMe === true && "for-me", approvalPending && "approval-pending")}>
    {(showAvatar || variant === "flat" && continued) && <div className="cb-msg-av">
      {showAvatar && <div className="cb-msg-pic">{child(avatar)}</div>}
      {variant === "flat" && continued && time && <span className="cb-msg-stamp" aria-hidden="true">{time}</span>}
    </div>}
    {authors && <div className="cb-msg-head"><span className="cb-msg-author">{text(p.author)}</span><span className="cb-msg-time">{time}</span></div>}
    {body.length > 0 && <div className="cb-msg-body">
      {quote && <div className="cb-msg-quote" role="group" aria-label="Answered message" title={quote}>
        <Icon name="reply" /><span>{quote}</span>
      </div>}
      {p.role === "collab.view.closing-note" ? <ClosingNote>{body.map(child)}</ClosingNote> : body.map(child)}
    </div>}
    {reactions.length > 0 && <div className="cb-msg-reacts" role="group" aria-label="Reactions">{reactions.map((reaction, i) => {
      const emoji = text(reaction.text);
      if (!emoji) return null;
      const offered = reaction.on === true;
      const on = flips.get(emoji) ?? offered;
      const count = Math.max(0, Math.floor(number(reaction.count) ?? 0) + Number(on) - Number(offered));
      return <button type="button" className={classes("cb-msg-react", on && "on")} key={emoji} data-i={i} aria-pressed={on} aria-label={`${emoji} ${count}`}
        {...ownClick(press(current => {
          const r = records(current.props.reactions).find(item => item.text === emoji);
          return r && JSON.stringify([emoji, r.on]);
        }, () => {
          setLocal({ source: p.reactions, flips: new Map(flips).set(emoji, !on) });
          emit({ ev: "change", value: emoji, on: !on });
        }))}><span className="cb-msg-emoji">{emoji}</span>{count > 0 && <span className="cb-msg-count">{count}</span>}</button>;
    })}</div>}
    {(actions.length > 0 || status) && <div className="cb-msg-foot">
      {actions.length > 0 && <div className="cb-msg-acts" role="toolbar" aria-label="Message actions">{actions.map(action => {
        const act = text(action.act);
        if (!act) return null;
        const label = text(action.title) ?? nameOf(act);
        const icon = text(action.icon) ?? (Object.hasOwn(actionIcons, act) ? actionIcons[act] : undefined);
        if (act === "copy") return <MessageCopy key={act} id={node.id} label={label} icon={icon} press={press} lookup={lookup} />;
        const handlers = press(current => records(current.props.actions).some(item => item.act === act) ? act : undefined, name => {
          if (name === "activate" || name === "select") emit({ ev: name, item: node.id });
          else if (name !== "open" && name !== "zoom" && name !== "toggle") emit({ ev: "action", act: name });
        });
        return <button type="button" key={act} className="cb-msg-act cb-icon-action" data-act={act} title="" data-tip={label} aria-label={label} {...ownClick(handlers)}>
          <span className="cb-msg-act-ic" aria-hidden="true"><Icon name={icon} /></span></button>;
      })}</div>}
      {status && <span className={classes("cb-msg-status", p.pending === true && "cb-fx-shimmer")}>{status}</span>}
    </div>}
  </article>;
}

export function Suggestions({ node, attrs, press, emit }: NodeView) {
  const p = node.props;
  const variant = pick(p.variant, ["rows", "cards"]) ?? "chips";
  const inBar = composerPart(p) === "suggestions";
  const list = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    if (!inBar || !list.current || typeof ResizeObserver === "undefined") return;
    const labels = list.current.querySelectorAll<HTMLElement>(".cb-sug-text");
    const update = (label: HTMLElement) => {
      const button = label.closest("button");
      if (!button) return;
      if (label.clientWidth && label.scrollWidth > label.clientWidth) button.title = label.textContent;
      else button.removeAttribute("title");
    };
    const sizes = new ResizeObserver(entries => entries.forEach(({ target }) => update(target as HTMLElement)));
    labels.forEach(label => { update(label); sizes.observe(label); });
    return () => sizes.disconnect();
  }, [inBar, p.items]);
  return <div {...attrs} ref={list} data-variant={variant} role="list">{records(p.items).map((item, i) => {
    const prompt = text(item.text);
    if (prompt === undefined) return null;
    const id = text(item.id) ?? prompt;
    const detail = text(item.detail);
    const icon = text(item.icon) ?? (variant === "chips" ? "sparkle" : undefined);
    const glyph = inBar && variant === "chips" && icon === "sparkles" ? suggestionMagic : icon ? <Icon name={icon} /> : "›";
    const keycaps = variant === "rows" && (item.keys ?? (i < 9 ? [String(i + 1)] : []));
    const activation = press(current => records(current.props.items).some(x => (text(x.id) ?? text(x.text)) === id && x.text === prompt) ? id : undefined,
      selected => emit({ ev: "activate", item: selected }));
    return <div key={id} role="listitem" className="cb-sug" data-item={id}>
      <button type="button" className="cb-sug-hit" data-tip={!inBar && variant === "chips" ? detail : undefined}
        aria-description={!inBar && variant === "chips" ? detail : undefined} {...ownClick(activation)}>
        {(icon || variant === "rows") && <span className="cb-sug-ic" aria-hidden="true">{glyph}</span>}
        <span className="cb-sug-body"><span className="cb-sug-text">{prompt}</span>{detail && variant !== "chips" && <span className="cb-sug-detail">{detail}</span>}</span>
        {keycaps && <span className="cb-sug-keys" aria-hidden="true"><Keys keys={keycaps} /></span>}
      </button>
    </div>;
  })}</div>;
}

export const chat = {
  message: { View: Message, props: ["variant", "side", "author", "time", "avatar", "continued", "reactions", "reveal", "status", "pending", "forMe", "replyHead", "replyQuote", "approvalPending"] },
  suggestions: { View: Suggestions, props: ["items", "variant"] },
} satisfies Renderers;
