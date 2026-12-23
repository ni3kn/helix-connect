<script lang="ts">
  import { statusAnnouncement, statusTitle, sync } from "./sync.svelte";

  interface Props {
    /** Shows the Sync view. */
    onOpen: () => void;
  }
  let { onOpen }: Props = $props();

  let text = $derived(sync.text);
  let trouble = $derived(sync.status?.state === "failed" || sync.status?.state === "offline");
</script>

<!-- Only while sync is on. The text carries the state; the colour only repeats it. -->
{#if text}
  <button type="button" class="sync" class:trouble title={statusTitle(sync.status)} onclick={onOpen}>
    {text}
  </button>
{/if}
<span class="sr-only" role="status">{statusAnnouncement(sync.status)}</span>

<style>
  .sync {
    padding: 0 6px;
    border: none;
    background: none;
    font: inherit;
    color: inherit;
  }
  .sync:hover {
    color: var(--text);
    background: var(--bg-hover);
  }
  .sync.trouble {
    color: var(--danger);
  }
</style>
