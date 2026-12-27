// web/tools/console-xterm.ts, which build-web.mjs bundles as /console-xterm.js. Only what console.js uses.
type Addon = { dispose(): void };

export class Terminal {
  constructor(options: Record<string, unknown>);
  readonly rows: number;
  readonly cols: number;
  readonly buffer: { active: { baseY: number } };
  readonly options: { theme?: Record<string, string> };
  readonly unicode: { activeVersion: string };
  open(parent: HTMLElement): void;
  loadAddon(addon: Addon): void;
  write(output: Uint8Array | string, done?: () => void): void;
  paste(text: string): void;
  reset(): void;
  focus(): void;
  scrollToBottom(): void;
  hasSelection(): boolean;
  attachCustomKeyEventHandler(handle: (event: KeyboardEvent) => boolean): void;
  onData(take: (data: string) => void): void;
  onBinary(take: (data: string) => void): void;
  onResize(take: () => void): void;
  onWriteParsed(take: () => void): void;
  onTitleChange(take: (title: string) => void): void;
}
export class FitAddon implements Addon { dispose(): void; fit(): void }
export class Unicode11Addon implements Addon { dispose(): void }
export class WebLinksAddon implements Addon { constructor(open: (event: MouseEvent, url: string) => void); dispose(): void }
export class WebglAddon implements Addon { dispose(): void; onContextLoss(lost: () => void): void }
