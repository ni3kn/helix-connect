<script lang="ts">
  import Modal from "./Modal.svelte";
  import VariableFields from "./VariableFields.svelte";
  import { errorMessage } from "./errors";
  import { live } from "./live.svelte";
  import {
    checklist,
    chosenTargets,
    dialectName,
    filterChecklist,
    firstMissing,
    groupState,
    initialValues,
    missingText,
    preselect,
    toggleGroup,
    variables,
    type CheckRow,
  } from "./snippets";
  import { lastValues, library, runs } from "./snippets.svelte";
  import { isWindows, newId } from "./tree";
  import type { Node, SnippetId } from "./types";

  interface Props {
    nodes: Node[];
    /** Run… on a snippet: fixed. Null: "Run snippet…" on a sidebar row, the snippet is chosen here. */
    snippetId: SnippetId | null;
    /** The sidebar row "Run snippet…" came from: selected at the start. */
    preselectId: string | null;
    /** The run started; its runner tab has this key. */
    onStarted: (key: string, title: string) => void;
    onCancel: () => void;
  }
  let { nodes, snippetId, preselectId, onStarted, onCancel }: Props = $props();

  const uid = $props.id();
  const platform = isWindows() ? "windows" : "unix";
  // svelte-ignore state_referenced_locally
  const fixed = snippetId;
  // svelte-ignore state_referenced_locally
  let chosenId = $state<SnippetId | "">(snippetId ?? "");
  let snippet = $derived(library.get(chosenId) ?? null);
  let vars = $derived(snippet ? variables(snippet.body) : []);
  let values = $state<Record<string, string>>({});
  // New fields for the chosen snippet: its last values, else the defaults.
  $effect(() => {
    const s = snippet;
    values = s ? initialValues(variables(s.body), lastValues.get(s.id)) : {};
  });

  // The live rows as they are loaded now; the dialog does not load more.
  const lists = live.lists();
  let rows = $derived(checklist(nodes, lists, snippet?.dialect ?? null, platform));
  // svelte-ignore state_referenced_locally
  let selected = $state(preselectId ? preselect(checklist(nodes, lists, null, platform), preselectId) : new Set<string>());
  let filter = $state("");
  let shown = $derived(filterChecklist(rows, filter));
  let chosen = $derived(chosenTargets(rows, selected));
  let missing = $derived(snippet ? firstMissing(vars, values) : null);
  let blocker = $derived(
    !snippet ? "Choose a snippet" : !chosen.length ? "Choose at least one target" : missing ? missingText(missing) : null,
  );
  let error = $state<string | null>(null);
  let busy = $state(false);

  function toggle(r: CheckRow) {
    if (r.kind === "group") selected = toggleGroup(r, selected);
    else {
      const next = new Set(selected);
      if (next.has(r.id)) next.delete(r.id);
      else next.add(r.id);
      selected = next;
    }
  }

  /** Whether checking the group would select anything. */
  function groupHasChoice(r: CheckRow): boolean {
    return toggleGroup(r, new Set()).size > 0;
  }

  /** A group's checkbox shows "mixed" through the DOM property only. */
  function mixed(node: HTMLInputElement, on: boolean) {
    node.indeterminate = on;
    return {
      update(v: boolean) {
        node.indeterminate = v;
      },
    };
  }

  async function run(e: SubmitEvent) {
    e.preventDefault();
    if (blocker || !snippet || busy) return;
    const key = newId();
    error = null;
    busy = true;
    try {
      if (vars.length) lastValues.set(snippet.id, values);
      await runs.start(key, snippet, vars.length ? { ...values } : {}, chosen);
    } catch (err) {
      error = errorMessage(err);
      busy = false;
      return;
    }
    busy = false;
    onStarted(key, snippet.name);
  }
</script>

