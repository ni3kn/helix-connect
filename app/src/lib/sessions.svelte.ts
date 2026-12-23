// The open tabs and their sessions. A tab holds a tree of panes (panes.ts); every pane is a
// session. Files, remote desktop and runner tabs always have one pane. No DOM here: App.svelte
// renders every session in one keyed list and places it on its rect.
import { close, firstLeaf, leaves, rects, replaceLeaf, sibling, split, type PaneNode, type Rect, type SplitDir } from "./panes";
import { newId } from "./tree";
import type { HostRef, K8sTarget, NodeId } from "./types";

/** One terminal, file browser, remote desktop or script run. */
export interface Session {
  key: string;
  title: string;
  nodeId: NodeId | null;
  /** Container terminal or files: the host and the container's name; `nodeId` is then the Docker node (null: local). */
  container?: { host: HostRef; name: string };
  /** Live WSL distribution (terminal or files); `nodeId` is then null. */
  wsl?: { distro: string };
  /** A container in a pod (terminal or files); `nodeId` is then null. */
  k8s?: { target: K8sTarget; liveId: string };
  /** Shown on hover over the tab (Kubernetes: context · namespace). */
  tooltip?: string;
  /** `user@host` for SSH sessions, shown while connecting. */
  connecting: string | null;
  /** Status bar label from when the session opened; used while the vault is locked and `nodes` is empty. */
  kind: string;
  /** A terminal, a file browser (SSH host or container), a remote desktop, or a script run. */
  view: "terminal" | "files" | "desktop" | "runner";
  /** Remote desktop only: the status bar text while connected, e.g. `rdp · 1920×1080 · NLA`. */
  status?: string | null;
  /** File browser only: transfers that are queued or running. */
  busy?: number;
  /** File browser only: files open in an editor. */
  editing?: number;
  /** File browser only: edited files with a save that did not reach the server. */
  unsent?: string[];
  /** File browser only: "changed on the server, upload anyway?" questions waiting for an answer. */
  asking?: number;
}

export type SessionInit = Omit<Session, "key">;

/** Where a session is drawn. */
export interface Placement {
  /** Its tab is the shown one (else its slot is not displayed at all). */
  shown: boolean;
  /** Shown and not hidden behind a zoomed pane. */
  seen: boolean;
  /** The active pane of the shown tab: it takes the focus. */
  focused: boolean;
  /** The accent border of the active pane, while more than one pane is in view. */
  marked: boolean;
  /** In percent of the content area. Behind a zoom a pane keeps its own rect, so its PTY keeps its size. */
  rect: Rect;
}

const WHOLE: Rect = { x: 0, y: 0, w: 100, h: 100 };

export interface Tab {
  key: string;
  layout: PaneNode;
  /** The session key of the pane that has (or gets) the focus. */
  activePane: string;
  /** The active pane fills the tab; the others stay mounted but hidden. */
  zoomed: boolean;
}

/** What a new pane to the same target opens: the target, without the per-session state. */
export function sameTarget(s: Session): SessionInit {
  const { key: _key, status: _status, busy: _busy, editing: _editing, unsent: _unsent, asking: _asking, ...init } = s;
  return init;
}

export class Workspace {
  tabs = $state<Tab[]>([]);
  sessions = $state<Session[]>([]);
  /** The shown tab. */
  activeKey = $state<string | null>(null);

  get activeTab(): Tab | null {
    return this.tabs.find((t) => t.key === this.activeKey) ?? null;
  }

  /** The active pane of the shown tab. */
  get activeSession(): Session | null {
    const tab = this.activeTab;
    return tab ? (this.session(tab.activePane) ?? null) : null;
  }

  /** The active pane when it is a terminal: snippets go there. */
  get activeTerminal(): string | null {
    const s = this.activeSession;
    return s?.view === "terminal" ? s.key : null;
  }

  session(key: string): Session | undefined {
    return this.sessions.find((s) => s.key === key);
  }

  tab(key: string | null): Tab | undefined {
    return this.tabs.find((t) => t.key === key);
  }

  /** The tab a session is a pane of. */
  tabOf(sessionKey: string): Tab | undefined {
    return this.tabs.find((t) => leaves(t.layout).includes(sessionKey));
  }

  /** The tab's sessions in pane order. */
  sessionsOf(tab: Tab): Session[] {
    return leaves(tab.layout).flatMap((k) => this.session(k) ?? []);
  }

  /** A new tab with one pane; it becomes the shown tab. */
  open(init: SessionInit, key: string = newId()): Tab {
    this.sessions.push({ ...init, key });
    this.tabs.push({ key: newId(), layout: { leaf: key }, activePane: key, zoomed: false });
    const tab = this.tabs[this.tabs.length - 1];
    this.activeKey = tab.key;
    return tab;
  }

  /** Only a terminal tab splits. */
  canSplit(tab: Tab): boolean {
    return this.session(tab.activePane)?.view === "terminal";
  }

