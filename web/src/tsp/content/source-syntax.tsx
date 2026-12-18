import { useEffect, useState, type ReactNode } from "react";
import ColorWorker from "./source-color-worker?worker";
import { sourceColorLimit, tokenColors, type ColorReply, type ColorRequest, type SourceColors, type SourceLanguage } from "./source-colors";

type Job = { request: ColorRequest; accept?: (colors: SourceColors) => void };

/** One worker per open viewer. Keep only the last request while the worker is busy. */
export class SourceSyntax {
  #worker?: Worker;
  #inFlight?: Job;
  #pending?: Job;
  #timer?: ReturnType<typeof setTimeout>;
  #id = 0;
  #crashes = 0;

  color(language: SourceLanguage, source: string, accept: (colors: SourceColors) => void) {
    const job: Job = { request: { id: ++this.#id, language, source }, accept };
    this.#pending = job;
    this.#send();
    return () => {
      job.accept = undefined;
      if (this.#pending === job) this.#pending = undefined;
    };
  }

  close() {
    clearTimeout(this.#timer);
    this.#worker?.terminate();
    this.#worker = undefined;
    this.#inFlight = this.#pending = undefined;
  }

  #send() {
    const job = this.#pending;
    if (!job || this.#inFlight || this.disabled || typeof Worker === "undefined") return;
    this.#pending = undefined;
    this.#inFlight = job;
    try {
      if (!this.#worker) {
        const worker = new ColorWorker();
        worker.onmessage = ({ data }: MessageEvent<ColorReply>) => {
          if (this.#worker !== worker || data.id !== this.#inFlight?.request.id) return;
          clearTimeout(this.#timer);
          const accept = this.#inFlight.accept;
          this.#inFlight = undefined;
          if (!("reason" in data)) accept?.(data);
          this.#send();
        };
        worker.onerror = () => { if (worker === this.#worker) this.#failed(); };
        this.#worker = worker;
      }
      this.#worker.postMessage(job.request);
      // Terminate synchronous grammars that do not return within the budget.
      this.#timer = setTimeout(() => { this.#crashes = 2; this.close(); }, 1500);
    } catch {
      this.#failed();
    }
  }

  #failed() {
    const next = this.#pending ?? this.#inFlight;
    this.close();
    if (++this.#crashes < 2 && next?.accept) {
      this.#pending = next;
      this.#send();
    }
  }

  get disabled() { return this.#crashes >= 2; }
}

export function useSourceColors(syntax: SourceSyntax, language: SourceLanguage | undefined, source: string, delay = 0) {
  const [result, setResult] = useState<{ source: string; language: SourceLanguage; colors: SourceColors }>();
  useEffect(() => {
    if (!language || !source || source.length > sourceColorLimit || syntax.disabled) return;
    const send = () => syntax.color(language, source, colors => setResult({ source, language, colors }));
    if (!delay) return send();
    let cancel: (() => void) | undefined;
    const timer = setTimeout(() => { cancel = send(); }, delay);
    return () => { clearTimeout(timer); cancel?.(); };
  }, [syntax, language, source, delay]);
  return result?.source === source && result.language === language ? result.colors : undefined;
}

export function coloredLine(text: string, colors: SourceColors, row: number) {
  const finish = colors.rows[row + 1];
  let at = 0;
  const parts: ReactNode[] = [];
  for (let i = colors.rows[row]; i < finish; i += 3) {
    const start = colors.spans[i], end = colors.spans[i + 1];
    if (start >= text.length) break;
    parts.push(text.slice(at, start), <span key={start} className={`tk-${tokenColors[colors.spans[i + 2]]}`}>{text.slice(start, end)}</span>);
    at = end;
  }
  if (!parts.length) return text;
  parts.push(text.slice(at));
  return parts;
}
