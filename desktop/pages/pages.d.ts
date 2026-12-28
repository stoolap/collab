// Types for the interfaces that native code and the shared theme script provide.
type ThemeChoice = "system" | "light" | "dark";

// src/recent.rs, src/remote.rs, src/terminal_cli.rs and src/update.rs.
type RecentProject = {
  id: string;
  name: string;
  path: string;
  state: "attention" | "running" | "starting" | "stopping" | "stopped" | "missing";
  status: string;
  can_stop: boolean;
};
/** `folder` is only text. A row of an older version has no `id`. */
type SshPlace = { host: string; folder: string; id?: string };
type SshGroup = { id: string; folder: string; web: boolean; connected: boolean; why: string | null };
type SshQuestion = { step: "secret" | "host_key" | "confirm"; question: number; text: string };
type SshMissing = { name: string; reason: "not_running" | "no_answer" | "no_room" | "unknown" | "no_web"; why: string | null };
type SshGroups = { step: "groups"; groups: SshGroup[]; more: number; missing: SshMissing | null };
type SshFolderError = "relative" | "no_such_folder" | "not_a_folder" | "cannot_read_folder";
type SshStartNotice = { kind: "failed"; name: string; detail: string } | { kind: "old_host" };
type SshFolder = { step: "folder"; folder: string; empty: boolean; error: SshFolderError | null; notice: SshStartNotice | null };
type SshStartWaiting = { step: "start_waiting"; groups: SshGroup[]; more: number; name: string };
type SshStep = SshQuestion | SshGroups | SshFolder | SshStartWaiting | { step: "starting"; folder: string } | { step: "opening" } | { step: "opened" } | { step: "failed"; text: string; detail: string };
type CliAction = "undo" | "set_up";
type CliCard = { key: string | null; title: string; lines: string[]; code: string | null; detail: string | null; action: CliAction | null };
type UpdateAction = "check" | "install" | "cancel" | "close" | "relaunch";
type UpdateView = {
  status: "disabled" | "idle" | "checking" | "current" | "ready" | "waiting_for_projects" | "waiting_for_terminal"
    | "cancelled" | "failed" | "installing" | "relaunching" | "relaunch_failed";
  version: string | null;
  actions: UpdateAction[];
  /** The number of the person's own check while its dialog is open. */
  asked: number | null;
};
// src/docker.rs and src/docker/projects.rs.
type DockerReason = "cancelled" | "other_folder" | "inside_repository" | "characters" | "link" | "runs_here" | "folder" | "no_engine"
  | "not_running" | "remote" | "build" | "run" | "unprotected" | "still_starting" | "other_engine" | "ended" | "stop";
type DockerTrouble = { reason: DockerReason; detail: string };
type DockerProject = {
  project: string;
  name: string;
  path: string;
  /** Null when it does not run. */
  state: "starting" | "running" | "stopping" | null;
  waiting: number;
  /** The part of the repository that its container can write now. */
  replaced: string | null;
  trouble: DockerTrouble | null;
  /** The last stop did not confirm that the container is gone. */
  stop_failed: boolean;
};
type DockerPicked = { folder: string; name: string; trouble: DockerTrouble | null };
type DockerTarget = { folder: string } | { project: string };
type DockerStep = { step: "building"; line: string } | { step: "starting" } | { step: "opened" } | ({ step: "failed" } & DockerTrouble);
type RecentList = {
  projects: RecentProject[];
  addresses: string[];
  address_waiting?: Record<string, number>;
  ssh: { places: (SshPlace & { waiting?: number })[]; again: SshPlace | null };
  /** Not on Windows. */
  docker?: { projects: DockerProject[] };
  version: string;
  show_quit: boolean;
  show_help: boolean;
  terminal_cli: CliCard | null;
  update?: UpdateView | null;
};

// src/tabs.rs omits failed_members when it is empty, and terminal when the tab is not one.
type TabRow = { label: string; name: string; terminal?: string; arrival: number; front: boolean; close: boolean } & (
  { dot: "failed"; failed_members: string[] } | { dot: "waiting" | "finished" | "working" | "notice" | "lost" | null }
);
type TabSnapshot = { rows: TabRow[]; visible: boolean; fold: boolean };
type TabState = { dot: TabRow["dot"]; failed_members?: string[] };
type TabTip = TabState & { name: string; number: number | null; mac: boolean; dark: boolean; shadow: boolean };
type TipTarget = { label: string; left: number; width: number; height: number; dark: boolean };

