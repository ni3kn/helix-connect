<script lang="ts">
  import { onMount, tick } from "svelte";
  import { listen } from "@tauri-apps/api/event";
  import { api, errorMessage, isApiError, onVaultLockedError } from "./lib/api";
  import { throttle } from "./lib/activity";
  import { connectLabel, containerTab, defaultDialect, k8sTab, kindLabel, newId, openLiveIds, wslTab, type K8sTabInfo } from "./lib/tree";
  import Icon from "./lib/Icon.svelte";
  import type { HostRef, Node, NodeId, Snippet, SnippetId, VaultStatus } from "./lib/types";
  import Unlock from "./lib/Unlock.svelte";
  import Sidebar from "./lib/Sidebar.svelte";
  import { live } from "./lib/live.svelte";
  import NodeEditor from "./lib/NodeEditor.svelte";
  import Terminal from "./lib/Terminal.svelte";
  import RdpView from "./lib/RdpView.svelte";
  import KeyManager from "./lib/KeyManager.svelte";
  import ImportDialog from "./lib/ImportDialog.svelte";
  import ConfirmDialog from "./lib/ConfirmDialog.svelte";
  import FileBrowser from "./lib/FileBrowser.svelte";
  import { isReloadKey } from "./lib/reloadKey";
  import { getCurrentWindow } from "@tauri-apps/api/window";
  import { closeTabText, quitText, switchText } from "./lib/edits";
  import * as modalStack from "./lib/modalStack";
  import { focusables } from "./lib/Modal.svelte";
  import ShortcutsDialog from "./lib/ShortcutsDialog.svelte";
  import SettingsDialog from "./lib/SettingsDialog.svelte";
  import SwitchVaultDialog from "./lib/SwitchVaultDialog.svelte";
  import CommandPalette from "./lib/CommandPalette.svelte";
  import { buildCommands, type CommandContext } from "./lib/commands";
  import { paletteHosts, type HostTarget, type PaletteItem } from "./lib/palette";
  import { applyTheme, setMode, theme } from "./lib/theme.svelte";
  import { globalKey, isZoom, type GlobalAction, type PaneContext } from "./lib/shortcuts";
  import { zoomIn, zoomOut, zoomReset } from "./lib/termFont.svelte";
  import {
    SIDEBAR,
    clampSidebarWidth,
    gripKey,
    railClick,
    setSidebarCollapsed,
    setSidebarView,
    setSidebarWidth,
    sidebar,
    sidebarMax,
    type SidebarView,
  } from "./lib/sidebarLayout.svelte";
  import ActivityBar from "./lib/ActivityBar.svelte";
  import ForwardsButton from "./lib/ForwardsButton.svelte";
  import HostKeyPrompt from "./lib/HostKeyPrompt.svelte";
  import { forwardStart } from "./lib/forwardStart.svelte";
  import { forwards, runningCount } from "./lib/forwards.svelte";
  import { lastValues, library, runs, snippetsLocked } from "./lib/snippets.svelte";
  import { initialValues, render, variables, type Variable } from "./lib/snippets";
  import SnippetPicker from "./lib/SnippetPicker.svelte";
  import VariablesDialog from "./lib/VariablesDialog.svelte";
  import RunDialog from "./lib/RunDialog.svelte";
  import RunnerView from "./lib/RunnerView.svelte";
  import SyncButton from "./lib/SyncButton.svelte";
  import SyncDialog from "./lib/SyncDialog.svelte";
  import { PASSWORD_CHANGED_TEXT, sync } from "./lib/sync.svelte";
  import { Workspace, type Session, type SessionInit, type Tab } from "./lib/sessions.svelte";
  import { dividers, equalize, fits, leaves, neighbor, ratioBounds, resize, setRatio, type Direction, type PanePath, type SplitDir } from "./lib/panes";
  import PaneDivider from "./lib/PaneDivider.svelte";
  import ContextMenu, { menuItem, type MenuItem } from "./lib/ContextMenu.svelte";
  import HomeView from "./lib/HomeView.svelte";
  import { currentTab, readRecent, recordRecent, serialQueue } from "./lib/home";
  import UpdateDialog from "./lib/UpdateDialog.svelte";
  import { updater } from "./lib/updater.svelte";

  let status = $state<VaultStatus | null>(null);
  let nodes = $state<Node[]>([]);
  let editing = $state<{ node: Node; isNew: boolean } | null>(null);
  let editorError = $state<string | null>(null);
  let notice = $state<string | null>(null);
  let problems = $state<string[]>([]);

  // The tabs and their sessions (panes); `ws.activeKey` is the shown tab.
  const ws = new Workspace();
  // Home over the tabs; not stored. With no tabs it shows anyway.
  let homeOpen = $state(false);
  let homeShown = $derived(homeOpen || ws.tabs.length === 0);
  // The recently opened hosts of this vault (Home's Recent), newest first.
  let recentIds = $state<string[]>([]);
  let managingKeys = $state(false);
  let importOpen = $state(false);
  let syncOpen = $state(false);
  // Bumped by "Reload" in the node editor: it opens anew on the stored version.
  let editorGen = $state(0);
  let showingShortcuts = $state(false);
  let settingsOpen = $state(false);
  let paletteOpen = $state(false);
  // Split with…: the palette in host mode, for this tab's active pane and direction.
  let paletteSplit = $state<{ tabKey: string; dir: SplitDir } | null>(null);
  // Quick Connect: the palette with hosts only.
  let quickConnect = $state(false);

  let switchOpen = $state(false);
  let switchError = $state<string | null>(null);
  // The question before another vault takes over, waiting for its answer.
  let leaving = $state<{ message: string; confirm: string; done: (ok: boolean) => void } | null>(null);
  let vaultName = $derived(status?.vaults.find((v) => v.id === status?.active)?.name ?? "");

  function confirmLeave(): Promise<boolean> {
    const text = switchText(
      ws.tabs.length,
      sum(ws.sessions, "busy"),
      sum(ws.sessions, "editing"),
      runningCount(forwards.list()),
      runs.activeCount(),
      sync.running,
      unsentOf(ws.sessions),
    );
    if (!text) return Promise.resolve(true);
    return new Promise((done) => (leaving = { ...text, done }));
  }

  function answerLeave(ok: boolean) {
    const question = leaving;
    leaving = null;
    question?.done(ok);
  }

  async function switchVault(id: string) {
    switchOpen = false;
    switchError = null;
    if (!(await confirmLeave())) return;
    try {
      await api.vaultSwitch(id);
    } catch (e) {
      await refreshStatus();
      // Refused before anything changed: the vault is still open, so wipe nothing.
      if (status?.unlocked) {
        notice = errorMessage(e);
        return;
      }
      // Locked now, with everything still open. A question asked meanwhile would end up under Unlock.
      answerLeave(false);
      onLocked();
      switchError = errorMessage(e);
      return;
    }
    // A fresh page: nothing of the previous vault stays in the frontend.
    location.reload();
  }

  function vaultAdded(backup: string | null) {
    if (!status?.firstRun) {
      location.reload();
      return;
    }
    notice = backup ? `Vault cloned. The previous folder was moved to ${backup}.` : null;
    void refreshStatus();
  }

  async function renameVault(name: string) {
    await api.vaultRename(name);
    status = await api.vaultStatus();
  }

  async function refreshStatus() {
    try {
      status = await api.vaultStatus();
      sync.useVault(status.active);
      if (status.unlocked) {
        switchError = null;
        recentIds = readRecent(status.active);
        await refreshNodes();
        problems = await api.vaultProblems();
        await library.load();
      }
    } catch (e) {
      notice = errorMessage(e);
    }
  }

  async function refreshNodes() {
    nodes = await api.nodesList();
  }

  function onLocked() {
    live.clear();
    // Remembered variable values may hold secrets.
    snippetsLocked();
    asking = null;
    picking = false;
    runDialog = null;
    nodes = [];
    editing = null;
    managingKeys = false;
    importOpen = false;
    syncOpen = false;
    sync.locked();
    showingShortcuts = false;
    switchOpen = false;
    settingsOpen = false;
    paletteOpen = false;
    paletteSplit = null;
    quickConnect = false;
    tabMenu = null;
    homeOpen = false;
    problems = [];
    notice = null;
    // Unlock would cover an open question; not when already locked, where it is asked on top.
    if (status?.unlocked) answerLeave(false);
    if (status) status = { ...status, unlocked: false };
  }

  // ---- Home ----

  /** Every action that opens or shows a tab, pane, host, shell or run calls this. */
  function closeHome() {
    homeOpen = false;
  }

  // The last tab closed: Home stays because there are no tabs, not because it was opened.
  $effect(() => {
    if (!ws.tabs.length) homeOpen = false;
  });

  /** Home over the tabs, with the focus on its heading. */
  async function openHome() {
    homeOpen = ws.tabs.length > 0;
    await tick();
    document.getElementById("home-title")?.focus();
  }

  /** The Home button: with no tabs Home stays. */
  function toggleHome() {
    if (!ws.tabs.length) return;
    if (homeOpen) closeHome();
    else void openHome();
  }

  /** Escape in Home: back to the active tab. */
  async function leaveHome() {
    if (!homeOpen) return;
    closeHome();
    await tick();
    focusContent();
  }

  // Pins run one at a time, so a second one waits instead of being dropped.
  const queuePin = serialQueue();

  /** Pins or unpins as asked, on the stored node; its password stays. False when it failed. */
  function setPinned(node: Node, pinned: boolean): Promise<boolean> {
    return queuePin(() => pinOnce(node, pinned));
  }

  async function pinOnce(node: Node, pinned: boolean): Promise<boolean> {
    try {
      try {
        await api.nodeSetPinned(node.id, pinned);
      } catch (e) {
        // Deleted meanwhile (a sync): its card is gone, so the focus moves on as after a pin.
        if (!isApiError(e, "not_found")) throw e;
      }
      await refreshNodes();
      notice = null; // a pin that worked clears an older message
      return true;
    } catch (e) {
      // Locked meanwhile: onLocked cleared the notice, so keep it clear.
      if (status?.unlocked) notice = errorMessage(e);
      return false;
    }
  }

  /** A vault host was opened: first in Home's Recent. */
  function remember(id: NodeId) {
    recentIds = recordRecent(status?.active ?? "", id);
  }

  function openContainer(host: HostRef, name: string, title: string) {
    closeHome();
    notice = null;
    ws.open(containerTab(host, name, title, nodes));
  }

  function openContainerFiles(host: HostRef, name: string, title: string) {
    closeHome();
    notice = null;
    ws.open(containerTab(host, name, title, nodes, "files"));
  }

  function openWsl(distro: string, title: string) {
    closeHome();
    notice = null;
    ws.open(wslTab(distro, title));
  }

  function openWslFiles(distro: string, title: string) {
    closeHome();
    notice = null;
    ws.open(wslTab(distro, title, "files"));
  }

  /** "Add to hosts" on a live distribution: the editor for a new WSL entry, filled in. */
  function addWsl(distro: string) {
    editorError = null;
    editing = {
      isNew: true,
      node: { id: newId(), parent: null, name: distro, tags: [], kind: { type: "wsl", distro, user: null, start_dir: null } },
    };
  }

  function openK8s(info: K8sTabInfo, view: "terminal" | "files") {
    closeHome();
    notice = null;
    ws.open(k8sTab(info, view));
  }

  /** "Add to hosts" on a Kubernetes context or namespace: the editor for the new entry, filled in. */
  function addK8s(node: Node) {
    editorError = null;
    editing = { isNew: true, node };
  }

  async function lock() {
    try {
      await api.vaultLock();
      onLocked();
    } catch (e) {
      notice = errorMessage(e);
    }
  }

  function openNode(node: Node) {
    const kind = node.kind;
    if (kind.type !== "local_shell" && kind.type !== "ssh" && kind.type !== "wsl" && kind.type !== "rdp") {
      notice = `Opening ${kind.type} entries is not supported yet.`;
      return;
    }
    closeHome();
    notice = null;
    remember(node.id);
    const view = kind.type === "rdp" ? "desktop" : "terminal";
    ws.open({ title: node.name, nodeId: node.id, connecting: connectLabel(node), kind: kindLabel(node), view });
  }

  /** The terminal session a host opens (as a new tab would), or null for one without a terminal. */
  function terminalInit(target: HostTarget): SessionInit | null {
    switch (target.type) {
      case "node": {
        const node = target.node;
        const type = node.kind.type;
        if (type !== "local_shell" && type !== "ssh" && type !== "wsl") return null;
        return { title: node.name, nodeId: node.id, connecting: connectLabel(node), kind: kindLabel(node), view: "terminal" };
      }
      case "container":
        return containerTab(target.host, target.name, target.title, nodes);
      case "distro":
        return wslTab(target.distro, target.distro);
      case "k8s":
        return k8sTab(target.tab, "terminal");
    }
  }

  function openFiles(node: Node) {
    if (node.kind.type !== "ssh" && node.kind.type !== "wsl") return;
    closeHome();
    notice = null;
    remember(node.id);
    ws.open({
      title: `${node.name} — Files`,
      nodeId: node.id,
      connecting: connectLabel(node),
      kind: node.kind.type === "wsl" ? "wsl" : "sftp",
      view: "files",
    });
  }

  function openDefaultShell() {
    closeHome();
    notice = null;
    ws.open({ title: "Shell", nodeId: null, connecting: null, kind: "shell", view: "terminal" });
  }

  // A container session does not mark its Docker node as open.
  let openIds = $derived(new Set(ws.sessions.flatMap((s) => (s.nodeId && !s.container ? [s.nodeId] : []))));
  let openLive = $derived(openLiveIds(ws.sessions));
  let activeTab = $derived(ws.activeTab);
  /** The active pane of the shown tab: the status bar and the sidebar follow it. */
  let activeSession = $derived(ws.activeSession);
  let activeKind = $derived.by(() => {
    const s = activeSession;
    if (!s) return null;
    if (s.status) return s.status;
    const node = nodes.find((n) => n.id === s.nodeId);
    if (s.container || s.wsl || s.k8s) return s.kind;
    if (s.view === "files") return node ? (node.kind.type === "wsl" ? "wsl" : "sftp") : s.kind;
    return node ? kindLabel(node) : s.kind;
  });

  // ---- Snippets into the active terminal ----

  interface TermHandle {
    paste(text: string): void;
    runText(text: string): void;
    focus(): void;
  }
  // The mounted terminals by session key (bind:this).
  const terminals = $state<Record<string, TermHandle | null>>({});
  /** The active pane when it is a terminal: Paste and Run in terminal go there (its session key). */
  let activeTerminal = $derived(ws.activeTerminal);
  // A snippet with variables: the dialog before it is pasted; `session` is where it goes.
  let asking = $state<{ snippet: Snippet; vars: Variable[]; enter: boolean; session: string } | null>(null);
  let picking = $state(false);

  /** Paste (or with `enter`: Run in terminal) into the active terminal; variables are asked first. */
  function pasteSnippet(snippet: Snippet, enter: boolean) {
    const session = activeTerminal;
    if (!session) return;
    const vars = variables(snippet.body);
    if (vars.length) {
      asking = { snippet, vars, enter, session };
      return;
    }
    void deliver(session, snippet.body, enter);
  }

  async function deliver(session: string, text: string, enter: boolean) {
    // The dialog has closed and given the focus back; the terminal takes it.
    await tick();
    const term = terminals[session];
    if (!term || !ws.session(session)) return;
    closeHome();
    ws.focusPane(session);
    if (enter) term.runText(text);
    else term.paste(text);
    await tick();
    term.focus();
  }

  // ---- Running a snippet on targets ----

  let runDialog = $state<{ snippetId: SnippetId | null; preselectId: string | null } | null>(null);

  /** The run dialog opened; the runner tab opens when the run started. */
  function runStarted(key: string, name: string) {
    runDialog = null;
    closeHome();
    notice = null;
    ws.open({ title: `▶ ${name}`, nodeId: null, connecting: null, kind: "script", view: "runner" }, key);
    void tick().then(focusContent);
  }

  function submitVariables(values: Record<string, string>) {
    const ask = asking;
    if (!ask) return;
    asking = null;
    lastValues.set(ask.snippet.id, values);
    const rendered = render(ask.snippet.body, values);
    if (!rendered.ok) return;
    void deliver(ask.session, rendered.text, ask.enter);
  }

  // A file browser tab with transfers that waits for "Cancel transfers" / "Keep tab".
  let closing = $state<string | null>(null);
  let closingTab = $derived(ws.tab(closing) ?? null);
  let closingBusy = $derived(closingTab ? sum(ws.sessionsOf(closingTab), "busy") : 0);
  let closingEditing = $derived(closingTab ? sum(ws.sessionsOf(closingTab), "editing") : 0);
  let closingUnsent = $derived(closingTab ? unsentOf(ws.sessionsOf(closingTab)) : []);
  let closeText = $derived(closingTab ? closeTabText(closingBusy, closingEditing, closingUnsent) : null);
  // The transfers ended while the question was open and nothing else is at stake: close
  // as asked, so a later transfer does not reopen it.
  $effect(() => {
    if (closingTab && !closingBusy && !closingEditing) closeTab(closingTab.key, true);
  });

  function sum(list: Session[], field: "busy" | "editing"): number {
    return list.reduce((n, s) => n + (s[field] ?? 0), 0);
  }

  function unsentOf(list: Session[]): string[] {
    return list.flatMap((s) => s.unsent ?? []);
  }

  /** A runner's run stops with its session. */
  function closed(list: Session[]) {
    for (const s of list) if (s.view === "runner") runs.close(s.key);
  }

  /** Closes the tab with all its panes; a file browser with transfers or open files asks first. */
  function closeTab(key: string, force = false) {
    const tab = ws.tab(key);
    if (!tab) return;
    const list = ws.sessionsOf(tab);
    if (!force && (sum(list, "busy") || sum(list, "editing"))) {
      closing = key;
      return;
    }
    if (closing === key) closing = null;
    closed(ws.closeTab(key));
  }

  /** One pane, active or not (its shell ended, then Close); the last one closes the tab. The
   *  focus that was in it goes to the new active pane. */
  function closeSession(key: string) {
    closed(ws.closeSession(key));
    void settleFocus();
  }

  // ---- Panes ----

  // The content area in px: the minimum pane size is checked against it.
  let areaW = $state(0);
  let areaH = $state(0);
  let area = $derived({ w: areaW, h: areaH });
  /** The lines between the panes of the shown tab, while not zoomed. */
  let paneLines = $derived(activeTab && !ws.isZoomed(activeTab) ? dividers(activeTab.layout) : []);
  let zoomText = $derived(activeTab ? ws.zoomStatus(activeTab) : null);

  /** Whether the tab's active pane can split in `dir`; a notice says why not when it is too small. */
  function roomToSplit(tab: Tab, dir: SplitDir): boolean {
    if (!ws.canSplit(tab)) return false;
    if (fits(tab.layout, tab.activePane, dir, area)) return true;
    notice = "Not enough room to split this pane.";
    return false;
  }

  /** Splits the tab's active pane: a new session to `init`, or else to the same target; the new
   *  pane takes the focus. */
  async function splitPane(tabKey: string, dir: SplitDir, init?: SessionInit) {
    const tab = ws.tab(tabKey);
    if (!tab || !roomToSplit(tab, dir)) return;
    closeHome();
    notice = null;
    const key = ws.split(tab.key, dir, init);
    // A new pane on a vault host counts as opening it (a container's nodeId is its Docker host).
    const s = key ? ws.session(key) : undefined;
    if (s?.nodeId && !s.container) remember(s.nodeId);
    await tick();
    focusContent();
  }

  /** Split right/down with…: the palette in host mode; Enter opens the host as the new pane. */
  function splitWith(tabKey: string, dir: SplitDir) {
    const tab = ws.tab(tabKey);
    if (!tab || !roomToSplit(tab, dir)) return;
    paletteSplit = { tabKey, dir };
    paletteOpen = true;
  }

  /** Ctrl+Shift+W and Close pane: a zoom ends first; else the active pane closes. A tab with one
   *  pane closes as Close tab does (a file browser with transfers asks first). */
  function closeActivePane() {
    const tab = ws.activeTab;
    if (!tab) return;
    if (leaves(tab.layout).length < 2) closeTab(tab.key);
    else closed(ws.closePane(tab.key).closed);
    void settleFocus();
  }

  /** Alt+arrow: the focus goes to the pane on that side, if there is one. */
  async function focusNeighbor(dir: Direction) {
    const tab = ws.activeTab;
    const next = tab && neighbor(tab.layout, tab.activePane, dir);
    if (!next) return;
    ws.focusPane(next);
    await tick();
    focusContent();
  }

  /** Alt+Shift+arrow: the nearest line on that axis moves 5% toward the arrow. */
  function resizeActivePane(dir: Direction) {
    const tab = ws.activeTab;
    if (tab) tab.layout = resize(tab.layout, tab.activePane, dir, 5, area);
  }

  /** What the pane keys need to know of the shown tab. */
  function paneContext(): PaneContext {
    const tab = ws.activeTab;
    // Under Home no tab is shown.
    if (!tab || homeShown) return { terminal: false, panes: 0, visible: 0 };
    const panes = leaves(tab.layout).length;
    return { terminal: ws.canSplit(tab), panes, visible: ws.isZoomed(tab) ? 1 : panes };
  }

  async function zoomPane(tabKey: string) {
    closeHome();
    ws.activeKey = tabKey;
    ws.toggleZoom(tabKey);
    await tick();
    focusContent();
  }

  function setPaneRatio(path: PanePath, ratio: number) {
    const tab = ws.activeTab;
    if (tab) tab.layout = setRatio(tab.layout, path, ratio, area);
  }

  function equalizePanes(path: PanePath) {
    const tab = ws.activeTab;
    if (tab) tab.layout = equalize(tab.layout, path);
  }

  // ---- Tab menu ----

  let tabMenu = $state<{ x: number; y: number; items: (MenuItem | "separator")[]; opener: HTMLElement } | null>(null);

  // Also opened from the keyboard (Shift+F10, Menu): the browser fires contextmenu on the focused tab.
  function openTabMenu(e: MouseEvent, tab: Tab) {
    e.preventDefault();
    const opener = e.currentTarget as HTMLElement;
    const items: (MenuItem | "separator")[] = [];
    if (ws.canSplit(tab)) {
      items.push(
        menuItem("Split right", () => void splitPane(tab.key, "row")),
        menuItem("Split down", () => void splitPane(tab.key, "col")),
        menuItem("Split right with…", () => splitWith(tab.key, "row")),
        menuItem("Split down with…", () => splitWith(tab.key, "col")),
      );
    }
    if (leaves(tab.layout).length > 1) items.push(menuItem("Zoom pane", () => void zoomPane(tab.key)));
    if (items.length) items.push("separator");
    items.push(
      menuItem("Close tab", () => {
        closeTab(tab.key);
        void settleFocus();
      }),
    );
    // A keyboard-opened menu may come without a pointer position: put it under the tab then.
    const r = opener.getBoundingClientRect();
    const keyboard = e.clientX === 0 && e.clientY === 0;
    tabMenu = { x: keyboard ? r.left + 16 : e.clientX, y: keyboard ? r.bottom : e.clientY, items, opener };
  }

  function closeTabMenu() {
    const opener = tabMenu?.opener;
    tabMenu = null;
    if (opener?.isConnected) opener.focus();
  }

  // Closing the window while transfers run, files are open in an editor or port forwards
  // run asks first.
  let quitting = $state(false);
  let quitQuestion = $derived(
    quitting
      ? quitText(
          sum(ws.sessions, "busy"),
          sum(ws.sessions, "editing"),
          runningCount(forwards.list()),
          runs.activeCount(),
          sync.running,
          unsentOf(ws.sessions),
        )
      : null,
  );
  let updateWarning = $derived(
    updater.dialogOpen
      ? quitText(
          sum(ws.sessions, "busy"),
          sum(ws.sessions, "editing"),
          runningCount(forwards.list()),
          runs.activeCount(),
          sync.running,
          unsentOf(ws.sessions),
        )
      : null,
  );
  // Everything finished while the question was open: quit as asked.
  $effect(() => {
    if (quitting && !quitQuestion) void getCurrentWindow().destroy();
  });

  // A new key remounts the session's view, which opens a fresh session.
  function restartSession(key: string) {
    ws.restart(key);
  }

  function newNode(parent: NodeId | null, type: "group" | "local_shell" | "ssh" | "docker_host" | "port_forward") {
    editorError = null;
    editing = {
      isNew: true,
      node: {
        id: newId(),
        parent,
        name: "",
        tags: [],
        kind:
          type === "group"
            ? { type: "group" }
            : type === "docker_host"
              ? { type: "docker_host", sudo: false }
              : type === "port_forward"
                ? { type: "port_forward", direction: "local", bind_address: "127.0.0.1", bind_port: 0, target_host: null, target_port: null }
                : type === "ssh"
                  ? { type: "ssh", host: "", port: 22, user: "", auth: { method: "agent" } }
                  : { type: "local_shell", dialect: defaultDialect() },
      },
    };
  }

  /** "Reload" in the node editor: the stored version replaces the edit. */
  function reloadEditor() {
    const stored = editing && nodes.find((n) => n.id === editing?.node.id);
    if (!stored) return;
    editorError = null;
    editing = { node: stored, isNew: false };
    editorGen++;
  }

  function editNode(node: Node) {
    editorError = null;
    editing = { node, isNew: false };
  }

  async function saveNode(node: Node, password: string | null) {
    try {
      await api.nodeSave(node, password);
    } catch (e) {
      editorError = errorMessage(e);
      return;
    }
    editing = null;
    // A saved entry's lists are keyed by its id: sudo, host or namespace may have changed.
    if (node.kind.type === "k8s_context") live.forgetK8s(node.id);
    await refreshNodes().catch((e) => (notice = errorMessage(e)));
  }

  async function deleteNode(id: NodeId) {
    try {
      await api.nodeDelete(id);
    } catch (e) {
      editorError = errorMessage(e);
      return;
    }
    editing = null;
    await refreshNodes().catch((e) => (notice = errorMessage(e)));
  }

  // Delete from the sidebar's menu (port forwards) asks first; the forward stops before it goes.
  let deleting = $state<Node | null>(null);

  async function deleteFromMenu(node: Node) {
    deleting = null;
    try {
      await api.nodeDelete(node.id);
    } catch (e) {
      notice = errorMessage(e);
      return;
    }
    await refreshNodes().catch((e) => (notice = errorMessage(e)));
  }

  let layout: HTMLDivElement;
  let tabBar: HTMLElement;
  let content: HTMLElement;
  let sideBox: HTMLElement;

  // ---- Sidebar width ----

  let windowWidth = $state(window.innerWidth);
  // The chosen width, clamped again to the window as it is now.
  let sideWidth = $derived(clampSidebarWidth(sidebar.width, windowWidth));

  /** Collapses or expands. Focus inside the sidebar moves to the active tab, or else the tab bar;
   *  focus on the activity bar stays there. `focusSidebar`: into the view after expanding. */
  async function setCollapsed(collapsed: boolean, focusSidebar = false) {
    const hadFocus = sideBox.contains(document.activeElement);
    setSidebarCollapsed(collapsed);
    await tick();
    if (collapsed && hadFocus) {
      if (ws.activeKey || homeShown) focusContent();
      if (!workArea().contains(document.activeElement)) focusArea(tabBar);
    } else if (!collapsed && focusSidebar) {
      focusView(sidebar.view);
    }
  }

  /** A click, Enter or Space on a view's icon: the active one collapses or expands, another shows. */
  function selectView(view: SidebarView) {
    const next = railClick(view, sidebar.view, sidebar.collapsed);
    setSidebarView(next.view);
    if (next.collapsed !== sidebar.collapsed) void setCollapsed(next.collapsed);
  }

  /** The palette's "Show …" and the status bar: the view, expanded, with the focus in it. */
  function showView(view: SidebarView) {
    setSidebarView(view);
    void setCollapsed(false, true);
  }

  /** Focus into a view: its first control below the heading, or else the heading. */
  function focusView(view: SidebarView) {
    const panel = document.getElementById(`side-view-${view}`);
    if (!panel) return;
    const target = focusables(panel).find((el) => !el.closest("header")) ?? panel.querySelector<HTMLElement>("h2");
    target?.focus();
  }

  function onGripKey(e: KeyboardEvent) {
    const result = gripKey(e.key, sideWidth, windowWidth);
    if (!result) return;
    e.preventDefault();
    if ("collapse" in result) void setCollapsed(true);
    else setSidebarWidth(result.width, windowWidth);
  }

  /** Dragging the edge: the width follows the pointer once per frame; below 140 px the sidebar collapses. */
  function onGripDown(e: PointerEvent) {
    if (e.button !== 0) return;
    const grip = e.currentTarget as HTMLElement;
    grip.setPointerCapture(e.pointerId);
    e.preventDefault();
    const startX = e.clientX;
    const startWidth = sideWidth;
    let raw = startWidth;
    let frame = 0;
    const apply = () => {
      frame = 0;
      if (raw < SIDEBAR.collapseBelow) {
        // Expanding again restores the width from before the drag.
        if (!sidebar.collapsed) {
          setSidebarWidth(startWidth, windowWidth, false);
          void setCollapsed(true);
        }
        return;
      }
      if (sidebar.collapsed) setSidebarCollapsed(false);
      setSidebarWidth(raw, windowWidth, false);
    };
    const move = (ev: PointerEvent) => {
      raw = startWidth + ev.clientX - startX;
      frame ||= requestAnimationFrame(apply);
    };
    // The drag ends with pointerup or pointercancel, or when the capture goes some other way.
    const ends = ["pointerup", "pointercancel", "lostpointercapture"] as const;
    const up = () => {
      if (frame) cancelAnimationFrame(frame);
      apply();
      setSidebarWidth(sidebar.width, windowWidth);
      grip.removeEventListener("pointermove", move);
      for (const type of ends) grip.removeEventListener(type, up);
    };
    grip.addEventListener("pointermove", move);
    for (const type of ends) grip.addEventListener(type, up);
  }

  const visible = (el: Element | null): el is HTMLElement => el instanceof HTMLElement && el.getClientRects().length > 0;

  /** The tab content, or Home while it lies over it. */
  function workArea(): HTMLElement {
    return (homeShown && document.getElementById("home")) || content;
  }

  /** The keyboard areas in order: activity bar, sidebar (when expanded), tab bar, tab content (or
   *  Home), and the transfers of a file tab. */
  function areas(): HTMLElement[] {
    const rail = document.getElementById("activity-bar");
    const transfers = homeShown ? null : ([...content.querySelectorAll('section[aria-label="Transfers"]')].find(visible) ?? null);
    return [rail, sideBox.querySelector("aside"), tabBar, workArea(), transfers].filter(visible);
  }

  /** Focus into the active tab's active pane: its terminal, or the active list of a file tab. Under
   *  Home: its first control. */
  function focusContent() {
    const work = workArea();
    if (work !== content) return void focusables(work)[0]?.focus();
    const key = ws.activeTab?.activePane;
    const scope = (key && content.querySelector<HTMLElement>(`[data-session="${CSS.escape(key)}"]`)) || content;
    const target =
      [...scope.querySelectorAll("[data-tab-focus], .xterm-helper-textarea, canvas[data-captured], [data-pane].focused [role='listbox']")].find(
        visible,
      ) ??
      focusables(scope)[0];
    target?.focus();
  }

  function focusArea(area: HTMLElement) {
    if (area === content) return focusContent();
    // The tab bar's active tab, the activity bar's tab in the tab order; a sidebar view without
    // controls (no port forwards) takes the focus on its heading.
    const current = area.querySelector<HTMLElement>("[aria-current='page'], [role='tab'][tabindex='0']");
    (current ?? focusables(area)[0] ?? area.querySelector<HTMLElement>("[role='tabpanel']:not([hidden]) h2"))?.focus();
  }

  function moveArea(step: 1 | -1) {
    const list = areas();
    if (!list.length) return;
    const active = document.activeElement;
    // The last match wins: the transfers sit inside the tab content.
    let current = -1;
    list.forEach((a, i) => {
      if (a.contains(active)) current = i;
    });
    const next = current === -1 ? (step === 1 ? 0 : list.length - 1) : (current + step + list.length) % list.length;
    focusArea(list[next]);
  }

  /** After a tab close, focus that was in the old tab moves to the new one. */
  async function settleFocus() {
    await tick();
    const active = document.activeElement;
    if (!active || active === document.body || !visible(active)) focusContent();
  }

  /** A tab switch from the keyboard takes the focus into the new tab, wherever it was. */
  async function selectTab(index: number) {
    const tab = ws.tabs[index];
    if (!tab) return;
    closeHome();
    ws.activeKey = tab.key;
    await tick();
    focusContent();
  }

  /** A tab opened from the sidebar (Enter, its menu, search) or Home takes the focus. */
  async function openAndFocus(open: () => void) {
    const before = ws.activeKey;
    open();
    if (ws.activeKey === before) return;
    await tick();
    focusContent();
  }

  function runGlobal(action: GlobalAction): boolean {
    const tabs = ws.tabs;
    const index = tabs.findIndex((t) => t.key === ws.activeKey);
    switch (action.kind) {
      case "nextTab":
        if (tabs.length) void selectTab((index + 1) % tabs.length);
        return true;
      case "prevTab":
        if (tabs.length) void selectTab((index - 1 + tabs.length) % tabs.length);
        return true;
      case "tab":
        // No tab N: the key goes on to the terminal or the list.
        if (!tabs[action.index]) return false;
        void selectTab(action.index);
        return true;
      case "closePane":
        // Under Home the tab is not shown: the key does not close it unseen.
        if (homeShown) return false;
        closeActivePane();
        return true;
      case "splitPane":
        if (ws.activeKey) void splitPane(ws.activeKey, action.dir);
        return true;
      case "focusPane":
        void focusNeighbor(action.dir);
        return true;
      case "resizePane":
        resizeActivePane(action.dir);
        return true;
      case "zoomPane":
        if (ws.activeKey) void zoomPane(ws.activeKey);
        return true;
      case "nextArea":
        moveArea(1);
        return true;
      case "prevArea":
        moveArea(-1);
        return true;
      case "palette":
        paletteSplit = null;
        quickConnect = false;
        paletteOpen = true;
        return true;
      case "snippets":
        // Only in a terminal; elsewhere the key goes on.
        if (!activeTerminal || !document.activeElement?.closest(".xterm")) return false;
        picking = true;
        return true;
      case "help":
        showingShortcuts = true;
        return true;
      case "settings":
        settingsOpen = true;
        return true;
      case "toggleSidebar":
        void setCollapsed(!sidebar.collapsed);
        return true;
      case "zoomIn":
        zoomIn();
        return true;
      case "zoomOut":
        zoomOut();
        return true;
      case "zoomReset":
        zoomReset();
        return true;
    }
  }

  // App-wide shortcuts, also from a focused terminal: the capture listener runs before
  // xterm sees the key.
  function onGlobalKey(e: KeyboardEvent) {
    // No reload, anywhere: the editor would forget its open files. Not stopped, so the file list
    // (F5 = copy) and a terminal still get the key.
    if (isReloadKey(e)) e.preventDefault();
    // A remote desktop gets every key; Ctrl+Alt+Home gives the keyboard back.
    if (e.target instanceof HTMLCanvasElement && e.target.dataset.captured !== undefined) return;
    const action = globalKey(e, paneContext());
    if (!action) return;
    if (isZoom(action)) {
      // Always cancelled, also at 8 or 32 and while locked, so WebView2 never scales the whole UI.
      // The zoom works over an open dialog too (Settings shows its preview live), not while locked.
      e.preventDefault();
      if (!status?.unlocked) return;
      runGlobal(action);
      e.stopPropagation();
      return;
    }
    // Ctrl+K in the open palette goes back to its input.
    if (action.kind === "palette" && paletteOpen && status?.unlocked) {
      e.preventDefault();
      e.stopPropagation();
      document.getElementById("palette-input")?.focus();
      return;
    }
    // An open modal (Unlock included) keeps the keys; the app behind it is inert.
    if (!status?.unlocked || modalStack.size() > 0) {
      if (action.kind === "help") e.preventDefault();
      return;
    }
    if (!runGlobal(action)) return;
    e.preventDefault();
    e.stopPropagation();
  }

  // ---- Command palette ----

  const commands = buildCommands({
    openShell: openDefaultShell,
    newShell: () => newNode(null, "local_shell"),
    newHost: () => newNode(null, "ssh"),
    newGroup: () => newNode(null, "group"),
    sshKeys: () => (managingKeys = true),
    vaultSync: () => (syncOpen = true),
    syncNow: () => void sync.syncNow().catch((e) => (notice = errorMessage(e))),
    lock: () => void lock(),
    switchVault: () => (switchOpen = true),
    settings: () => (settingsOpen = true),
    checkUpdates: () =>
      void updater.check().then((info) => {
        if (!info && updater.error) notice = updater.error;
        else if (!info) notice = "Helix is up to date.";
      }),
    shortcuts: () => (showingShortcuts = true),
    toggleSidebar: () => void setCollapsed(!sidebar.collapsed),
    showHome: () => void openHome(),
    showView,
    pasteSnippet: () => {
      if (activeTerminal) picking = true;
    },
    closeTab: () => {
      if (!ws.activeKey) return;
      closeTab(ws.activeKey);
      void settleFocus();
    },
    splitPane: (dir) => {
      if (ws.activeKey) void splitPane(ws.activeKey, dir);
    },
    splitWith: (dir) => {
      if (ws.activeKey) splitWith(ws.activeKey, dir);
    },
    closePane: closeActivePane,
    zoomPane: () => {
      if (ws.activeKey) void zoomPane(ws.activeKey);
    },
    setTheme: (id) => void applyTheme(id),
    setMode: (mode) => void setMode(mode),
    zoomIn,
    zoomOut,
    zoomReset,
  });
  let commandCtx = $derived<CommandContext>({
    locked: !status?.unlocked,
    syncConfigured: sync.enabled,
    hasActiveTab: activeTab !== null,
    hasActiveTerminal: activeTerminal !== null,
    panes: activeTab ? leaves(activeTab.layout).length : 0,
    theme: theme.id,
  });
  // What the tree has loaded; the palette starts no discovery of its own.
  let paletteHostList = $derived(paletteOpen ? paletteHosts(nodes, (key) => live.get(key)) : []);

  /** A host row: what a double-click in the tree does, or the tree's Open files. */
  function openHost(target: HostTarget, files: boolean) {
    switch (target.type) {
      case "node":
        if (files) openFiles(target.node);
        else openNode(target.node);
        break;
      case "container":
        if (files) openContainerFiles(target.host, target.name, `${target.title} — Files`);
        else openContainer(target.host, target.name, target.title);
        break;
      case "distro":
        if (files) openWslFiles(target.distro, `${target.distro} — Files`);
        else openWsl(target.distro, target.distro);
        break;
      case "k8s":
        openK8s(target.tab, files ? "files" : "terminal");
        break;
    }
  }

  /** The palette closes first (the focus goes back to where it was), then the row runs.
   *  A new tab takes the focus; a dialog takes it by itself. */
  async function runPaletteItem(item: PaletteItem) {
    const splitting = paletteSplit;
    paletteOpen = false;
    paletteSplit = null;
    quickConnect = false;
    await tick();
    if (splitting) {
      if (item.run.type !== "host") return;
      const init = terminalInit(item.run.target);
      if (init) await splitPane(splitting.tabKey, splitting.dir, init);
      return;
    }
    const before = ws.activeKey;
    if (item.run.type === "command") await item.run.command.run(commandCtx);
    else openHost(item.run.target, item.run.files);
    if (ws.activeKey && ws.activeKey !== before && ws.tabs.length) {
      await tick();
      focusContent();
    }
  }

  onMount(() => {
    window.addEventListener("keydown", onGlobalKey, { capture: true });
    const activity = throttle(() => void api.userActivity().catch(() => {}), 10_000);
    const activityEvents = ["keydown", "pointerdown", "wheel"] as const;
    // Capture: xterm and the desktop canvas stop events from bubbling.
    for (const type of activityEvents) window.addEventListener(type, activity, { capture: true, passive: true });
    const onResize = () => (windowWidth = window.innerWidth);
    window.addEventListener("resize", onResize);
    const offLocked = onVaultLockedError(onLocked);
    refreshStatus();
    updater.checkOnStartup();
    const unlisten = listen("vault-locked", onLocked);
    // Port forwards run outside tabs and survive a reload of the webview: load and follow them.
    const unfollowForwards = forwards.follow().catch((e) => {
      notice = errorMessage(e);
      return () => {};
    });
    const unlistenClose = getCurrentWindow().onCloseRequested((e) => {
      const busy = sum(ws.sessions, "busy");
      const open = sum(ws.sessions, "editing");
      const unsent = unsentOf(ws.sessions);
      if (quitText(busy, open, runningCount(forwards.list()), runs.activeCount(), sync.running, unsent) === null) return;
      e.preventDefault();
      quitting = true;
    });
    // After a sync the tree and the snippets reload; open editors then show a banner.
    const unfollowSync = sync
      .follow(async () => {
        if (!status?.unlocked) return;
        await refreshNodes();
        await library.load();
      })
      .catch((e) => {
        notice = errorMessage(e);
        return () => {};
      });
    return () => {
      unfollowSync.then((f) => f());
      window.removeEventListener("keydown", onGlobalKey, { capture: true });
      for (const type of activityEvents) window.removeEventListener(type, activity, { capture: true });
      window.removeEventListener("resize", onResize);
      offLocked();
      unlisten.then((f) => f());
      unlistenClose.then((f) => f());
      unfollowForwards.then((f) => f());
    };
  });
