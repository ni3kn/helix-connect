<script lang="ts">
  import { tick, untrack } from "svelte";
  import { api, errorMessage, isApiError } from "./api";
  import ContextMenu, { menuItem, type MenuItem } from "./ContextMenu.svelte";
  import { SHORTCUTS } from "./shortcuts";
  import Icon from "./Icon.svelte";
  import Modal from "./Modal.svelte";
  import PermissionsDialog from "./PermissionsDialog.svelte";
  import PromptDialog from "./PromptDialog.svelte";
  import {
    breadcrumbs,
    clickSelect,
    displayPath,
    formatDate,
    formatSize,
    isDir,
    isOpenKey,
    joinPath,
    modeString,
    normalizeTyped,
    parentPath,
    initialMode,
    pruneSelection,
    rowLabel,
    sortEntries,
    typeAhead,
    type Selection,
    type SortKey,
  } from "./files";
  import type { FsEntry, FsOpened, TransferMode } from "./types";

  interface Props {
    side: "left" | "right";
    /** The open file system; null while connecting or after a connection error. */
    session: FsOpened | null;
    /** Shown instead of the list while there is no session (connecting, an error). */
    status: string | null;
    /** Label of the root crumb: "This PC" locally on Windows, "/" on a server. */
    rootLabel: string;
    /** This pane shows the Windows disk: typed and copied paths use `C:\…`. */
    windowsDisk?: boolean;
    focused: boolean;
    /** Highlighted while something is dragged over this pane. */
    dropTarget: boolean;
    onFocus: () => void;
    /** Copies or moves paths to the other pane's current folder (F5, F6, the menu). */
    onSend: (paths: string[], mode: TransferMode) => void;
    /** Opens files in other programs (double-click, Enter, the menu); `choose`: "Open with". */
    onOpenFiles: (paths: string[], choose: boolean) => void;
    /** The pointer started dragging `paths`; the browser takes over from here. */
    onDragStart: (paths: string[], event: PointerEvent) => void;
    onSwitchPane: () => void;
    onReconnect: (() => void) | null;
    /** The vault is locked: dialogs and menus stay unmounted so they do not take focus. */
    locked: boolean;
    /**
     * The folder is reloaded because its files may have changed: the Refresh button or
     * menu, or after a transfer, rename, delete or permissions change.
     */
    onRefresh?: () => void;
  }
  let {
    side,
    session,
    status,
    rootLabel,
    windowsDisk = false,
    focused,
    dropTarget,
    onFocus,
    onSend,
    onOpenFiles,
    onDragStart,
    onSwitchPane,
    onReconnect,
    locked,
    onRefresh,
  }: Props = $props();
  const uid = $props.id();

  // Row height in px, measured from the 2rem probe so it follows the text size.
  let ROW = $state(28);
  // The keys the list itself handles, for aria-keyshortcuts.
  let probe = $state<HTMLDivElement>();
  const LIST_KEYS = SHORTCUTS.filter((s) => s.where === "File list" && s.aria)
    .map((s) => s.aria)
    .join(" ");
  const TYPE_AHEAD_MS = 800;
  const SORT_COLUMNS: [SortKey, string][] = [
    ["name", "Name"],
    ["size", "Size"],
    ["modified", "Modified"],
  ];

  let dir = $state("/");
  let entries = $state<FsEntry[]>([]);
  let loading = $state(false);
  let error = $state<string | null>(null);
  let disconnected = $state(false);
  let showHidden = $state(false);
  let sortKey = $state<SortKey>("name");
  let sortDesc = $state(false);
  let selection = $state<Selection>({ selected: new Set(), anchor: null });
  let cursor = $state<string | null>(null);
  let back = $state<string[]>([]);
  let forward = $state<string[]>([]);
  let editingPath = $state(false);
  let pathInput = $state<HTMLInputElement>();
  // When Shift+F10 or the Menu key opened the menu; the native contextmenu that follows is ignored.
  let keyMenuAt = 0;
  const KEY_MENU_MS = 1000;
  let typedPath = $state("");
  let menu = $state<{ x: number; y: number; label: string; items: (MenuItem | "separator")[] } | null>(null);
  let prompt = $state<{
    title: string;
    label: string;
    initial: string;
    confirm: string;
    submit: (value: string) => Promise<void>;
  } | null>(null);
  let promptError = $state<string | null>(null);
  let promptBusy = $state(false);
  let deleting = $state<string[] | null>(null);
  let deleteArmed = $state(false);
  let deleteBusy = $state(false);
  let deleteError = $state<string | null>(null);
  let permissions = $state<{ paths: string[]; initial: number; anyDir: boolean } | null>(null);
  let permError = $state<string | null>(null);
  let permBusy = $state(false);
  let scrollTop = $state(0);
  let viewHeight = $state(400);
  let list = $state<HTMLDivElement>();
  let typed = "";
  let typedAt = 0;
  let press: { x: number; y: number; name: string } | null = null;
  // The session whose home folder was loaded; a new session (reconnect) loads again.
  let loadedFor: number | null = null;
  // Counts folder loads; a response that is not for the latest request is ignored.
  let loadSeq = 0;
  // A refresh was requested while a load was in flight.
  let refreshPending = false;
  // False until the first load of the current session succeeded.
  let ready = false;
  // Some load of any session succeeded, so `dir` is a real folder of this host.
  let shownOnce = false;
  // Resolves when the reload queued behind the load in flight has finished.
  let pendingReload: { promise: Promise<void>; resolve: () => void } | null = null;

  $effect(() => {
    if (!probe || typeof ResizeObserver === "undefined") return;
    const measure = () => {
      const h = probe?.getBoundingClientRect().height ?? 0;
      if (h > 0 && Math.abs(h - untrack(() => ROW)) > 0.01) ROW = h;
    };
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(probe);
    if (list) ro.observe(list);
    return () => ro.disconnect();
  });

  let visible = $derived(sortEntries(showHidden ? entries : entries.filter((e) => !e.hidden), sortKey, sortDesc));
  let names = $derived(visible.map((e) => e.name));
  let first = $derived(Math.max(0, Math.floor(scrollTop / ROW) - 5));
  let last = $derived(Math.min(visible.length, Math.ceil((scrollTop + viewHeight) / ROW) + 5));
  let selectedPaths = $derived(names.filter((n) => selection.selected.has(n)).map((n) => joinPath(dir, n)));
  let selectedCount = $derived(selectedPaths.length);
  // Files only: a folder's reported size is not the size of what is inside.
  let selectedBytes = $derived(
    visible.filter((e) => !isDir(e) && selection.selected.has(e.name)).reduce((sum, e) => sum + (e.size ?? 0), 0),
  );
  let cursorIndex = $derived(cursor === null ? -1 : names.indexOf(cursor));
  // The cursor row stays in the DOM when scrolled out of view: aria-activedescendant points at it.
  let cursorOutside = $derived(cursorIndex >= 0 && (cursorIndex < first || cursorIndex >= last));
  let crumbs = $derived(breadcrumbs(dir, rootLabel));
  let showMode = $derived(session?.caps.chmod ?? false);
  let showOwner = $derived(session?.caps.owner ?? false);
  let columns = $derived(
    ["minmax(0, 1fr)", "84px", "132px", showMode ? "92px" : "", showOwner ? "84px" : ""].filter(Boolean).join(" "),
  );
  let deletingFolder = $derived(
    deleting !== null && visible.some((e) => isDir(e) && deleting!.includes(joinPath(dir, e.name))),
  );

  $effect(() => {
    if (session && session.id !== loadedFor) {
      // A reconnect returns to the folder that was shown, with its history.
      const resume = loadedFor !== null && shownOnce ? untrack(() => dir) : null;
      loadedFor = session.id;
      ready = false;
      refreshPending = false;
      settleReload();
      if (resume === null) {
        back = [];
        forward = [];
      }
      const home = session.home;
      void (async () => {
        if (resume !== null && resume !== home && (await go(resume))) return;
        // The folder is gone (or never was): home, unless the user went elsewhere meanwhile.
        if (!ready) await go(home);
      })();
    }
  });

  // Drop selected names that are no longer visible (after a reload or toggling hidden files).
  $effect(() => {
    const pruned = pruneSelection(selection, names);
    if (pruned !== selection) selection = pruned;
    if (cursor !== null && !names.includes(cursor)) cursor = null;
  });

  // Rows that arrive while the list has the focus (it was empty) get the cursor on row 0.
  $effect(() => {
    if (cursor === null && names.length && list && document.activeElement === list) cursor = names[0];
  });

  /** The shown folder, or null until the first load of the current session has succeeded. */
  export function currentDir(): string | null {
    return ready ? dir : null;
  }

  $effect(() => {
    if (locked && menu) menu = null;
  });

  function settleReload() {
    const p = pendingReload;
    pendingReload = null;
    p?.resolve();
  }

  export async function refresh(): Promise<void> {
    if (!session) return;
    onRefresh?.();
    if (loading) {
      // A refresh must not cancel a navigation; run it once the latest load has finished.
      refreshPending = true;
      if (!pendingReload) {
        let resolve!: () => void;
        const promise = new Promise<void>((r) => (resolve = r));
        pendingReload = { promise, resolve };
      }
      return pendingReload.promise;
    }
    await load(dir);
  }

  export function focus(): void {
    list?.focus();
  }

  function focusSoon() {
    tick().then(() => list?.focus());
  }

  function closeMenu() {
    menu = null;
    // A menu action that opens a dialog does so synchronously; the dialog focuses itself.
    tick().then(() => {
      if (!prompt && !deleting && !permissions) list?.focus();
    });
  }

  /** Returns the folder that was shown before, or null when the load failed or is out of date. */
  async function load(path: string): Promise<{ from: string } | null> {
    const current = session;
    if (!current) return null;
    const mine = ++loadSeq;
    loading = true;
    try {
      const list = await api.fsList(current.id, path);
      if (mine !== loadSeq || session?.id !== current.id) return null;
      const from = dir;
      entries = list;
      dir = path;
      ready = true;
      shownOnce = true;
      error = null;
      disconnected = false;
      return { from };
    } catch (e) {
      if (mine !== loadSeq || session?.id !== current.id) return null;
      error = errorMessage(e);
      disconnected = isApiError(e, "disconnected");
      return null;
    } finally {
      if (mine === loadSeq) {
        loading = false;
        if (refreshPending) {
          refreshPending = false;
          if (session?.id === current.id) void load(dir).finally(settleReload);
          else settleReload();
        }
      }
    }
  }

  /** Loads `path` and resets the selection and scroll position. */
  async function go(path: string): Promise<{ from: string } | null> {
    const shown = await load(path);
    if (shown) {
      selection = { selected: new Set(), anchor: null };
      cursor = null;
      scrollTop = 0;
      list?.scrollTo({ top: 0 });
    }
    return shown;
  }

  // History follows the folder that was actually shown when this navigation's own load won.
  async function navigate(path: string) {
    const shown = await go(path);
    if (shown && shown.from !== path) {
      back = [...back, shown.from];
      forward = [];
    }
  }

  async function goBack() {
    const previous = back.at(-1);
    if (previous === undefined) return;
    const shown = await go(previous);
    if (shown) {
      back = back.slice(0, -1);
      forward = [shown.from, ...forward];
    }
  }

  async function goForward() {
    const next = forward[0];
    if (next === undefined) return;
    const shown = await go(next);
    if (shown) {
      forward = forward.slice(1);
      back = [...back, shown.from];
    }
  }

  function up() {
    const parent = parentPath(dir);
    if (parent !== null) navigate(parent);
  }

  function open(entry: FsEntry) {
    if (isDir(entry)) navigate(joinPath(dir, entry.name));
    else onOpenFiles([joinPath(dir, entry.name)], false);
  }

  /** The selected files (not folders) in their programs. */
  function openSelected(choose: boolean) {
    const files = visible.filter((e) => !isDir(e) && selection.selected.has(e.name)).map((e) => joinPath(dir, e.name));
    if (files.length) onOpenFiles(files, choose);
  }

  function selectOnly(name: string) {
    selection = { selected: new Set([name]), anchor: name };
    cursor = name;
    scrollToName(name);
  }

  function scrollToName(name: string) {
    const index = names.indexOf(name);
    if (index < 0 || !list) return;
    const top = index * ROW;
    if (top < list.scrollTop) list.scrollTop = top;
    else if (top + ROW > list.scrollTop + list.clientHeight) list.scrollTop = top + ROW - list.clientHeight;
  }

  function sortBy(key: SortKey) {
    if (sortKey === key) sortDesc = !sortDesc;
    else {
      sortKey = key;
      sortDesc = false;
    }
  }

  function onRowClick(e: MouseEvent, entry: FsEntry) {
    onFocus();
    selection = clickSelect(names, selection, entry.name, { ctrl: e.ctrlKey || e.metaKey, shift: e.shiftKey });
    cursor = entry.name;
  }

  function onContext(e: MouseEvent, entry: FsEntry | null) {
    e.preventDefault();
    if (!session) return;
    // The keyboard already opened the menu; this is the event the Menu key fires after it.
    if (Date.now() - keyMenuAt < KEY_MENU_MS) {
      keyMenuAt = 0;
      return;
    }
    openMenuFor(entry, e.clientX, e.clientY);
  }

  /** The row menu for `entry` (selected like a right-click on it), or the empty-space menu. */
  function openMenuFor(entry: FsEntry | null, x: number, y: number) {
    onFocus();
    if (entry && !selection.selected.has(entry.name)) selectOnly(entry.name);
    if (!entry) selection = { selected: new Set(), anchor: null };
    menu = { x, y, label: "File actions", items: menuItems(entry) };
  }

  /** Shift+F10 or the Menu key: the menu of the cursor row, at that row. */
  async function openKeyMenu() {
    keyMenuAt = Date.now();
    const index = cursorIndex;
    const entry = index >= 0 ? visible[index] : null;
    if (entry) {
      scrollToName(entry.name);
      await tick();
    }
    const el = (entry && document.getElementById(rowId(index))) || list;
    if (!el) return;
    const r = el.getBoundingClientRect();
    openMenuFor(entry, r.left + 24, entry ? r.bottom : r.top + 8);
  }

  function menuItems(entry: FsEntry | null): (MenuItem | "separator")[] {
    const paths = selectedPaths;
    const items: (MenuItem | "separator")[] = [];
    if (entry && isDir(entry) && paths.length === 1) items.push(menuItem("Open", () => open(entry)));
    if (visible.some((e) => !isDir(e) && selection.selected.has(e.name))) {
      items.push(menuItem("Open", () => openSelected(false)), menuItem("Open with…", () => openSelected(true)));
    }
    if (paths.length) {
      items.push(menuItem("Copy to other side", () => onSend(paths, "copy")), menuItem("Move to other side", () => onSend(paths, "move")), "separator");
      if (paths.length === 1) items.push(menuItem("Rename", startRename));
      items.push(menuItem("Delete", startDelete, { danger: true }));
      if (session?.caps.chmod) items.push(menuItem("Permissions…", startPermissions));
      items.push(menuItem("Copy path", () => copyPaths(paths)), "separator");
    }
    items.push(menuItem("New folder", startMkdir), menuItem("Refresh", refresh));
    return items;
  }

  function copyPaths(paths: string[]) {
    navigator.clipboard.writeText(paths.map((p) => displayPath(p, windowsDisk)).join("\n")).catch((e) => {
      error = errorMessage(e);
      disconnected = false;
    });
  }

  function startMkdir() {
    if (!session) return;
    const id = session.id;
    // The pane can navigate while the dialog is open: act in the folder it was opened in.
    const at = dir;
    promptError = null;
    prompt = {
      title: "New folder",
      label: "Name",
      initial: "",
      confirm: "Create",
      submit: async (name) => {
        await api.fsMkdir(id, at, name);
        await refresh();
        if (dir === at) selectOnly(name);
      },
    };
  }

  function startRename() {
    const name = names.find((n) => selection.selected.has(n));
    if (!session || !name) return;
    const id = session.id;
    const at = dir;
    promptError = null;
    prompt = {
      title: "Rename",
      label: "New name",
      initial: name,
      confirm: "Rename",
      submit: async (next) => {
        await api.fsRename(id, joinPath(at, name), next);
        await refresh();
        if (dir === at) selectOnly(next);
      },
    };
  }

  async function submitPrompt(value: string) {
    if (!prompt) return;
    promptBusy = true;
    promptError = null;
    try {
      await prompt.submit(value);
      prompt = null;
      // After the dialog is gone: the list is inert while it is open.
      focusSoon();
    } catch (e) {
      promptError = errorMessage(e);
    } finally {
      promptBusy = false;
    }
  }

  function startDelete() {
    if (!selectedPaths.length) return;
    deleting = selectedPaths;
    deleteArmed = false;
    deleteError = null;
  }

  // First click arms the button, second click deletes.
  async function confirmDelete() {
    if (!session || !deleting) return;
    if (!deleteArmed) {
      deleteArmed = true;
      return;
    }
    deleteBusy = true;
    try {
      await api.fsRemove(session.id, deleting);
      deleting = null;
      await refresh();
      focus();
    } catch (e) {
      deleteError = errorMessage(e);
      deleteArmed = false;
    } finally {
      deleteBusy = false;
    }
  }

  function startPermissions() {
    const chosen = visible.filter((e) => selection.selected.has(e.name));
    if (!chosen.length) return;
    permError = null;
    permissions = { paths: selectedPaths, initial: initialMode(chosen.map((e) => ({ mode: e.mode, dir: isDir(e) }))), anyDir: chosen.some(isDir) };
  }

  async function applyPermissions(mode: number, recursive: boolean) {
    if (!session || !permissions) return;
    permBusy = true;
    try {
      await api.fsSetMode(session.id, permissions.paths, mode, recursive);
      permissions = null;
      await refresh();
      focus();
    } catch (e) {
      permError = errorMessage(e);
    } finally {
      permBusy = false;
    }
  }

  async function editPath() {
    typedPath = displayPath(dir, windowsDisk);
    editingPath = true;
    // Also from the keyboard (Ctrl+L, F4): the input takes the focus once it is there.
    await tick();
    pathInput?.focus();
    pathInput?.select();
  }

  /** The list got the focus: without a cursor, the first row gets it (not selected). */
  function onListFocus() {
    onFocus();
    if (cursor === null && names.length) cursor = names[0];
  }

  function rowId(index: number): string {
    return `${uid}-row-${index}`;
  }

  /** The sort state as the sort button says it: "sorted ascending", "not sorted". */
  function sortState(key: SortKey): string {
    return sortKey !== key ? "not sorted" : sortDesc ? "sorted descending" : "sorted ascending";
  }

  function submitTypedPath() {
    const path = normalizeTyped(typedPath);
    editingPath = false;
    focusSoon();
    if (path !== null) navigate(path);
  }

  function onKey(e: KeyboardEvent) {
    if (!session || prompt || deleting || permissions || menu) return;
    const index = cursor === null ? -1 : names.indexOf(cursor);
    const move = (to: number) => {
      if (!names.length) return;
      const name = names[Math.max(0, Math.min(names.length - 1, to))];
      if (e.shiftKey) {
        selection = clickSelect(names, selection, name, { ctrl: false, shift: true });
        cursor = name;
        scrollToName(name);
      } else {
        selectOnly(name);
      }
    };
    const page = Math.max(1, Math.floor((list?.clientHeight ?? ROW) / ROW) - 1);
    const key = e.key;
    const ctrl = e.ctrlKey || e.metaKey;
    if (ctrl && !e.shiftKey && !e.altKey && (key === "ArrowLeft" || key === "ArrowRight")) onSwitchPane();
    else if ((key === "F10" && e.shiftKey && !ctrl && !e.altKey) || key === "ContextMenu") openKeyMenu();
    else if ((ctrl && !e.shiftKey && !e.altKey && key.toLowerCase() === "l") || (key === "F4" && !ctrl && !e.shiftKey && !e.altKey)) {
      editPath();
    } else if (key === "ArrowDown") move(index + 1);
    else if (key === "ArrowUp") move(index < 0 ? 0 : index - 1);
    else if (key === "Home") move(0);
    else if (key === "End") move(names.length - 1);
    else if (key === "PageDown") move(index + page);
    else if (key === "PageUp") move(index - page);
    else if (isOpenKey(e) && index >= 0) {
      if (isDir(visible[index]) || selection.selected.size <= 1) open(visible[index]);
      else openSelected(false);
    }
    else if (key === "Backspace") up();
    else if (key === "F2") startRename();
    else if (key === "Delete") startDelete();
    else if (key === "F5" && !ctrl) {
      if (selectedPaths.length) onSend(selectedPaths, "copy");
    } else if (key === "F6" && !ctrl) {
      if (selectedPaths.length) onSend(selectedPaths, "move");
    } else if (key === "F7") startMkdir();
    // Tab and Shift+Tab are left alone: they move the focus out of the list.
    else if (ctrl && key.toLowerCase() === "a") {
      selection = { selected: new Set(names), anchor: names[0] ?? null };
    } else if (key.length === 1 && !e.ctrlKey && !e.altKey && !e.metaKey) {
      const now = Date.now();
      const extend = now - typedAt < TYPE_AHEAD_MS;
      typed = extend ? typed + key : key;
      typedAt = now;
      const found = typeAhead(names, typed, extend ? Math.max(index, 0) : index + 1);
      if (found >= 0) selectOnly(names[found]);
    } else {
      return;
    }
    // Also stops WebView2's own F5 (reload) and Ctrl+A (select page).
    e.preventDefault();
  }

  function onRowPointerDown(e: PointerEvent, entry: FsEntry) {
    if (e.button === 0) press = { x: e.clientX, y: e.clientY, name: entry.name };
  }

  function onPointerMove(e: PointerEvent) {
    if (!press) return;
    if (!(e.buttons & 1)) {
      press = null;
      return;
    }
    if (Math.hypot(e.clientX - press.x, e.clientY - press.y) < 5) return;
    if (!selection.selected.has(press.name)) selectOnly(press.name);
    press = null;
    // Keeps pointer events coming while the pointer is outside the window (dragging out).
    list?.setPointerCapture(e.pointerId);
    onDragStart(selectedPaths, e);
  }

  function rowTitle(entry: FsEntry): string {
    return entry.kind === "symlink" ? `${entry.name} → ${entry.link_target ?? "?"}` : entry.name;
  }
