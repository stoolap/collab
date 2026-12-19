import { object } from "../engine";
import type { Message } from "../engine/surfaces";
import prefixes from "./role-prefixes.txt?raw";

const [tern, web] = prefixes.trimEnd().split(/\r?\n/);

/** Map a role from a Tern recording or program stylesheet to the Web vocabulary. */
export function webRole(role: string) {
  return role.startsWith(tern) ? web + role.slice(tern.length) : role;
}

const roleSelector = /(\[\s*data-role\s*[*^$~|]?=\s*)(?:"((?:\\[\s\S]|[^"\\])*)"|'((?:\\[\s\S]|[^'\\])*)'|([\w.-]+))|"(?:\\[\s\S]|[^"\\])*"|'(?:\\[\s\S]|[^'\\])*'/g;

/** Translate role selectors without changing strings in other attributes. */
export function webRoleSelectors(selector: string) {
  return selector.replace(roleSelector, (match, head, double, single, bare) => {
    if (!head) return match;
    const quote = double !== undefined ? '"' : single !== undefined ? "'" : "";
    return head + quote + webRole(double ?? single ?? bare) + quote;
  });
}

function mapRole(props: unknown) {
  if (object(props) && typeof props.role === "string") Object.assign(props, { role: webRole(props.role) });
}

function mapNodeRoles(node: unknown) {
  if (!object(node)) return;
  mapRole(node.p);
  if (Array.isArray(node.c)) for (const child of node.c) mapNodeRoles(child);
}

/** Edit only role fields of a freshly parsed recording, before replay. */
export function webReplayRoles<M extends Message>(message: M): M {
  if (message.dir !== "out" || !object(message.body)) return message;
  if (message.verb === "o") mapRole(message.body);
  if (message.verb === "f" && Array.isArray(message.body.ops)) {
    for (const op of message.body.ops) {
      if (!Array.isArray(op)) continue;
      if (op[0] === "add") mapNodeRoles(op[4]);
      else if (op[0] === "set") mapRole(op[2]);
    }
  }
  return message;
}
