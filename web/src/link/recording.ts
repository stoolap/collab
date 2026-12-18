export interface RecordedMessage {
  t: number;
  dir: "in" | "out";
  verb: string;
  params?: unknown;
  body: unknown;
}

/** tern-sdk 0.2.0 Recorder envelopes, not the terminal APC stream. */
export function* parseRecording(source: string): Generator<RecordedMessage> {
  let lineNo = 0;
  for (const line of source.split("\n")) {
    lineNo++;
    if (!line.trim()) continue;
    try {
      const record = JSON.parse(line) as Partial<RecordedMessage> | null;
      if (!record || (record.dir !== "in" && record.dir !== "out") || typeof record.verb !== "string" ||
        typeof record.t !== "number" || !Number.isFinite(record.t) || !Object.hasOwn(record, "body")) {
        throw new Error("invalid envelope");
      }
      yield { t: record.t, dir: record.dir, verb: record.verb,
        ...(record.verb === "b" && record.params !== undefined ? { params: record.params } : {}), body: record.body };
    } catch (error) {
      throw new Error(`TSP recording line ${lineNo}: ${error instanceof Error ? error.message : String(error)}`);
    }
  }
}
