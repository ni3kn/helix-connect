<script lang="ts">
  import { onMount, untrack } from "svelte";
  import { Channel } from "@tauri-apps/api/core";
  import { getCurrentWebview } from "@tauri-apps/api/webview";
  import { api, errorMessage, isApiError } from "./api";
  import ConflictDialog from "./ConflictDialog.svelte";
  import { startDrag } from "@crabnebula/tauri-plugin-drag";
  import dragIcon from "../assets/drag.png?inline";
  import ConfirmDialog from "./ConfirmDialog.svelte";
  import { DragOut, dragOutText, type DragOutState } from "./dragOut";
  import { OPEN_LIMIT, uploadAskTitle, type TransferHandle, type TransferOptions, type TransferResult } from "./edits";
  import { Editor } from "./editor";
  import FilePane from "./FilePane.svelte";
  import { displayPath } from "./files";
  import HostKeyPrompt from "./HostKeyPrompt.svelte";
  import TransferPanel, { type Job } from "./TransferPanel.svelte";
  import { newId } from "./tree";
  import type {
    ConflictChoice,
    FsOpened,
    HostKeyDetails,
    HostRef,
    K8sTarget,
    NodeId,
    TransferConflict,
    TransferEvent,
    TransferMode,
  } from "./types";

  interface Props {
    nodeId: NodeId | null;
    /** A container's files instead of an SSH host's. */
    container?: { host: HostRef; name: string };
    /** A live WSL distribution's files instead of an SSH host's. */
    wsl?: { distro: string };
    /** A container in a pod instead of an SSH host. */
    k8s?: K8sTarget;
    /** `user@host`, shown while connecting. */
    connectingLabel: string;
    active: boolean;
    /** The vault is locked: an overlay covers the app, so dialogs here must not take focus. */
    locked: boolean;
    /** Out: jobs that are queued or running (a job waiting on a conflict is running). */
    busy?: number;
    /** Out: files of this tab open in an editor (their saves are uploaded). */
    editing?: number;
    /** Out: remote paths of edited files with a save that did not reach the server. */
    unsent?: string[];
    /** Out: upload questions waiting for an answer (the tab shows a mark). */
    asking?: number;
  }
  let { nodeId, container, wsl, k8s, connectingLabel, active, locked, busy = $bindable(), editing = $bindable(), unsent = $bindable(), asking = $bindable() }: Props = $props();

  type Side = "left" | "right";

  let local = $state<FsOpened | null>(null);
  let remote = $state<FsOpened | null>(null);
  let localStatus = $state<string | null>("Opening…");
  let remoteStatus = $state<string | null>(null);
  let focused = $state<Side>("right");
  let hostKey = $state<{ kind: "unknown" | "changed"; details: HostKeyDetails } | null>(null);
  let hostKeyBusy = $state(false);
  let hostKeyError = $state<string | null>(null);
  let jobs = $state<Job[]>([]);
  let panelOpen = $state(false);
  let conflicts = $state<{ key: string; conflict: TransferConflict; to: Side }[]>([]);
  $effect(() => {
    busy = jobs.filter((j) => !j.hidden && (j.status === "queued" || j.status === "running")).length;
  });
  let shownJobs = $derived(jobs.filter((j) => !j.hidden));
  let drag = $state<{
    from: Side;
    paths: string[];
    x: number;
    y: number;
    over: Side | null;
    move: boolean;
    /** The pointer is outside the window (or at its edge): dragging out. */
    outside: boolean;
  } | null>(null);
  let dragState = $state<DragOutState | null>(null);
  let askUpload = $state<{ name: string; answer: (upload: boolean) => void }[]>([]);
  let innerWidth = $state(window.innerWidth);
  let innerHeight = $state(window.innerHeight);
  let dropSide = $state<Side | null>(null);
  let notice = $state<string | null>(null);
  let leftPane: FilePane | undefined = $state();
  let rightPane: FilePane | undefined = $state();
  // Job key -> the id `transfer_start` returned (a promise: events can arrive first).
  const starts = new Map<string, Promise<number>>();
  // Job key -> what startTransfer's caller wants to hear about it.
  const hooks = new Map<string, { opts: TransferOptions; finish: (result: TransferResult) => void }>();
  // Job keys cancelled by the user or by a kind clash, not by a lock or a closing tab.
  const userCancelled = new Set<string>();
  let closed = false;
  // An openRemote call is in flight; a second one is ignored.
  let remoteBusy = false;
  // A conflict answer is in flight; the dialog buttons do nothing meanwhile.
  let resolving = false;
  const isWindows = navigator.userAgent.includes("Windows");
  /** A path as the user knows it: the local pane on Windows shows `C:\…`. */
  const shown = (path: string, side: Side) => displayPath(path, isWindows && side === "left");

  function sessionOf(side: Side): FsOpened | null {
    return side === "left" ? local : remote;
  }

  function paneOf(side: Side): FilePane | undefined {
    return side === "left" ? leftPane : rightPane;
  }

  /** Why a pane has no folder to transfer into. */
  function notReady(side: Side): string {
    return sessionOf(side) ? "That folder is not ready yet." : "The other side is not connected.";
  }

  function other(side: Side): Side {
    return side === "left" ? "right" : "left";
  }

  function isHostKeyDetails(d: unknown): d is HostKeyDetails {
    const v = d as HostKeyDetails | null;
    return typeof v?.host === "string" && typeof v.port === "number" && typeof v.key?.fingerprint === "string";
  }

  async function openLocal() {
    try {
      const opened = await api.fsOpen(null);
      if (closed) {
        api.fsClose(opened.id).catch(() => {});
        return;
      }
      local = opened;
      localStatus = null;
    } catch (e) {
      localStatus = errorMessage(e);
    }
  }

  async function openRemote() {
    if (remoteBusy || closed) return;
    remoteBusy = true;
    if (remote) api.fsClose(remote.id).catch(() => {});
    remote = null;
    hostKey = null;
    hostKeyBusy = false;
    hostKeyError = null;
    remoteStatus = `Connecting to ${connectingLabel}…`;
    try {
      const opened = container
        ? await api.fsOpenContainer(container.host, container.name)
        : wsl
          ? await api.fsOpenWsl(wsl.distro)
          : k8s
            ? await api.fsOpenK8s(k8s)
            : await api.fsOpen(nodeId);
      if (closed) {
        api.fsClose(opened.id).catch(() => {});
        return;
      }
      remote = opened;
      remoteStatus = null;
    } catch (e) {
      if (closed) return;
      if ((isApiError(e, "host_key_unknown") || isApiError(e, "host_key_changed")) && isHostKeyDetails(e.details)) {
        hostKey = { kind: e.code === "host_key_unknown" ? "unknown" : "changed", details: e.details };
        remoteStatus = "Waiting for the host key decision…";
      } else {
        remoteStatus = errorMessage(e);
      }
    } finally {
      remoteBusy = false;
    }
  }

  async function trustHostKey() {
    if (!hostKey) return;
    const { host, port, key } = hostKey.details;
    hostKeyBusy = true;
    try {
      await api.knownHostTrust(host, port, key.public_key);
      await openRemote();
    } catch (e) {
      hostKeyError = errorMessage(e);
      hostKeyBusy = false;
    }
  }

  async function forgetHostKey() {
    if (!hostKey) return;
    const { host, port } = hostKey.details;
    hostKeyBusy = true;
    try {
      // Reconnecting then asks to trust the new key, like a first connection.
      await api.knownHostForget(host, port);
      await openRemote();
    } catch (e) {
      hostKeyError = errorMessage(e);
      hostKeyBusy = false;
    }
  }

  function cancelHostKey() {
    hostKey = null;
    remoteStatus = "Not connected.";
  }

  interface StartOptions extends TransferOptions {
    /** The source session, when it is not the pane's (a drop from Explorer). */
    src?: FsOpened | null;
  }

  function startTransfer(
    from: Side,
    sources: string[],
    to: Side,
    targetDir: string,
    mode: TransferMode,
    opts: StartOptions = {},
  ): TransferHandle | null {
    const src = opts.src === undefined ? sessionOf(from) : opts.src;
    const dst = sessionOf(to);
    if (!sources.length) return null;
    if (!src || !dst) {
      notice = "The other side is not connected.";
      return null;
    }
    const key = newId();
    const first = sources[0].split("/").pop() ?? sources[0];
    jobs.push({
      key,
      label: opts.label ?? `${sources.length === 1 ? first : `${sources.length} items`} to ${shown(targetDir, to)}`,
      mode,
      hidden: opts.hidden ?? false,
      status: "queued",
      files: 0,
      bytes: 0,
      done: 0,
      file: "",
      started: 0,
      rate: 0,
      copied: 0,
      skipped: 0,
      failed: 0,
      failures: [],
      renamed: [],
      skippedItems: [],
      error: null,
    });
    if (!opts.hidden) panelOpen = true;
    let finish!: (result: TransferResult) => void;
    const done = new Promise<TransferResult>((resolve) => (finish = resolve));
    hooks.set(key, { opts, finish });
    const onEvent = new Channel<TransferEvent>();
    onEvent.onmessage = (event) => applyEvent(key, event, from, to, mode);
    const onConflict = new Channel<TransferConflict>();
    onConflict.onmessage = (conflict) => {
      if (closed) {
        // Nobody can answer any more; do not let the job hold a slot forever.
        cancelWaiting(key);
        return;
      }
      if (opts.autoReplace) {
        if (conflict.kinds_differ) userCancelled.add(key);
        answer(key, conflict.kinds_differ ? "cancel" : "replace");
        return;
      }
      conflicts.push({ key, conflict, to });
    };
    const started = api.transferStart(src.id, sources, dst.id, targetDir, mode, onEvent, onConflict);
    starts.set(key, started);
    started.catch((e) => {
      const job = jobs.find((j) => j.key === key);
      if (job) {
        job.status = "failed";
        job.error = errorMessage(e);
      }
      settle(key, { status: "failed", copied: 0 });
    });
    return {
      done,
      cancel: () => {
        const job = jobs.find((j) => j.key === key);
        if (job) cancelJob(job);
      },
    };
  }

  /** Tells the caller of startTransfer how job `key` ended, once. */
  function settle(key: string, result: TransferResult) {
    const hook = hooks.get(key);
    hooks.delete(key);
    hook?.finish({ ...result, byUser: userCancelled.delete(key) });
    if (hook?.opts.hidden) jobs = jobs.filter((j) => j.key !== key);
  }

  /** Answers a conflict without asking (uploads of edited files). */
  async function answer(key: string, choice: ConflictChoice) {
    try {
      const id = await starts.get(key);
      if (id !== undefined) await api.transferResolve(id, choice);
    } catch {
      cancelWaiting(key);
    }
  }

  const editor = new Editor({
    api: {
      stat: (path) =>
        remote ? api.fsStat(remote.id, path) : Promise.reject({ code: "disconnected", message: "Not connected" }),
      realpath: (path) =>
        remote ? api.fsRealpath(remote.id, path) : Promise.reject({ code: "disconnected", message: "Not connected" }),
      tempDirCreate: api.tempDirCreate,
      tempDirRemove: api.tempDirRemove,
      openPath: api.openPath,
      watch: (path, onChange) => {
        const channel = new Channel<null>();
        channel.onmessage = () => onChange();
        return api.editWatch(path, channel);
      },
      unwatch: api.editUnwatch,
    },
    locked: () => locked,
    download: (path, dir, opts) => startTransfer("right", [path], "left", dir, "copy", opts),
    upload: (path, dir, opts) => startTransfer("left", [path], "right", dir, "copy", opts),
    confirmUpload: (name) => new Promise<boolean>((resolve) => askUpload.push({ name, answer: resolve })),
    notice: (message) => (notice = message),
    onCount: (count) => (editing = count),
    onUnsent: (names) => (unsent = names),
  });

  const dragOut = new DragOut({
    tempDirCreate: api.tempDirCreate,
    tempDirRemove: api.tempDirRemove,
    toNative: api.fsToNative,
    download: (sources, dir, opts) => startTransfer("right", sources, "left", dir, "copy", opts),
    startDrag: (native) => startDrag({ item: native, icon: dragIcon }),
    handOff: () => stopDrag(),
    notice: (message) => (notice = message),
    onState: (state) => (dragState = state),
  });

  // Saves made while locked are uploaded after the unlock.
  $effect(() => {
    if (!locked) untrack(() => editor.unlocked());
  });

  $effect(() => {
    asking = askUpload.length;
  });

  function answerUpload(upload: boolean) {
    const first = askUpload.shift();
    first?.answer(upload);
  }

  /** Opens files in their programs: remote ones through the editor, local ones directly. */
  function openFiles(side: Side, paths: string[], choose: boolean) {
    if (paths.length > OPEN_LIMIT) {
      notice = `Open at most ${OPEN_LIMIT} files at once`;
      return;
    }
    if (side === "right") {
      void editor.open(paths, choose);
      return;
    }
    for (const path of paths) api.openPath(path, choose).catch((e) => (notice = errorMessage(e)));
  }

  /** Within this many pixels of the window's edge counts as outside (no capture needed). */
  const EDGE = 3;

  function isOutside(x: number, y: number): boolean {
    return x < EDGE || y < EDGE || x >= window.innerWidth - EDGE || y >= window.innerHeight - EDGE;
  }

  function applyEvent(key: string, event: TransferEvent, from: Side, to: Side, mode: TransferMode) {
    const job = jobs.find((j) => j.key === key);
    if (!job) return;
    switch (event.type) {
      case "planned":
        job.files = event.files;
        job.bytes = event.bytes;
        job.status = "running";
        job.started = Date.now();
        hooks.get(key)?.opts.onPlanned?.(event.bytes);
        break;
      case "progress": {
        job.done = event.done;
        job.bytes = Math.max(job.bytes, event.total);
        job.file = event.file;
        const secs = (Date.now() - job.started) / 1000;
        job.rate = secs > 0.5 ? event.done / secs : 0;
        hooks.get(key)?.opts.onProgress?.(event.done, event.total);
        break;
      }
      case "renamed":
        job.renamed.push({ from: event.from, to: event.to });
        hooks.get(key)?.opts.onRenamed?.(event.from, event.to);
        break;
      case "skipped":
        job.skippedItems.push({ path: displayPath(event.path, isWindows), reason: event.reason });
        break;
      case "failed":
        job.failures.push({ path: displayPath(event.path, isWindows), message: event.message });
        break;
      case "finished":
        job.copied = event.copied;
        job.skipped = event.skipped;
        job.failed = event.failed;
        job.status = event.cancelled ? "cancelled" : event.failed ? "failed" : "done";
        conflicts = conflicts.filter((c) => c.key !== key);
        // Copies prepared for dragging out may be out of date now.
        if (!job.hidden && to === "right") dragOut.invalidate();
        if (!job.hidden) {
          paneOf(to)?.refresh();
          if (mode === "move" && from !== to) paneOf(from)?.refresh();
        }
        settle(key, { status: job.status as TransferResult["status"], copied: event.copied });
        break;
    }
  }

  async function resolveConflict(choice: ConflictChoice) {
    const current = conflicts[0];
    if (!current || resolving) return;
    resolving = true;
    try {
      const id = await starts.get(current.key);
      if (id !== undefined) await api.transferResolve(id, choice);
      conflicts = conflicts.filter((c) => c !== current);
    } catch (e) {
      // While locked the answer cannot be given; the conflict stays queued and shows again after unlock.
      if (isApiError(e, "vault_locked")) return;
      conflicts = conflicts.filter((c) => c !== current);
      const job = jobs.find((j) => j.key === current.key);
      if (job && job.status !== "done" && job.status !== "failed" && job.status !== "cancelled") {
        const message = errorMessage(e);
        job.failures.push({ path: shown(current.conflict.path, current.to), message });
      }
    } finally {
      resolving = false;
    }
  }

  /** Answers `cancel` for the job `key`, which waits on a conflict nobody can answer. */
  async function cancelWaiting(key: string) {
    try {
      const id = await starts.get(key);
      if (id === undefined) return;
      try {
        await api.transferResolve(id, "cancel");
      } catch {
        // Locked or already ended; cancelling works without the vault.
        await api.transferCancel(id);
      }
    } catch {
      // The job ended meanwhile.
    }
  }

  async function cancelJob(job: Job) {
    try {
      const id = await starts.get(job.key);
      if (id !== undefined) await api.transferCancel(id);
    } catch {
      // Already finished.
    }
  }

  /** Cancel in the transfer panel. */
  function cancelByUser(job: Job) {
    userCancelled.add(job.key);
    void cancelJob(job);
  }

  function clearFinished() {
    jobs = jobs.filter((j) => j.status === "queued" || j.status === "running");
  }

  function send(from: Side, paths: string[], mode: TransferMode) {
    const target = paneOf(other(from))?.currentDir();
    if (target) startTransfer(from, paths, other(from), target, mode);
    else notice = notReady(other(from));
  }

  function sideAt(x: number, y: number): Side | null {
    const pane = document.elementFromPoint(x, y)?.closest<HTMLElement>("[data-pane]")?.dataset.pane;
    return pane === "left" || pane === "right" ? pane : null;
  }

  function dirAt(x: number, y: number): string | null {
    return document.elementFromPoint(x, y)?.closest<HTMLElement>("[data-dir]")?.dataset.dir ?? null;
  }

  function onDragStart(from: Side, paths: string[], e: PointerEvent) {
    drag = { from, paths, x: e.clientX, y: e.clientY, over: null, move: e.shiftKey, outside: false };
    if (from === "right" && remote) dragOut.begin(remote.id, paths);
    window.addEventListener("pointermove", onDragMove);
    window.addEventListener("pointerup", onDragEnd);
    window.addEventListener("pointercancel", stopDrag);
    window.addEventListener("keydown", onDragKey, true);
  }

  function stopDrag() {
    if (drag?.from === "right") dragOut.end();
    drag = null;
    window.removeEventListener("pointermove", onDragMove);
    window.removeEventListener("pointerup", onDragEnd);
    window.removeEventListener("pointercancel", stopDrag);
    window.removeEventListener("keydown", onDragKey, true);
  }

  function onDragMove(e: PointerEvent) {
    if (!drag) return;
    if (!(e.buttons & 1)) {
      stopDrag();
      return;
    }
    drag.x = e.clientX;
    drag.y = e.clientY;
    drag.move = e.shiftKey;
    const outside = isOutside(e.clientX, e.clientY);
    if (drag.from === "right" && outside !== drag.outside) {
      drag.outside = outside;
      // May hand the drag to the OS, which ends the in-app drag (stopDrag).
      if (outside) dragOut.leave();
      else dragOut.enter();
      if (!drag) return;
    }
    drag.over = outside ? null : sideAt(e.clientX, e.clientY);
  }

  function onDragKey(e: KeyboardEvent) {
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      stopDrag();
    }
  }

  function onDragEnd(e: PointerEvent) {
    const d = drag;
    stopDrag();
    if (!d || d.outside) return;
    const side = sideAt(e.clientX, e.clientY);
    if (!side) return;
    const folder = dirAt(e.clientX, e.clientY);
    // Within one pane only a drop on a folder means something.
    if (side === d.from && !folder) return;
    const target = folder ?? paneOf(side)?.currentDir();
    if (!target) {
      notice = notReady(side);
      return;
    }
    if (d.paths.includes(target)) return;
    startTransfer(d.from, d.paths, side, target, e.shiftKey ? "move" : "copy");
  }

  async function dropFromExplorer(paths: string[], side: Side, folder: string | null) {
    if (!local) return;
    try {
      const sources = await api.fsFromNative(paths);
      const target = folder ?? paneOf(side)?.currentDir();
      if (target) startTransfer("left", sources, side, target, "copy", { src: local });
      else notice = notReady(side);
    } catch (e) {
      notice = errorMessage(e);
    }
  }

  function switchPane() {
    focused = other(focused);
    paneOf(focused)?.focus();
  }

  onMount(() => {
    openLocal();
    openRemote();
    const unlisten = getCurrentWebview().onDragDropEvent((event) => {
      if (!active) return;
      const p = event.payload;
      if (p.type === "leave") {
        dropSide = null;
        return;
      }
      const x = p.position.x / window.devicePixelRatio;
      const y = p.position.y / window.devicePixelRatio;
      const side = sideAt(x, y);
      if (p.type === "drop") {
        dropSide = null;
        if (side) dropFromExplorer(p.paths, side, dirAt(x, y));
      } else {
        dropSide = side;
      }
    });
    return () => {
      closed = true;
      stopDrag();
      editor.close();
      dragOut.dispose();
      for (const ask of askUpload) ask.answer(false);
      askUpload = [];
      for (const key of [...hooks.keys()]) settle(key, { status: "cancelled", copied: 0 });
      for (const key of new Set(conflicts.map((c) => c.key))) cancelWaiting(key);
      conflicts = [];
      // The tab closes: the user confirmed that its transfers stop.
      for (const job of jobs) if (job.status === "queued" || job.status === "running") cancelJob(job);
      unlisten.then((f) => f());
      if (local) api.fsClose(local.id).catch(() => {});
      if (remote) api.fsClose(remote.id).catch(() => {});
    };
  });
