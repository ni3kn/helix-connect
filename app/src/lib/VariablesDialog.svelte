<script lang="ts">
  import { tick } from "svelte";
  import Modal from "./Modal.svelte";
  import VariableFields from "./VariableFields.svelte";
  import { firstMissing, type Variable } from "./snippets";

  interface Props {
    /** E.g. "Paste Disk usage". */
    title: string;
    vars: Variable[];
    /** The last values for this snippet, else the defaults. */
    initial: Record<string, string>;
    confirmLabel: string;
    onSubmit: (values: Record<string, string>) => void;
    onCancel: () => void;
  }
  let { title, vars, initial, confirmLabel, onSubmit, onCancel }: Props = $props();

  const uid = $props.id();
  // svelte-ignore state_referenced_locally
  let values = $state({ ...initial });
  let missing = $state<string | null>(null);
  let card: HTMLFormElement;

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    missing = firstMissing(vars, values);
    if (missing) {
      await tick();
      card.querySelector<HTMLInputElement>(`[data-var="${CSS.escape(missing)}"]`)?.focus();
      return;
    }
    onSubmit({ ...values });
  }
</script>

<Modal labelledby="{uid}-title" onEscape={onCancel}>
  <div class="backdrop">
    <form class="card" bind:this={card} onsubmit={submit} novalidate>
      <h3 id="{uid}-title">{title}</h3>
      <VariableFields {vars} bind:values {missing} idPrefix={uid} />
      <div class="buttons">
        <span class="spacer"></span>
        <button type="button" onclick={onCancel}>Cancel</button>
        <button type="submit" class="primary">{confirmLabel}</button>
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
    width: 420px;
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
  .buttons {
    display: flex;
    gap: 8px;
  }
  .spacer {
    flex: 1;
  }
</style>
