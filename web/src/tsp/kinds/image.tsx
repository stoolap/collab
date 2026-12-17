import { useContext, type CSSProperties } from "react";
import { object, type Node } from "../../engine";
import { useBlob } from "../content/blobs";
import { Icon } from "./symbols";
import { classes, extent, number, ownClick, text, type NodeView, type Renderers } from "../common";
import { OpenPreview, Picture } from "./image-preview";

const clickAction = (node: Node) => object(node.props.actions) ? text(node.props.actions.click) : undefined;

function ImageView({ node, attrs, children, press, emit, passive }: NodeView & { passive?: boolean }) {
  const p = node.props;
  const blob = useBlob(p.blob);
  const open = useContext(OpenPreview);
  const alt = attrs["aria-label"] ?? text(p.alt) ?? "Image";
  const natural = blob ? blob.width / blob.height : 0;
  const givenW = number(p.w) || undefined, givenH = number(p.h) || undefined;
  const width = givenW ?? (givenH && natural ? givenH * natural : blob?.width);
  const height = givenH ?? (givenW && natural ? givenW / natural : blob?.height);
  const maxH = object(p.max) && typeof p.max.h === "string" ? extent(p.max.h) : undefined;
  const ratio = width && height ? width / height : undefined;
  const style = { ...attrs.style, maxHeight: undefined, "--img-w": width ? `${width}px` : undefined,
    "--img-ratio": ratio, "--img-max-h": maxH } as CSSProperties;
  const action = clickAction(node);
  const zoom = !passive && !p.builtin && !!blob && (!action || action === "zoom");
  const custom = action && action !== "zoom" && action !== "toggle";
  const events = custom ? ownClick(press(clickAction, act => emit(act === "select" || act === "activate"
    ? { ev: act, item: node.id } : { ev: "action", act }))) : undefined;
  const overChild = ({ target, currentTarget }: { target: EventTarget; currentTarget: HTMLElement }) =>
    target instanceof Element && target.closest(".sf-img-over")?.parentElement === currentTarget;
  return <div {...attrs} aria-label={undefined} className={classes(attrs.className, !blob && "missing", zoom && "sf-zoom", !!custom && "sf-act")} style={style}
    onPointerDown={events && (e => { if (!overChild(e)) events.onPointerDown(e); })}
    onPointerCancel={events?.onPointerCancel}
    onClick={events && (e => { if (!overChild(e)) events.onClick(e); })}>
    {blob ? zoom ? <button type="button" className="sf-img-open" aria-label={alt} onMouseDown={e => e.preventDefault()}
        onPointerUp={e => e.stopPropagation()} onKeyDown={e => { if (e.key === "Enter" || e.key === " ") e.stopPropagation(); }}
        {...ownClick({ onClick: e => open({ id: node.id, blob }, e.currentTarget) })}><Picture blob={blob} alt={alt} /></button>
      : <Picture blob={blob} alt={alt} />
      : <div className="sf-img-card" role="img" aria-label={alt} title={blob === null || p.builtin ? "Image unavailable" : "The image data has not arrived"}>
        <Icon name="image" />
        <span className="sf-img-alt">{text(p.alt) ?? (blob === null || p.builtin ? "Image unavailable" : "Image loading")}</span>
      </div>}
    {children.length > 0 && <div className="sf-img-over">{children}</div>}
  </div>;
}

export const images = { image: { View: ImageView, ownClick: true, props: ["alt", "blob", "w", "h", "path", "builtin"] } } satisfies Renderers;
export const passiveImage = { ...images.image, View: (props: NodeView) => <ImageView {...props} passive /> };
