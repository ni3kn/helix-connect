<script lang="ts">
  import { errorMessage } from "./errors";
  import { keptSyncError, sync, syncView, type SyncFailure } from "./sync.svelte";

  interface Props {
    /** Opens the sync dialog: setting up, the settings and the conflicts live there. */
    onOpen: () => void;
  }
  let { onOpen }: Props = $props();

  let shown = $derived(syncView(sync.status, sync.now));
  let failure = $state<SyncFailure | null>(null);

  // Cleared, not just hidden: it must not come back when the status changes again.
  $effect(() => {
    if (failure && !keptSyncError(failure, sync.status)) failure = null;
  });

  async function syncNow() {
    // aria-disabled, not disabled: the focus stays on the button while it syncs.
    if (shown.syncNow !== "enabled") return;
    failure = null;
    try {
      await sync.syncNow();
    } catch (e) {
      // The status was reloaded before the throw.
      failure = keptSyncError({ message: errorMessage(e), okAt: sync.status?.last_ok_at ?? null }, sync.status);
    }
  }
</script>

<div class="sync">
  <p class="state">{shown.text}</p>
  {#if shown.error}<p class="trouble">{shown.error}</p>{/if}
  <div class="buttons">
    {#if shown.syncNow}
      <button type="button" aria-disabled={shown.syncNow === "disabled" ? "true" : undefined} onclick={syncNow}>Sync now</button>
    {/if}
    <button type="button" aria-haspopup="dialog" onclick={onOpen}>{shown.settings}</button>
  </div>
  {#if shown.conflicts}
    <div class="conflicts">
      <span>{shown.conflicts}</span>
      <button type="button" aria-haspopup="dialog" onclick={onOpen}>Resolve…</button>
    </div>
  {/if}
  {#if failure}<p class="trouble" role="alert">{failure.message}</p>{/if}
</div>

<style>
  .sync {
    flex: 1;
    min-height: 0;
    overflow: auto;
    display: grid;
    gap: 10px;
    align-content: start;
    padding: 0 12px 12px;
  }
  p {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .trouble {
    color: var(--danger);
    font-size: 12px;
  }
  .buttons,
  .conflicts {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }
  .conflicts span {
    color: var(--danger);
  }
  button[aria-disabled="true"] {
    color: var(--text-dim);
    cursor: default;
  }
</style>
