<script lang="ts">
  import { onMount, tick } from "svelte";
  import Modal from "./Modal.svelte";

  interface Props {
    title: string;
    label: string;
    initial: string;
    confirmLabel: string;
    error: string | null;
    busy: boolean;
    /** "password": a masked field whose value is not trimmed. */
    type?: "text" | "password";
    /** A checkbox under the field (off at first), e.g. "Save in vault"; its state goes to `onSubmit`. */
    checkLabel?: string | null;
    onSubmit: (value: string, checked: boolean) => void;
    onCancel: () => void;
  }
  let { title, label, initial, confirmLabel, error, busy, type = "text", checkLabel = null, onSubmit, onCancel }: Props = $props();

  const uid = $props.id();
  let value = $state("");
  let checked = $state(false);
  let input: HTMLInputElement;
  // A password is taken as typed; a name loses its outer spaces.
  let submitted = $derived(type === "password" ? value : value.trim());

  onMount(async () => {
    value = initial;
    await tick();
    input.focus();
    if (type === "password") return;
    // Select the name without its extension, like a file manager does.
    const dot = initial.lastIndexOf(".");
    input.setSelectionRange(0, dot > 0 ? dot : initial.length);
  });
</script>

<Modal labelledby="{uid}-title" initialFocus="input" {busy} onEscape={onCancel}>
  <div class="backdrop">
    <form
      class="card"
      onsubmit={(e) => {
        e.preventDefault();
        if (submitted) onSubmit(submitted, checked);
      }}
    >
      <h3 id="{uid}-title">{title}</h3>
      <label>
        {label}
        <input bind:this={input} bind:value {type} spellcheck="false" autocomplete="off" />
      </label>
      {#if checkLabel}
        <label class="check"><input type="checkbox" bind:checked /> {checkLabel}</label>
      {/if}
      {#if error}<div class="error" role="alert">{error}</div>{/if}
      <div class="buttons">
        <span class="spacer"></span>
        <button type="button" disabled={busy} onclick={onCancel}>Cancel</button>
        <button type="submit" class="primary" disabled={busy || !submitted}>{confirmLabel}</button>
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
    z-index: 25;
  }
  .card {
    width: 400px;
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
  h3 {
    margin: 0;
  }
  .buttons {
    display: flex;
    gap: 8px;
  }
  .spacer {
    flex: 1;
  }
  .check {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .check input {
    width: auto;
    margin: 0;
  }
</style>
