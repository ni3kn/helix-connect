<script lang="ts">
  import { tick } from "svelte";
  import ConfirmDialog from "./ConfirmDialog.svelte";
  import ContextMenu, { menuItem, type MenuItem } from "./ContextMenu.svelte";
  import Icon from "./Icon.svelte";
  import SnippetEditor from "./SnippetEditor.svelte";
  import { errorMessage } from "./errors";
  import { dialectBadge, dialectName, searchSnippets } from "./snippets";
  import { library } from "./snippets.svelte";
  import { newId } from "./tree";
  import type { Snippet } from "./types";

  interface Props {
    /** A terminal tab is active: Paste and Run in terminal can go there. */
    canPaste: boolean;
    /** Paste into the active terminal; `enter`: Run in terminal. */
    onPaste: (snippet: Snippet, enter: boolean) => void;
    /** Run…: the run dialog. */
    onRun: (snippet: Snippet) => void;
    onNotice: (text: string | null) => void;
    /** The vault is locked: dialogs holding snippet data close. */
    locked: boolean;
  }
  let { canPaste, onPaste, onRun, onNotice, locked }: Props = $props();

  const NO_TERMINAL = "No active terminal";

  let query = $state("");
  let shown = $derived(searchSnippets(library.list, query));
  let focusId = $state<string | null>(null);
  let tabStop = $derived(shown.some((s) => s.id === focusId) ? focusId : (shown[0]?.id ?? null));
  let list: HTMLUListElement;

  let editing = $state<{ snippet: Snippet; isNew: boolean } | null>(null);
  let deleting = $state<Snippet | null>(null);
  let menu = $state<{ x: number; y: number; items: (MenuItem | "separator")[]; opener: HTMLElement } | null>(null);

  // Like the node editor: a lock discards the open editor and dialogs.
  $effect(() => {
    if (!locked) return;
    editing = null;
    deleting = null;
    menu = null;
  });

  function newSnippet() {
    editing = { isNew: true, snippet: { id: newId(), name: "", body: "", dialect: "sh" } };
  }

  /** Enter and a double-click: paste into the active terminal, or else the run dialog. */
  function activate(s: Snippet) {
    if (canPaste) onPaste(s, false);
    else onRun(s);
  }

  async function focusRow(id: string | null) {
    if (!id) return;
    focusId = id;
    await tick();
    list.querySelector<HTMLElement>(`[data-id="${CSS.escape(id)}"]`)?.focus();
  }

  function onRowKey(e: KeyboardEvent, s: Snippet) {
    if (e.target !== e.currentTarget || e.ctrlKey || e.altKey || e.metaKey) return;
    const i = shown.findIndex((x) => x.id === s.id);
    let next: Snippet | undefined;
    if (e.key === "Enter") {
      e.preventDefault();
      activate(s);
      return;
    }
    if (e.key === "ArrowDown") next = shown[i + 1];
    else if (e.key === "ArrowUp") next = shown[i - 1];
    else if (e.key === "Home") next = shown[0];
    else if (e.key === "End") next = shown.at(-1);
    else return;
    e.preventDefault();
    if (next) focusRow(next.id);
    else if (e.key === "ArrowUp") document.getElementById("snippet-search")?.focus();
  }

  function onSearchKey(e: KeyboardEvent) {
    if (e.key === "ArrowDown") {
      e.preventDefault();
      focusRow(tabStop);
    } else if (e.key === "Enter") {
      if (shown[0]) activate(shown[0]);
    } else if (e.key === "Escape" && query) {
      e.stopPropagation();
      query = "";
    }
  }

  // Also opened from the keyboard (Shift+F10, Menu): the browser fires contextmenu on the focused row.
  function openMenu(e: MouseEvent, s: Snippet) {
    e.preventDefault();
    focusId = s.id;
    const row = e.currentTarget as HTMLElement;
    const hint = canPaste ? undefined : NO_TERMINAL;
    const items: (MenuItem | "separator")[] = [
      menuItem("Paste into terminal", () => onPaste(s, false), { disabled: !canPaste, hint, shortcut: canPaste ? "Enter" : undefined }),
      menuItem("Run in terminal", () => onPaste(s, true), { disabled: !canPaste, hint }),
      menuItem("Run…", () => onRun(s), { shortcut: canPaste ? undefined : "Enter" }),
      "separator",
      menuItem("Edit", () => (editing = { snippet: s, isNew: false })),
      menuItem("Delete", () => (deleting = s), { danger: true, shortcut: undefined }),
    ];
    const r = row.getBoundingClientRect();
    const keyboard = e.clientX === 0 && e.clientY === 0;
    menu = { x: keyboard ? r.left + 16 : e.clientX, y: keyboard ? r.bottom : e.clientY, items, opener: row };
  }

  // Runs before the chosen item's action, so a dialog that action opens returns focus to the row.
  function closeMenu() {
    const opener = menu?.opener;
    menu = null;
    if (opener?.isConnected) opener.focus();
  }

  async function remove(s: Snippet) {
    deleting = null;
    onNotice(null);
    try {
      await library.remove(s.id);
    } catch (e) {
      onNotice(errorMessage(e));
    }
  }
