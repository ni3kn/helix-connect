<script lang="ts">
  import { tick } from "svelte";
  import Modal from "./Modal.svelte";
  import { errorMessage } from "./errors";
  import { DIALECTS, variables, variablesLine } from "./snippets";
  import { library } from "./snippets.svelte";
  import SyncBanner from "./SyncBanner.svelte";
  import { editorBanner, sync } from "./sync.svelte";
  import type { ApiError, Snippet } from "./types";

  interface Props {
    snippet: Snippet;
    isNew: boolean;
    onSaved: (snippet: Snippet) => void;
    onCancel: () => void;
  }
  let { snippet, isNew, onSaved, onCancel }: Props = $props();

  // svelte-ignore state_referenced_locally
  let draft = $state({ ...snippet });
  let nameError = $state<string | null>(null);
  let bodyError = $state<string | null>(null);
  let error = $state<string | null>(null);
  let busy = $state(false);
  let card: HTMLFormElement;

  let vars = $derived(variablesLine(variables(draft.body)));

  // A sync that changes this snippet while the editor is open shows a banner.
  // svelte-ignore state_referenced_locally
  let seenChange = $state(sync.changeOf(snippet.id));
  let syncBanner = $derived(
    isNew ? null : editorBanner(sync.changeOf(snippet.id) > seenChange, library.get(snippet.id) !== undefined),
  );

  /** "Reload": the stored version replaces the edit. */
  function reload() {
    const stored = library.get(snippet.id);
    if (stored) draft = { ...stored };
    nameError = bodyError = error = null;
    seenChange = sync.changeOf(snippet.id);
    card.querySelector<HTMLElement>("#snippet-name")?.focus();
  }

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    nameError = draft.name.trim() ? null : "Name is required";
    bodyError = draft.body.trim() ? null : "The script is empty";
    error = null;
    if (!nameError && !bodyError) {
      busy = true;
      try {
        onSaved(await library.save({ ...draft }));
        return;
      } catch (e) {
        // The backend checks the same rules; put its answer at the field it is about.
        const message = errorMessage(e);
        if ((e as ApiError)?.code === "snippet_invalid" && message === "Name is required") nameError = message;
        else if ((e as ApiError)?.code === "snippet_invalid" && message === "The script is empty") bodyError = message;
        else error = message;
      } finally {
        busy = false;
      }
    }
    await tick();
    card.querySelector<HTMLElement>("[aria-invalid='true']")?.focus();
  }
</script>

<Modal labelledby="snippet-editor-title" initialFocus="[data-autofocus]" {busy} onEscape={onCancel}>
  <div class="backdrop">
    <form class="card" bind:this={card} onsubmit={submit} novalidate>
      <h3 id="snippet-editor-title">{isNew ? "New snippet" : `Edit ${snippet.name}`}</h3>
      {#if syncBanner}
        <SyncBanner
          banner={syncBanner}
          onReload={reload}
          onKeep={() => {
            seenChange = sync.changeOf(snippet.id);
            card.querySelector<HTMLElement>("#snippet-name")?.focus();
          }}
        />
      {/if}
      <label>
        Name
        <input
          id="snippet-name"
          bind:value={draft.name}
          data-autofocus
          autocomplete="off"
          aria-invalid={nameError ? "true" : undefined}
          aria-describedby={nameError ? "snippet-name-error" : undefined}
        />
        {#if nameError}<small id="snippet-name-error" class="field-error">{nameError}</small>{/if}
      </label>
      <label>
        Dialect
        <select id="snippet-dialect" bind:value={draft.dialect}>
          {#each DIALECTS as d (d.value)}
            <option value={d.value}>{d.label}</option>
          {/each}
        </select>
      </label>
      <label>
        Script
        <textarea
          id="snippet-body"
          bind:value={draft.body}
          rows="10"
          spellcheck="false"
          autocomplete="off"
          aria-invalid={bodyError ? "true" : undefined}
          aria-describedby={[bodyError ? "snippet-body-error" : "", "snippet-vars"].filter(Boolean).join(" ")}
        ></textarea>
        {#if bodyError}<small id="snippet-body-error" class="field-error">{bodyError}</small>{/if}
        <small id="snippet-vars" aria-live="polite">{vars ?? "Variables: {{name}} or {{name:default}}"}</small>
      </label>
      {#if error}<div class="error" role="alert">{error}</div>{/if}
      <div class="buttons">
        <span class="spacer"></span>
        <button type="button" onclick={onCancel}>Cancel</button>
        <button type="submit" class="primary" disabled={busy}>Save</button>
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
  h3 {
    margin: 0;
  }
  textarea {
    font: 13px var(--font-mono);
    resize: vertical;
    min-height: 8em;
    tab-size: 4;
  }
  small {
    color: var(--text-dim);
    overflow-wrap: anywhere;
  }
  .field-error {
    color: var(--danger);
  }
  .buttons {
    display: flex;
    gap: 8px;
  }
  .spacer {
    flex: 1;
  }
</style>
