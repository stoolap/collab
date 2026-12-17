import { useId, useLayoutEffect, useRef, type CSSProperties } from "react";
import { object } from "../../engine";
import { useBlob } from "../content/blobs";
import { classes, extent, number, text, type NodeView, type Renderers } from "../common";
import { mountSvg } from "../content/svg";

function SvgPicture({ source, alt, w, h }: { source: Element; alt: string; w: number; h: number }) {
  const id = useId();
  const ref = useRef<SVGSVGElement>(null);
  useLayoutEffect(() => {
    const svg = ref.current;
    if (!svg) return;
    const picture = mountSvg(source, svg.ownerDocument, `img${id}-`);
    if (!picture) return;
    for (const attr of picture.attributes) {
      if (attr.name === "class") svg.classList.add(...attr.value.split(/\s+/).filter(Boolean));
      else svg.setAttribute(attr.name, attr.value);
    }
    if (!svg.hasAttribute("viewBox")) svg.setAttribute("viewBox", `0 0 ${w} ${h}`);
    svg.replaceChildren(...picture.childNodes);
    return () => {
      for (const attr of picture.attributes) svg.removeAttribute(attr.name);
      svg.setAttribute("class", "sf-img-svg");
      svg.removeAttribute("viewBox");
      svg.replaceChildren();
    };
  }, [source, id, w, h]);
  return <svg className="sf-img-svg" ref={ref} role="img" aria-label={alt} />;
}

function ImageView({ node: { props: p }, attrs, children }: NodeView) {
  const blob = useBlob(p.blob);
  const alt = attrs["aria-label"] ?? text(p.alt) ?? "Image";
  const natural = blob ? blob.width / blob.height : 0;
  const givenW = number(p.w) || undefined, givenH = number(p.h) || undefined;
  const width = givenW ?? (givenH && natural ? givenH * natural : blob?.width);
  const height = givenH ?? (givenW && natural ? givenW / natural : blob?.height);
  const maxH = object(p.max) && typeof p.max.h === "string" ? extent(p.max.h) : undefined;
  const ratio = width && height ? width / height : undefined;
  const style = { ...attrs.style, maxHeight: undefined, "--img-w": width ? `${width}px` : undefined,
    "--img-ratio": ratio, "--img-max-h": maxH } as CSSProperties;
  return <div {...attrs} aria-label={undefined} className={classes(attrs.className, !blob && "missing")} style={style}>
    {blob ? blob.svg ? <SvgPicture source={blob.svg} alt={alt} w={blob.width} h={blob.height} />
      : <img className="sf-img-frame" src={blob.src} alt={alt} draggable={false} />
      : <div className="sf-img-card" role="img" aria-label={alt} title={blob === null || p.builtin ? "Image unavailable" : "The image data has not arrived"}>
        <svg className="sf-img-ic ico" viewBox="0 0 16 16" aria-hidden="true" fill="none" stroke="currentColor"><path d="M2 2h12v12H2z M2 12l4-4 3 3 2-2 3 3" /><circle cx="10" cy="5" r="1" /></svg>
        <span className="sf-img-alt">{text(p.alt) ?? (blob === null || p.builtin ? "Image unavailable" : "Image loading")}</span>
      </div>}
    {children.length > 0 && <div className="sf-img-over">{children}</div>}
  </div>;
}

export const images = { image: { View: ImageView, props: ["alt", "blob", "w", "h", "path", "builtin"] } } satisfies Renderers;