type NativeArgs = {
  tab_tip: { sequence: number; target: TipTarget | null };
  // src/transport.rs
  startup_view: undefined;
  recent_list: undefined;
  recent_watch: { updates: string };
  recent_open: { id: string };
  recent_remove: { id: string };
  recent_stop: { id: string };
  recent_pick: undefined;
  quit_app: undefined;
  start_help: undefined;
  start_releases: undefined;
  terminal_command: { action: CliAction };
  desktop_update: { action: UpdateAction };
  macos_appearance: { dark: boolean | null };
  // src/address.rs
  address_open: { address: string; attempt: number };
  address_cancel: { attempt: number };
  address_remove: { address: string };
  // src/remote.rs
  ssh_connect: { host: string; wanted: SshPlace | undefined; again: boolean; attempt: number; steps: string };
  ssh_cancel: { attempt: number };
  ssh_open: { attempt: number; id: string };
  ssh_start: { attempt: number; folder: string };
  ssh_start_retry: { attempt: number };
  ssh_answer: { attempt: number; question: number; answer: string | boolean };
  ssh_remove: { place: SshPlace };
  // src/docker.rs. A failure of the first, the second and the last is a DockerTrouble.
  docker_check: undefined;
  docker_pick: undefined;
  docker_start: { target: DockerTarget; attempt: number; steps: string };
  docker_cancel: { attempt: number };
  docker_stop: { project: string };
  docker_restart: { project: string };
  docker_remove: { project: string; volume: boolean };
  // src/tabs.rs and src/switcher.rs
  tab_drag: undefined;
  tab_list: undefined;
  tab_move: { label: string; to: number };
  tab_show: { label: string };
  tab_close: { label: string };
  tab_new: undefined;
  tab_fold: undefined;
  tab_menu: { left: number };
  // src/tabs/buttons.rs
  window_button: { button: "minimize" | "maximize" | "close" };
  window_hover: undefined;
  // src/console.rs
  console_open: { rows: number; cols: number; output: string; ended: string };
  console_next: { id: number };
  console_resize: { id: number; rows: number; cols: number };
  console_title: { id: number; title: string };
  console_settings: undefined;
  console_save: { settings: Partial<ConsoleSettings> };
  console_fonts: undefined;
  console_link: { url: string };
  console_menu: { selection: boolean };
  console_close: undefined;
  // Tauri's window plugin.
  "plugin:window|set_theme": { value: Exclude<ThemeChoice, "system"> | null };
};
type NativeResult = { startup_view: string | null; recent_list: RecentList; tab_list: TabSnapshot; docker_pick: DockerPicked | null; docker_remove: { path: string; command: string }[]; console_open: number; console_settings: ConsoleSettings; console_fonts: string[] };
type NativeCall<K extends keyof NativeArgs> = K extends keyof NativeArgs
  ? NativeArgs[K] extends undefined ? [command: K, args?: undefined] : [command: K, args: NativeArgs[K]]
  : never;
type ChannelMessage<T> = { index: number } & (
  { message: T; end?: never } | { end: true; message?: never }
);

// src/console/session.rs
type ConsoleEnd = { code: number } | { signal: number } | { error: string };
// src/console/settings.rs
type ConsoleSettings = {
  scheme: string;
  font: string | null;
  font_weight: number;
  size: number;
  line_height: number;
  cursor: "block" | "bar" | "underline";
  blink: boolean;
  scrollback: number;
  copy_on_select: boolean;
};

type PageRequestKind = "press" | "tabs" | "bar" | "room" | "notice" | "working" | "waiting";

interface Window {
  __TAURI_INTERNALS__: {
    /** False when the shell did not take the bytes. The session's number is in the header `collab-console`. */
    invoke(command: "console_input", bytes: Uint8Array, options: { headers: Record<string, string> }): Promise<boolean>;
    invoke<K extends keyof NativeArgs>(...call: NativeCall<K>): Promise<K extends keyof NativeResult ? NativeResult[K] : unknown>;
    transformCallback<T>(callback: (payload: ChannelMessage<T>) => void): number;
    unregisterCallback(id: number): void;
  };
  collabTabs(snapshot: TabSnapshot): void;
  collabTabState(row: TabState): string | null;
  collabTabTip(tip: TabTip): void;
  collabTabHover(send: (sequence: number, label: string | null) => void): { enter(label: string): void; clear(notify?: boolean): void; refresh(): void; readonly label: string | null };
  collabTabTipEnabled(enabled: boolean): void;
  collabTabTipCancel(): void;
  /** page-requests.js. `done` gets the app's answer. */
  __collabRequest(kind: PageRequestKind, address: string, done?: (open: boolean) => void): void;
  collabWindowTheme?: boolean;
  /** src/console.rs, only in a terminal page on Windows: the build number of the system. */
  collabWindowsBuild?: number;
  /** window-theme.js, only in the Windows row. */
  collabWindowButtons?: boolean;
  /** window-buttons.js on Windows. */
  collabWindow?(maximized: boolean, active: boolean): void;
  collabTheme?: { snapshot(): { choice: ThemeChoice }; subscribe(callback: () => void): void };
}
