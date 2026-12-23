// The app's actions in one register: the command palette lists them, and their keys come
// from SHORTCUTS, so the palette, the F1 dialog and the README never disagree.

import type { SplitDir } from "./panes";
import { SHORTCUTS } from "./shortcuts";
import { VIEWS, VIEW_NAMES, type SidebarView } from "./sidebarLayout.svelte";
import { MODES, THEMES, supportsMode, type Mode, type ThemeId } from "./theme.svelte";

/** The state the actions depend on; App.svelte fills it in. */
export interface CommandContext {
  /** Nothing runs while the vault is locked. */
  locked: boolean;
  /** Vault sync is set up. */
  syncConfigured: boolean;
  hasActiveTab: boolean;
  /** The active tab is a terminal (snippets paste into it, it can split). */
  hasActiveTerminal: boolean;
  /** The panes of the active tab (0 without one). */
  panes: number;
  /** The app theme; Mode exists only in the Mica family. */
  theme: ThemeId;
}

export interface Command {
  /** "lock", "settings", "theme:graphite", … */
  id: string;
  label: string;
  /** As in SHORTCUTS, e.g. "Ctrl+Shift+B". */
  keys?: string;
  /** Shown and runnable only when this holds; always when missing. */
  when?: (ctx: CommandContext) => boolean;
  run: (ctx: CommandContext) => void | Promise<void>;
}

/** What App.svelte does for each action. */
export interface CommandHandlers {
  /** A local shell tab, like the tab bar's +. */
  openShell(): void;
  /** The editor for a new entry: a local shell, an SSH host, a group. */
  newShell(): void;
  newHost(): void;
  newGroup(): void;
  sshKeys(): void;
  /** The vault sync dialog. */
  vaultSync(): void;
  syncNow(): void;
  lock(): void;
  /** The dialog with the vaults to switch to. */
  switchVault(): void;
  settings(): void;
  checkUpdates(): void;
  shortcuts(): void;
  toggleSidebar(): void;
  /** Home over the tabs, with the focus in it. */
  showHome(): void;
  /** Shows a view of the activity bar, expanded, with the focus in it. */
  showView(view: SidebarView): void;
  /** The snippet picker for the active terminal. */
  pasteSnippet(): void;
  closeTab(): void;
  /** A new pane to the active pane's target: "row" right, "col" down. */
  splitPane(dir: SplitDir): void;
  /** The palette in host mode; the chosen host opens as a new pane. */
  splitWith(dir: SplitDir): void;
  /** As Ctrl+Shift+W: a zoom ends first; the last pane closes the tab. */
  closePane(): void;
  zoomPane(): void;
  setTheme(id: ThemeId): void;
  setMode(mode: Mode): void;
  zoomIn(): void;
  zoomOut(): void;
  zoomReset(): void;
}

/** The keys of a SHORTCUTS action; `part` picks one of "A / B / C". */
function keysOf(action: string, part?: number): string {
  const row = SHORTCUTS.find((s) => s.action === action);
  if (!row) throw new Error(`No shortcut for ${action}`);
  return part === undefined ? row.keys : row.keys.split(" / ")[part];
}

const ZOOM = "Zoom terminal in, out, reset";

/** A terminal tab: it splits. */
const terminal = (c: CommandContext) => c.hasActiveTerminal;
/** A terminal tab with more than one pane: Close pane and Zoom pane. */
const panes = (c: CommandContext) => c.hasActiveTerminal && c.panes > 1;

export function buildCommands(h: CommandHandlers): Command[] {
  return [
    { id: "open-shell", label: "Open local shell", run: () => h.openShell() },
    { id: "new-shell", label: "New local shell", run: () => h.newShell() },
    { id: "new-host", label: "New host", run: () => h.newHost() },
    { id: "new-group", label: "New group", run: () => h.newGroup() },
    { id: "ssh-keys", label: "SSH keys", run: () => h.sshKeys() },
    { id: "vault-sync", label: "Vault sync", run: () => h.vaultSync() },
    { id: "sync-now", label: "Sync now", when: (c) => c.syncConfigured, run: () => h.syncNow() },
    { id: "lock", label: "Lock vault", run: () => h.lock() },
    { id: "switch-vault", label: "Switch vault…", run: () => h.switchVault() },
    { id: "settings", label: "Settings", keys: keysOf("Settings"), run: () => h.settings() },
    { id: "check-updates", label: "Check for updates", run: () => h.checkUpdates() },
    { id: "shortcuts", label: "Keyboard shortcuts", keys: keysOf("Keyboard shortcuts"), run: () => h.shortcuts() },
    { id: "toggle-sidebar", label: "Toggle sidebar", keys: keysOf("Toggle sidebar"), run: () => h.toggleSidebar() },
    { id: "show-home", label: "Show Home", run: () => h.showHome() },
    ...VIEWS.map((v) => ({ id: `view:${v}`, label: `Show ${VIEW_NAMES[v]}`, run: () => h.showView(v) })),
    {
      id: "paste-snippet",
      label: "Paste snippet",
      keys: keysOf("Paste a snippet"),
      when: (c) => c.hasActiveTerminal,
      run: () => h.pasteSnippet(),
    },
    { id: "close-tab", label: "Close tab", when: (c) => c.hasActiveTab, run: () => h.closeTab() },
    { id: "split-right", label: "Split right", keys: keysOf("Split right"), when: terminal, run: () => h.splitPane("row") },
    { id: "split-down", label: "Split down", keys: keysOf("Split down"), when: terminal, run: () => h.splitPane("col") },
    { id: "split-right-with", label: "Split right with…", when: terminal, run: () => h.splitWith("row") },
    { id: "split-down-with", label: "Split down with…", when: terminal, run: () => h.splitWith("col") },
    { id: "close-pane", label: "Close pane", keys: keysOf("Close pane or tab"), when: panes, run: () => h.closePane() },
    { id: "zoom-pane", label: "Zoom pane", keys: keysOf("Zoom pane"), when: panes, run: () => h.zoomPane() },
    ...THEMES.map((t) => ({ id: `theme:${t.id}`, label: `Theme: ${t.label}`, run: () => h.setTheme(t.id) })),
    ...MODES.map((m) => ({
      id: `mode:${m.id}`,
      label: `Mode: ${m.label}`,
      when: (c: CommandContext) => supportsMode(c.theme),
      run: () => h.setMode(m.id),
    })),
    { id: "zoom-in", label: "Zoom in", keys: keysOf(ZOOM, 0), run: () => h.zoomIn() },
    { id: "zoom-out", label: "Zoom out", keys: keysOf(ZOOM, 1), run: () => h.zoomOut() },
    { id: "zoom-reset", label: "Reset zoom", keys: keysOf(ZOOM, 2), run: () => h.zoomReset() },
  ];
}

/** The commands that can run now, in register order; none while the vault is locked. */
export function availableCommands(commands: readonly Command[], ctx: CommandContext): Command[] {
  if (ctx.locked) return [];
  return commands.filter((c) => c.when?.(ctx) ?? true);
}