</script>

<!-- The activity bar stays; a collapsed sidebar leaves the grid (display: none), so it loses its column. -->
<div
  class="layout"
  bind:this={layout}
  style:grid-template-columns={sidebar.collapsed ? `${SIDEBAR.rail}px 1fr` : `${SIDEBAR.rail}px ${sideWidth}px 1fr`}
>
  <ActivityBar
    view={sidebar.view}
    collapsed={sidebar.collapsed}
    home={homeShown}
    onHome={toggleHome}
    onSelect={selectView}
    onShortcuts={() => (showingShortcuts = true)}
    onSettings={() => (settingsOpen = true)}
    onLock={lock}
  />
  <div class="side" id="sidebar" class:collapsed={sidebar.collapsed} bind:this={sideBox}>
    <Sidebar
      {nodes}
      {openIds}
      activeId={activeSession && !activeSession.container ? activeSession.nodeId : null}
      {openLive}
      onOpen={(node) => openAndFocus(() => openNode(node))}
      onFiles={(node) => openAndFocus(() => openFiles(node))}
      onEdit={editNode}
      onNew={newNode}
      onDelete={(node) => (deleting = node)}
      onPin={(node, pinned) => void setPinned(node, pinned)}
      onNotice={(text) => (notice = text)}
      onOpenContainer={openContainer}
      onOpenContainerFiles={openContainerFiles}
      onOpenWsl={openWsl}
      onOpenWslFiles={openWslFiles}
      onAddWsl={addWsl}
      onOpenK8s={openK8s}
      onAddK8s={addK8s}
      locked={!status?.unlocked}
      onImport={() => (importOpen = true)}
      onKeys={() => (managingKeys = true)}
      onSync={() => (syncOpen = true)}
      view={sidebar.view}
      canPaste={activeTerminal !== null}
      onSnippetPaste={pasteSnippet}
      onSnippetRun={(snippet) => (runDialog = { snippetId: snippet.id, preselectId: null })}
      onRunSnippet={(rowId) => (runDialog = { snippetId: null, preselectId: rowId })}
    />
    <!-- A focusable separator is a widget in WAI-ARIA (the window splitter pattern); Svelte counts it as static. -->
    <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
    <div
      class="grip"
      role="separator"
      aria-orientation="vertical"
      aria-label="Resize sidebar"
      aria-valuenow={sideWidth}
      aria-valuemin={SIDEBAR.min}
      aria-valuemax={sidebarMax(windowWidth)}
      tabindex="0"
      onkeydown={onGripKey}
      onpointerdown={onGripDown}
      ondblclick={() => setSidebarWidth(SIDEBAR.default, windowWidth)}
    ></div>
  </div>
  <div class="workspace">
    <nav class="tabs" aria-label="Open tabs" bind:this={tabBar}>
      {#each ws.tabs as tab, i (tab.key)}
        {@const view = ws.session(tab.activePane)?.view}
        {@const title = ws.title(tab, false)}
        {@const current = currentTab(ws.activeKey, homeShown)}
        <div class="tab" class:active={tab.key === current}>
          <!-- A middle click closes the tab; its mousedown would start auto-scrolling. -->
          <button
            class="title"
            title={ws.tooltip(tab)}
            aria-current={tab.key === current ? "page" : undefined}
            aria-keyshortcuts={i < 9 ? `Control+${i + 1}` : undefined}
            onclick={() => {
              closeHome();
              ws.activeKey = tab.key;
            }}
            onmousedown={(e) => e.button === 1 && e.preventDefault()}
            onauxclick={(e) => {
              if (e.button !== 1) return;
              e.preventDefault();
              closeTab(tab.key);
              void settleFocus();
            }}
            oncontextmenu={(e) => openTabMenu(e, tab)}
          >
            <Icon name={view === "files" ? "folder" : view === "desktop" ? "computer" : view === "runner" ? "list" : "terminal"} />
            {#if ws.isZoomed(tab)}<span class="zoom" role="img" aria-label="zoomed">⤢</span>{/if}
            <span class="label" data-index={i + 1}>{title}</span>
            {#if ws.sessionsOf(tab).some((s) => s.asking)}<span class="ask" role="img" aria-label="waiting for your answer"></span>{/if}
          </button>
          <button class="close" title="Close" aria-label="Close {title}" onclick={() => closeTab(tab.key)}>
            <Icon name="close" />
          </button>
        </div>
      {/each}
      <button class="new-tab" title="New local shell" aria-label="New local shell" onclick={openDefaultShell}>
        <Icon name="plus" />
      </button>
    </nav>
    {#if problems.length}
      <div class="notice warning" role="alert">
        <span>{problems.length} vault item(s) could not be read and were skipped: {problems.join(", ")}</span>
        <button onclick={() => (problems = [])}>Dismiss</button>
      </div>
    {/if}
    {#if sync.unreadable.length && status?.unlocked}
      <div class="notice warning" role="alert">
        <span>{sync.unreadable.length} vault item(s) could not be read during sync and were skipped: {sync.unreadable.join(", ")}</span>
        <button type="button" onclick={() => sync.dismissUnreadable()}>Dismiss</button>
      </div>
    {/if}
    {#if sync.passwordChanged && status?.unlocked}
      <div class="notice banner" role="alert">
        <span>{PASSWORD_CHANGED_TEXT}</span>
        <button type="button" onclick={() => sync.dismissPassword()}>Dismiss</button>
      </div>
    {/if}
    {#if notice}<div class="notice" role="alert">{notice}</div>{/if}
    <!-- Every session in one keyed list, placed on its pane's rect: a split, close or zoom
         only moves rects, so no terminal remounts. -->
    <div class="stage">
      <!-- Behind Home the tabs stay mounted and sized, but out of sight and out of reach. -->
      <main
        class="terminals"
        class:behind={homeShown}
        inert={homeShown}
        bind:this={content}
        bind:clientWidth={areaW}
        bind:clientHeight={areaH}
      >
        {#each ws.sessions as s (s.key)}
          <!-- One const per field: a layout change makes a new placement, and an unchanged
               boolean must not re-run the views' focus effects (the focus would jump). -->
          {@const place = ws.place(s.key)}
          {@const shown = place.shown}
          {@const seen = place.seen}
          {@const focused = place.focused}
          {@const marked = place.marked}
          {@const rect = place.rect}
          <div
            class="slot"
            data-session={s.key}
            class:hidden={!shown}
            class:veiled={shown && !seen}
            class:current={marked}
            style:left="{rect.x}%"
            style:top="{rect.y}%"
            style:width="{rect.w}%"
            style:height="{rect.h}%"
          >
            {#if s.view === "files" && (s.container || s.wsl || s.k8s || s.nodeId)}
              <FileBrowser
                nodeId={s.nodeId}
                container={s.container}
                wsl={s.wsl}
                k8s={s.k8s?.target}
                connectingLabel={s.connecting ?? s.container?.name ?? s.title}
                active={shown}
                locked={!status?.unlocked}
                bind:busy={s.busy}
                bind:editing={s.editing}
                bind:unsent={s.unsent}
                bind:asking={s.asking}
              />
            {:else if s.view === "runner"}
              <RunnerView runKey={s.key} active={shown} locked={!status?.unlocked} />
            {:else if s.view === "desktop" && s.nodeId}
              {@const node = nodes.find((n) => n.id === s.nodeId)}
              <RdpView
                nodeId={s.nodeId}
                name={s.title}
                connectingLabel={s.connecting ?? s.title}
                hasSavedPassword={node?.kind.type === "rdp" && node.kind.password !== null}
                active={shown}
                locked={!status?.unlocked}
                onRestart={() => restartSession(s.key)}
                onStatus={(text) => (s.status = text)}
                onLeave={() => focusArea(tabBar)}
                onSaved={(failure) =>
                  failure
                    ? (notice = `Could not save the password: ${failure}`)
                    : refreshNodes().catch((e) => (notice = errorMessage(e)))}
              />
            {:else}
              <Terminal
                bind:this={terminals[s.key]}
                target={s.container
                  ? { kind: "container", ...s.container }
                  : s.wsl
                    ? { kind: "wsl", distro: s.wsl.distro }
                    : s.k8s
                      ? { kind: "k8s", target: s.k8s.target }
                      : { kind: "node", nodeId: s.nodeId }}
                connectingLabel={s.connecting}
                active={seen}
                {focused}
                locked={!status?.unlocked}
                onRestart={() => restartSession(s.key)}
                onClose={() => closeSession(s.key)}
                onFocus={() => ws.focusPane(s.key)}
                onSplit={(dir, pick) => {
                  const tab = ws.tabOf(s.key);
                  if (!tab) return;
                  if (pick) splitWith(tab.key, dir);
                  else void splitPane(tab.key, dir);
                }}
                onClosePane={closeActivePane}
                onNotice={(text) => (notice = text)}
              />
            {/if}
          </div>
        {/each}
        {#if activeTab}
          {#each paneLines as line (line.path.join("") || "root")}
            {@const bounds = ratioBounds(activeTab.layout, line.path, area)}
            <PaneDivider
              dir={line.dir}
              ratio={line.ratio}
              rect={line.rect}
              min={bounds?.min ?? 0}
              max={bounds?.max ?? 1}
              onRatio={(r) => setPaneRatio(line.path, r)}
              onEqualize={() => equalizePanes(line.path)}
            />
          {/each}
        {/if}
      </main>
      {#if homeShown}
        <HomeView
          {nodes}
          recent={recentIds}
          onQuickConnect={() => {
            quickConnect = true;
            paletteOpen = true;
          }}
          onOpenShell={() => openAndFocus(openDefaultShell)}
          onOpen={(node) => openAndFocus(() => openNode(node))}
          onFiles={(node) => openAndFocus(() => openFiles(node))}
          onPin={setPinned}
          onEscape={() => void leaveHome()}
        />
      {/if}
    </div>
  </div>
  {#if closingTab && closeText && status?.unlocked}
    <ConfirmDialog
      title="Close {ws.title(closingTab, false)}?"
      message={closeText.message}
      confirmLabel={closeText.confirm}
      cancelLabel="Keep tab"
      onConfirm={() => closingTab && closeTab(closingTab.key, true)}
      onCancel={() => (closing = null)}
    />
  {/if}
  {#if deleting && status?.unlocked}
    <ConfirmDialog
      title="Delete {deleting.name}?"
      message={deleting.kind.type === "port_forward"
        ? "The port forward stops and the entry is removed from the vault."
        : "The entry is removed from the vault."}
      confirmLabel="Delete"
      cancelLabel="Cancel"
      onConfirm={() => deleting && deleteFromMenu(deleting)}
      onCancel={() => (deleting = null)}
    />
  {/if}
  {#if quitQuestion}
    <ConfirmDialog
      title="Quit Helix?"
      message={quitQuestion.message}
      confirmLabel={quitQuestion.confirm}
      cancelLabel="Cancel"
      onConfirm={() => void getCurrentWindow().destroy()}
      onCancel={() => (quitting = false)}
    />
  {/if}
  <footer class="status">
    <span class="state" role="status" class:on={status?.unlocked}>{status?.unlocked ? "Vault unlocked" : "Vault locked"}</span>
    {#if vaultName}
      <button type="button" class="vault" title="Switch vault" disabled={!status?.unlocked} onclick={() => (switchOpen = true)}>
        {vaultName}
      </button>
    {/if}
    <span>{ws.tabs.length} {ws.tabs.length === 1 ? "tab" : "tabs"}</span>
    <span class="grow"></span>
    {#if zoomText}<span>{zoomText}</span>{/if}
    {#if activeKind}<span>{activeKind}</span>{/if}
    {#if updater.available}
      <button type="button" class="update-btn" onclick={() => updater.openDialog()}>
        Update v{updater.available.version}
      </button>
    {/if}
    <SyncButton onOpen={() => showView("sync")} />
    <ForwardsButton onOpen={() => showView("forwards")} />
  </footer>
</div>

{#if tabMenu && status?.unlocked}
  <ContextMenu x={tabMenu.x} y={tabMenu.y} label="Tab actions" items={tabMenu.items} onClose={closeTabMenu} />
{/if}

<!-- One question for a forward's host key, whether it was started in the tree or elsewhere. -->
{#if forwardStart.ask && status?.unlocked}
  <HostKeyPrompt
    kind={forwardStart.ask.kind}
    details={forwardStart.ask.details}
    busy={forwardStart.busy}
    error={forwardStart.error}
    onTrust={() => forwardStart.resolve(async (h, p, k) => void (await api.knownHostTrust(h, p, k)))}
    onForget={() => forwardStart.resolve(async (h, p) => void (await api.knownHostForget(h, p)))}
    onCancel={() => forwardStart.cancel()}
  />
{/if}

{#if managingKeys}
  <KeyManager onClose={() => (managingKeys = false)} />
{/if}

{#if importOpen}
  <ImportDialog
    {nodes}
    onImported={(res) => {
      importOpen = false;
      void refreshNodes();
      const parts = [`Imported ${res.importedHosts} ${res.importedHosts === 1 ? "host" : "hosts"}`];
      if (res.createdGroups > 0) parts.push(`${res.createdGroups} ${res.createdGroups === 1 ? "group" : "groups"}`);
      if (res.skipped.length > 0) parts.push(`${res.skipped.length} skipped`);
      notice = parts.join(" · ");
    }}
    onClose={() => (importOpen = false)}
  />
{/if}

{#if syncOpen && status?.unlocked}
  <SyncDialog {nodes} onClose={() => (syncOpen = false)} />
{/if}

{#if showingShortcuts}
  <ShortcutsDialog onClose={() => (showingShortcuts = false)} />
{/if}

{#if settingsOpen && status?.unlocked}
  <SettingsDialog {vaultName} onRename={renameVault} onClose={() => (settingsOpen = false)} />
{/if}

{#if updater.dialogOpen && updater.available}
  <UpdateDialog warning={updateWarning?.message ?? null} onClose={() => updater.closeDialog()} />
{/if}

{#if switchOpen && status?.unlocked}
  <SwitchVaultDialog
    vaults={status.vaults}
    active={status.active}
    onPick={(id) => void switchVault(id)}
    onCancel={() => (switchOpen = false)}
  />
{/if}

{#if paletteOpen && status?.unlocked}
  <CommandPalette
    {commands}
    ctx={commandCtx}
    hosts={paletteHostList}
    mode={paletteSplit ? "split" : quickConnect ? "hosts" : "all"}
    onRun={runPaletteItem}
    onClose={() => {
      paletteOpen = false;
      paletteSplit = null;
      quickConnect = false;
    }}
  />
{/if}

{#if picking && status?.unlocked}
  <SnippetPicker
    onPick={(snippet, enter) => {
      picking = false;
      pasteSnippet(snippet, enter);
    }}
    onClose={() => (picking = false)}
  />
{/if}

{#if runDialog && status?.unlocked}
  <RunDialog
    {nodes}
    snippetId={runDialog.snippetId}
    preselectId={runDialog.preselectId}
    onStarted={runStarted}
    onCancel={() => (runDialog = null)}
  />
{/if}

{#if asking && status?.unlocked}
  <VariablesDialog
    title="{asking.enter ? 'Run' : 'Paste'} {asking.snippet.name}"
    vars={asking.vars}
    initial={initialValues(asking.vars, lastValues.get(asking.snippet.id))}
    confirmLabel={asking.enter ? "Run in terminal" : "Paste"}
    onSubmit={submitVariables}
    onCancel={() => (asking = null)}
  />
{/if}

{#if editing}
  {#key `${editing.node.id}:${editorGen}`}
    <NodeEditor
      node={editing.node}
      isNew={editing.isNew}
      {nodes}
      error={editorError}
      onSave={saveNode}
      onDelete={deleteNode}
      onCancel={() => (editing = null)}
      onReload={reloadEditor}
    />
  {/key}
{/if}

{#if status && !status.unlocked}
  <Unlock
    {status}
    sessions={ws.tabs.length}
    {switchError}
    {confirmLeave}
    onSwitch={(id) => void switchVault(id)}
    onUnlocked={refreshStatus}
    onAdded={vaultAdded}
    onRefresh={refreshStatus}
  />
{/if}

<!-- After Unlock, so it opens on top of it. -->
{#if leaving}
  <ConfirmDialog
    title="Switch vault?"
    message={leaving.message}
    confirmLabel={leaving.confirm}
    cancelLabel="Cancel"
    onConfirm={() => answerLeave(true)}
    onCancel={() => answerLeave(false)}
  />
{/if}

<style>
  .layout {
    display: grid;
    /* The columns are set inline: the activity bar, the sidebar's width unless collapsed, the rest. */
    grid-template-columns: 48px 260px 1fr;
    grid-template-rows: 1fr auto;
    height: 100%;
  }
  .side {
    position: relative;
    min-width: 0;
    min-height: 0;
  }
  .side.collapsed {
    display: none;
  }
  /* The resize edge: 4 px over the sidebar's border, a line on hover and focus. */
  .grip {
    position: absolute;
    top: 0;
    bottom: 0;
    right: -2px;
    z-index: 5;
    width: 4px;
    cursor: col-resize;
    touch-action: none;
    transition: background-color 120ms ease-out;
  }
  .grip:hover,
  .grip:focus-visible {
    background: var(--accent);
  }
  .grip:focus-visible {
    outline: none;
  }
  .workspace {
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .stage {
    position: relative;
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .terminals {
    position: relative;
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
    overflow: hidden;
    background: var(--term-bg);
    border-top-left-radius: var(--panel-radius);
  }
  .terminals.behind {
    visibility: hidden;
  }
  /* A pane: absolute on its rect in the content area. */
  .slot {
    position: absolute;
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
  }
  .slot.hidden {
    display: none;
  }
  /* Behind a zoomed pane: mounted and sized as before, but not shown and not focusable. */
  .slot.veiled {
    visibility: hidden;
  }
  /* The active pane, while more than one is in view. */
  .slot.current::after {
    content: "";
    position: absolute;
    inset: 0;
    z-index: 2;
    border: 1px solid var(--accent);
    pointer-events: none;
  }
  .tab .zoom {
    margin-right: -4px;
    color: var(--accent);
  }
  .tab .ask {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--danger);
  }
  .notice {
    margin: 12px;
    color: var(--text-dim);
  }
  .notice.warning {
    display: flex;
    align-items: center;
    gap: 12px;
    color: var(--danger);
  }
  .notice.warning span {
    flex: 1;
    overflow-wrap: anywhere;
  }
  .notice.banner {
    display: flex;
    align-items: center;
    gap: 12px;
    color: var(--text);
  }
  .notice.banner span {
    flex: 1;
  }
  .tabs {
    display: flex;
    align-items: flex-end;
    gap: 4px;
    min-height: 2.857rem;
    padding: 6px 10px 0;
    background: var(--bg-chrome);
    border-bottom: 1px solid var(--edge);
    overflow-x: auto;
    scrollbar-width: none;
  }
  .tab {
    position: relative;
    display: flex;
    align-items: center;
    flex: none;
    height: 2.286rem;
    border-radius: 8px 8px 0 0;
    color: var(--text-dim);
  }
  .tab:hover {
    background: var(--bg-hover);
  }
  .tab.active {
    color: var(--text);
    background: var(--term-bg);
  }
  /* The accent mark on top of the active tab (Mica family, Obsidian, Graphite). */
  .tab.active::before {
    content: "";
    position: absolute;
    left: 10px;
    right: 10px;
    top: 0;
    height: 2px;
    border-radius: 2px;
    background: var(--tab-mark);
  }
  .tab button {
    display: flex;
    align-items: center;
    border: none;
    background: none;
    color: inherit;
  }
  .tab .title {
    gap: 8px;
    padding: 0 6px 0 12px;
    height: 100%;
  }
  .tab.active .title :global(.ic) {
    color: var(--accent);
  }
  /* 24x24 target; at rest the dim text colour, which keeps at least 3:1. */
  .tab .close {
    justify-content: center;
    width: 24px;
    height: 24px;
    padding: 0;
    margin-right: 4px;
    border-radius: var(--radius);
    color: var(--text-dim);
  }
  .tab.active .close,
  .tab .close:hover {
    color: var(--text);
  }
  .tab .close:hover {
    background: var(--bg-hover);
  }
  .tab .close :global(.ic) {
    width: 12px;
    height: 12px;
  }
  .new-tab {
    align-self: center;
    display: grid;
    place-items: center;
    width: 28px;
    height: 28px;
    margin-bottom: 4px;
    padding: 0;
    border: none;
    background: none;
    color: var(--text-dim);
  }
  .status {
    grid-column: 1 / -1;
    display: flex;
    align-items: center;
    gap: 16px;
    height: 1.714rem;
    padding: 0 12px;
    font: 12px var(--font-mono);
    color: var(--text-dim);
    background: var(--bg-chrome);
    border-top: 1px solid var(--edge);
  }
  .status .grow {
    flex: 1;
  }
  .status .vault {
    max-width: 24ch;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    padding: 0 4px;
    border: none;
    background: none;
    color: inherit;
    font: inherit;
  }
  .status .vault:hover:enabled {
    color: var(--text);
    background: var(--bg-hover);
  }
  .state::before {
    content: "";
    display: inline-block;
    width: 6px;
    height: 6px;
    margin-right: 6px;
    border-radius: 50%;
    background: var(--text-dim);
    vertical-align: 1px;
  }
  .state.on::before {
    background: var(--accent);
  }

  /* Mica family and Obsidian: a tighter tab bar. */
  :global(:root[data-theme="mica"]) .tabs,
  :global(:root[data-theme="obsidian"]) .tabs {
    gap: 2px;
    min-height: 2.571rem;
  }
  :global(:root[data-theme="mica"]) .tab,
  :global(:root[data-theme="obsidian"]) .tab {
    height: 2rem;
  }
  :global(:root[data-theme="mica"]) .tab .title,
  :global(:root[data-theme="obsidian"]) .tab .title {
    padding-left: 10px;
  }
  /* Without this the "+" button, not min-height, sets the bar height. */
  :global(:root[data-theme="mica"]) .new-tab,
  :global(:root[data-theme="obsidian"]) .new-tab {
    width: 24px;
    height: 24px;
  }

  /* Graphite: square tabs with the accent on top. */
  :global(:root[data-theme="graphite"]) .tab {
    border-radius: 0;
  }
  :global(:root[data-theme="graphite"]) .tab.active::before {
    left: 0;
    right: 0;
    top: 0;
    bottom: auto;
    border-radius: 0;
  }
  :global(:root[data-theme="graphite"]) .tab .title :global(.ic) {
    display: none;
  }

  /* Phosphor: tmux-style [n:name] tabs, no icons. */
  :global(:root[data-theme="phosphor"]) .tab,
  :global(:root[data-theme="phosphor"]) .tab.active {
    background: none;
    border-radius: 0;
    text-transform: lowercase;
  }
  :global(:root[data-theme="phosphor"]) .tab.active {
    color: var(--accent);
    text-shadow: 0 0 8px rgba(61, 255, 143, 0.45);
  }
  :global(:root[data-theme="phosphor"]) .tab.active::before,
  :global(:root[data-theme="phosphor"]) .tab .title :global(.ic) {
    display: none;
  }
  :global(:root[data-theme="phosphor"]) .tab .label::before {
    content: "[" attr(data-index) ":";
  }
  :global(:root[data-theme="phosphor"]) .tab .label::after {
    content: "]";
  }
  .update-btn {
    padding: 0 6px;
    border: none;
    background: none;
    font: inherit;
    color: var(--accent);
    cursor: pointer;
  }
  .update-btn:hover {
    background: var(--bg-hover);
  }
</style>
