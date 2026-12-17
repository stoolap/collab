const ns = "http://www.w3.org/2000/svg";
const tags = new Set("svg g defs symbol use path rect circle ellipse line polyline polygon text tspan title desc clipPath mask linearGradient radialGradient stop pattern".split(" "));
const geometry = new Set("viewBox preserveAspectRatio x y x1 y1 x2 y2 cx cy r rx ry fx fy fr width height d points dx dy transform gradientTransform gradientUnits spreadMethod offset clipPathUnits maskUnits maskContentUnits patternUnits patternContentUnits patternTransform".split(" "));
const paint = new Set("color opacity fill fill-rule fill-opacity stroke stroke-width stroke-linecap stroke-linejoin stroke-miterlimit stroke-dasharray stroke-dashoffset stroke-opacity clip-rule stop-color stop-opacity shape-rendering text-anchor dominant-baseline font-size font-weight vector-effect".split(" "));
const reference = /^#([a-zA-Z_][\w.:-]*)$/;
const url = /^url\(\s*(#[a-zA-Z_][\w.:-]*)\s*\)$/;

export function parseSvg(source: string) {
  if (source.includes("<!DOCTYPE")) return;
  const svg = new DOMParser().parseFromString(source, "image/svg+xml").documentElement;
  if (svg.localName !== "svg" || svg.namespaceURI !== ns || svg.querySelector("parsererror")) return;
  const size = (attr: string) => {
    const raw = svg.getAttribute(attr)?.trim();
    return raw && /^(?:\d+(?:\.\d*)?|\.\d+)(?:px)?$/.test(raw) ? parseFloat(raw) : 0;
  };
  const box = svg.getAttribute("viewBox")?.trim().split(/[\s,]+/).map(Number);
  const validBox = box?.length === 4 && box.every(Number.isFinite) && box[2] > 0 && box[3] > 0;
  let width = size("width"), height = size("height");
  if (validBox) {
    const ratio = box[2] / box[3];
    if (!width && !height) [width, height] = box.slice(2);
    else if (!width) width = height * ratio;
    else if (!height) height = width / ratio;
  }
  if (!(width > 0 && height > 0 && Number.isFinite(width) && Number.isFinite(height))) return;
  return { svg, width, height, styled: svg.hasAttribute("style") || Boolean(svg.querySelector("style, [style]")) };
}

/** Copy only supported SVG, never import nodes from the parsed document. */
export function mountSvg(svg: Element, doc: Document, prefix: string) {
  const ref = (value: string) => {
    const id = reference.exec(value)?.[1];
    return id ? `#${prefix}${id}` : undefined;
  };
  function copy(source: Element, depth: number): Element | undefined {
    const tag = source.localName;
    if (depth > 64 || source.namespaceURI !== ns || !tags.has(tag)) return;
    const element = doc.createElementNS(ns, tag);
    for (const attr of source.attributes) {
      const { localName: key } = attr;
      const value = attr.value.trim();
      if (key === "href" && ["use", "linearGradient", "radialGradient", "pattern"].includes(tag) &&
        (attr.namespaceURI === null || attr.namespaceURI === "http://www.w3.org/1999/xlink")) {
        const local = ref(value);
        if (local) element.setAttribute("href", local);
        continue;
      }
      if (attr.namespaceURI !== null) continue;
      if (key === "id" && reference.test(`#${value}`)) element.setAttribute(key, `${prefix}${value}`);
      else if (key === "class" || geometry.has(key)) element.setAttribute(key, value);
      else if (paint.has(key) || key === "clip-path" || key === "mask") {
        const local = url.exec(value)?.[1];
        if (local) element.setAttribute(key, `url(${ref(local)})`);
        // Do not accept CSS escapes, strings, functions that load, or URL fallbacks.
        else if (/^[\w#.,+%\s-]+$/.test(value) || /^(?:rgb|rgba|hsl|hsla)\([\d.,%/\s+-]+\)$/.test(value)) element.setAttribute(key, value);
      }
    }
    for (const child of source.childNodes) {
      if (child.nodeType === 1) {
        const elementChild = copy(child as Element, depth + 1);
        if (elementChild) element.append(elementChild);
      } else if (child.nodeType === 3 && ["text", "tspan", "title", "desc"].includes(tag)) element.append(child.textContent ?? "");
    }
    return element;
  }
  return copy(svg, 0);
}
