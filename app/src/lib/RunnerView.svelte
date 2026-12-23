<script lang="ts">
  import { onMount, tick } from "svelte";
  import { Terminal } from "@xterm/xterm";
  import { FitAddon } from "@xterm/addon-fit";
  import "@xterm/xterm/css/xterm.css";
  import { api } from "./api";
  import ContextMenu, { menuItem, type MenuItem } from "./ContextMenu.svelte";
  import HostKeyPrompt from "./HostKeyPrompt.svelte";
  import VariablesDialog from "./VariablesDialog.svelte";
  import { errorMessage, hostKeyPrompt } from "./errors";
  import {
    DROPPED_LINE,
    firstMissing,
    initialValues,
    isActive,
    needsRunAgain,
    outcome,
    outputText,
    statusDuration,
    statusText,
    summary,
    variables,
    type TargetStatus,
    type Variable,
  } from "./snippets";
  import { lastValues, library, runs } from "./snippets.svelte";
  import { fontFamilyFor, termSettings } from "./termFont.svelte";
  import { terminalPalette } from "./terminalThemes";
  import { theme, token } from "./theme.svelte";
  import type { HostKeyDetails } from "./types";

  interface Props {
    /** The runner tab's key, which is its run's key in the store. */
    runKey: string;
    active: boolean;
    locked: boolean;
  }
  let { runKey, active, locked }: Props = $props();

  let run = $derived(runs.get(runKey));
  let rows = $derived(run?.rows ?? []);
  let selected = $state(0);
  let current = $derived(rows[selected] ?? null);
  let anyActive = $derived(rows.some((r) => isActive(r.status)));
  let anyFailed = $derived(rows.some((r) => needsRunAgain(r.status)));
  let text = $derived(summary(rows.map((r) => r.status)));
  let copied = $state("");

  // A clock for the duration of running targets.
  let now = $state(Date.now());
  $effect(() => {
    if (!anyActive) return;
    const timer = setInterval(() => (now = Date.now()), 1000);
    return () => clearInterval(timer);
  });

  function tone(status: TargetStatus): string {
    switch (outcome(status)) {
      case "succeeded":
        return "ok";
      case "failed":
        return "error";
      case "running":
        return "starting";
      default:
        return "idle";
    }
  }

  // ---- Output ----

  let container = $state<HTMLDivElement>() as HTMLDivElement;
  let term: Terminal | undefined;
  let fit: FitAddon | undefined;

  /** The terminal palette with the cursor hidden: the output is read-only. */
  function xtermTheme() {
    const palette = terminalPalette(termSettings.theme, theme.id, theme.effective);
    return { ...palette, cursor: palette.background, cursorAccent: palette.background };
  }

  /** The chosen font, else the theme's terminal font. */
  function fontFamily() {
    return fontFamilyFor(termSettings.font) ?? token("--font-term");
  }

  // A fixed terminal scheme brings its own opaque background, also around the xterm grid.
  let background = $state<string>();

  /** The chosen target's output from the start. */
  function show() {
    const t = term;
    if (!t) return;
    // In band: a direct reset() would run before writes still queued for the previous target.
    t.write("\x1bc");
    const out = runs.output(runKey, selected);
    if (!out) return;
    if (out.dropped) t.write(`\x1b[90m${DROPPED_LINE}\x1b[0m\r\n`);
    for (const chunk of out.chunks) t.write(chunk);
  }

  function refit() {
    if (term && fit && container.offsetParent) fit.fit();
  }

  onMount(() => {
    const t = new Terminal({
      fontFamily: fontFamily(),
      fontSize: termSettings.size,
      disableStdin: true,
      cursorBlink: false,
      // Scripts run without a pty: their output has bare line feeds.
      convertEol: true,
      scrollback: 20000,
      screenReaderMode: theme.screenReader,
      allowTransparency: true,
      theme: xtermTheme(),
    });
    const f = new FitAddon();
    t.loadAddon(f);
    t.open(container);
    t.textarea?.setAttribute("aria-label", "Script output (read-only)");
    term = t;
    fit = f;
    refit();
    show();
    const off = runs.listen(runKey, (row, bytes) => {
      if (row !== selected) return;
      if (bytes) t.write(bytes);
      else show();
    });
    const observer = new ResizeObserver(refit);
    observer.observe(container);
    return () => {
      off();
      observer.disconnect();
      t.dispose();
    };
  });

  $effect(() => {
    void selected;
    show();
  });

  $effect(() => {
    // Follows the theme, its mode and the Mica effect, and the terminal theme, font and size.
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
    if (active) requestAnimationFrame(refit);
  });

  // ---- The target list ----

  let list = $state<HTMLUListElement>() as HTMLUListElement;

  async function select(i: number, focus = false) {
    selected = i;
    copied = "";
    if (!focus) return;
    await tick();
    list.querySelector<HTMLElement>(`[data-row="${i}"]`)?.focus();
  }

  function onRowKey(e: KeyboardEvent, i: number) {
    let next: number | null = null;
    if (e.key === "ArrowDown") next = Math.min(rows.length - 1, i + 1);
    else if (e.key === "ArrowUp") next = Math.max(0, i - 1);
    else if (e.key === "Home") next = 0;
    else if (e.key === "End") next = rows.length - 1;
    if (next === null) return;
    e.preventDefault();
    select(next, true);
  }

  async function copy() {
    const out = runs.output(runKey, selected);
    if (!out || !current) return;
    try {
      await navigator.clipboard.writeText(outputText(out));
      copied = `Copied the output of ${current.label}.`;
    } catch {
      copied = "Could not copy to the clipboard.";
    }
  }

  // ---- Run again ----

  let menu = $state<{ x: number; y: number; items: (MenuItem | "separator")[]; opener: HTMLElement } | null>(null);
  let asking = $state<{ which: "all" | "failed"; vars: Variable[]; initial: Record<string, string> } | null>(null);

  // The kept values and secrets must not outlive a lock.
  $effect(() => {
    if (!locked) return;
    asking = null;
    trusting = null;
  });

  function openRunAgain(e: MouseEvent) {
    const button = e.currentTarget as HTMLElement;
    const r = button.getBoundingClientRect();
    menu = {
      x: r.left,
      y: r.bottom + 2,
      opener: button,
      items: [
        menuItem("All targets", () => runAgain("all")),
        menuItem("Failed targets", () => runAgain("failed"), { disabled: !anyFailed }),
      ],
    };
  }

  function closeMenu() {
    const opener = menu?.opener;
    menu = null;
    if (opener?.isConnected) opener.focus();
  }

  /** Runs again with the kept values; after a lock (or a new variable) it asks for them first. */
  function runAgain(which: "all" | "failed") {
    if (!run) return;
    const snippet = library.get(run.snippetId);
    const vars = snippet ? variables(snippet.body) : [];
    const kept = run.values;
    if (vars.length && (kept === null || firstMissing(vars, kept) !== null)) {
      asking = { which, vars, initial: initialValues(vars, kept ?? lastValues.get(run.snippetId)) };
      return;
    }
    void runs.again(runKey, which, kept ?? {});
  }

  function submitAgain(values: Record<string, string>) {
    const ask = asking;
    asking = null;
    if (!ask || !run) return;
    lastValues.set(run.snippetId, values);
    void runs.again(runKey, ask.which, values);
  }

  // ---- Trust host key… ----

  let trusting = $state<{ row: number; kind: "unknown" | "changed"; details: HostKeyDetails } | null>(null);
  let trustBusy = $state(false);
  let trustError = $state<string | null>(null);

  function hostKeyOf(status: TargetStatus) {
    return status.state === "failed" ? hostKeyPrompt(status.error) : null;
  }

  async function resolveHostKey(act: (host: string, port: number, key: string) => Promise<void>) {
    const ask = trusting;
    if (!ask) return;
    const { host, port, key } = ask.details;
    trustBusy = true;
    trustError = null;
    try {
      await act(host, port, key.public_key);
    } catch (e) {
      trustError = errorMessage(e);
      trustBusy = false;
      return;
    }
    trustBusy = false;
    trusting = null;
    void runs.retry(runKey, ask.row);
  }
