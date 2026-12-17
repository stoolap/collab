// What a Chromium DevTools message says went wrong in the page, or undefined. Both browser tests count these.
export function pageFault(message) {
  if (message.method === "Runtime.exceptionThrown") {
    const { exception, text } = message.params.exceptionDetails;
    return `exception: ${(exception?.description ?? text).slice(0, 200)}`;
  }
  if (message.method !== "Log.entryAdded") return;
  const { level, source, text } = message.params.entry;
  if (level === "error" || level === "warning") return `${source} ${level}: ${text.slice(0, 200)}`;
}
