import { createContext, useCallback, useContext, useId, useLayoutEffect, useRef, useState, useSyncExternalStore,
  type CSSProperties, type ReactNode } from "react";
import type { Node } from "../../engine";
import { text } from "../common";
import { BlobContext, useBlob, type Asset } from "../content/blobs";
import { mountSvg } from "../content/svg";
import type { ViewStore } from "../store";
import { Icon } from "./symbols";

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

export function Picture({ blob, alt }: { blob: Asset; alt: string }) {
  return blob.svg ? <SvgPicture source={blob.svg} alt={alt} w={blob.width} h={blob.height} />
    : <img className="sf-img-frame" src={blob.src} alt={alt} draggable={false} />;
}

export const OpenPreview = createContext<(id: string, trigger: HTMLElement) => void>(() => {});

function usePreviewNode(store: ViewStore, id?: string) {
  const subscribe = useCallback((notify: () => void) => id ? store.subscribe(id, notify) : () => {}, [store, id]);
  const read = useCallback(() => id ? store.node(id) : undefined, [store, id]);
  return useSyncExternalStore(subscribe, read);
}

function imageBlob(node?: Node) {
  if (node?.kind === "image" && !node.props.builtin && node.props.hidden !== true) return text(node.props.blob);
}

const emptyGallery: readonly string[] = [];
function useGallery(store: ViewStore, children?: readonly string[]) {
  const blobs = useContext(BlobContext);
  const last = useRef(emptyGallery);
  const subscribe = useCallback((notify: () => void) => {
    const stops = children?.map(id => {
      const watch = () => blobs?.subscribe(imageBlob(store.node(id)) ?? "", notify);
      let stopBlob = watch();
      const stopNode = store.subscribe(id, () => {
        // An update can point the same image node at a different blob.
        stopBlob?.();
        stopBlob = watch();
        notify();
      });
      return () => { stopNode(); stopBlob?.(); };
    });
    return () => { stops?.forEach(stop => stop()); };
  }, [store, blobs, children]);
  const read = () => {
    if (!children || !blobs) return emptyGallery;
    const ready = children.filter(id => !!blobs.get(imageBlob(store.node(id)) ?? ""));
    if (ready.length !== last.current.length || ready.some((id, i) => id !== last.current[i])) last.current = ready;
    return last.current;
  };
  return useSyncExternalStore(subscribe, read);
}

