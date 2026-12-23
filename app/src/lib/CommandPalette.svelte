<script lang="ts">
  import type { Command, CommandContext } from "./commands";
  import Modal from "./Modal.svelte";
  import { markParts, paletteGroups, searchPalette, type PaletteHost, type PaletteItem, type PaletteMode } from "./palette";
  import { ariaFor } from "./shortcuts";

  interface Props {
    commands: readonly Command[];
    ctx: CommandContext;
    /** The openable items the tree has loaded, in tree order. */
    hosts: readonly PaletteHost[];
    /** Enter or a click: App closes the palette, then runs the row. */
    onRun: (item: PaletteItem) => void;
    onClose: () => void;
    /** "split": Split with…, only the hosts a pane can open. "hosts": Quick Connect, hosts only. */
    mode?: PaletteMode;
  }
  let { commands, ctx, hosts, onRun, onClose, mode = "all" }: Props = $props();

  const uid = $props.id();
  const PAGE = 10;
  let query = $state("");
  let split = $derived(mode === "split");
  let hostsOnly = $derived(mode !== "all");
  let prompt = $derived(split ? "Split with…" : hostsOnly ? "Search hosts" : "Search hosts and actions");
  let title = $derived(split ? "Split with…" : hostsOnly ? "Quick Connect" : "Command palette");
  let items = $derived(searchPalette({ query, commands, ctx, hosts, mode }));
  let groups = $derived(paletteGroups(items));
  // The rows in the order they show: group by group.
  let shown = $derived(groups.flatMap((g) => g.items));
  let active = $state(0);
  let current = $derived(shown.length ? shown[Math.min(active, shown.length - 1)] : null);

  $effect(() => {
    // A new query starts at the best row.
    void query;
    active = 0;
  });

  $effect(() => {
    if (!current) return;
    document.getElementById(optionId(shown.indexOf(current)))?.scrollIntoView({ block: "nearest" });
  });

  // The result count for screen readers, once the typing pauses.
  let status = $state("");
  $effect(() => {
    const n = shown.length;
    const timer = setTimeout(() => (status = n === 0 ? "No results" : `${n} ${n === 1 ? "result" : "results"}`), 300);
    return () => clearTimeout(timer);
  });

  function optionId(i: number): string {
    return `${uid}-opt-${i}`;
  }

  function onKey(e: KeyboardEvent) {
    const n = shown.length;
    const at = Math.min(active, n - 1);
    let next: number | null = null;
    if (e.key === "ArrowDown") next = (at + 1) % n;
    else if (e.key === "ArrowUp") next = (at - 1 + n) % n;
    else if (e.key === "Home") next = 0;
    else if (e.key === "End") next = n - 1;
    else if (e.key === "PageDown") next = Math.min(n - 1, at + PAGE);
    else if (e.key === "PageUp") next = Math.max(0, at - PAGE);
    else if (e.key === "Enter") {
      e.preventDefault();
      if (current) onRun(current);
      return;
    } else return;
    e.preventDefault();
    if (n) active = next;
  }

  function optionLabel(item: PaletteItem): string {
    if (item.group === "actions") return item.label;
    return [item.label, item.kind, item.path && `in ${item.path}`].filter(Boolean).join(", ");
  }
</script>

