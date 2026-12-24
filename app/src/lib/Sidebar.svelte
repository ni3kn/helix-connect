<script lang="ts">
  import { tick } from "svelte";
  import ContextMenu, { menuItem, type MenuItem } from "./ContextMenu.svelte";
  import Icon, { type IconName } from "./Icon.svelte";
  import { createAnnouncer } from "./transferAnnouncement";
  import { api } from "./api";
  import { errorMessage, pendingHostKey } from "./errors";
  import { forwardStart } from "./forwardStart.svelte";
  import {
    badge,
    directionName,
    endpointsText,
    forwards,
    rowLabel as forwardRowLabel,
    shownName,
    statusTone,
    toggleAction,
  } from "./forwards.svelte";
  import HostKeyPrompt from "./HostKeyPrompt.svelte";
  import ForwardsView from "./ForwardsView.svelte";
  import SnippetList from "./SnippetList.svelte";
  import SyncView from "./SyncView.svelte";
  import { isRunnable } from "./snippets";
  import { canPin, isPinned } from "./home";
  import { containerLabel, distroLabel, hostRefFor, live } from "./live.svelte";
  import {
    buildTree,
    containerTitle,
    executingNode,
    k8sContextRows,
    k8sEntryKey,
    k8sNamespaceRows,
    k8sNewEntry,
    k8sPlace,
    k8sPodRows,
    kindLabel,
    kindTone,
    parseK8sKey,
    type K8sRow,
    type K8sTabInfo,
    type TreeItem,
  } from "./tree";
  import { isTreeKey, treeKey, type TreeKeyItem } from "./treeKeys";
  import { VIEW_NAMES, type SidebarView } from "./sidebarLayout.svelte";
  import type { ApiError, Container, Distro, HostRef, Node, NodeId, Snippet } from "./types";

  interface Props {
    nodes: Node[];
    /** Nodes with at least one open tab. */
    openIds: Set<NodeId>;
    /** Node shown in the active tab. */
    activeId: NodeId | null;
    onOpen: (node: Node) => void;
    onFiles: (node: Node) => void;
    onEdit: (node: Node) => void;
    onNew: (parent: NodeId | null, type: "group" | "local_shell" | "ssh" | "docker_host" | "port_forward") => void;
    /** Delete from the context menu (port forwards). */
    onDelete: (node: Node) => void;
    /** "Pin to Home" and "Unpin from Home" on a host. */
    onPin: (node: Node, pinned: boolean) => void;
    /** A message for the message line (a port forward that failed to start); null clears it. */
    onNotice: (text: string | null) => void;
    /** A running container was opened; `title` is the tab title. */
    onOpenContainer: (host: HostRef, name: string, title: string) => void;
    onOpenContainerFiles: (host: HostRef, name: string, title: string) => void;
    /** A live WSL distribution was opened; `title` is the tab title. */
    onOpenWsl: (distro: string, title: string) => void;
    onOpenWslFiles: (distro: string, title: string) => void;
    /** "Add to hosts" on a live distribution. */
    onAddWsl: (distro: string) => void;
    /** A running container in a pod was opened: a terminal or its files. */
    onOpenK8s: (info: K8sTabInfo, view: "terminal" | "files") => void;
    /** "Add to hosts" on a Kubernetes context or namespace: the new entry to edit. */
    onAddK8s: (node: Node) => void;
    /** Ids (`live:<key>:<name>`) of containers and distributions with an open tab. */
    openLive?: Set<string>;
    /** The vault is locked: live lists stay cleared and are not loaded. */
    locked?: boolean;
    onImport: () => void;
    onKeys: () => void;
    /** Opens the vault sync dialog (from the Sync view). */
    onSync: () => void;
    /** The view the activity bar chose. */
    view: SidebarView;
    /** A terminal tab is active, so snippets can be pasted into it. */
    canPaste?: boolean;
    /** Paste a snippet into the active terminal; `enter`: Run in terminal. */
    onSnippetPaste: (snippet: Snippet, enter: boolean) => void;
    /** Run… on a snippet: the run dialog. */
    onSnippetRun: (snippet: Snippet) => void;
    /** "Run snippet…" on an entry, a group or a live row: the run dialog with it selected. */
    onRunSnippet: (rowId: string) => void;
  }
  let {
    nodes,
    openIds,
    activeId,
    onOpen,
    onFiles,
    onEdit,
    onNew,
    onDelete,
    onPin,
    onNotice,
    onOpenContainer,
    onOpenContainerFiles,
    onOpenWsl,
    onOpenWslFiles,
    onAddWsl,
    onOpenK8s,
    onAddK8s,
    openLive = new Set<string>(),
    locked = false,
    onImport,
    onKeys,
    onSync,
    view,
    canPaste = false,
    onSnippetPaste,
    onSnippetRun,
    onRunSnippet,
  }: Props = $props();

  /** A label cut off with an ellipsis shows in full on hover; one that fits gets no tooltip. */
  function fullTitle(el: HTMLElement) {
    const update = () => {
      if (el.scrollWidth > el.clientWidth) el.title = el.textContent?.trim() ?? "";
      else el.removeAttribute("title");
    };
    el.addEventListener("mouseenter", update);
    return { destroy: () => el.removeEventListener("mouseenter", update) };
  }

  let forwardsHeading = $state<HTMLElement>();
  let filter = $state("");
  let collapsed = $state<Record<NodeId, boolean>>({});
  // Live rows (This computer, Docker lists) are not in the vault; they start shut and load on expand.
  const SHUT_BY_DEFAULT = new Set(["live:local", "live:local:docker", "live:local:wsl", "live:local:k8s"]);
  let dockerNodeIds = $derived(new Set(nodes.filter((n) => n.kind.type === "docker_host").map((n) => n.id)));
  /** Saved Kubernetes entries, and the live key of what shows under them. */
  let k8sEntryKeys = $derived(
    new Map(
      nodes.flatMap((n) =>
        n.kind.type === "k8s_context" ? [[n.id, k8sEntryKey(n.id, n.kind.context, n.kind.namespace)] as const] : [],
      ),
    ),
  );

  /** Kubernetes rows (contexts, namespaces, pods) start shut, like the lists they show. */
  function isK8sRowId(id: string): boolean {
    return id.startsWith("live:local:k8s:") || id.startsWith("live:k8s:");
  }

  function isOpen(id: string): boolean {
    const c = collapsed[id];
    return c === undefined
      ? !(SHUT_BY_DEFAULT.has(id) || dockerNodeIds.has(id) || k8sEntryKeys.has(id) || isK8sRowId(id))
      : !c;
  }

  /** The live key under a saved node: a Docker entry's containers, a Kubernetes entry's namespaces or pods. */
  function nodeLiveKey(node: Node): string | null {
    if (node.kind.type === "docker_host") return node.id;
    return k8sEntryKeys.get(node.id) ?? null;
  }

  /** The live store key behind a row id, if the row has live children. */
  function liveKeyOf(id: string): string | null {
    if (id === "live:local") return "local";
    if (id === "live:local:docker") return "local:docker";
    if (id === "live:local:wsl") return "local:wsl";
    if (id === "live:local:k8s") return "local:k8s";
    if (dockerNodeIds.has(id)) return id;
    return k8sEntryKeys.get(id) ?? flatInfo.childKeys.get(id) ?? null;
  }

  // A Docker list that failed on an unknown or changed host key asks the user, then reloads.
  // Cancelling remembers that error, so the prompt does not come back until the next load fails.
  let dismissedKeyErrors = $state.raw<ApiError[]>([]);
  let hostKeyBusy = $state(false);
  let hostKeyError = $state<string | null>(null);
  let hostKeyAsk = $derived.by(() => {
    if (locked) return null;
    // Docker entries, and the lists under Kubernetes entries: both may run over SSH.
    const k8sKeys = flatInfo.shown.filter((k) => {
      const p = parseK8sKey(k);
      return p !== null && p.scopeKey !== "local";
    });
    const lists = [...dockerNodeIds, ...k8sKeys].map((key) => {
      const st = live.get(key);
      return { key, error: st.status === "error" ? st.error : null };
    });
    return pendingHostKey(lists, dismissedKeyErrors);
  });

  async function resolveHostKey(act: (host: string, port: number, key: string) => Promise<void>) {
    const ask = hostKeyAsk;
    if (!ask) return;
    const { host, port, key } = ask.details;
    hostKeyBusy = true;
    hostKeyError = null;
    try {
      await act(host, port, key.public_key);
    } catch (e) {
      hostKeyError = errorMessage(e);
      hostKeyBusy = false;
      return;
    }
    hostKeyBusy = false;
    void live.load(ask.key);
  }

  function cancelHostKey() {
    if (hostKeyAsk) dismissedKeyErrors = [...dismissedKeyErrors, hostKeyAsk.error];
    hostKeyError = null;
  }

  /** Enter, double-click, the hover button and the menu: start a stopped or failed forward, stop the rest. */
  function toggleForward(node: Node) {
    void forwardStart.toggle(node.id, onNotice);
  }

  /** What Enter and a double-click do on an entry: a forward starts or stops, the rest opens. */
  function activate(node: Node) {
    if (node.kind.type === "port_forward") toggleForward(node);
    else onOpen(node);
  }

  /** The SSH host a forward runs through, by name. */
  function forwardVia(node: Node): string {
    return executingNode(nodes, node.parent)?.name ?? "?";
  }

  // Errors from live loads are announced once, like the transfer panel does.
  let announcement = $state("");
  const announce = createAnnouncer((text) => (announcement = text));
  const announced = new Map<string, string>();
  let menu = $state<{ x: number; y: number; items: (MenuItem | "separator")[]; opener: HTMLElement } | null>(null);

  // Also opened from the keyboard (Shift+F10, Menu): the browser fires contextmenu on the focused row.
  function openMenu(e: MouseEvent, node: Node) {
    e.preventDefault();
    const row = e.currentTarget as HTMLElement;
    focusId = node.id;
    let items: (MenuItem | "separator")[];
    const liveKey = nodeLiveKey(node);
    if (liveKey) {
      items = [menuItem("Refresh", () => live.load(liveKey)), "separator", menuItem("Edit", () => onEdit(node))];
    } else if (node.kind.type === "port_forward") {
      const start = toggleAction(forwards.get(node.id)) === "start";
      items = [
        menuItem(start ? "Start" : "Stop", () => toggleForward(node), { shortcut: "Enter" }),
        "separator",
        menuItem("Edit", () => onEdit(node)),
        // The tree has no Delete key (that one is the file list's).
        menuItem("Delete", () => onDelete(node), { shortcut: undefined }),
      ];
    } else if (node.kind.type === "group") {
      items = [
        collapsed[node.id]
          ? menuItem("Expand", () => toggle(node.id), { shortcut: "Right" })
          : menuItem("Collapse", () => toggle(node.id), { shortcut: "Left" }),
        menuItem("New shell in group", () => onNew(node.id, "local_shell")),
        menuItem("Run snippet…", () => onRunSnippet(node.id)),
        "separator",
        menuItem("Edit", () => onEdit(node)),
      ];
    } else {
      items = [menuItem(node.kind.type === "rdp" ? "Connect" : "Open terminal", () => onOpen(node))];
      if (node.kind.type === "ssh" || node.kind.type === "wsl") items.push(menuItem("Open files", () => onFiles(node)));
      if (node.kind.type === "ssh" && !nodes.some((n) => n.parent === node.id && n.kind.type === "docker_host")) {
        items.push(menuItem("Add Docker", () => onNew(node.id, "docker_host")));
      }
      if (node.kind.type === "ssh") items.push(menuItem("Add port forward", () => onNew(node.id, "port_forward")));
      if (isRunnable(node)) items.push(menuItem("Run snippet…", () => onRunSnippet(node.id)));
      if (canPin(node)) {
        const pinned = isPinned(node);
        items.push(menuItem(pinned ? "Unpin from Home" : "Pin to Home", () => onPin(node, !pinned)));
      }
      items.push("separator", menuItem("Edit", () => onEdit(node)));
    }
    showMenu(e, row, items);
  }

  function emptyMenu(e: MouseEvent) {
    // A row's own handler has already taken the event.
    if (e.defaultPrevented) return;
    e.preventDefault();
    showMenu(e, tree, [
      menuItem("New host", () => onNew(null, "ssh")),
      menuItem("New local shell", () => onNew(null, "local_shell")),
      menuItem("New group", () => onNew(null, "group")),
    ]);
  }

  function showMenu(e: MouseEvent, row: HTMLElement, items: (MenuItem | "separator")[]) {
    // A keyboard-opened menu may come without a pointer position: put it under the row then.
    const r = row.getBoundingClientRect();
    const keyboard = e.clientX === 0 && e.clientY === 0;
    menu = { x: keyboard ? r.left + 16 : e.clientX, y: keyboard ? r.bottom : e.clientY, items, opener: row };
  }

  function liveMenu(e: MouseEvent, id: string, row: LiveRow | "computer") {
    e.preventDefault();
    focusId = id;
    let items: (MenuItem | "separator")[] = [];
    if (row === "computer") {
      items = [
        menuItem("Refresh", () => {
          live.forget("local:docker");
          live.forget("local:wsl");
          live.forget("local:k8s");
          live.forgetK8s("local");
          live.load("local");
        }),
      ];
    } else if (row.kind === "docker" || row.kind === "wsl" || row.kind === "k8s") {
      items = [menuItem("Refresh", () => live.load(row.key))];
    } else if (row.kind === "container" && row.container?.state === "running") {
      const c = row.container;
      items = [
        menuItem("Open terminal", () => openContainer(row.key, c)),
        menuItem("Open files", () => openContainerFiles(row.key, c)),
        menuItem("Run snippet…", () => onRunSnippet(id)),
      ];
    } else if (row.kind === "distro" && row.distro) {
      const d = row.distro;
      items = [
        menuItem("Open terminal", () => openWsl(d)),
        menuItem("Open files", () => openWslFiles(d)),
        "separator",
        menuItem("Add to hosts", () => onAddWsl(d.name)),
      ];
    } else if (row.k8s && row.kind !== "k8s_hint") {
      const r = row.k8s;
      const tab = r.tab;
      const add = r.add;
      if (tab) {
        items.push(menuItem("Open terminal", () => onOpenK8s(tab, "terminal")), menuItem("Open files", () => onOpenK8s(tab, "files")));
      }
      // A pod runs a snippet in its default container (the run dialog says when that one doesn't run).
      if (r.kind === "k8s_pod") items.push(menuItem("Run snippet…", () => onRunSnippet(id)));
      if (add) {
        if (items.length) items.push("separator");
        items.push(menuItem("Add to hosts", () => onAddK8s(k8sNewEntry(add))));
      }
      if (r.kind === "k8s_context" || r.kind === "k8s_namespace") items.push(menuItem("Refresh", () => live.load(r.key)));
    } else if (row.kind === "error") {
      items = [menuItem("Retry", () => live.load(row.key))];
    }
    if (items.length) showMenu(e, e.currentTarget as HTMLElement, items);
  }

  function openContainer(key: string, c: Container) {
    onOpenContainer(hostRefFor(key), c.name, containerTitle(nodes, key, c.name));
  }

  function openContainerFiles(key: string, c: Container) {
    onOpenContainerFiles(hostRefFor(key), c.name, `${containerTitle(nodes, key, c.name)} — Files`);
  }

  function openWsl(d: Distro) {
    onOpenWsl(d.name, d.name);
  }

  function openWslFiles(d: Distro) {
    onOpenWslFiles(d.name, `${d.name} — Files`);
  }

  interface LiveRow {
    id: string;
    kind: "status" | "docker" | "wsl" | "k8s" | "container" | "distro" | "error" | K8sRow["kind"];
    /** Live key: of the list itself for list rows, of the owner for the others. */
    key: string;
    /** Accessible name. */
    label: string;
    text: string;
    container?: Container;
    distro?: Distro;
    /** Kubernetes contexts, namespaces, pods, containers and the hint. */
    k8s?: K8sRow;
  }

  function fromK8s(r: K8sRow): LiveRow {
    return { id: r.id, kind: r.kind, key: r.key, label: r.label, text: r.text, k8s: r };
  }

  /** Rows whose children are a live list, under the key `row.key`. */
  function isList(row: LiveRow): boolean {
    return (
      row.kind === "docker" ||
      row.kind === "wsl" ||
      row.kind === "k8s" ||
      row.kind === "k8s_context" ||
      row.kind === "k8s_namespace"
    );
  }

  function isExpandable(row: LiveRow): boolean {
    return isList(row) || !!row.k8s?.children;
  }

  /** The rows under an expanded row: its live list, or a pod's containers. */
  function childRows(row: LiveRow): LiveRow[] {
    if (isList(row)) return liveRows(row.key);
    return row.k8s?.children?.map(fromK8s) ?? [];
  }

  function k8sIcon(row: K8sRow): IconName {
    if (row.kind === "k8s_context") return "server";
    if (row.kind === "k8s_namespace") return "folder";
    return "box";
  }

  /** The children of a live node: "local" (This computer) or a docker key. */
  function liveRows(key: string): LiveRow[] {
    const st = live.get(key);
    const status = (text: string): LiveRow => ({ id: `live:${key}:#state`, kind: "status", key, label: text, text });
    if (st.status === "error") {
      const msg = st.error.message;
      return [{ id: `live:${key}:#state`, kind: "error", key, label: `${msg}, error`, text: msg }];
    }
    if (key === "local") {
      if (st.status !== "ok") return [status("Detecting…")];
      const rows: LiveRow[] = [];
      if (st.docker) rows.push({ id: "live:local:docker", kind: "docker", key: "local:docker", label: dockerLabel("Docker", "local:docker"), text: "Docker" });
      if (st.wsl) rows.push({ id: "live:local:wsl", kind: "wsl", key: "local:wsl", label: wslLabel(), text: "WSL" });
      if (st.k8s) rows.push({ id: "live:local:k8s", kind: "k8s", key: "local:k8s", label: k8sLabel(), text: "Kubernetes" });
      return rows.length ? rows : [status("Nothing found")];
    }
    if (key === "local:wsl") {
      if (st.status !== "ok") return [status("Loading…")];
      if (!st.distros?.length) return [status("No distributions")];
      return st.distros.map((d) => {
        const id = `live:local:wsl:${d.name}`;
        return { id, kind: "distro" as const, key, label: distroLabel(d, { open: openLive.has(id) }), text: d.name, distro: d };
      });
    }
    if (key === "local:k8s") {
      if (st.status !== "ok") return [status("Loading…")];
      if (!st.contexts?.length) return [status("No contexts")];
      return k8sContextRows(st.contexts).map(fromK8s);
    }
    const k8s = parseK8sKey(key);
    if (k8s) {
      if (st.status !== "ok") return [status("Loading…")];
      const place = k8sPlace(nodes, k8s.scopeKey, k8s.context);
      const rows =
        k8s.level === "ns"
          ? st.namespaces
            ? k8sNamespaceRows(place, st.namespaces)
            : []
          : k8sPodRows(place, k8s.namespace, st.pods ?? [], openLive);
      if (!rows.length) return [status(k8s.level === "ns" ? "No namespaces" : "No pods")];
      return rows.map(fromK8s);
    }
    if (st.status !== "ok") return [status("Loading…")];
    if (!st.containers?.length) return [status("No containers")];
    return st.containers.map((c) => {
      const id = `live:${key}:${c.name}`;
      return { id, kind: "container" as const, key, label: containerLabel(c, { open: openLive.has(id) }), text: c.name, container: c };
    });
  }

  function dockerLabel(name: string, key: string): string {
    const st = live.get(key);
    if (st.status !== "ok" || !st.containers) return name;
    const n = st.containers.length;
    return `${name}, ${n} ${n === 1 ? "container" : "containers"}`;
  }

  function wslLabel(): string {
    const st = live.get("local:wsl");
    if (st.status !== "ok" || !st.distros) return "WSL";
    const n = st.distros.length;
    return `WSL, ${n} ${n === 1 ? "distribution" : "distributions"}`;
  }

  function k8sLabel(): string {
    const st = live.get("local:k8s");
    if (st.status !== "ok" || !st.contexts) return "Kubernetes";
    const n = st.contexts.length;
    return `Kubernetes, ${n} ${n === 1 ? "context" : "contexts"}`;
  }

  // Runs before the chosen item's action, so a dialog that action opens returns focus to the row.
  function closeMenu() {
    const opener = menu?.opener;
    menu = null;
    if (opener?.isConnected) opener.focus();
  }

  let visible = $derived.by((): TreeItem[] => {
    const q = filter.trim().toLowerCase();
    if (!q) return buildTree(nodes);
    return nodes
      .filter((n) => n.kind.type !== "group" && n.name.toLowerCase().includes(q))
      .map((node) => ({ node, children: [] }));
  });

  let filtering = $derived(filter.trim() !== "");

  // Virtual row, not in the vault: it heads the block of hosts that sit in no group.
  const UNGROUPED = "virtual:ungrouped";
  // Top-level groups become blocks and the loose hosts share the Ungrouped one. A search shows its matches flat.
  let blocks = $derived({
    groups: filtering ? visible : visible.filter((i) => i.node.kind.type === "group"),
    loose: filtering ? [] : visible.filter((i) => i.node.kind.type !== "group"),
  });
  // Only what was found: no pill while This computer is still detecting, or found nothing.
  let localCount = $derived(
    live.get("local").status === "ok" ? liveRows("local").filter((r) => r.kind === "docker" || r.kind === "wsl" || r.kind === "k8s").length : 0,
  );

  function expandableNode(item: TreeItem): boolean {
    if (filtering) return false;
    return nodeLiveKey(item.node) !== null || item.node.kind.type === "group" || item.children.length > 0;
  }

  /** The visible rows, top to bottom, for the tree keys; what Enter does on them; the live lists on show. */
  let flatInfo = $derived.by(() => {
    const items: TreeKeyItem[] = [];
    const act = new Map<string, () => void>();
    const shown: string[] = [];
    // The row that shows each live list, and the live key under each live list row.
    const owners = new Map<string, string>();
    const childKeys = new Map<string, string>();
    const walkRows = (rows: LiveRow[], depth: number) => {
      for (const row of rows) {
        const expandable = isExpandable(row);
        const expanded = expandable && isOpen(row.id);
        const run = row.kind === "container" && row.container?.state === "running";
        const distro = row.kind === "distro";
        const tab = row.k8s?.tab ?? null;
        items.push({
          id: row.id,
          depth,
          expandable,
          expanded,
          activatable: run || distro || !!tab || row.kind === "error",
          label: row.text,
        });
        if (run) act.set(row.id, () => openContainer(row.key, row.container!));
        if (distro) act.set(row.id, () => openWsl(row.distro!));
        if (tab) act.set(row.id, () => onOpenK8s(tab, "terminal"));
        if (row.kind === "error") act.set(row.id, () => live.load(row.key));
        if (isList(row)) childKeys.set(row.id, row.key);
        if (!expanded) continue;
        if (isList(row)) walkLive(row.key, depth + 1, row.id);
        else walkRows(childRows(row), depth + 1);
      }
    };
    const walkLive = (key: string, depth: number, owner: string) => {
      shown.push(key);
      owners.set(key, owner);
      walkRows(liveRows(key), depth);
    };
    if (!filtering) {
      const open = isOpen("live:local");
      items.push({ id: "live:local", depth: 0, expandable: true, expanded: open, activatable: false, label: "This computer" });
      if (open) walkLive("local", 1, "live:local");
    }
    const walk = (list: TreeItem[], depth: number) => {
      for (const item of list) {
        const { node, children } = item;
        const liveKey = nodeLiveKey(node);
        const expandable = expandableNode(item);
        const expanded = expandable && isOpen(node.id);
        const activatable = node.kind.type !== "group" && !liveKey;
        items.push({ id: node.id, depth, expandable, expanded, activatable, label: node.name });
        if (activatable) act.set(node.id, () => activate(node));
        if (expanded) {
          walk(children, depth + 1);
          if (liveKey) walkLive(liveKey, depth + 1, node.id);
        }
      }
    };
    walk(blocks.groups, 0);
    if (blocks.loose.length) {
      const open = isOpen(UNGROUPED);
      items.push({ id: UNGROUPED, depth: 0, expandable: true, expanded: open, activatable: false, label: "Ungrouped" });
      if (open) walk(blocks.loose, 1);
    }
    return { items, act, shown, owners, childKeys };
  });
  let flat = $derived(flatInfo.items);

  // A focused live row that disappears (a retry that found containers) hands the focus to its owner.
  $effect(() => {
    const id = focusId;
    if (locked || !id?.startsWith("live:") || flat.some((i) => i.id === id)) return;
    const active = document.activeElement;
    if (active && active !== document.body && !tree?.contains(active)) return;
    const key = flatInfo.shown
      .filter((k) => id.startsWith(`live:${k}:`))
      .sort((a, b) => b.length - a.length)[0];
    if (key) focusRow(flatInfo.owners.get(key) ?? null);
  });

  // A shown live list that is idle (after a lock, say) loads; a new error is announced once.
  $effect(() => {
    if (locked) return;
    for (const key of flatInfo.shown) {
      const st = live.get(key);
      if (st.status === "idle") live.load(key);
      if (st.status === "error") {
        if (announced.get(key) !== st.error.message) {
          announced.set(key, st.error.message);
          announce(st.error.message);
        }
      } else announced.delete(key);
    }
  });

  // Roving tabindex: one row is in the tab order, the focused one or else the first.
  let focusId = $state<NodeId | null>(null);
  let tabStop = $derived(flat.some((i) => i.id === focusId) ? focusId : (flat[0]?.id ?? null));
  let tree: HTMLUListElement;

  // Docker nodes opened so far, so a lock can shut them after `nodes` is already emptied.
  const openedLive = new Set<string>();

  $effect(() => {
    if (!locked) return;
    collapsed["live:local"] = true;
    collapsed["live:local:docker"] = true;
    collapsed["live:local:wsl"] = true;
    collapsed["live:local:k8s"] = true;
    for (const id of openedLive) collapsed[id] = true;
    openedLive.clear();
  });

  function toggle(id: string) {
    const wasOpen = isOpen(id);
    collapsed[id] = wasOpen;
    if (wasOpen) return;
    const key = liveKeyOf(id);
    if (key || isK8sRowId(id)) openedLive.add(id);
    // This computer is detected once; a Docker list is fetched on every expand.
    if (key && (key !== "local" || live.get("local").status === "idle")) live.load(key);
  }

  async function focusRow(id: NodeId | null) {
    if (!id) return;
    focusId = id;
    await tick();
    tree.querySelector<HTMLElement>(`[role="treeitem"][data-id="${CSS.escape(id)}"]`)?.focus();
  }

  function onTreeKey(e: KeyboardEvent, id: string) {
    if (e.target !== e.currentTarget || e.ctrlKey || e.altKey || e.metaKey || !isTreeKey(e.key)) return;
    // Shift only counts for typing a capital: Shift+Arrow, Shift+Enter and Shift+Space are left alone.
    if (e.shiftKey && !/^[\p{L}\p{N}]$/u.test(e.key)) return;
    e.preventDefault();
    const r = treeKey({ items: flat, focus: id }, e.key);
    if (r.toggle) toggle(r.toggle);
    if (r.activate) {
      // The new tab takes the focus; the row does not take it back.
      flatInfo.act.get(r.activate)?.();
      return;
    }
    focusRow(r.focus);
  }

  // Enter opens the first matching host; Escape clears the search; Down goes into the tree.
  function onSearchKey(e: KeyboardEvent) {
    if (e.key === "ArrowDown") {
      e.preventDefault();
      focusRow(tabStop);
    } else if (e.key === "Enter") {
      const first = visible.find((i) => i.node.kind.type !== "group" && !nodeLiveKey(i.node));
      if (first) activate(first.node);
    } else if (e.key === "Escape") {
      // The search is cleared and the focus goes to the tree's tab stop (it stays here without hosts).
      filter = "";
      tick().then(() => focusRow(tabStop));
    }
  }

  /** The row's name for screen readers, without the labels of the buttons inside it. */
  function rowLabel(item: TreeItem): string {
    const node = item.node;
    if (node.kind.type === "group") return `${node.name}, group, ${item.children.length} items`;
    if (node.kind.type === "docker_host") return dockerLabel(node.name, node.id);
    if (node.kind.type === "port_forward") return forwardRowLabel(node.name, node.kind.direction, forwards.get(node.id));
    const parts = [node.name, kindLabel(node)];
    if (openIds.has(node.id)) parts.push("open");
    return parts.filter(Boolean).join(", ");
  }

  function kindIcon(node: Node): IconName {
    switch (node.kind.type) {
      case "local_shell":
      case "wsl":
        return "terminal";
      case "docker_host":
      case "docker_container":
        return "box";
      case "rdp":
        return "computer";
      default:
        return "server";
    }
  }
