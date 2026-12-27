// web/tools/console-xterm.ts, which build-web.mjs bundles as /console-xterm.js. Only what console.js uses.
type Addon = { dispose(): void };
type Disposable = { dispose(): void };
type Place = { x: number; y: number };

export class Terminal {
  constructor(options: Record<string, unknown>);
  readonly rows: number;
  readonly cols: number;
  readonly buffer: { active: { type: "normal" | "alternate"; baseY: number; cursorY: number } };
  readonly modes: { mouseTrackingMode: "none" | "x10" | "vt200" | "drag" | "any" };
  readonly options: { theme?: Record<string, string | undefined>; cursorInactiveStyle?: "outline" | "block" | "bar" | "underline" };
  readonly unicode: { activeVersion: string };
  open(parent: HTMLElement): void;
  loadAddon(addon: Addon): void;
  write(output: Uint8Array | string, done?: () => void): void;
  paste(text: string): void;
  reset(): void;
  focus(): void;
  scrollToBottom(): void;
  clear(): void;
  hasSelection(): boolean;
  getSelection(): string;
  selectAll(): void;
  clearSelection(): void;
  /** Counted from 0, and the end is after the last cell. */
  getSelectionPosition(): { start: Place; end: Place } | undefined;
  /** `offset` is in lines from the cursor. */
  registerMarker(offset: number): Disposable;
  registerDecoration(options: { marker: Disposable; x: number; width: number; layer: "top"; backgroundColor: string; foregroundColor: string }): Disposable | undefined;
  attachCustomKeyEventHandler(handle: (event: KeyboardEvent) => boolean): void;
  onData(take: (data: string) => void): void;
  onBinary(take: (data: string) => void): void;
  onResize(take: () => void): void;
  onWriteParsed(take: () => void): void;
  onTitleChange(take: (title: string) => void): void;
}
export class FitAddon implements Addon { dispose(): void; fit(): void }
type SearchOptions = {
  incremental?: boolean;
  decorations: { matchBackground: string; matchOverviewRuler: string; activeMatchColorOverviewRuler: string };
};
export class SearchAddon implements Addon {
  constructor(options: { highlightLimit: number });
  dispose(): void;
  findNext(text: string, options: SearchOptions): boolean;
  findPrevious(text: string, options: SearchOptions): boolean;
  clearDecorations(): void;
  /** Also after new output. The index is -1 when no hit is the current one. */
  onDidChangeResults(take: (results: { resultIndex: number; resultCount: number }) => void): void;
}
export class Unicode11Addon implements Addon { dispose(): void }
export class WebLinksAddon implements Addon { constructor(open: (event: MouseEvent, url: string) => void); dispose(): void }
export class WebglAddon implements Addon { dispose(): void; onContextLoss(lost: () => void): void }