{#snippet tree(list: CheckRow[], depth: number)}
  {#each list as r (r.id)}
    {@const state = r.kind === "group" ? groupState(r, selected) : null}
    <li>
      <div class="row" style:--depth={depth} class:dim={!!r.reason}>
        {#if r.kind === "parent"}
          <span class="parent">{r.text}</span>
        {:else}
          <label>
            <input
              type="checkbox"
              checked={r.kind === "group" ? state === "checked" : selected.has(r.id) && !r.reason}
              disabled={!!r.reason || (r.kind === "group" && state === "unchecked" && !groupHasChoice(r))}
              use:mixed={state === "mixed"}
              onchange={() => toggle(r)}
            />
            <span class="name">{r.text}</span>
            {#if r.reason}<span class="reason">— {r.reason}</span>{/if}
          </label>
        {/if}
      </div>
      {#if r.children.length}
        <ul>{@render tree(r.children, depth + 1)}</ul>
      {/if}
    </li>
  {/each}
{/snippet}

<Modal labelledby="{uid}-title" {busy} onEscape={onCancel}>
  <div class="backdrop">
    <form class="card" onsubmit={run} novalidate>
      <h3 id="{uid}-title">{fixed && snippet ? `Run ${snippet.name}` : "Run snippet"}</h3>
      {#if !fixed}
        <label>
          Snippet
          <select id="{uid}-snippet" bind:value={chosenId}>
            <option value="" disabled>{library.list.length ? "Choose a snippet…" : "No snippets yet"}</option>
            {#each library.list as s (s.id)}
              <option value={s.id}>{s.name} ({dialectName(s.dialect)})</option>
            {/each}
          </select>
        </label>
      {:else if snippet}
        <p class="dialect">{dialectName(snippet.dialect)}</p>
      {/if}
      {#if vars.length}
        <fieldset>
          <legend>Variables</legend>
          <VariableFields {vars} bind:values missing={null} idPrefix={uid} />
        </fieldset>
      {/if}
      <fieldset class="targets">
        <legend>Targets</legend>
        <input
          class="filter"
          placeholder="Filter targets"
          aria-label="Filter targets"
          autocomplete="off"
          bind:value={filter}
          onkeydown={(e) => {
            // Enter here must not run: the filter may hide targets that are chosen.
            if (e.key === "Enter") e.preventDefault();
          }}
        />
        <ul class="tree" aria-label="Targets">
          {@render tree(shown, 0)}
        </ul>
        {#if !shown.length}<p class="empty">{filter ? `No targets match "${filter}".` : "No shell entries to run on."}</p>{/if}
      </fieldset>
      <p class="status" role="status">
        {blocker ?? `${chosen.length} ${chosen.length === 1 ? "target" : "targets"} chosen`}
      </p>
      {#if error}<div class="error" role="alert">{error}</div>{/if}
      <div class="buttons">
        <span class="spacer"></span>
        <button type="button" onclick={onCancel}>Cancel</button>
        <button type="submit" class="primary" disabled={!!blocker || busy}>Run</button>
      </div>
    </form>
  </div>
</Modal>

<style>
  .backdrop {
    position: fixed;
    inset: 0;
    display: grid;
    place-items: center;
    background: var(--scrim);
    backdrop-filter: blur(var(--scrim-blur));
    z-index: 5;
  }
  .card {
    width: 560px;
    max-width: calc(100vw - 32px);
    max-height: calc(100vh - 32px);
    overflow-y: auto;
    display: grid;
    gap: 12px;
    padding: 24px;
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
  fieldset {
    display: grid;
    gap: 8px;
    margin: 0;
    padding: 0;
    border: none;
    min-width: 0;
  }
  legend {
    padding: 0;
    margin-bottom: 6px;
    color: var(--text-dim);
    font-size: 12px;
  }
  .dialect,
  .status,
  .empty {
    color: var(--text-dim);
    font-size: 12px;
  }
  ul {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  .tree {
    max-height: 18rem;
    overflow-y: auto;
    border: 1px solid var(--border);
    border-radius: var(--radius);
    padding: 4px;
  }
  .row {
    padding-left: calc(var(--depth) * 18px);
  }
  .row label {
    display: flex;
    flex-direction: row;
    align-items: center;
    gap: 8px;
    min-height: 28px;
  }
  .row input {
    width: auto;
    margin: 0;
    flex: none;
  }
  .parent {
    display: flex;
    align-items: center;
    min-height: 28px;
    color: var(--text-dim);
    font-size: 12px;
    font-weight: 600;
  }
  .name {
    overflow-wrap: anywhere;
  }
  .dim .name,
  .reason {
    color: var(--text-dim);
  }
  .reason {
    font-size: 12px;
  }
  .buttons {
    display: flex;
    gap: 8px;
  }
  .spacer {
    flex: 1;
  }
</style>
