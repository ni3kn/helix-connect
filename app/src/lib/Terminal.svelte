<script lang="ts">
  import { onMount } from "svelte";
  import { Channel } from "@tauri-apps/api/core";
  import { Terminal } from "@xterm/xterm";
  import { FitAddon } from "@xterm/addon-fit";
  import "@xterm/xterm/css/xterm.css";
  import { api, errorMessage, isApiError } from "./api";
  import ContextMenu, { type MenuItem } from "./ContextMenu.svelte";
  import HostKeyPrompt from "./HostKeyPrompt.svelte";
  import { createInputGate } from "./inputGate";
  import type { SplitDir } from "./panes";
  import { cursorPoint, isMenuKey, menuRefocus, terminalMenu } from "./termMenu";
  import { trimTrailingNewlines } from "./snippets";
  import { fontFamilyFor, termSettings } from "./termFont.svelte";
  import { terminalPalette } from "./terminalThemes";
  import { theme, token } from "./theme.svelte";
  import type { HostKeyDetails, HostRef, K8sTarget, NodeId } from "./types";

  export type TermTarget =
    | { kind: "node"; nodeId: NodeId | null }
    | { kind: "container"; host: HostRef; name: string }
    | { kind: "wsl"; distro: string }
    | { kind: "k8s"; target: K8sTarget };

  interface Props {
    /** A node (null: the default local shell), a container opened by name, a live WSL distribution, or a container in a pod. */
    target: TermTarget;
    /** Shown while an SSH connection is set up, e.g. `root@nas`. */
    connectingLabel: string | null;
    /** Visible: its tab is shown and no zoomed pane hides it. */
    active: boolean;
    /** The active pane of the shown tab: it takes the focus. */
    focused: boolean;
    /** While locked the backend rejects input and resizes, so refit once unlocked. */
    locked: boolean;
    onRestart: () => void;
    onClose: () => void;
    /** A click or the focus in this pane: it becomes the active pane. */
    onFocus: () => void;
    /** The context menu's Split items: to the same target, or (`pick`) Split with…. */
    onSplit: (dir: SplitDir, pick: boolean) => void;
    /** The context menu's Close pane: as Ctrl+Shift+W. */
    onClosePane: () => void;
    /** A notice for the app's bar, e.g. when the clipboard can't be read. */
    onNotice: (text: string) => void;
  }
  let { target, connectingLabel, active, focused, locked, onRestart, onClose, onFocus, onSplit, onClosePane, onNotice }: Props = $props();

  const EXIT_IDLE_MS = 50;
  const END_PROMPT = "\x1b[90mPress R to restart, any other key to close.\x1b[0m";

  let pane: HTMLDivElement;
  let container: HTMLDivElement;
  let term: Terminal | undefined;
  let fit: FitAddon | undefined;
  let sessionId: number | null = null;

  // A host key that needs the user's decision before the connection can go on.
  let hostKey = $state<{ kind: "unknown" | "changed"; details: HostKeyDetails } | null>(null);
  let hostKeyBusy = $state(false);
  let hostKeyError = $state<string | null>(null);
  // Set in onMount: prints the restart/close prompt.
  let endSession = () => {};
  // Set in onMount: sends input the way typed keys go, after anything queued before it.
  let sendInput = (_data: string) => {};

  /** Pastes `text` as xterm does (bracketed paste when the shell asked for it, `\n` as `\r`),
   *  without its trailing line breaks, so nothing runs by itself. */
  export function paste(text: string) {
    term?.paste(trimTrailingNewlines(text));
  }

  /** Pastes `text`, then sends one Enter on its own: outside the paste markers, so it runs once. */
  export function runText(text: string) {
    if (!term) return;
    paste(text);
    sendInput("\r");
  }

  export function focus() {
    term?.focus();
  }

  // ---- Context menu ----

  let menu = $state<{ x: number; y: number; items: (MenuItem | "separator")[] } | null>(null);
  // When Shift+F10 or the Menu key opened the menu; the native contextmenu that follows is ignored.
  let keyMenuAt = 0;
  const KEY_MENU_MS = 1000;

  /** The pane becomes active first; nothing while locked or hidden. */
  function openMenu(x: number, y: number) {
    if (!term || locked || !active) return;
    onFocus();
    menu = {
      x,
      y,
      items: terminalMenu(term.getSelection(), {
        copy: (text) => void copyText(text),
        paste: () => void pasteClipboard(),
        split: onSplit,
        closePane: onClosePane,
      }),
    };
  }

  function onContextMenu(e: MouseEvent) {
    // Only on the terminal itself (not the open menu or a host key prompt); never the WebView2
    // menu there: this one has Copy and Paste too.
    if (!container.contains(e.target as Node)) return;
    e.preventDefault();
    if (Date.now() - keyMenuAt < KEY_MENU_MS) {
      keyMenuAt = 0;
      return;
    }
    openMenu(e.clientX, e.clientY);
  }

  /** Shift+F10 or the Menu key: the menu at the cursor. */
  function openKeyMenu() {
    if (!term) return;
    keyMenuAt = Date.now();
    const screen = container.querySelector(".xterm-screen")?.getBoundingClientRect() ?? container.getBoundingClientRect();
    const buffer = term.buffer.active;
    const at = cursorPoint(screen, term.cols, term.rows, buffer.cursorX, buffer.cursorY);
    openMenu(at.x, at.y);
  }

  /** The menu closed (Escape, Tab, a click elsewhere, or an item ran): the terminal has the
   *  keyboard again; an item that moves the focus (a split) does so after this. Focus that
   *  already went elsewhere (`to`: Alt+arrow, Ctrl+F6) stays there. */
  function closeMenu(to?: Node) {
    const at = to ?? document.activeElement;
    const inMenu = !!at && !!pane.querySelector('[role="menu"]')?.contains(at);
    const where = !at || at === document.body ? "none" : inMenu ? "menu" : "elsewhere";
    menu = null;
    if (menuRefocus({ shown: active && !locked, focused }, where)) term?.focus();
  }

  async function copyText(text: string) {
    try {
      await navigator.clipboard.writeText(text);
    } catch {
      onNotice("Could not copy to the clipboard.");
    }
  }

  /** The same route as Ctrl+V: xterm's paste, so bracketed paste when the shell asked for it.
   *  The text comes from the backend: navigator.clipboard.readText() would prompt in WebView2. */
  async function pasteClipboard() {
    let text: string;
    try {
      text = await api.clipboardReadText();
    } catch {
      onNotice("Could not read the clipboard.");
      return;
    }
    if (text) term?.paste(text);
    term?.focus();
  }

  $effect(() => {
    if (locked || !active) menu = null;
  });

  async function trustHostKey() {
    if (!hostKey) return;
    const { host, port, key } = hostKey.details;
    hostKeyBusy = true;
    try {
      await api.knownHostTrust(host, port, key.public_key);
      onRestart();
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
      onRestart();
    } catch (e) {
      hostKeyError = errorMessage(e);
      hostKeyBusy = false;
    }
  }

  function cancelHostKey() {
    hostKey = null;
    term?.write("\x1b[90mNot connected.\x1b[0m\r\n");
    endSession();
    // The prompt had focus; give it back so "press R" works from the keyboard.
    term?.focus();
  }

  function isHostKeyDetails(d: unknown): d is HostKeyDetails {
    const v = d as HostKeyDetails | null;
    return typeof v?.host === "string" && typeof v.port === "number" && typeof v.key?.fingerprint === "string";
  }

  function refit() {
    if (!term || !fit || !container.offsetParent) return;
    fit.fit();
    if (sessionId !== null) api.termResize(sessionId, term.cols, term.rows).catch(() => {});
  }

  function xtermTheme() {
    return terminalPalette(termSettings.theme, theme.id, theme.effective);
  }

  /** The chosen font, else the theme's terminal font. */
  function fontFamily() {
    return fontFamilyFor(termSettings.font) ?? token("--font-term");
  }

  // A fixed terminal scheme brings its own opaque background, also around the xterm grid.
  let background = $state<string>();

  onMount(() => {
    const t = new Terminal({
      fontFamily: fontFamily(),
      fontSize: termSettings.size,
      cursorBlink: !matchMedia("(prefers-reduced-motion: reduce)").matches,
      screenReaderMode: theme.screenReader,
      allowProposedApi: false,
      // Mica's terminal background is translucent.
      allowTransparency: true,
      theme: xtermTheme(),
    });
    const f = new FitAddon();
    t.loadAddon(f);
    t.open(container);
    t.textarea?.setAttribute("aria-label", "Terminal input — Ctrl+F6 leaves the terminal");
    f.fit();
    term = t;
    fit = f;

    // ConPTY asks for the cursor position at startup and withholds output until
    // answered; xterm replies via onData before termOpen resolves, so queue it.
    const gate = createInputGate((id, data) => {
      api.termInput(id, data).catch(() => {});
    });

    const onData = new Channel<ArrayBuffer>();
    // Output (Raw, fetched) and exit (JSON, eval) travel on separate channels and may
    // arrive out of order, so the exit line waits until output has been quiet for a moment.
    let exitTimer: ReturnType<typeof setTimeout> | undefined;
    let exitLine = "";
    let exitPrinted = false;
    // Once the session is over, the next key press restarts (R) or closes the tab.
    let awaitingKey = false;
    const promptEnd = () => {
      t.write(END_PROMPT);
      awaitingKey = true;
    };
    endSession = promptEnd;
    // The "Connecting to …" line is replaced by the first output.
    let connecting = connectingLabel !== null;
    if (connecting) t.write(`\x1b[90mConnecting to ${connectingLabel}…\x1b[0m`);
    const flushExit = () => {
      exitTimer = undefined;
      if (exitPrinted) return;
      exitPrinted = true;
      t.write(exitLine);
      promptEnd();
    };
    // Each batch is acknowledged once xterm has parsed it, so the backend slows down with
    // it. Until termOpen returns the id is unknown; those are sent then.
    let owed = 0;
    const ack = () => {
      if (sessionId !== null) api.termAck(sessionId).catch(() => {});
      else owed++;
    };
    onData.onmessage = (buf) => {
      if (connecting) {
        connecting = false;
        t.write("\r\x1b[2K");
      }
      t.write(new Uint8Array(buf), ack);
      if (exitTimer !== undefined) {
        clearTimeout(exitTimer);
        exitTimer = setTimeout(flushExit, EXIT_IDLE_MS);
      }
    };
    const onExit = new Channel<number | null>();
    onExit.onmessage = (code) => {
      exited = true;
      sessionId = null;
      gate.close();
      exitLine = `\r\n\x1b[90m[process exited${code === null ? "" : ` with code ${code}`}]\x1b[0m\r\n`;
      exitTimer = setTimeout(flushExit, EXIT_IDLE_MS);
    };

    let closed = false;
    let exited = false;
    // The target is read once: a restart remounts the terminal (new key), which re-reads it.
    const opening =
      target.kind === "container"
        ? api.termOpenContainer(target.host, target.name, t.cols, t.rows, onData, onExit)
        : target.kind === "wsl"
          ? api.termOpenWsl(target.distro, t.cols, t.rows, onData, onExit)
          : target.kind === "k8s"
            ? api.termOpenK8s(target.target, t.cols, t.rows, onData, onExit)
            : api.termOpen(target.nodeId, t.cols, t.rows, onData, onExit);
    opening
      .then((id) => {
        if (closed || exited) {
          api.termClose(id).catch(() => {});
        } else {
          sessionId = id;
          gate.open(id);
          while (owed > 0) {
            owed--;
            ack();
          }
          refit();
        }
      })
      .catch((e) => {
        // The tab was closed meanwhile: the terminal is already disposed.
        if (closed) return;
        gate.close();
        if (connecting) {
          connecting = false;
          t.write("\r\n");
        }
        if ((isApiError(e, "host_key_unknown") || isApiError(e, "host_key_changed")) && isHostKeyDetails(e.details)) {
          hostKey = {
            kind: e.code === "host_key_unknown" ? "unknown" : "changed",
            details: e.details,
          };
          return;
        }
        t.write(`\x1b[31m${errorMessage(e)}\x1b[0m\r\n`);
        if (isApiError(e, "auth_failed")) {
          t.write("\x1b[90mCheck the user and the sign-in method in the host's settings (pencil icon).\x1b[0m\r\n");
        }
        promptEnd();
      });

    // Shift+F10 and the Menu key open the context menu instead of going to the shell.
    t.attachCustomKeyEventHandler((e) => {
      if (!isMenuKey(e)) return true;
      e.preventDefault();
      openKeyMenu();
      return false;
    });

    sendInput = (data) => gate.push(data);
    const input = t.onData((data) => gate.push(data));
    const keys = t.onKey(({ domEvent }) => {
      if (!awaitingKey) return;
      awaitingKey = false;
      if (domEvent.key.toLowerCase() === "r") onRestart();
      else onClose();
    });
    const observer = new ResizeObserver(refit);
    observer.observe(container);

    return () => {
      closed = true;
      clearTimeout(exitTimer);
      gate.close();
      observer.disconnect();
      input.dispose();
      keys.dispose();
      if (sessionId !== null) api.termClose(sessionId).catch(() => {});
      // A frame or an await that comes later finds no terminal.
      term = undefined;
      fit = undefined;
      t.dispose();
    };
  });

  $effect(() => {
    // Re-read the tokens whenever the theme, its mode or the Mica effect changes, and follow the
    // terminal theme, font and size; the refit sends the new cols and rows to the PTY.
    void theme.mica;
    const palette = xtermTheme();
    const family = fontFamily();
    const size = termSettings.size;
    background = palette.background;
    if (!term) return;
    term.options.theme = palette;
    term.options.fontFamily = family;
    term.options.fontSize = size;
    requestAnimationFrame(refit);
  });

  $effect(() => {
    const on = theme.screenReader;
    if (term) term.options.screenReaderMode = on;
  });

  $effect(() => {
    // Runs again when the pane becomes (or stops being) the focused one. The frame reads the
    // props when it runs and a newer run cancels it: a stale focus made each pane take the
    // focus back from the other (a focus makes its pane the focused one) without end.
    void focused;
    if (!active || locked || !term) return;
    const frame = requestAnimationFrame(() => {
      if (!term) return;
      refit();
      // A right click on another pane makes it active and opens its menu at once: the menu
      // keeps the focus (it gives it back when it closes).
      if (focused && active && !locked && !menu) term.focus();
    });
    return () => cancelAnimationFrame(frame);
  });
</script>

<!-- The pane only notes that the pointer or the focus went into it; xterm handles the input. -->
<!-- svelte-ignore a11y_no_static_element_interactions -->
<div class="pane" class:hidden={!active} bind:this={pane} onpointerdown={onFocus} onfocusin={onFocus} oncontextmenu={onContextMenu}>
  <div class="term" style:background bind:this={container}></div>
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
  {#if menu}
    <ContextMenu x={menu.x} y={menu.y} label="Terminal actions" items={menu.items} onClose={closeMenu} />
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
  .term {
    flex: 1;
    min-height: 0;
    /* FitAddon reads the parent's computed width/height as content size, so the
       padding must not be included (the global border-box would add ~2 columns). */
    box-sizing: content-box;
    padding: 8px 4px 0 12px;
    overflow: hidden;
    background: var(--term-bg);
  }
  /* Hidden behind a zoomed pane (another tab's slot is not displayed at all): it keeps its
     size, so the PTY is not resized, and it cannot take the focus. */
  .hidden {
    visibility: hidden;
  }
</style>
