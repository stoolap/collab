import type { Node } from "../../engine";
import type { ViewStore } from "../store";
import { recordedPatch } from "./changes";
import { isTool } from "./fold-model";
import { projectPath } from "./project-paths";

/** Watch only while the project tree is visible. A new diff can arrive with its whole tool. */
export function watchRecordedPaths(store: ViewStore, root: string, publish: (paths: ReadonlySet<string>) => void) {
  const watched = new Set<string>();
  let marked: ReadonlySet<string> | undefined;

  function update() {
    watched.clear();
    const paths = new Set<string>();
    function visit(node: Node, done: boolean): boolean {
      let relevant = node.kind === "diff";
      if (relevant) {
        const patch = done && recordedPatch(node, store.node);
        const target = patch && projectPath(root, patch.path);
        if (target) paths.add(target.path);
      } else {
        const own = isTool(node) ? node.props.status === "done" : done;
        for (const id of node.children) {
          const child = store.node(id);
          if (child && visit(child, own)) relevant = true;
        }
      }
      if (relevant) watched.add(node.id);
      return relevant;
    }
    const main = store.node("main");
    if (main) visit(main, false);
    if (!marked || marked.size !== paths.size || [...paths].some(path => !marked?.has(path))) publish(marked = paths);
  }

  function hasDiff(id: string): boolean {
    const node = store.node(id);
    return !!node && (node.kind === "diff" || node.children.some(hasDiff));
  }

  update();
  return store.subscribeFrames(delta => {
    if (!delta || delta.reset || delta.changes.some(change => {
      if (change.type === "add" || change.type === "move") return watched.has(change.id) || hasDiff(change.id);
      if (!watched.has(change.id)) return false;
      const node = store.node(change.id);
      return change.type === "del" || !!node && (node.kind === "diff" || change.type === "set" &&
        (isTool(node) || node.children.some(id => store.node(id)?.kind === "diff")));
    })) update();
  });
}