</script>

<svelte:window bind:innerWidth bind:innerHeight />

<div class="browser" class:hidden={!active}>
  {#if notice}
    <div class="notice" role="alert">
      <span>{notice}</span>
      <button onclick={() => (notice = null)}>Dismiss</button>
    </div>
  {/if}
  <div class="panes">
    <FilePane
      bind:this={leftPane}
      side="left"
      session={local}
      status={localStatus}
      rootLabel={isWindows ? "This PC" : "/"}
      windowsDisk={isWindows}
      focused={focused === "left"}
      dropTarget={dropSide === "left" || (drag !== null && drag.over === "left" && drag.from !== "left")}
      onFocus={() => (focused = "left")}
      onSend={(paths, mode) => send("left", paths, mode)}
      onOpenFiles={(paths, choose) => openFiles("left", paths, choose)}
      onDragStart={(paths, e) => onDragStart("left", paths, e)}
      onSwitchPane={switchPane}
      {locked}
      onReconnect={null}
    />
    <FilePane
      bind:this={rightPane}
      side="right"
      session={remote}
      status={remoteStatus}
      rootLabel="/"
      focused={focused === "right"}
      dropTarget={dropSide === "right" || (drag !== null && drag.over === "right" && drag.from !== "right")}
      onFocus={() => (focused = "right")}
      onSend={(paths, mode) => send("right", paths, mode)}
      onOpenFiles={(paths, choose) => openFiles("right", paths, choose)}
      onDragStart={(paths, e) => onDragStart("right", paths, e)}
      onSwitchPane={switchPane}
      {locked}
      onReconnect={openRemote}
      onRefresh={() => dragOut.invalidate()}
    />
  </div>
  <TransferPanel
    jobs={shownJobs}
    open={panelOpen}
    onToggle={() => (panelOpen = !panelOpen)}
    onCancel={cancelByUser}
    onClear={clearFinished}
  />
  {#if drag}
    <div
      class="ghost"
      style:left="{Math.max(0, Math.min(drag.x + 14, innerWidth - 300))}px"
      style:top="{Math.max(0, Math.min(drag.y + 14, innerHeight - 36))}px"
    >
      {#if drag.outside && dragState}
        {dragOutText(dragState)}
      {:else}
        {drag.move ? "Move" : "Copy"}
        {drag.paths.length === 1 ? (drag.paths[0].split("/").pop() ?? "") : `${drag.paths.length} items`}
      {/if}
    </div>
  {/if}
  <!-- A modal over the whole window, so only while this tab is shown and the vault is unlocked. -->
  {#if hostKey && active && !locked}
    <HostKeyPrompt
      kind={hostKey.kind}
      details={hostKey.details}
      busy={hostKeyBusy}
      error={hostKeyError}
      onTrust={trustHostKey}
      onForget={forgetHostKey}
      onCancel={cancelHostKey}
    />
  {/if}
  {#if conflicts.length && active && !locked}
    {#key conflicts[0]}
      <ConflictDialog
        conflict={conflicts[0].conflict}
        windowsDisk={isWindows && conflicts[0].to === "left"}
        onChoose={resolveConflict}
      />
    {/key}
  {/if}
  {#if askUpload.length && active && !locked}
    {#key askUpload[0]}
      <ConfirmDialog
        title={uploadAskTitle(askUpload[0].name, connectingLabel)}
        message="It changed since you opened it. Upload your version anyway?"
        confirmLabel="Upload anyway"
        cancelLabel="Keep server version"
        onConfirm={() => answerUpload(true)}
        onCancel={() => answerUpload(false)}
      />
    {/key}
  {/if}
</div>

<style>
  .browser {
    position: relative;
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .hidden {
    display: none;
  }
  .panes {
    flex: 1;
    min-height: 0;
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 1px;
    background: var(--border);
  }
  .notice {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 6px 12px;
    color: var(--danger);
  }
  .notice span {
    flex: 1;
  }
  .ghost {
    position: fixed;
    z-index: 40;
    pointer-events: none;
    padding: 4px 10px;
    border-radius: var(--radius);
    background: var(--bg-raised);
    border: 1px solid var(--accent);
    font-size: 12px;
    white-space: nowrap;
  }
</style>
