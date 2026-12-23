<script lang="ts">
  import Modal from "./Modal.svelte";
  import { dialectBadge, dialectName, searchSnippets } from "./snippets";
  import { library } from "./snippets.svelte";
  import type { Snippet } from "./types";

  interface Props {
    /** Enter: paste; Ctrl+Enter: run in the terminal. */
    onPick: (snippet: Snippet, enter: boolean) => void;
    onClose: () => void;
  }
  let { onPick, onClose }: Props = $props();

  const uid = $props.id();
  let query = $state("");
  let shown = $derived(searchSnippets(library.list, query));
  let active = $state(0);
  let current = $derived(shown[Math.min(active, shown.length - 1)] ?? null);

  $effect(() => {
    // A new search starts at the top.
    void query;
    active = 0;
  });

  function onKey(e: KeyboardEvent) {
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      if (!shown.length) return;
      active = (Math.min(active, shown.length - 1) + (e.key === "ArrowDown" ? 1 : -1) + shown.length) % shown.length;
      document.getElementById(`${uid}-opt-${active}`)?.scrollIntoView({ block: "nearest" });
    } else if (e.key === "Enter") {
      e.preventDefault();
      if (current) onPick(current, e.ctrlKey || e.metaKey);
    }
  }
</script>

<Modal labelledby="{uid}-title" describedby="{uid}-help" initialFocus="input" onEscape={onClose}>
  <div class="backdrop">
    <div class="card">
      <h3 id="{uid}-title">Paste a snippet</h3>
      <p id="{uid}-help">Enter pastes into the terminal, Ctrl+Enter runs it.</p>
      <input
        role="combobox"
        aria-expanded="true"
        aria-controls="{uid}-list"
        aria-autocomplete="list"
        aria-activedescendant={current ? `${uid}-opt-${shown.indexOf(current)}` : undefined}
        aria-label="Search snippets"
        placeholder="Search snippets"
        autocomplete="off"
        spellcheck="false"
        bind:value={query}
        onkeydown={onKey}
      />
      <ul id="{uid}-list" role="listbox" aria-label="Snippets">
        {#each shown as s, i (s.id)}
          <!-- The input keeps the focus; a click picks like Enter. -->
          <!-- svelte-ignore a11y_click_events_have_key_events -->
          <li
            id="{uid}-opt-{i}"
            role="option"
            aria-selected={current?.id === s.id}
            aria-label="{s.name}, {dialectName(s.dialect)}"
            class:current={current?.id === s.id}
            onclick={(e) => onPick(s, e.ctrlKey || e.metaKey)}
          >
            <span class="badge" aria-hidden="true">{dialectBadge(s.dialect)}</span>
            <span class="name">{s.name}</span>
          </li>
        {/each}
      </ul>
      {#if !shown.length}
        <p class="empty" role="status">{library.list.length ? `No snippets match "${query}".` : "No snippets yet."}</p>
      {/if}
      <div class="buttons">
        <span class="spacer"></span>
        <button type="button" onclick={onClose}>Cancel</button>
        <button type="button" disabled={!current} onclick={() => current && onPick(current, true)}>Run in terminal</button>
        <button type="button" class="primary" disabled={!current} onclick={() => current && onPick(current, false)}>Paste</button>
      </div>
    </div>
  </div>
</Modal>

<style>
  .backdrop {
    position: fixed;
    inset: 0;
    display: grid;
    place-items: start center;
    padding-top: 12vh;
    background: var(--scrim);
    backdrop-filter: blur(var(--scrim-blur));
    z-index: 5;
  }
  .card {
    width: 480px;
    max-width: calc(100vw - 32px);
    display: grid;
    gap: 10px;
    padding: 20px;
    background: var(--bg-raised);
    backdrop-filter: blur(var(--popup-blur));
    border: 1px solid var(--border);
    border-radius: var(--radius-lg);
    box-shadow: 0 16px 48px rgba(0, 0, 0, 0.45);
  }
  h3,
  p {
    margin: 0;
  }
  p {
    color: var(--text-dim);
    font-size: 12px;
  }
  ul {
    list-style: none;
    margin: 0;
    padding: 0;
    max-height: 18rem;
    overflow-y: auto;
  }
  li {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 8px;
    border-radius: var(--radius);
    cursor: default;
  }
  li:hover {
    background: var(--bg-hover);
  }
  li.current {
    background: var(--sel);
    color: var(--sel-fg);
    outline: 2px solid var(--accent);
    outline-offset: -2px;
  }
  .badge {
    flex: none;
    min-width: 2.6em;
    padding: 0 4px;
    border: 1px solid var(--border);
    border-radius: 4px;
    font: 11px var(--font-mono);
    line-height: 16px;
    text-align: center;
  }
  .name {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .buttons {
    display: flex;
    gap: 8px;
  }
  .spacer {
    flex: 1;
  }
</style>