</script>

{#snippet branch(items: TreeItem[], depth: number)}
  {@const spaced = items.some((i) => i.node.kind.type !== "group" && expandableNode(i))}
  {#each items as item (item.node.id)}
    {@const isGroup = item.node.kind.type === "group"}
    {@const liveKey = nodeLiveKey(item.node)}
    {@const expandable = expandableNode(item)}
    {@const open = expandable && isOpen(item.node.id)}
    <li role="none" class:block={depth === 0 && isGroup}>
      <div
        class="row"
        class:group={isGroup}
        class:active={item.node.id === activeId}
        class:live={openIds.has(item.node.id)}
        style:--depth={depth}
        role="treeitem"
        aria-label={rowLabel(item)}
        title={item.node.kind.type === "port_forward"
          ? `${rowLabel(item)}\n${forwards.get(item.node.id)?.endpoints ?? endpointsText(item.node.kind, forwardVia(item.node))}`
          : undefined}
        aria-selected={item.node.id === activeId}
        aria-expanded={expandable ? open : undefined}
        data-id={item.node.id}
        tabindex={item.node.id === tabStop ? 0 : -1}
        onfocus={() => (focusId = item.node.id)}
        oncontextmenu={(e) => openMenu(e, item.node)}
        ondblclick={(e) => {
          if ((e.target as HTMLElement).closest("button")) return;
          if (isGroup || liveKey) {
            if (expandable) toggle(item.node.id);
          } else activate(item.node);
        }}
        onkeydown={(e) => onTreeKey(e, item.node.id)}
      >
        {#if isGroup}
          <button
            class="icon chevron"
            class:shut={!open}
            tabindex="-1"
            aria-label={open ? "Collapse group" : "Expand group"}
            onclick={() => toggle(item.node.id)}
          >
            <Icon name="chevron" />
          </button>
          <span class="name" use:fullTitle>{item.node.name}</span>
          <span class="meta">{item.children.length}</span>
          <button
            class="icon hover"
            tabindex="-1"
            title="New shell in group"
            aria-label="New shell in group"
            onclick={() => onNew(item.node.id, "local_shell")}
          >
            <Icon name="plus" />
          </button>
        {:else}
          {#if !expandable && spaced}<span class="chevron-gap" aria-hidden="true"></span>{/if}
          {#if expandable}
            <button
              class="icon chevron"
              class:shut={!open}
              tabindex="-1"
              aria-label={open ? `Collapse ${item.node.name}` : `Expand ${item.node.name}`}
              onclick={() => toggle(item.node.id)}
            >
              <Icon name="chevron" />
            </button>
          {/if}
          {#if item.node.kind.type === "port_forward"}
            {@const direction = item.node.kind.direction}
            {@const info = forwards.get(item.node.id)}
            {@const start = toggleAction(info) === "start"}
            <span class="fwd-badge" role="img" aria-label={directionName(direction)}>{badge(direction)}</span>
            <span class="fwd-dot tone-{statusTone(info?.status)}" aria-hidden="true"></span>
            <span class="name">{shownName(item.node.name, direction)}</span>
            {#if info && info.connections > 0}<span class="meta" aria-hidden="true">{info.connections}</span>{/if}
            <button
              class="icon hover glyph"
              tabindex="-1"
              title={start ? "Start" : "Stop"}
              aria-label="{start ? 'Start' : 'Stop'} {item.node.name}"
              onclick={(e) => {
                // A double-click on the button: its second click does not stop what just started.
                if (e.detail < 2) toggleForward(item.node);
              }}
            >
              {start ? "▶" : "■"}
            </button>
          {:else}
            {@const tone = kindTone(item.node)}
            <span class="kind-icon"><Icon name={kindIcon(item.node)} /></span>
            <span class="dot" aria-hidden="true"></span>
            <span class="name" use:fullTitle>{item.node.name}</span>
            <span class={["kind-badge", tone && `kind-${tone}`]}>{kindLabel(item.node)}</span>
          {/if}
        {/if}
        {#if item.node.kind.type === "ssh" || item.node.kind.type === "wsl"}
          <button class="icon hover" tabindex="-1" title="Files" aria-label="Files on {item.node.name}" onclick={() => onFiles(item.node)}>
            <Icon name="folder" />
          </button>
        {/if}
        <button class="icon hover" tabindex="-1" title="Edit" aria-label="Edit {item.node.name}" onclick={() => onEdit(item.node)}>
          <Icon name="pencil" />
        </button>
      </div>
      {#if open && (item.children.length || liveKey)}
        <ul role="group" style:--guide="{depth * 16 + (isGroup ? 16 : 22)}px">
          {@render branch(item.children, depth + 1)}
          {#if liveKey}{@render liveList(liveRows(liveKey), depth + 1)}{/if}
        </ul>
      {/if}
    </li>
  {/each}
{/snippet}

{#snippet liveList(rows: LiveRow[], depth: number)}
  {#each rows as row (row.id)}
    {@const expandable = isExpandable(row)}
    {@const open = expandable && isOpen(row.id)}
    {@const stopped = row.container?.state === "stopped"}
    {@const k = row.k8s}
    <li role="none">
      <div
        class="row"
        class:status={row.kind === "status" || row.kind === "error" || row.kind === "k8s_hint"}
        class:live={openLive.has(row.id)}
        style:--depth={depth}
        role="treeitem"
        aria-label={row.label}
        title={k && k.kind !== "k8s_hint" ? [row.text, k.badge?.text, k.meta].filter(Boolean).join(" ") : undefined}
        aria-selected="false"
        aria-expanded={expandable ? open : undefined}
        data-id={row.id}
        tabindex={row.id === tabStop ? 0 : -1}
        onfocus={() => (focusId = row.id)}
        oncontextmenu={(e) => liveMenu(e, row.id, row)}
        ondblclick={(e) => {
          if ((e.target as HTMLElement).closest("button")) return;
          if (expandable) toggle(row.id);
          else flatInfo.act.get(row.id)?.();
        }}
        onkeydown={(e) => onTreeKey(e, row.id)}
      >
        {#if k && k.kind !== "k8s_hint"}
          {#if expandable}
            <button class="icon chevron" class:shut={!open} tabindex="-1" aria-label={open ? `Collapse ${row.text}` : `Expand ${row.text}`} onclick={() => toggle(row.id)}>
              <Icon name="chevron" />
            </button>
          {:else}
            <span class="chevron-gap" aria-hidden="true"></span>
          {/if}
          <span class="kind-icon"><Icon name={k8sIcon(k)} /></span>
          {#if k.tab}<span class="dot" aria-hidden="true"></span>{/if}
          <span class="name" class:dim={k.dim}>{row.text}</span>
          {#if k.badge}<span class="badge shrink" title={k.badge.label} aria-label={k.badge.label}>{k.badge.text}</span>{/if}
          {#if k.meta}<span class="meta shrink">{k.meta}</span>{/if}
          {#if k.tab}
            {@const tab = k.tab}
            <button class="icon hover" tabindex="-1" title="Files" aria-label="Files on {tab.title}" onclick={() => onOpenK8s(tab, "files")}>
              <Icon name="folder" />
            </button>
          {/if}
        {:else if isList(row)}
          <button class="icon chevron" class:shut={!open} tabindex="-1" aria-label={open ? `Collapse ${row.text}` : `Expand ${row.text}`} onclick={() => toggle(row.id)}>
            <Icon name="chevron" />
          </button>
          <span class="kind-icon"><Icon name={row.kind === "wsl" ? "terminal" : row.kind === "k8s" ? "server" : "box"} /></span>
          <span class="name" use:fullTitle>{row.text}</span>
        {:else if row.kind === "container"}
          <span class="kind-icon"><Icon name="box" /></span>
          <span class="dot" aria-hidden="true"></span>
          <span class="name" class:dim={stopped} use:fullTitle>{row.text}</span>
          <span class="meta">{row.container?.image}</span>
          {#if stopped}<span class="meta">stopped</span>{/if}
          {#if row.container && !stopped}
            {@const c = row.container}
            <button class="icon hover" tabindex="-1" title="Files" aria-label="Files on {c.name}" onclick={() => openContainerFiles(row.key, c)}>
              <Icon name="folder" />
            </button>
          {/if}
        {:else if row.kind === "distro" && row.distro}
          {@const d = row.distro}
          <span class="kind-icon"><Icon name="terminal" /></span>
          <span class="dot" aria-hidden="true"></span>
          <span class="name" use:fullTitle>{d.name}</span>
          {#if d.default}<span class="meta">default</span>{/if}
          {#if d.version === 1}<span class="meta">WSL 1</span>{/if}
          <span class="meta">{d.state}</span>
          <button class="icon hover" tabindex="-1" title="Files" aria-label="Files on {d.name}" onclick={() => openWslFiles(d)}>
            <Icon name="folder" />
          </button>
        {:else if row.kind === "error"}
          <span class="name" use:fullTitle>{row.text}</span>
          <button class="retry" tabindex="-1" onclick={() => {
            live.load(row.key);
            focusRow(row.id);
          }}>Retry</button>
        {:else}
          <span class="name" use:fullTitle>{row.text}</span>
        {/if}
      </div>
      {#if open}
        <ul role="group" style:--guide="{depth * 16 + 22}px">{@render liveList(childRows(row), depth + 1)}</ul>
      {/if}
    </li>
  {/each}
{/snippet}

<aside aria-label="Sidebar">
  <!-- Every view stays mounted, so its search and scroll position stay; only the chosen one shows. -->
  <div class="panel" id="side-view-connections" role="tabpanel" aria-labelledby="rail-tab-connections" hidden={view !== "connections"}>
    <header>
      <h2 class="title" tabindex="-1">{VIEW_NAMES.connections}</h2>
      <div class="actions">
        <button class="icon square primary-action" title="New local shell" aria-label="New local shell" onclick={() => onNew(null, "local_shell")}>
          <Icon name="plus" />
        </button>
        <button class="icon square" title="New group" aria-label="New group" onclick={() => onNew(null, "group")}>
          <Icon name="folderPlus" />
        </button>
        <button class="icon square" title="Import connections" aria-label="Import connections" onclick={onImport}>
          <Icon name="download" />
        </button>
        <button class="icon square" title="SSH keys" aria-label="SSH keys" onclick={onKeys}>
          <Icon name="key" />
        </button>
      </div>
    </header>
    <label class="search">
      <Icon name="search" />
      <input
        id="host-search"
        placeholder="Search hosts"
        aria-label="Search hosts"
        autocomplete="off"
        bind:value={filter}
        onkeydown={onSearchKey}
      />
    </label>
    <div class="sr-only" role="status">{announcement}</div>
    <!-- svelte-ignore a11y_no_noninteractive_element_interactions -- the header buttons do the same from the keyboard -->
    <ul class="tree" role="tree" aria-label={VIEW_NAMES.connections} bind:this={tree} oncontextmenu={emptyMenu}>
      {#if !filtering}
        {@const open = isOpen("live:local")}
        <li role="none" class="block">
          <div
            class="row"
            style:--depth={0}
            role="treeitem"
            aria-label="This computer"
            aria-selected="false"
            aria-expanded={open}
            data-id="live:local"
            tabindex={"live:local" === tabStop ? 0 : -1}
            onfocus={() => (focusId = "live:local")}
            oncontextmenu={(e) => liveMenu(e, "live:local", "computer")}
            ondblclick={(e) => {
              if (!(e.target as HTMLElement).closest("button")) toggle("live:local");
            }}
            onkeydown={(e) => onTreeKey(e, "live:local")}
          >
            <button class="icon chevron" class:shut={!open} tabindex="-1" aria-label={open ? "Collapse This computer" : "Expand This computer"} onclick={() => toggle("live:local")}>
              <Icon name="chevron" />
            </button>
            <span class="kind-icon"><Icon name="computer" /></span>
            <span class="name">This computer</span>
            {#if localCount > 0}<span class="meta">{localCount}</span>{/if}
          </div>
          {#if open}
            <ul role="group" style:--guide="22px">{@render liveList(liveRows("local"), 1)}</ul>
          {/if}
        </li>
      {/if}
      {@render branch(blocks.groups, 0)}
      {#if blocks.loose.length}
        {@const open = isOpen(UNGROUPED)}
        <li role="none" class="block">
          <div
            class="row group"
            style:--depth={0}
            role="treeitem"
            aria-label="Ungrouped, group, {blocks.loose.length} items"
            aria-selected="false"
            aria-expanded={open}
            data-id={UNGROUPED}
            tabindex={UNGROUPED === tabStop ? 0 : -1}
            onfocus={() => (focusId = UNGROUPED)}
            ondblclick={(e) => {
              if (!(e.target as HTMLElement).closest("button")) toggle(UNGROUPED);
            }}
            onkeydown={(e) => onTreeKey(e, UNGROUPED)}
          >
            <button class="icon chevron" class:shut={!open} tabindex="-1" aria-label={open ? "Collapse Ungrouped" : "Expand Ungrouped"} onclick={() => toggle(UNGROUPED)}>
              <Icon name="chevron" />
            </button>
            <span class="name">Ungrouped</span>
            <span class="meta">{blocks.loose.length}</span>
          </div>
          {#if open}
            <ul role="group" style:--guide="16px">{@render branch(blocks.loose, 1)}</ul>
          {/if}
        </li>
      {/if}
      {#if nodes.length === 0}
        <li class="empty">No hosts yet. Use + to add a local shell.</li>
      {:else if filter && visible.length === 0}
        <li class="empty">No hosts match "{filter}".</li>
      {/if}
    </ul>
  </div>
  <div class="panel" id="side-view-forwards" role="tabpanel" aria-labelledby="rail-tab-forwards" hidden={view !== "forwards"}>
    <header>
      <h2 class="title" tabindex="-1" bind:this={forwardsHeading}>{VIEW_NAMES.forwards}</h2>
    </header>
    <ForwardsView {nodes} {locked} heading={forwardsHeading} {onNotice} />
  </div>
  <div class="panel" id="side-view-snippets" role="tabpanel" aria-labelledby="rail-tab-snippets" hidden={view !== "snippets"}>
    <header>
      <h2 class="title" tabindex="-1">{VIEW_NAMES.snippets}</h2>
    </header>
    <SnippetList {canPaste} onPaste={onSnippetPaste} onRun={onSnippetRun} {onNotice} {locked} />
  </div>
  <div class="panel" id="side-view-sync" role="tabpanel" aria-labelledby="rail-tab-sync" hidden={view !== "sync"}>
    <header>
      <h2 class="title" tabindex="-1">{VIEW_NAMES.sync}</h2>
    </header>
    <SyncView onOpen={onSync} />
  </div>
</aside>

{#if hostKeyAsk}
  <HostKeyPrompt
    kind={hostKeyAsk.kind}
    details={hostKeyAsk.details}
    busy={hostKeyBusy}
    error={hostKeyError}
    onTrust={() => resolveHostKey(async (h, p, k) => void (await api.knownHostTrust(h, p, k)))}
    onForget={() => resolveHostKey(async (h, p) => void (await api.knownHostForget(h, p)))}
    onCancel={cancelHostKey}
  />
{/if}

{#if menu}
  <ContextMenu x={menu.x} y={menu.y} label="Host actions" items={menu.items} onClose={closeMenu} />
{/if}

<style>
  aside {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
    background: var(--bg-side);
    border-right: 1px solid var(--edge);
  }
  /* One line at every width: the actions keep their size, the heading shrinks to an
     ellipsis. */
  header {
    display: flex;
    flex-wrap: nowrap;
    align-items: center;
    gap: 4px;
    padding: 14px 10px 10px 12px;
  }
  .title {
    flex: 1 1 auto;
    min-width: 0;
    margin: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: 14px;
    font-weight: 600;
    line-height: 2rem;
  }
  .panel {
    display: flex;
    flex-direction: column;
    flex: 1;
    min-height: 0;
  }
  .panel[hidden] {
    display: none;
  }
  .actions {
    display: flex;
    flex: none;
    margin-left: auto;
  }
  button.icon {
    display: grid;
    place-items: center;
    padding: 0;
    border: none;
    background: none;
    color: var(--text-dim);
  }
  button.icon:hover {
    color: var(--text);
    background: var(--bg-hover);
  }
  button.square {
    width: 24px;
    height: 2rem;
    border-radius: var(--radius);
  }
  button.square.primary-action {
    background: var(--bg-field);
    color: var(--text);
  }
  .search {
    display: flex;
    flex-direction: row;
    align-items: center;
    gap: 8px;
    margin: 0 12px 10px;
    padding: 0 10px;
    background: var(--bg-field);
    border: 1px solid var(--border-input);
    border-radius: var(--radius);
    color: var(--text-dim);
  }
  .search:focus-within {
    border-color: var(--accent);
    box-shadow: 0 0 0 3px var(--term-sel);
  }
  .search input {
    border: none;
    background: none;
    padding: 7px 0;
    outline: none;
    box-shadow: none;
  }
  ul {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  /* Indent guide: a line under the middle of the parent row's chevron (--guide), along all its
     children. Decoration only; the rows come later, so an opaque hover or selection fill covers it. */
  ul[role="group"] {
    position: relative;
  }
  ul[role="group"]::before {
    content: "";
    position: absolute;
    top: 0;
    bottom: 0;
    left: var(--guide);
    width: 1px;
    background: var(--border);
    pointer-events: none;
  }
  .tree {
    flex: 1;
    overflow: auto;
    padding: 0 8px 8px;
  }
  /* A top-level category: This computer, a top-level group, Ungrouped. Nested rows stay plain rows. */
  .block {
    min-width: 0;
    margin-bottom: 4px;
    padding: 2px;
    overflow: hidden;
    border: 1px solid var(--border);
    border-radius: calc(var(--radius) * 4 / 3);
    background: var(--bg-raised);
  }
  .block > .row > .meta {
    flex: none;
    padding: 0 7px;
    border-radius: calc(var(--radius) * 2);
    background: var(--bg-hover);
    font-size: 11px;
    line-height: 16px;
  }
  .row {
    position: relative;
    display: flex;
    align-items: center;
    gap: 8px;
    height: 2.143rem;
    padding: 0 6px 0 calc(var(--depth) * 16px + 10px);
    border-radius: var(--radius);
    cursor: default;
    user-select: none;
  }
  .row:hover,
  .row:focus {
    background: var(--bg-hover);
    outline: none;
  }
  .row:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: -2px;
  }
  .row.active {
    background: var(--sel);
    color: var(--sel-fg);
  }
  .row.active .meta,
  .row.active button.icon {
    color: var(--sel-fg-dim);
  }
  /* A protocol badge keeps its colour on the active row; a local shell's follows the row. */
  .row.active .kind-badge {
    color: var(--tone, var(--sel-fg-dim));
  }
  /* --bg-hover is not tuned against --sel-fg (Phosphor: dark on dark), so keep the selection fill. */
  .row.active button.icon:hover {
    color: var(--sel-fg);
    background: none;
  }
  .row.active::before {
    content: "";
    position: absolute;
    left: 2px;
    top: 8px;
    bottom: 8px;
    width: 3px;
    border-radius: 3px;
    background: var(--sel-mark);
  }
  .row.group {
    color: var(--text-dim);
    font-size: 12px;
    font-weight: 600;
    padding-left: calc(var(--depth) * 16px + 4px);
  }
  .chevron {
    flex: none;
    width: 24px;
    height: 24px;
  }
  .chevron-gap {
    flex: none;
    width: 24px;
  }
  .chevron :global(.ic) {
    transition: transform 150ms ease-out;
  }
  .chevron.shut :global(.ic) {
    transform: rotate(-90deg);
  }
  .kind-icon {
    display: grid;
    color: var(--text-dim);
  }
  .row.live .kind-icon {
    color: var(--accent);
  }
  .row.active .kind-icon {
    color: var(--sel-mark);
  }
  .dot {
    display: none;
    width: 7px;
    height: 7px;
    flex: none;
    border-radius: 50%;
    box-shadow: inset 0 0 0 1.5px var(--text-dim);
  }
  .row.live .dot {
    background: var(--accent);
    box-shadow: none;
  }
  .name {
    flex: 1 1 auto;
    min-width: 4ch;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  /* Next to a protocol badge the name gives way first; the badge only shrinks once the name is
     at its minimum, so "WSL" does not turn into "W…" at the usual width. */
  .name:has(+ .kind-badge) {
    flex-basis: 0;
  }
  .name.dim,
  .row.status {
    color: var(--text-dim);
  }
  .retry {
    flex: none;
    padding: 2px 8px;
    font-size: 12px;
  }
  /* Like the name, it gives way to an ellipsis, so a narrow sidebar never scrolls sideways. */
  .meta {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--text-dim);
    font: 12px var(--font-mono);
  }
  /* Kubernetes rows: the name has priority, status and badges give way first. */
  .meta.shrink,
  .badge.shrink {
    flex: 0 100 auto;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .badge {
    flex: none;
    padding: 0 6px;
    border: 1px solid var(--border);
    border-radius: 999px;
    color: var(--text-dim);
    font-size: 11px;
    line-height: 16px;
  }
  .hover {
    flex: none;
    width: 24px;
    height: 24px;
    opacity: 0;
  }
  /* The ▶ / ■ of a port forward. */
  .glyph {
    font-size: 11px;
    line-height: 1;
  }
  .row:hover .hover,
  .row:focus-within .hover,
  .hover:focus-visible {
    opacity: 1;
  }
  .empty {
    padding: 12px 10px;
    color: var(--text-dim);
    font-size: 12px;
  }

  /* Graphite: instrument-panel labels, status dots instead of kind icons. */
  :global(:root[data-theme="graphite"]) .title,
  :global(:root[data-theme="graphite"]) .row.group {
    font: 500 12px var(--font-mono);
    letter-spacing: 0.12em;
    text-transform: uppercase;
    color: var(--text-dim);
  }
  :global(:root[data-theme="graphite"]) .kind-icon {
    display: none;
  }
  :global(:root[data-theme="graphite"]) .dot {
    display: block;
  }
  :global(:root[data-theme="graphite"]) .row.active::before {
    left: 0;
    width: 2px;
    border-radius: 0;
  }
  :global(:root[data-theme="graphite"]) button.square {
    border: 1px solid var(--border);
    width: 24px;
    height: 24px;
  }

  /* Phosphor: lowercase, ASCII markers, inverted selection. */
  :global(:root[data-theme="phosphor"]) aside {
    text-transform: lowercase;
  }
  :global(:root[data-theme="phosphor"]) .title {
    color: var(--accent);
    text-shadow: 0 0 8px rgba(61, 255, 143, 0.35);
  }
  :global(:root[data-theme="phosphor"]) .title::before {
    content: "~/";
  }
  :global(:root[data-theme="phosphor"]) .search {
    border-style: dashed;
  }
  :global(:root[data-theme="phosphor"]) .kind-icon,
  :global(:root[data-theme="phosphor"]) .chevron :global(.ic) {
    display: none;
  }
  :global(:root[data-theme="phosphor"]) .chevron::before {
    content: "-";
    color: var(--text-dim);
  }
  :global(:root[data-theme="phosphor"]) .chevron.shut::before {
    content: "+";
  }
  :global(:root[data-theme="phosphor"]) .row:not(.group) .name::before {
    content: "  ";
    white-space: pre;
  }
  :global(:root[data-theme="phosphor"]) .row.live .name::before {
    content: "* ";
  }
  :global(:root[data-theme="phosphor"]) .row.group .name::after {
    content: "/";
  }
  :global(:root[data-theme="phosphor"]) .row.active::before {
    display: none;
  }
  /* The badges are dim there, too dark on the bright selection. */
  :global(:root[data-theme="phosphor"]) .row.active .kind-badge {
    color: var(--sel-fg-dim);
  }
</style>