</script>

<div class="runner" class:hidden={!active}>
  <div class="toolbar">
    <span class="summary" role="status" aria-live="polite">{text}</span>
    <span class="grow"></span>
    <button type="button" disabled={!anyActive} onclick={() => runs.cancel(runKey)}>Cancel all</button>
    <button type="button" aria-haspopup="menu" disabled={anyActive} onclick={openRunAgain}>Run again…</button>
  </div>
  {#if run?.error}<div class="error" role="alert">Couldn't run again: {run.error.message}</div>{/if}
  <div class="body">
    <ul class="targets" aria-label="Targets" bind:this={list}>
      {#each rows as row, i (i)}
        {@const key = hostKeyOf(row.status)}
        {@const status = statusText(row.status)}
        <li class:current={i === selected}>
          <button
            type="button"
            class="target"
            data-row={i}
            data-tab-focus={i === selected ? "" : undefined}
            aria-current={i === selected ? "true" : undefined}
            tabindex={i === selected ? 0 : -1}
            title="{row.label}: {status}"
            onclick={() => select(i)}
            onkeydown={(e) => onRowKey(e, i)}
          >
            <span class="fwd-dot tone-{tone(row.status)}" aria-hidden="true"></span>
            <span class="name">{row.label}</span>
            <span class="status">{status}</span>
            <span class="duration">{statusDuration(row.status, now)}</span>
          </button>
          {#if key}
            <button
              type="button"
              class="trust"
              onclick={() => {
                trustError = null;
                trusting = { row: i, ...key };
              }}>Trust host key…</button
            >
          {/if}
        </li>
      {/each}
    </ul>
    <section class="output" aria-label={current ? `Output of ${current.label}` : "Output"}>
      <div class="tools">
        <span class="label">{current?.label ?? ""}</span>
        <span class="grow"></span>
        <span class="sr-only" role="status">{copied}</span>
        <button
          type="button"
          disabled={!current || !isActive(current.status)}
          onclick={() => runs.cancel(runKey, selected)}>Cancel</button
        >
        <button type="button" disabled={!current} onclick={copy}>Copy output</button>
      </div>
      <div class="term" style:background bind:this={container}></div>
    </section>
  </div>
</div>

{#if menu}
  <ContextMenu x={menu.x} y={menu.y} label="Run again" items={menu.items} onClose={closeMenu} />
{/if}

{#if asking && active && !locked && run}
  <VariablesDialog
    title="Run {run.name} again"
    vars={asking.vars}
    initial={asking.initial}
    confirmLabel="Run"
    onSubmit={submitAgain}
    onCancel={() => (asking = null)}
  />
{/if}

{#if trusting && active && !locked}
  <HostKeyPrompt
    kind={trusting.kind}
    details={trusting.details}
    busy={trustBusy}
    error={trustError}
    onTrust={() => resolveHostKey(async (h, p, k) => void (await api.knownHostTrust(h, p, k)))}
    onForget={() => resolveHostKey(async (h, p) => void (await api.knownHostForget(h, p)))}
    onCancel={() => {
      trusting = null;
      trustError = null;
    }}
  />
{/if}

<style>
  .runner {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .hidden {
    display: none;
  }
  .toolbar,
  .tools {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 12px;
  }
  .toolbar {
    border-bottom: 1px solid var(--edge);
  }
  .grow {
    flex: 1;
  }
  .summary {
    color: var(--text-dim);
  }
  .error {
    margin: 8px 12px 0;
    color: var(--danger);
  }
  .body {
    flex: 1;
    min-height: 0;
    display: grid;
    grid-template-columns: minmax(220px, 34%) 1fr;
  }
  .targets {
    list-style: none;
    margin: 0;
    padding: 6px;
    overflow-y: auto;
    border-right: 1px solid var(--edge);
  }
  .targets li {
    display: grid;
    gap: 4px;
    padding: 2px 0;
  }
  .target {
    display: grid;
    grid-template-columns: auto 1fr auto;
    grid-template-areas:
      "dot name duration"
      ". status status";
    align-items: center;
    column-gap: 8px;
    width: 100%;
    padding: 6px 8px;
    border: none;
    border-radius: var(--radius);
    background: none;
    text-align: left;
  }
  .target:hover {
    background: var(--bg-hover);
  }
  .current .target {
    background: var(--sel);
    color: var(--sel-fg);
  }
  .target:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: -2px;
  }
  .target :global(.fwd-dot) {
    grid-area: dot;
  }
  .name {
    grid-area: name;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .status {
    grid-area: status;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: 12px;
  }
  .duration {
    grid-area: duration;
    font: 12px var(--font-mono);
  }
  .status,
  .duration {
    color: var(--text-dim);
  }
  .current .status,
  .current .duration {
    color: var(--sel-fg-dim);
  }
  .trust {
    justify-self: start;
    margin-left: 24px;
    padding: 2px 8px;
    font-size: 12px;
  }
  .output {
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .tools .label {
    color: var(--text-dim);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .term {
    flex: 1;
    min-height: 0;
    box-sizing: content-box;
    padding: 4px 4px 0 12px;
    overflow: hidden;
    background: var(--term-bg);
  }
</style>
