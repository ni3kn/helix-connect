<script lang="ts">
  import { onMount, tick } from "svelte";
  import { Channel } from "@tauri-apps/api/core";
  import { api, errorMessage } from "./api";
  import HostKeyPrompt from "./HostKeyPrompt.svelte";
  import PromptDialog from "./PromptDialog.svelte";
  import RdpCertPrompt from "./RdpCertPrompt.svelte";
  import { CTRL_ALT_DEL, WIN_KEY, keyEvents } from "./rdpKeys";
  import { decodeMessage } from "./rdpProtocol";
  import { CursorCache, WheelAccumulator, cssScale, phaseAfterError, serverSize, statusText, toServer, type CursorBitmap, type RdpPhase } from "./rdp";
  import { newId } from "./tree";
  import type { ApiError, DesktopSize, LockKeys, NodeId, RdpInput } from "./types";

  interface Props {
    nodeId: NodeId;
    /** The entry's name, for the canvas label. */
    name: string;
    /** `user@host`, shown while connecting and in the prompts. */
    connectingLabel: string;
    /** The entry has a saved password: the prompt offers to update it. */
    hasSavedPassword: boolean;
    active: boolean;
    locked: boolean;
    /** Reconnect: App remounts the view. */
    onRestart: () => void;
    /** The status bar text, or null. */
    onStatus: (text: string | null) => void;
    /** Ctrl+Alt+Home: the focus goes to the tab bar. */
    onLeave: () => void;
    /** After the typed password was saved (`failure` null) or could not be saved. */
    onSaved?: (failure: string | null) => void;
  }
  let { nodeId, name, connectingLabel, hasSavedPassword, active, locked, onRestart, onStatus, onLeave, onSaved }: Props = $props();

  /** The tab's new size goes to the server this long after the last change. */
  const RESIZE_DEBOUNCE_MS = 300;

  let pane: HTMLDivElement;
  let box: HTMLDivElement;
  let canvas: HTMLCanvasElement;
  let ctx: CanvasRenderingContext2D | null = null;

  let phase = $state<RdpPhase>({ phase: "connecting" });
  let promptBusy = $state(false);
  let promptError = $state<string | null>(null);
  let security = $state<"tls" | "nla" | null>(null);
  let desk = $state<DesktopSize>({ width: 1024, height: 768 });
  let resizable = $state(true);
  let clipboardOk = $state(true);
  let announce = $state("");
  let canvasCss = $state({ width: 0, height: 0 });

  let sessionId: number | null = null;
  let openId: string | null = null;
  let destroyed = false;
  let toldCapture = false;
  let sentLocks: LockKeys | null = null;
  let locks: LockKeys = { caps: false, num: false, scroll: false };
  let resizeTimer: ReturnType<typeof setTimeout> | undefined;
  let pendingMove: { x: number; y: number } | null = null;
  let moveFrame = 0;
  /** A prompt was confirmed: the focus goes to the overlay even if the dialog gave it to the tab button. */
  let refocusOverlay = false;
  /** DOM numbers of the mouse buttons that are down. */
  const buttonsDown = new Set<number>();
  const wheel = new WheelAccumulator();
  const cursors = new CursorCache(cursorPng);

  /** A server cursor as a PNG data URL (through an offscreen canvas). */
  function cursorPng(c: CursorBitmap): string {
    const off = document.createElement("canvas");
    off.width = c.width;
    off.height = c.height;
    off.getContext("2d")?.putImageData(new ImageData(new Uint8ClampedArray(c.data), c.width, c.height), 0, 0);
    return off.toDataURL("image/png");
  }

  function send(events: RdpInput[]) {
    if (sessionId === null || phase.phase !== "connected" || events.length === 0) return;
    api.rdpInput(sessionId, events).catch(() => {});
  }

  /** Sizes the canvas in CSS pixels: 1:1 on device pixels, or smaller to fit. */
  function layout() {
    if (!box) return;
    const scale = cssScale({ width: box.clientWidth, height: box.clientHeight }, desk, devicePixelRatio);
    canvasCss = { width: desk.width * scale, height: desk.height * scale };
  }

  function wantedSize() {
    return serverSize(box.clientWidth, box.clientHeight, devicePixelRatio);
  }

  function onBoxResize() {
    layout();
    clearTimeout(resizeTimer);
    resizeTimer = setTimeout(() => {
      if (destroyed || !box) return;
      const wanted = wantedSize();
      if (!wanted || sessionId === null || !resizable || phase.phase !== "connected") return;
      if (wanted.size.width === desk.width && wanted.size.height === desk.height) return;
      api.rdpResize(sessionId, wanted.size, wanted.scale).catch(() => {});
    }, RESIZE_DEBOUNCE_MS);
  }

  function setDesktop(size: DesktopSize) {
    desk = size;
    canvas.width = size.width;
    canvas.height = size.height;
    layout();
    if (security) onStatus(statusText(size, security));
  }

  function handle(buf: ArrayBuffer) {
    let msg: ReturnType<typeof decodeMessage>;
    try {
      msg = decodeMessage(buf);
    } catch {
      // A truncated or malformed message: ignore it, but a frame still gives its credit back.
      if (new Uint8Array(buf)[0] === 1 && sessionId !== null) api.rdpAck(sessionId).catch(() => {});
      return;
    }
    switch (msg.type) {
      case "frame":
        for (const r of msg.rects) if (r.w > 0 && r.h > 0) ctx?.putImageData(new ImageData(r.data, r.w, r.h), r.x, r.y);
        if (sessionId !== null) api.rdpAck(sessionId).catch(() => {});
        break;
      case "desktopSize":
        setDesktop({ width: msg.width, height: msg.height });
        break;
      case "cursor":
        canvas.style.cursor = cursors.css(msg);
        break;
      case "cursorHidden":
        canvas.style.cursor = "none";
        break;
      case "cursorDefault":
        canvas.style.cursor = "default";
        break;
      case "clipboardUnavailable":
        clipboardOk = false;
        break;
    }
  }

  /** Opens the session; `password` comes from the prompt. */
  function connect(password: string | null, savePassword: boolean) {
    phase = { phase: "connecting" };
    const wanted = wantedSize() ?? { size: desk, scale: 100 };
    const onData = new Channel<ArrayBuffer>();
    // Messages that come before `rdpOpen` resolves wait for the session id and size.
    let early: ArrayBuffer[] | null = [];
    onData.onmessage = (buf) => (early ? early.push(buf) : handle(buf));
    const onEnded = new Channel<ApiError | null>();
    // The backend may report the end before `rdpOpen` resolves.
    let endedEarly = false;
    onEnded.onmessage = (e) => {
      if (destroyed) return;
      endedEarly = true;
      sessionId = null;
      const reason = e ? errorMessage(e) : "Session ended";
      phase = { phase: "ended", reason };
      announce = reason;
      onStatus(null);
    };
    const mine = newId();
    openId = mine;
    api
      .rdpOpen(nodeId, mine, wanted.size, wanted.scale, password, savePassword, onData, onEnded)
      .then(async (opened) => {
        openId = null;
        // The password is saved in the vault (the entry has a new reference), or it failed.
        if (savePassword && password) onSaved?.(opened.passwordSaveError);
        if (destroyed) {
          api.rdpClose(opened.sessionId).catch(() => {});
          return;
        }
        if (endedEarly) {
          // The session already ended: keep the ended phase.
          promptBusy = false;
          return;
        }
        sessionId = opened.sessionId;
        security = opened.security;
        resizable = opened.resizable;
        phase = { phase: "connected" };
        promptBusy = false;
        setDesktop(opened.size);
        for (const buf of early ?? []) handle(buf);
        early = null;
        announce = "Connected";
        await tick();
        if (destroyed) return;
        if (active && !locked) canvas.focus();
        // The canvas may have had the focus before the session existed: tell the server now.
        if (document.activeElement === canvas && sentLocks === null) onFocus();
        // The tab may have changed size while connecting.
        onBoxResize();
      })
      .catch((e) => {
        openId = null;
        // The backend saves the password before the session exists: the entry may have a new reference.
        if (savePassword && password) onSaved?.(null);
        if (destroyed) return;
        promptBusy = false;
        promptError = null;
        phase = phaseAfterError(e);
        if (phase.phase === "password") promptError = phase.error;
        if (phase.phase === "ended") announce = phase.reason;
      });
  }

  function cancelConnect() {
    if (openId) api.rdpCancel(openId).catch(() => {});
  }

  async function trustHostKey() {
    if (phase.phase !== "hostKey") return;
    const { host, port, key } = phase.details;
    promptBusy = true;
    try {
      await api.knownHostTrust(host, port, key.public_key);
      if (destroyed) return;
      refocusOverlay = true;
      connect(null, false);
    } catch (e) {
      if (destroyed) return;
      promptError = errorMessage(e);
      promptBusy = false;
    }
  }

  async function forgetHostKey() {
    if (phase.phase !== "hostKey") return;
    const { host, port } = phase.details;
    promptBusy = true;
    try {
      await api.knownHostForget(host, port);
      if (destroyed) return;
      refocusOverlay = true;
      connect(null, false);
    } catch (e) {
      if (destroyed) return;
      promptError = errorMessage(e);
      promptBusy = false;
    }
  }

  async function trustCert(replace: boolean) {
    if (phase.phase !== "cert") return;
    promptBusy = true;
    try {
      await api.rdpCertTrust(nodeId, phase.details.sha256, replace);
      if (destroyed) return;
      refocusOverlay = true;
      connect(null, false);
    } catch (e) {
      if (destroyed) return;
      promptError = errorMessage(e);
      promptBusy = false;
    }
  }

  function submitPassword(password: string, save: boolean) {
    promptBusy = true;
    refocusOverlay = true;
    connect(password, save);
  }

  function notConnected() {
    promptError = null;
    refocusOverlay = true;
    phase = { phase: "ended", reason: "Not connected" };
  }

  function readLocks(e: KeyboardEvent | PointerEvent) {
    locks = { caps: e.getModifierState("CapsLock"), num: e.getModifierState("NumLock"), scroll: e.getModifierState("ScrollLock") };
    // The lock keys changed outside the canvas: tell the server.
    if (sessionId !== null && document.activeElement === canvas && sentLocks && !sameLocks(sentLocks, locks)) focusSession();
  }

  const sameLocks = (a: LockKeys, b: LockKeys) => a.caps === b.caps && a.num === b.num && a.scroll === b.scroll;

  function focusSession() {
    if (sessionId === null) return;
    sentLocks = locks;
    api.rdpFocus(sessionId, locks).catch(() => {});
  }

  function onFocus() {
    // Only a connected session takes the keyboard.
    if (phase.phase !== "connected") return;
    if (!toldCapture) {
      toldCapture = true;
      announce = "Keyboard captured — Ctrl+Alt+Home to release";
    }
    focusSession();
  }

  function onBlur() {
    sentLocks = null;
    if (sessionId !== null) api.rdpBlur(sessionId).catch(() => {});
  }

  function onKey(e: KeyboardEvent, down: boolean) {
    // Before the session exists and after it ended, keys (Tab included) stay with Helix.
    if (phase.phase !== "connected") return;
    e.preventDefault();
    if (down && e.ctrlKey && e.altKey && e.code === "Home") {
      // Like mstsc: the keyboard goes back to Helix.
      canvas.blur();
      onLeave();
      return;
    }
    readLocks(e);
    send(keyEvents(e, down));
  }

  /** The pointer in desktop pixels, or null while the canvas has no size (toServer would give NaN). */
  function position(e: PointerEvent): { x: number; y: number } | null {
    const rect = canvas.getBoundingClientRect();
    if (rect.width === 0 || rect.height === 0) return null;
    return toServer(e.clientX, e.clientY, rect, desk);
  }

  function flushMove() {
    moveFrame = 0;
    if (pendingMove) send([{ type: "move", ...pendingMove }]);
    pendingMove = null;
  }

  function onPointerMove(e: PointerEvent) {
    pendingMove = position(e);
    if (!pendingMove) return;
    // One move per animation frame.
    if (!moveFrame) moveFrame = requestAnimationFrame(flushMove);
  }

  function onPointerButton(e: PointerEvent, down: boolean) {
    if (phase.phase !== "connected") return;
    e.preventDefault();
    const at = position(e);
    if (down) {
      if (!at) return;
      canvas.focus();
      canvas.setPointerCapture(e.pointerId);
      readLocks(e);
      buttonsDown.add(e.button);
    } else {
      // Always release a button that is down, even if the canvas has no size now.
      if (!buttonsDown.delete(e.button)) return;
    }
    cancelAnimationFrame(moveFrame);
    moveFrame = 0;
    pendingMove = null;
    const button: RdpInput = { type: "button", button: e.button, down };
    send(at ? [{ type: "move", ...at }, button] : [button]);
  }

  /** The pointer was cancelled or lost its capture: release what is down. */
  function releaseButtons() {
    const events: RdpInput[] = [...buttonsDown].map((button) => ({ type: "button", button, down: false }));
    buttonsDown.clear();
    send(events);
  }

  function onWheel(e: WheelEvent) {
    e.preventDefault();
    const rect = canvas.getBoundingClientRect();
    if (rect.width === 0 || rect.height === 0) return;
    send(wheel.push(e));
  }

  function toolbarKeys(events: RdpInput[]) {
    send(events);
    if (!destroyed) canvas.focus();
  }

  onMount(() => {
    // Opaque: a pixel the server never painted must not show through (putImageData keeps alpha).
    ctx = canvas.getContext("2d", { alpha: false });
    layout();
    connect(null, false);
    const observer = new ResizeObserver(onBoxResize);
    observer.observe(box);
    // A DPI change fires a window resize.
    window.addEventListener("resize", onBoxResize);
    canvas.addEventListener("wheel", onWheel, { passive: false });
    return () => {
      destroyed = true;
      observer.disconnect();
      window.removeEventListener("resize", onBoxResize);
      canvas.removeEventListener("wheel", onWheel);
      clearTimeout(resizeTimer);
      cancelAnimationFrame(moveFrame);
      if (openId) api.rdpCancel(openId).catch(() => {});
      if (sessionId !== null) api.rdpClose(sessionId).catch(() => {});
      onStatus(null);
    };
  });

  $effect(() => {
    if (active && !locked && phase.phase === "connected") {
      const frame = requestAnimationFrame(() => {
        if (destroyed) return;
        onBoxResize();
        canvas.focus();
      });
      return () => cancelAnimationFrame(frame);
    }
  });

  $effect(() => {
    // A button that had the focus is gone with its phase: the focus goes to the overlay's button.
    const showsOverlay = phase.phase === "connecting" || phase.phase === "ended";
    if (!showsOverlay) return;
    const force = refocusOverlay;
    refocusOverlay = false;
    tick().then(() => {
      if (destroyed || !active || locked) return;
      const now = document.activeElement;
      const here = !now || now === document.body || pane.contains(now);
      if (!here && !force) return;
      pane.querySelector<HTMLElement>("[data-primary]")?.focus();
    });
  });

  $effect(() => {
    // Locking takes the keyboard away from the server.
    if (locked && document.activeElement === canvas) canvas.blur();
  });
