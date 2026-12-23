<script lang="ts">
  import Modal from "./Modal.svelte";

  interface Props {
    title: string;
    message: string;
    confirmLabel: string;
    cancelLabel: string;
    onConfirm: () => void;
    onCancel: () => void;
  }
  let { title, message, confirmLabel, cancelLabel, onConfirm, onCancel }: Props = $props();

  const uid = $props.id();
</script>

<!-- The safe choice has the focus, so Enter does not destroy anything. -->
<Modal
  role="alertdialog"
  labelledby="{uid}-title"
  describedby="{uid}-message"
  initialFocus="[data-autofocus]"
  onEscape={onCancel}
>
  <div class="backdrop">
    <div class="card">
      <h3 id="{uid}-title">{title}</h3>
      <p id="{uid}-message">{message}</p>
      <div class="buttons">
        <span class="spacer"></span>
        <button type="button" data-autofocus onclick={onCancel}>{cancelLabel}</button>
        <button type="button" class="danger" onclick={onConfirm}>{confirmLabel}</button>
      </div>
    </div>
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
  h3,
  p {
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
