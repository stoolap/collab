import { colorSource } from "./source-grammar";
import type { ColorRequest } from "./source-colors";

const worker = self as unknown as { onmessage(event: MessageEvent<ColorRequest>): void; postMessage(reply: unknown, transfer: Transferable[]): void };
worker.onmessage = event => {
  void colorSource(event.data).then(reply => {
    worker.postMessage(reply, "reason" in reply ? [] : [reply.rows.buffer, reply.spans.buffer]);
  });
};