</script>

<div class="pane" class:hidden={!active} bind:this={pane}>
  <div class="toolbar" role="group" aria-label="Remote desktop controls">
    <button type="button" disabled={phase.phase !== "connected"} onclick={() => toolbarKeys(CTRL_ALT_DEL)}>Ctrl+Alt+Del</button>
    <button type="button" disabled={phase.phase !== "connected"} onclick={() => toolbarKeys(WIN_KEY)}>Win</button>
    {#if phase.phase === "connected"}
      <span class="info">{desk.width}×{desk.height}{resizable ? "" : " (fixed)"}</span>
      {#if security}<span class="badge">{security.toUpperCase()}</span>{/if}
      {#if !clipboardOk}<span class="info" title="A clipboard action failed; copy and paste may not work in this session.">Clipboard unavailable</span>{/if}
    {/if}
    <span class="spacer"></span>
    {#if phase.phase === "ended"}<button type="button" class="primary" onclick={onRestart}>Reconnect</button>{/if}
  </div>
  <div class="screen" bind:this={box}>
    <!-- The canvas takes every key, like a remote desktop window: role="application" says so. -->
    <!-- svelte-ignore a11y_no_interactive_element_to_noninteractive_role -->
    <canvas
      bind:this={canvas}
      data-rdp
      tabindex={phase.phase === "connected" ? 0 : -1}
      data-captured={phase.phase === "connected" ? "" : undefined}
      role="application"
      aria-label="Remote desktop {name}"
      style:width="{canvasCss.width}px"
      style:height="{canvasCss.height}px"
      class:dim={phase.phase !== "connected"}
      onkeydown={(e) => onKey(e, true)}
      onkeyup={(e) => onKey(e, false)}
      onfocus={onFocus}
      onblur={onBlur}
      onpointermove={onPointerMove}
      onpointerdown={(e) => onPointerButton(e, true)}
      onpointerup={(e) => onPointerButton(e, false)}
      onpointercancel={releaseButtons}
      onlostpointercapture={releaseButtons}
      oncontextmenu={(e) => e.preventDefault()}
    ></canvas>
    {#if phase.phase === "connecting"}
      <div class="overlay">
        <p>Connecting to {connectingLabel}…</p>
        <button type="button" data-primary onclick={cancelConnect}>Cancel</button>
      </div>
    {:else if phase.phase === "ended"}
      <div class="overlay">
        <p>{phase.reason}</p>
        <button type="button" class="primary" data-primary onclick={onRestart}>Reconnect</button>
      </div>
    {/if}
  </div>
  <div class="sr-only" role="status">{announce}</div>
  <!-- The prompts are modals over the whole window: only while this tab is shown and the vault is unlocked. -->
  {#if active && !locked}
    {#if phase.phase === "hostKey"}
      <HostKeyPrompt
        kind={phase.kind}
        details={phase.details}
        busy={promptBusy}
        error={promptError}
        onTrust={trustHostKey}
        onForget={forgetHostKey}
        onCancel={notConnected}
      />
    {:else if phase.phase === "cert"}
      <RdpCertPrompt
        kind={phase.kind}
        details={phase.details}
        where={connectingLabel}
        busy={promptBusy}
        error={promptError}
        onTrust={() => trustCert(false)}
        onReplace={() => trustCert(true)}
        onCancel={notConnected}
      />
    {:else if phase.phase === "password"}
      <PromptDialog
        title="Sign in to {connectingLabel}"
        label="Password"
        initial=""
        type="password"
        checkLabel={hasSavedPassword ? "Update saved password" : "Save in vault"}
        confirmLabel="Connect"
        error={promptError}
        busy={promptBusy}
        onSubmit={submitPassword}
        onCancel={notConnected}
      />
    {/if}
  {/if}
</div>

<style>
  .pane {
    position: relative;
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .toolbar {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 4px 8px;
    border-bottom: 1px solid var(--border);
    font-size: 12px;
  }
  .toolbar button {
    padding: 2px 10px;
  }
  .info {
    color: var(--text-dim);
  }
  .badge {
    padding: 1px 6px;
    border-radius: var(--radius);
    background: var(--bg-field);
    font-family: var(--font-mono);
  }
  .spacer {
    flex: 1;
  }
  .screen {
    position: relative;
    flex: 1;
    min-height: 0;
    display: grid;
    place-items: center;
    overflow: hidden;
    /* Undrawn parts of the desktop and the letterbox are black, like mstsc. */
    background: #000;
  }
  canvas {
    display: block;
    outline: none;
    background: #000;
  }
  canvas.dim {
    opacity: 0.4;
  }
  .overlay {
    position: absolute;
    inset: 0;
    display: grid;
    place-content: center;
    justify-items: center;
    gap: 12px;
    color: #fff;
    text-align: center;
  }
  .overlay p {
    margin: 0;
    max-width: 60ch;
  }
  .hidden {
    display: none;
  }
</style>
