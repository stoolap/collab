import { webRoleSelectors } from "./role-names";

// Tern names its class hooks `.sf` and `.sf-<kind>`, the picker's parts `.pk-<part>` and its
// variables `--sf-<name>`. The Web names its own `cb`. A program sheet, which Tern gets too, and
// the selectors in Tern's recordings map here once, as they arrive. Quoted strings stay as written.
const web: Record<string, string> = { ".sf": ".cb", ".pk-": ".cb-picker-", "--sf-": "--cb-" };
const tern = /"(?:\\[\s\S]|[^"\\])*"|'(?:\\[\s\S]|[^'\\])*'|\.sf(?![\w])|\.pk-|(?<=(?:^|;|var\()\s*)--sf-/g;

/** A selector, or a declaration list's text, written with Tern's names, with the Web's. */
export const webNames = (text: string) => text.replace(tern, name => web[name] ?? name);

/** A selector from a shared stylesheet or Tern's recorded gestures. */
export const webSelector = (selector: string) => webRoleSelectors(webNames(selector));

export interface SheetReport {
  css: string;
  selectors: string[];
  dropped: string[];
}

// CSSOM parses the grammar. Decode escapes only for the security checks;
// custom properties can retain escapes and comments in CSSOM.
function decoded(value: string) {
  return value.replace(/\\(?:([\da-f]{1,6})(?:\r\n|[\t\n\f\r ])?|(\r\n|[\s\S]))/gi, (_, hex, ch) => {
    if (!hex) return /[\r\n\f]/.test(ch) ? "" : ch;
    const code = parseInt(hex, 16);
    return code > 0 && code <= 0x10ffff ? String.fromCodePoint(code) : "\ufffd";
  });
}

function split(list: string, separator: string) {
  const parts: string[] = [];
  let depth = 0, start = 0, quote = "";
  for (let i = 0; i < list.length; i++) {
    const char = list[i];
    if (char === "\\") { i++; continue; }
    if (quote) { if (char === quote) quote = ""; continue; }
    if (char === '"' || char === "'") quote = char;
    else if (char === "(" || char === "[") depth++;
    else if (char === ")" || char === "]") depth--;
    else if (char === separator && depth === 0) { parts.push(list.slice(start, i).trim()); start = i + 1; }
  }
  parts.push(list.slice(start).trim());
  return parts;
}

const resource = /(?:url|src|image|image-set|-webkit-image-set|-webkit-cross-fade|cross-fade|paint|element|-moz-element)\s*\(/i;
const prefix = (scope: string) => `:where([data-scope="${scope}"]) `;

/** Parse without attaching the original sheet, so blocked resources never load. */
export function scopeSheet(css: string, scope: string, identity: number): SheetReport {
  const parsed = new CSSStyleSheet();
  const dropped: string[] = [];
  // Constructed stylesheets silently drop imports; count them for the error event.
  const imports = decoded(css.replace(/\/\*[\s\S]*?\*\/|"(?:\\[\s\S]|[^"\\])*"|'(?:\\[\s\S]|[^'\\])*'/g, " "));
  if (/@import\b/i.test(imports)) dropped.push("@import");
  parsed.replaceSync(css);
  const selectors: string[] = [];
  const names = new Map<string, string>();
  const groupName = (rule: CSSRule) => {
    if (rule instanceof CSSMediaRule) return `@media ${rule.conditionText}`;
    if (rule instanceof CSSSupportsRule) return `@supports ${rule.conditionText}`;
    if (typeof CSSContainerRule !== "undefined" && rule instanceof CSSContainerRule) return `@container ${rule.conditionText}`;
    if (typeof CSSLayerBlockRule !== "undefined" && rule instanceof CSSLayerBlockRule) return `@layer ${rule.name}`;
    if (typeof CSSStartingStyleRule !== "undefined" && rule instanceof CSSStartingStyleRule) return "@starting-style";
    if (typeof CSSScopeRule !== "undefined" && rule instanceof CSSScopeRule) return webSelector(`@scope ${rule.start ?? ""}${rule.end ? ` to ${rule.end}` : ""}`);
  };
  const collect = (rules: CSSRuleList) => {
    for (const rule of rules) {
      if (rule instanceof CSSKeyframesRule) {
        if (!names.has(rule.name)) names.set(rule.name, `${scope}-${identity}-${CSS.escape(rule.name)}`);
      } else if (rule instanceof CSSStyleRule || groupName(rule)) collect((rule as CSSGroupingRule).cssRules);
    }
  };
  collect(parsed.cssRules);

  const declarations = (style: CSSStyleDeclaration) => {
    for (const property of Array.from(style)) {
      const value = decoded(style.getPropertyValue(property).replace(/\/\*[\s\S]*?\*\//g, ""));
      if (resource.test(value) || (property === "position" && /\bfixed\b|\b(?:var|env|attr|if)\s*\(/i.test(value))) {
        dropped.push(property);
        style.removeProperty(property);
      }
    }
    const animation = style.getPropertyValue("animation-name");
    if (animation) {
      const renamed = split(animation, ",").map(name => names.get(decoded(name.replace(/^(["'])(.*)\1$/, "$2"))) ?? name).join(", ");
      if (renamed !== animation) style.setProperty("animation-name", renamed, style.getPropertyPriority("animation-name"));
    }
    return webNames(style.cssText);
  };

  const render = (rules: CSSRuleList, nested = false): string => Array.from(rules, rule => {
    if (rule instanceof CSSStyleRule) {
      const text = webSelector(rule.selectorText);
      const selector = nested ? text : split(text, ",").map(item => prefix(scope) + item).join(", ");
      const content = declarations(rule.style) + render(rule.cssRules, true);
      if (content) selectors.push(selector);
      return content ? `${selector}{${content}}` : "";
    }
    if (rule instanceof CSSKeyframesRule) {
      const frames = Array.from(rule.cssRules, frame => frame instanceof CSSKeyframeRule ? `${frame.keyText}{${declarations(frame.style)}}` : "").join("");
      return `@keyframes ${names.get(rule.name)}{${frames}}`;
    }
    const group = groupName(rule);
    if (group) return `${group}{${render((rule as CSSGroupingRule).cssRules, nested)}}`;
    if (typeof CSSLayerStatementRule !== "undefined" && rule instanceof CSSLayerStatementRule) return rule.cssText;
    if (nested && "style" in rule && rule.style instanceof CSSStyleDeclaration && !rule.cssText.startsWith("@")) {
      return declarations(rule.style);
    }
    dropped.push(rule.cssText.split(/[\s{;]/, 1)[0]);
    return "";
  }).join("\n");
  return { css: render(parsed.cssRules), selectors, dropped };
}