</script>

{#snippet row(entry: FsEntry, index: number, outside: boolean)}
  {@const selected = selection.selected.has(entry.name)}
  <!-- The list keeps the focus and points at the cursor row with aria-activedescendant. -->
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_interactive_supports_focus -->
  <div
    class="row"
    class:selected
    class:cursor={cursor === entry.name && focused}
    class:hidden-file={entry.hidden}
    class:outside
    id={rowId(index)}
    role="option"
    aria-selected={selected}
    aria-setsize={visible.length}
    aria-posinset={index + 1}
    aria-label={rowLabel(entry)}
    title={rowTitle(entry)}
    data-dir={isDir(entry) ? joinPath(dir, entry.name) : undefined}
    style:grid-template-columns={columns}
    style:top={outside ? `${index * ROW}px` : undefined}
    onclick={(e) => onRowClick(e, entry)}
    ondblclick={() => open(entry)}
    onpointerdown={(e) => onRowPointerDown(e, entry)}
    oncontextmenu={(e) => onContext(e, entry)}
  >
    <span class="name">
      <Icon name={isDir(entry) ? "folder" : "file"} />
      {#if entry.kind === "symlink"}<span class="link-mark"><Icon name="link" /></span>{/if}
      <span class="text">{entry.name}</span>
    </span>
    <span class="num">{isDir(entry) ? "" : formatSize(entry.size)}</span>
    <span>{formatDate(entry.modified)}</span>
    {#if showMode}<span class="mono">{entry.mode === null ? "" : modeString(entry.mode)}</span>{/if}
    {#if showOwner}<span class="dim">{entry.owner ?? ""}</span>{/if}
  </div>
{/snippet}

<section
  class="pane"
  class:focused
  class:drop={dropTarget}
  data-pane={side}
  aria-label={side === "left" ? "Local files" : "Remote files"}
>
  <div class="bar">
    <button class="icon" title="Back" aria-label="Back" disabled={!back.length} onclick={goBack}><Icon name="back" /></button>
    <button class="icon" title="Forward" aria-label="Forward" disabled={!forward.length} onclick={goForward}><Icon name="forward" /></button>
    <button class="icon" title="Up" aria-label="Up" disabled={dir === "/"} onclick={up}><Icon name="up" /></button>
    <button class="icon" title="Refresh" aria-label="Refresh" disabled={!session} onclick={refresh}><Icon name="refresh" /></button>
    {#if editingPath}
      <input
        class="path-input"
        aria-label="Path"
        bind:this={pathInput}
        bind:value={typedPath}
        spellcheck="false"
        onkeydown={(e) => {
          if (e.key === "Enter") submitTypedPath();
          else if (e.key === "Escape") {
            e.stopPropagation();
            editingPath = false;
            focusSoon();
          }
        }}
        onblur={() => (editingPath = false)}
      />
    {:else}
      <!-- Ctrl+L or F4 in the list types a path from the keyboard. -->
      <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
      <nav
        class="crumbs"
        aria-label="Location"
        title="Click to type a path (Ctrl+L)"
        onclick={(e) => {
          if ((e.target as HTMLElement).closest("button")) return;
          editPath();
        }}
      >
        {#each crumbs as crumb, i (crumb.path)}
          {#if i > 0}<span class="sep" aria-hidden="true">›</span>{/if}
          <button class="crumb" onclick={() => navigate(crumb.path)}>{crumb.label}</button>
        {/each}
      </nav>
    {/if}
    <button
      class="icon"
      title="More"
      aria-label="More"
      disabled={!session}
      onclick={(e) => {
        const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
        menu = {
          x: r.left,
          y: r.bottom + 4,
          label: "More",
          items: [
            menuItem(showHidden ? "Hide hidden files" : "Show hidden files", () => (showHidden = !showHidden)),
            menuItem("New folder", startMkdir),
          ],
        };
      }}
    >
      <Icon name="more" />
    </button>
  </div>

  {#if error}
    <div class="error-bar" role="alert">
      <span>{disconnected ? "Disconnected" : error}</span>
      {#if disconnected && onReconnect}<button onclick={onReconnect}>Reconnect</button>{/if}
      <button onclick={() => (error = null)}>Dismiss</button>
    </div>
  {/if}

  {#if !session}
    <div class="status">
      <p>{status ?? ""}</p>
      {#if onReconnect && status && !status.endsWith("…")}<button onclick={onReconnect}>Reconnect</button>{/if}
    </div>
  {:else}
    <div class="head" style:grid-template-columns={columns}>
      {#each SORT_COLUMNS as [key, label] (key)}
        <div class="col" class:num={key === "size"}>
          <button aria-label="{label}, {sortState(key)}" onclick={() => sortBy(key)}
            >{label}{#if sortKey === key}<span aria-hidden="true">{sortDesc ? " ↓" : " ↑"}</span>{/if}</button
          >
        </div>
      {/each}
      {#if showMode}<span>Permissions</span>{/if}
      {#if showOwner}<span>Owner</span>{/if}
    </div>
    <div class="list-wrap">
      <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
      <div
        class="list"
        role="listbox"
        aria-multiselectable="true"
        aria-label="Files"
        aria-activedescendant={cursorIndex >= 0 ? rowId(cursorIndex) : undefined}
        aria-keyshortcuts={LIST_KEYS}
        tabindex="0"
        bind:this={list}
        bind:clientHeight={viewHeight}
        onscroll={() => (scrollTop = list?.scrollTop ?? 0)}
        onkeydown={onKey}
        onfocus={onListFocus}
        onpointermove={onPointerMove}
        onpointerup={() => (press = null)}
        oncontextmenu={(e) => {
          if (!(e.target as HTMLElement).closest(".row")) onContext(e, null);
        }}
      >
        <div class="row-probe" bind:this={probe} aria-hidden="true"></div>
        <div style:height="{first * ROW}px"></div>
        {#each visible.slice(first, last) as entry, i (entry.name)}
          {@render row(entry, first + i, false)}
        {/each}
        <div style:height="{(visible.length - last) * ROW}px"></div>
        {#if cursorOutside}{@render row(visible[cursorIndex], cursorIndex, true)}{/if}
      </div>
      <div class="empty" role="status">
        {#if !loading && visible.length === 0}<p>This folder is empty.</p>{/if}
      </div>
    </div>
    <!-- Only "Loading…" is live: the count would be read on every Shift+Arrow. -->
    <div class="foot">
      <span>{visible.length} {visible.length === 1 ? "item" : "items"}</span>
      {#if selectedCount}
        <span>· {selectedCount} selected{selectedBytes ? ` (${formatSize(selectedBytes)})` : ""}</span>
      {/if}
      <span class="dim" role="status">{loading ? "· Loading…" : ""}</span>
    </div>
  {/if}
</section>

{#if menu && !locked}
  <ContextMenu x={menu.x} y={menu.y} label={menu.label} items={menu.items} onClose={closeMenu} />
{/if}

{#if prompt && !locked}
  <PromptDialog
    title={prompt.title}
    label={prompt.label}
    initial={prompt.initial}
    confirmLabel={prompt.confirm}
    error={promptError}
    busy={promptBusy}
    onSubmit={submitPrompt}
    onCancel={() => {
      prompt = null;
      focusSoon();
    }}
  />
{/if}

{#if deleting && !locked}
  <!-- Cancel has the focus; Delete takes two presses. -->
  <Modal
    role="alertdialog"
    labelledby="{uid}-delete-title"
    describedby="{uid}-delete-message"
    initialFocus="[data-autofocus]"
    busy={deleteBusy}
    onEscape={() => {
      deleting = null;
      focusSoon();
    }}
  >
    <div class="backdrop">
      <div class="card">
        <h3 id="{uid}-delete-title">Delete {deleting.length} {deleting.length === 1 ? "item" : "items"}?</h3>
        <p id="{uid}-delete-message">
          {deleting.length === 1 ? deleting[0] : `${deleting.length} items in ${dir}`}{deletingFolder
            ? ", including everything inside"
            : ""}. This cannot be undone.
        </p>
        {#if deleteError}<div class="error" role="alert">{deleteError}</div>{/if}
        <div class="buttons">
          <span class="spacer"></span>
          <button
            data-autofocus
            disabled={deleteBusy}
            onclick={() => {
              deleting = null;
              focusSoon();
            }}>Cancel</button
          >
          <button class="danger" class:armed={deleteArmed} disabled={deleteBusy} onclick={confirmDelete}>
            {deleteArmed ? "Delete?" : "Delete"}
          </button>
        </div>
        <div class="sr-only" role="status">{deleteArmed ? "Press Delete again to delete for good." : ""}</div>
      </div>
    </div>
  </Modal>
{/if}

{#if permissions && !locked}
  <PermissionsDialog
    count={permissions.paths.length}
    initial={permissions.initial}
    anyDir={permissions.anyDir}
    error={permError}
    busy={permBusy}
    onApply={applyPermissions}
    onCancel={() => {
      permissions = null;
      focusSoon();
    }}
  />
{/if}

<style>
  .pane {
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
    background: var(--term-bg);
    border: 1px solid transparent;
  }
  .pane.focused {
    border-color: var(--border);
  }
  .pane.drop {
    border-color: var(--accent);
    box-shadow: inset 0 0 0 1px var(--accent);
  }
  .bar {
    display: flex;
    align-items: center;
    gap: 2px;
    padding: 6px 8px;
    border-bottom: 1px solid var(--border);
  }
  button.icon {
    display: grid;
    place-items: center;
    width: 28px;
    height: 28px;
    padding: 0;
    border: none;
    background: none;
    color: var(--text-dim);
  }
  button.icon:hover:not(:disabled) {
    color: var(--text);
    background: var(--bg-hover);
  }
  .crumbs {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 2px;
    overflow: hidden;
    padding: 0 6px;
    cursor: text;
    white-space: nowrap;
  }
  .crumb {
    padding: 2px 4px;
    border: none;
    background: none;
    color: var(--text-dim);
  }
  .crumb:last-child {
    color: var(--text);
  }
  .sep {
    color: var(--text-dim);
    opacity: 0.6;
  }
  .path-input {
    flex: 1;
    min-width: 0;
    font-family: var(--font-mono);
  }
  .error-bar {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 10px;
    color: var(--danger);
    border-bottom: 1px solid var(--border);
  }
  .error-bar span {
    flex: 1;
    overflow-wrap: anywhere;
  }
  .status {
    flex: 1;
    display: grid;
    place-content: center;
    justify-items: center;
    gap: 10px;
    color: var(--text-dim);
  }
  .row-probe {
    position: absolute;
    visibility: hidden;
    pointer-events: none;
    width: 0;
    height: 2rem;
  }
  .head,
  .row {
    display: grid;
    align-items: center;
    gap: 8px;
    padding: 0 10px;
  }
  .head {
    height: 2rem;
    color: var(--text-dim);
    font-size: 12px;
    border-bottom: 1px solid var(--border);
  }
  .head .col {
    display: flex;
    min-width: 0;
  }
  .head button {
    justify-content: flex-start;
    padding: 0;
    border: none;
    background: none;
    color: inherit;
    font: inherit;
  }
  .num {
    text-align: right;
    justify-content: flex-end;
  }
  .list-wrap {
    position: relative;
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .list {
    position: relative;
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    outline: none;
  }
  .list:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: -2px;
  }
  .row {
    height: 2rem;
    user-select: none;
    cursor: default;
  }
  .row:hover {
    background: var(--bg-hover);
  }
  .row.selected {
    background: var(--sel);
    color: var(--sel-fg);
  }
  .row.selected .dim,
  .row.selected .link-mark {
    color: var(--sel-fg-dim);
  }
  .row.outside {
    position: absolute;
    left: 0;
    right: 0;
  }
  .row.cursor {
    box-shadow: inset 2px 0 0 var(--accent);
  }
  .row.selected.cursor {
    box-shadow: inset 2px 0 0 var(--sel-mark);
  }
  .row span {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .name {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
  }
  .text {
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .link-mark {
    display: grid;
    color: var(--text-dim);
    transform: scale(0.75);
  }
  .hidden-file {
    opacity: 0.6;
  }
  .mono {
    font-family: var(--font-mono);
    font-size: 12px;
  }
  .dim {
    color: var(--text-dim);
  }
  /* Over the list, so right-clicking the empty space still reaches it. */
  .empty {
    position: absolute;
    top: 0;
    left: 0;
    right: 0;
    pointer-events: none;
  }
  .empty p {
    margin: 0;
    padding: 16px;
    color: var(--text-dim);
  }
  .foot {
    display: flex;
    gap: 6px;
    padding: 4px 10px;
    font-size: 12px;
    color: var(--text-dim);
    border-top: 1px solid var(--border);
  }
  .backdrop {
    position: fixed;
    inset: 0;
    display: grid;
    place-items: center;
    background: var(--scrim);
    backdrop-filter: blur(var(--scrim-blur));
    z-index: 25;
  }
  .card {
    width: 420px;
    max-width: calc(100vw - 32px);
    display: grid;
    gap: 12px;
    padding: 24px;
    background: var(--bg-raised);
    backdrop-filter: blur(var(--popup-blur));
    border: 1px solid var(--border);
    border-radius: var(--radius-lg);
    box-shadow: 0 16px 48px rgba(0, 0, 0, 0.45);
  }
  .card h3 {
    margin: 0;
  }
  .card p {
    margin: 0;
    color: var(--text-dim);
    overflow-wrap: anywhere;
  }
  .buttons {
    display: flex;
    gap: 8px;
  }
  .spacer {
    flex: 1;
  }
  .danger.armed {
    border-color: var(--danger);
  }
</style>
