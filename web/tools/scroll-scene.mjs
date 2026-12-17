// An independent inline program, with enough wrapped text to exercise scrolling.
export function scrollScene(count = 300) {
  const rows = Array.from({ length: count }, (_, i) => ({ id: `row.${i}`, k: "text", p: {
    text: `${i + 1}. ${"A line in the conversation wraps when there is less space. ".repeat(4)}`,
  } }));
  return [{ dir: "out", verb: "o", body: { id: "scroll-scene", mode: "inline" } }, scrollFrame(1, [
    ["add", "main", "scroll-scene", null, { id: "main", k: "col", c: rows }],
    ["add", "dock", "scroll-scene", null, { id: "dock", k: "col", c: [{ id: "draft", k: "editor", p: {
      text: "A draft stays here", cursor: 7, sendable: true, variant: "field",
    } }] }],
    ["add", "layer", "scroll-scene", null, { id: "layer", k: "col" }],
    ["focus", "draft"],
  ])];
}

export function scrollFrame(s, ops) {
  return { dir: "out", verb: "f", body: { sf: "scroll-scene", s, ops } };
}