</script>

<div class="snippets">
  <div class="top">
    <label class="search">
      <Icon name="search" />
      <input
        id="snippet-search"
        placeholder="Search snippets"
        aria-label="Search snippets"
        autocomplete="off"
        bind:value={query}
        onkeydown={onSearchKey}
      />
    </label>
    <button type="button" class="new" onclick={newSnippet}><Icon name="plus" /><span>New snippet</span></button>
  </div>
  <ul class="list" role="listbox" aria-label="Snippets" bind:this={list}>
    {#each shown as s (s.id)}
      <li
        class="row"
        role="option"
        aria-selected="false"
        aria-label="{s.name}, {dialectName(s.dialect)}"
        title={s.body.length > 300 ? `${s.body.slice(0, 300)}…` : s.body}
        data-id={s.id}
        tabindex={s.id === tabStop ? 0 : -1}
        onfocus={() => (focusId = s.id)}
        onkeydown={(e) => onRowKey(e, s)}
        ondblclick={() => activate(s)}
        oncontextmenu={(e) => openMenu(e, s)}
      >
        <span class="badge" role="img" aria-label={dialectName(s.dialect)}>{dialectBadge(s.dialect)}</span>
        <span class="name">{s.name}</span>
      </li>
    {/each}
  </ul>
  {#if library.list.length === 0}
    <p class="empty">No snippets yet. Use New snippet to add one.</p>
  {:else if shown.length === 0}
    <p class="empty">No snippets match "{query}".</p>
  {/if}
</div>

{#if editing}
  {#key editing.snippet.id}
    <SnippetEditor
      snippet={editing.snippet}
      isNew={editing.isNew}
      onSaved={(s) => {
        editing = null;
        focusRow(s.id);
      }}
      onCancel={() => (editing = null)}
    />
  {/key}
{/if}

{#if deleting}
  <ConfirmDialog
    title="Delete {deleting.name}?"
    message="The snippet is removed from the vault."
    confirmLabel="Delete"
    cancelLabel="Cancel"
    onConfirm={() => deleting && remove(deleting)}
    onCancel={() => (deleting = null)}
  />
{/if}

{#if menu}
  <ContextMenu x={menu.x} y={menu.y} label="Snippet actions" items={menu.items} onClose={closeMenu} />
{/if}

<style>
  .snippets {
    display: flex;
    flex-direction: column;
    flex: 1;
    min-height: 0;
  }
  .top {
    display: grid;
    gap: 8px;
    margin: 0 12px 10px;
  }
  .search {
    display: flex;
    flex-direction: row;
    align-items: center;
    gap: 8px;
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
  .new {
    display: flex;
    align-items: center;
    justify-content: center;
    gap: 6px;
  }
  .list {
    flex: 1;
    overflow: auto;
    list-style: none;
    margin: 0;
    padding: 0 8px 8px;
  }
  .row {
    display: flex;
    align-items: center;
    gap: 8px;
    height: 2.143rem;
    padding: 0 10px;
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
  .badge {
    flex: none;
    min-width: 2.6em;
    padding: 0 4px;
    border: 1px solid var(--border);
    border-radius: 4px;
    color: var(--text-dim);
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
  .empty {
    margin: 0;
    padding: 12px 18px;
    color: var(--text-dim);
    font-size: 12px;
  }
</style>