export function ImagePreview({ store, children }: { store: ViewStore; children: ReactNode }) {
  const [id, setActive] = useState<string>();
  // Undefined fits the window. 1 shows one decoded pixel per CSS pixel.
  const [scale, setScale] = useState<number>();
  const dialog = useRef<HTMLDialogElement>(null);
  const stage = useRef<HTMLDivElement>(null);
  const photo = useRef<HTMLDivElement>(null);
  const closeButton = useRef<HTMLButtonElement>(null);
  const previous = useRef<HTMLElement | null>(null);
  const pressedOutside = useRef(false);
  const drag = useRef<{ id: number; x: number; y: number; left: number; top: number } | undefined>(undefined);
  const titleId = useId();
  const node = usePreviewNode(store, id);
  const parent = usePreviewNode(store, node?.parent);
  const blob = useBlob(imageBlob(node));
  const gallery = useGallery(store, parent?.children);
  const title = text(node?.props.alt) || text(node?.props.title) || "Image";
  const open = useCallback((id: string, trigger: HTMLElement) => {
    const focus = (trigger.getRootNode() as ShadowRoot | Document).activeElement;
    previous.current = focus instanceof HTMLElement ? focus : null;
    setScale(undefined);
    setActive(id);
  }, []);
  const close = useCallback(() => {
    const el = dialog.current;
    el?.close();
    if (previous.current?.isConnected) previous.current.focus({ preventScroll: true });
    const focus = (el?.getRootNode() as ShadowRoot | Document | undefined)?.activeElement;
    if (!focus || focus === el?.ownerDocument.body) store.keys?.();
    previous.current = null;
    drag.current = undefined;
    setActive(undefined);
  }, [store]);
  useLayoutEffect(() => {
    const el = dialog.current;
    if (!id || !el) return;
    if (!blob) close();
    else if (!el.open) {
      el.showModal();
      closeButton.current?.focus({ preventScroll: true });
    }
  }, [id, blob, close]);

  const index = id === undefined ? -1 : gallery.indexOf(id);
  const multi = index !== -1 && gallery.length > 1;
  const step = (direction: number) => {
    if (!multi) return;
    setScale(undefined);
    if (stage.current) stage.current.scrollTo(0, 0);
    setActive(gallery[(index + direction + gallery.length) % gallery.length]);
  };
  const setZoom = (direction: number) => {
    const width = photo.current?.getBoundingClientRect().width;
    if (blob && width) setScale(Math.min(8, Math.max(0.05, width / blob.width * (direction > 0 ? 1.5 : 2 / 3))));
  };
  const toggleSize = () => setScale(scale === undefined ? 1 : undefined);
  const outside = (target: EventTarget) => target === dialog.current || target === stage.current;
  return <OpenPreview.Provider value={open}>{children}
    {id && <dialog ref={dialog} className="sf-img-preview" aria-labelledby={titleId}
      onCancel={e => { e.preventDefault(); close(); }}
      onKeyDown={e => {
        e.stopPropagation();
        if (e.key === "Escape") { e.preventDefault(); close(); }
        else if (e.key === "ArrowLeft" || e.key === "ArrowRight") { e.preventDefault(); step(e.key === "ArrowRight" ? 1 : -1); }
        else if (e.key === "Tab") {
          const buttons = e.currentTarget.querySelectorAll("button");
          const first = buttons[0], last = buttons[buttons.length - 1];
          if (e.target === (e.shiftKey ? first : last)) {
            e.preventDefault();
            (e.shiftKey ? last : first)?.focus();
          }
        }
      }} onPaste={e => { e.stopPropagation(); e.preventDefault(); }} onPointerUp={e => e.stopPropagation()}
      onPointerDown={e => { pressedOutside.current = outside(e.target); }}
      onClick={e => { if (pressedOutside.current && outside(e.target)) close(); }}>
      {blob && <>
        <header className="sf-img-toolbar">
          <span className="sf-img-title" id={titleId} title={title}>{title}</span>
          {multi && <span className="sf-img-count">{index + 1} / {gallery.length}</span>}
          <button type="button" aria-label="Zoom out" title="Zoom out" onClick={() => setZoom(-1)}><Icon name="minus" /></button>
          <button type="button" aria-label="Zoom in" title="Zoom in" onClick={() => setZoom(1)}><Icon name="plus" /></button>
          <button type="button" aria-label={scale === undefined ? "Actual size" : "Fit to window"} onClick={toggleSize}>{scale === undefined ? "1:1" : "Fit"}</button>
          <button type="button" ref={closeButton} aria-label="Close image" title="Close image" onClick={close}><Icon name="x" /></button>
        </header>
        <div ref={stage} className="sf-img-stage" data-scale={scale === undefined ? "fit" : "zoom"}
          onPointerDown={e => {
            const el = e.currentTarget;
            if (e.button !== 0 || e.pointerType !== "mouse" || e.target === el ||
              el.scrollWidth <= el.clientWidth && el.scrollHeight <= el.clientHeight) return;
            drag.current = { id: e.pointerId, x: e.clientX, y: e.clientY, left: el.scrollLeft, top: el.scrollTop };
            photo.current?.setPointerCapture(e.pointerId);
          }} onPointerMove={e => {
            const from = drag.current;
            if (from?.id === e.pointerId) e.currentTarget.scrollTo(from.left + from.x - e.clientX, from.top + from.y - e.clientY);
          }} onLostPointerCapture={() => { drag.current = undefined; }}>
          <div ref={photo} className="sf-img-photo" style={{ "--preview-w": `${blob.width * (scale ?? 1)}px`,
            "--preview-ratio": blob.width / blob.height } as CSSProperties} onDoubleClick={toggleSize}>
            <Picture blob={blob} alt={title} />
          </div>
        </div>
        {multi && <>
          <button type="button" className="sf-img-prev" aria-label="Previous image" onClick={() => step(-1)}><Icon name="chevron-left" /></button>
          <button type="button" className="sf-img-next" aria-label="Next image" onClick={() => step(1)}><Icon name="chevron-right" /></button>
        </>}
      </>}
    </dialog>}
  </OpenPreview.Provider>;
}
