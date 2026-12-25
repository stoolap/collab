import { parseRecording } from "../src/link/recording.ts";

const fictional = new Set(["cedar", "moss", "reed", "robin", "kite", "Paper Kite", "trial"]);
const privatePath = /\/(?:home\/|Users\/|tmp\/collab-)|[A-Z]:\\+Users\\/i;
const email = /[\w.%+-]+@[\w-]+(?:\.[\w-]+)+/;
const privateHost = /\b[\w-]+\.(?:local|lan|internal|corp|home\.arpa)\b/i;
const bundledPrivateHost = /(?:["'`]|\/\/)\b[\w.-]+\.(?:local|lan|internal|corp|home\.arpa)(?=["'`/:])/i;
const identity = /^(?:author|actor|member|user(?:name)?|project(?:Name)?|group(?:Name)?)$/;
const address = /^(?:cwd|home|host(?:name)?|endpoint|url)$/i;

export function checkPublicReplay(file: string, source: string) {
  function reject(reason: string): never {
    // Do not print the value that failed this check.
    throw new Error(`${file}: public replay contains ${reason}`);
  }
  function checkText(text: string) {
    if (privatePath.test(text)) reject("a private path");
    if (email.test(text)) reject("an email address");
  }
  checkText(source);
  if (!file.endsWith(".jsonl")) {
    if (bundledPrivateHost.test(source)) reject("a private host");
    return;
  }
  if (privateHost.test(source)) reject("a private host");

  function inspect(value: unknown, key = "") {
    if (Array.isArray(value)) {
      for (const item of value) inspect(item);
    } else if (typeof value === "object" && value !== null) {
      for (const [field, item] of Object.entries(value)) inspect(item, field);
    } else if (typeof value === "string") {
      checkText(value);
      if (privateHost.test(value)) reject("a private host");
      if (/could not reach|unit test/i.test(value) || (/^(?:s|status|tone|ev)$/.test(key) && value === "error")) {
        reject("a failed sample step");
      }
      if (value && address.test(key)) reject("a machine field");
      if (identity.test(key) && !fictional.has(value.replace(/^@/, ""))) reject("an unknown identity");
      if (/\b(?:https?|ssh):\/\//i.test(value)) reject("an external address");
      for (const [, handle] of value.matchAll(/(?:^|\s)@([\w.-]+)/g)) {
        if (!["name", "keyframes", "media"].includes(handle) && !fictional.has(handle)) reject("an unknown handle");
      }
    }
  }
  for (const record of parseRecording(source)) inspect(record.body);
}