  /** Splits the tab's active pane: a new session to `init`, or to the same target. The new pane
   *  becomes active and its tab shown; a zoom ends. Null when the tab cannot split. */
  split(tabKey: string, dir: SplitDir, init?: SessionInit, key: string = newId()): string | null {
    const tab = this.tab(tabKey);
    const from = tab && this.session(tab.activePane);
    if (!tab || !from || !this.canSplit(tab)) return null;
    this.sessions.push({ ...(init ?? sameTarget(from)), key });
    tab.layout = split(tab.layout, tab.activePane, dir, key);
    tab.activePane = key;
    tab.zoomed = false;
    this.activeKey = tab.key;
    return key;
  }

  /** The pane becomes active and its tab shown. */
  focusPane(sessionKey: string): void {
    const tab = this.tabOf(sessionKey);
    if (!tab) return;
    tab.activePane = sessionKey;
    this.activeKey = tab.key;
  }

  /** Whether the tab shows its active pane alone: never with one pane. */
  isZoomed(tab: Tab): boolean {
    return tab.zoomed && leaves(tab.layout).length > 1;
  }

  /** Zoom on or off; a tab with one pane does nothing. */
  toggleZoom(tabKey: string): void {
    const tab = this.tab(tabKey);
    if (!tab || leaves(tab.layout).length < 2) return;
    tab.zoomed = !tab.zoomed;
  }

  /** Close pane: a zoomed tab only unzooms; else the active pane closes (the last one closes the tab). */
  closePane(tabKey: string): { unzoomed: boolean; closed: Session[] } {
    const tab = this.tab(tabKey);
    if (!tab) return { unzoomed: false, closed: [] };
    if (this.isZoomed(tab)) {
      tab.zoomed = false;
      return { unzoomed: true, closed: [] };
    }
    return { unzoomed: false, closed: this.closeSession(tab.activePane) };
  }

  /** Closes one pane, active or not. The pane in its place (the first leaf of that subtree)
   *  becomes active when it was; one pane left, or the zoomed pane gone, ends the zoom. The
   *  last pane closes the tab. Gives the sessions that closed. */
  closeSession(sessionKey: string): Session[] {
    const tab = this.tabOf(sessionKey);
    if (!tab) return [];
    const layout = close(tab.layout, sessionKey);
    if (!layout) return this.closeTab(tab.key);
    if (tab.activePane === sessionKey) {
      tab.activePane = firstLeaf(sibling(tab.layout, sessionKey) ?? layout);
      tab.zoomed = false;
    }
    tab.layout = layout;
    if (leaves(layout).length === 1) tab.zoomed = false;
    return this.drop([sessionKey]);
  }

  /** Closes the tab with all its sessions; the tab now in its place, or else the last, is shown. */
  closeTab(tabKey: string): Session[] {
    const index = this.tabs.findIndex((t) => t.key === tabKey);
    if (index === -1) return [];
    const [tab] = this.tabs.splice(index, 1);
    if (this.activeKey === tabKey) this.activeKey = this.tabs[Math.min(index, this.tabs.length - 1)]?.key ?? null;
    return this.drop(leaves(tab.layout));
  }

  private drop(keys: string[]): Session[] {
    const gone = this.sessions.filter((s) => keys.includes(s.key));
    this.sessions = this.sessions.filter((s) => !keys.includes(s.key));
    return gone;
  }

  /** A new key for the session, in the same place: its view remounts and opens anew. */
  restart(sessionKey: string, key: string = newId()): string | null {
    const s = this.session(sessionKey);
    const tab = this.tabOf(sessionKey);
    if (!s || !tab) return null;
    s.key = key;
    tab.layout = replaceLeaf(tab.layout, sessionKey, key);
    if (tab.activePane === sessionKey) tab.activePane = key;
    return key;
  }

  /** Where the session is drawn: see `Placement`. */
  place(sessionKey: string): Placement {
    const tab = this.tabOf(sessionKey);
    if (!tab || tab.key !== this.activeKey) return { shown: false, seen: false, focused: false, marked: false, rect: WHOLE };
    const focused = tab.activePane === sessionKey;
    const zoomed = this.isZoomed(tab);
    const many = !zoomed && leaves(tab.layout).length > 1;
    return {
      shown: true,
      seen: !zoomed || focused,
      focused,
      marked: many && focused,
      rect: zoomed && focused ? WHOLE : (rects(tab.layout)[sessionKey] ?? WHOLE),
    };
  }

  /** The active pane's title, plus ` (+N)` for N other panes; `⤢ ` in front while zoomed (`mark`). */
  title(tab: Tab, mark = true): string {
    const count = leaves(tab.layout).length;
    const base = this.session(tab.activePane)?.title ?? "";
    const text = count > 1 ? `${base} (+${count - 1})` : base;
    return mark && this.isZoomed(tab) ? `⤢ ${text}` : text;
  }

  /** One pane: its own tooltip. More: every pane's title (and tooltip), one per line. */
  tooltip(tab: Tab): string | undefined {
    const list = this.sessionsOf(tab);
    if (list.length === 1) return list[0].tooltip;
    return list.map((s) => (s.tooltip ? `${s.title} (${s.tooltip})` : s.title)).join("\n");
  }

  /** `pane zoomed · <i> of <n>` while zoomed, for the status bar. */
  zoomStatus(tab: Tab): string | null {
    if (!this.isZoomed(tab)) return null;
    const keys = leaves(tab.layout);
    return `pane zoomed · ${keys.indexOf(tab.activePane) + 1} of ${keys.length}`;
  }
}
