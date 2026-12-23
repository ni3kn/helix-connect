<script lang="ts">
  interface Props {
    /** From `editorBanner`. */
    banner: { text: string; reload: boolean };
    /** Loads the version that came in; the edit is dropped. */
    onReload: () => void;
    /** Closes the banner; saving makes this version the newest. */
    onKeep: () => void;
  }
  let { banner, onReload, onKeep }: Props = $props();
</script>

<!-- An open editor's item was changed or deleted by a sync. -->
<div class="banner" role="status">
  <span>{banner.text}</span>
  {#if banner.reload}
    <button type="button" onclick={onReload}>Reload</button>
  {/if}
  <button type="button" onclick={onKeep}>Keep editing</button>
</div>

<style>
  .banner {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 10px;
    border: 1px solid var(--border);
    border-left: 3px solid var(--accent);
    border-radius: var(--radius);
    background: var(--bg-field);
    font-size: 13px;
  }
  span {
    flex: 1;
  }
  button {
    padding: 4px 8px;
    font-size: 12px;
  }
</style>