<Modal labelledby="{uid}-title" initialFocus="input" onEscape={onClose}>
  <div class="backdrop">
    <div class="card">
      <h2 id="{uid}-title" class="sr-only">{title}</h2>
      <input
        id="palette-input"
        role="combobox"
        aria-expanded="true"
        aria-controls="{uid}-list"
        aria-autocomplete="list"
        aria-activedescendant={current ? optionId(shown.indexOf(current)) : undefined}
        aria-label={prompt}
        aria-describedby={hostsOnly ? undefined : `${uid}-hint`}
        placeholder={prompt}
        autocomplete="off"
        spellcheck="false"
        bind:value={query}
        onkeydown={onKey}
      />
      {#if !hostsOnly}<p id="{uid}-hint" class="hint">Type &gt; to search actions only.</p>{/if}
      <div id="{uid}-list" class="list" role="listbox" aria-label="Results">
        {#each groups as group (group.group)}
          <div role="group" aria-label={group.label}>
            <div class="head" aria-hidden="true">{group.label}</div>
            {#each group.items as item (item.key)}
              {@const i = shown.indexOf(item)}
              <!-- The input keeps the focus; a click runs the row like Enter. -->
              <!-- svelte-ignore a11y_click_events_have_key_events -->
              <div
                id={optionId(i)}
                role="option"
                tabindex="-1"
                aria-selected={item === current}
                aria-label={optionLabel(item)}
                aria-keyshortcuts={item.keys ? ariaFor(item.keys) : undefined}
                class:current={item === current}
                class:files={!item.primary}
                onmousedown={(e) => e.preventDefault()}
                onclick={() => onRun(item)}
              >
                <span class="text">
                  <span class="label">
                    {#each markParts(item.label, item.labelMarks) as part, p (p)}{#if part.mark}<mark>{part.text}</mark>{:else}{part.text}{/if}{/each}
                  </span>
                  {#if item.path}
                    <span class="path">
                      {#each markParts(item.path, item.pathMarks) as part, p (p)}{#if part.mark}<mark>{part.text}</mark>{:else}{part.text}{/if}{/each}
                    </span>
                  {/if}
                </span>
                {#if item.kind}<span class="kind" aria-hidden="true">{item.kind}</span>{/if}
                {#if item.keys}<kbd aria-hidden="true">{item.keys}</kbd>{/if}
              </div>
            {/each}
          </div>
        {/each}
      </div>
      {#if !shown.length}
        <p class="empty">{hostsOnly ? `No hosts match "${query}".` : `No hosts or actions match "${query}".`}</p>
      {/if}
      <div class="sr-only" role="status">{status}</div>
    </div>
  </div>
</Modal>

<style>
  .backdrop {
    position: fixed;
    inset: 0;
    display: grid;
    place-items: start center;
    padding-top: 8vh;
    background: var(--scrim);
    backdrop-filter: blur(var(--scrim-blur));
  }
  .card {
    width: 600px;
    max-width: calc(100vw - 32px);
    display: grid;
    gap: 6px;
    padding: 10px;
    background: var(--bg-raised);
    backdrop-filter: blur(var(--popup-blur));
    border: 1px solid var(--border);
    border-radius: var(--radius-lg);
    box-shadow: 0 16px 48px rgba(0, 0, 0, 0.45);
  }
  input {
    width: 100%;
    font-size: 15px;
    padding: 8px 10px;
  }
  .hint,
  .empty {
    margin: 0 4px;
    color: var(--text-dim);
    font-size: 12px;
  }
  .list {
    max-height: min(26rem, 60vh);
    overflow-y: auto;
  }
  .list:empty {
    display: none;
  }
  .head {
    padding: 8px 8px 4px;
    color: var(--text-dim);
    font-size: 12px;
    font-weight: 600;
  }
  [role="option"] {
    display: flex;
    align-items: center;
    gap: 10px;
    min-height: 32px;
    padding: 4px 8px;
    border-radius: var(--radius);
    cursor: default;
  }
  [role="option"]:hover {
    background: var(--bg-hover);
  }
  [role="option"].current {
    background: var(--sel);
    color: var(--sel-fg);
    outline: 2px solid var(--accent);
    outline-offset: -2px;
  }
  .text {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: baseline;
    gap: 10px;
  }
  .label,
  .path {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .label {
    flex: none;
    max-width: 70%;
  }
  .path {
    min-width: 0;
    color: var(--text-dim);
    font-size: 12px;
  }
  .current .path,
  .current .kind,
  .current kbd {
    color: var(--sel-fg-dim);
  }
  /* The matched characters: bold and underlined, so they never depend on colour alone. */
  mark {
    background: none;
    color: inherit;
    font-weight: 700;
    text-decoration: underline;
    text-underline-offset: 2px;
  }
  .kind {
    flex: none;
    color: var(--text-dim);
    font-size: 12px;
  }
  kbd {
    flex: none;
    font: 12px var(--font-mono);
    color: var(--text-dim);
  }
</style>
