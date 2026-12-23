<script lang="ts">
  import Modal from "./Modal.svelte";
  import type { VaultChoice } from "./types";

  interface Props {
    vaults: VaultChoice[];
    active: string;
    onPick: (id: string) => void;
    onCancel: () => void;
  }
  let { vaults, active, onPick, onCancel }: Props = $props();

  const uid = $props.id();
</script>

<Modal labelledby="{uid}-title" describedby="{uid}-hint" initialFocus="[data-autofocus]" onEscape={onCancel}>
  <div class="backdrop">
    <div class="card">
      <h3 id="{uid}-title">Switch vault</h3>
      <ul>
        {#each vaults as v (v.id)}
          <li>
            <button
              type="button"
              aria-current={v.id === active ? "true" : undefined}
              data-autofocus={v.id !== active ? "" : undefined}
              onclick={() => (v.id === active ? onCancel() : onPick(v.id))}
            >
              <span>{v.name}</span>
              {#if v.id === active}<small>Current</small>{/if}
            </button>
          </li>
        {/each}
      </ul>
      <p id="{uid}-hint">Create or clone a vault from the lock screen.</p>
      <div class="buttons">
        <button type="button" onclick={onCancel}>Cancel</button>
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
  }
  .card {
    width: 360px;
    max-width: calc(100vw - 32px);
    max-height: calc(100vh - 48px);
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
  p,
  ul {
    margin: 0;
  }
  ul {
    padding: 0;
    list-style: none;
    display: grid;
    gap: 4px;
  }
  li button {
    width: 100%;
    display: flex;
    justify-content: space-between;
    align-items: center;
    gap: 8px;
  }
  li span {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  p,
  small {
    color: var(--text-dim);
    font-size: 12px;
  }
  .buttons {
    display: flex;
    justify-content: flex-end;
  }
</style>
