// A second values file: the catalog opens it with ?values=alt to show that the look lives in values only.
// Square corners, larger type and space, flat depth, and mono as the interface font; the components are the same code.
import { values, type Values } from "../../core";

const flat = { rest: "0 0 0 1px currentColor", float: "0 0 0 1px currentColor", over: "0 0 0 2px currentColor" };

export const altValues: Values = {
  themes: values.themes,
  scale: {
    ...values.scale,
    font: { sans: values.scale.font.mono, mono: values.scale.font.mono },
    size: { cap: "12px", meta: "13px", ui: "15px", read: "16px", title: "18px", heading: "22px" },
    space: { 1: "6px", 2: "12px", 3: "16px", 4: "24px", 5: "32px", 6: "48px" },
    radius: { chip: "0", control: "0", card: "0", pane: "0", pill: "0" },
    control: { small: "28px", normal: "36px", touch: "40px" },
    shadow: { light: flat, dark: flat },
  },
};
