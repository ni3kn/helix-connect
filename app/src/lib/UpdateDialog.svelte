<script lang="ts">
  import Modal from "./Modal.svelte";
  import { formatBytes, progressPercent, updater } from "./updater.svelte";

  interface Props {
    /** Non-null when active transfers, open edits, forwards, runs, or sync would be interrupted. */
    warning: string | null;
    onClose: () => void;
  }
  let { warning, onClose }: Props = $props();

  const uid = $props.id();
  let update = $derived(updater.available);
  let pct = $derived(progressPercent(updater.progress));
</script>

{#if update}
  <Modal labelledby="{uid}-title" initialFocus="[data-autofocus]" onEscape={onClose}>
    <div class="backdrop">
      <div class="card">
        <h3 id="{uid}-title">Update available: Helix v{update.version}</h3>
        <p class="meta">Current version: v{update.currentVersion}</p>

        {#if update.body}
          <div class="notes" role="region" aria-label="Release notes">{update.body}</div>
        {/if}

        {#if !update.canInstall}
          <p class="info">
            Automatic installation is not available for this package format. Download the latest release from GitHub Releases.
          </p>
        {:else if warning && !updater.installing}
          <p class="warn" role="alert">{warning}</p>
        {/if}

        {#if updater.installing}
          <div class="progress-wrap" role="status" aria-live="polite">
            <div class="bar">
              <div class="fill" class:indeterminate={pct === null} style:width={pct === null ? "35%" : `${pct}%`}></div>
            </div>
            <span class="meta">
              {#if updater.progress?.finished}
                Installing and restarting…
              {:else if pct !== null && updater.progress?.total}
                Downloading… {pct}% ({formatBytes(updater.progress.downloaded)} / {formatBytes(updater.progress.total)})
              {:else}
                Downloading… {formatBytes(updater.progress?.downloaded ?? 0)}
              {/if}
            </span>
          </div>
        {/if}

        {#if updater.error}
          <p class="error" role="alert">{updater.error}</p>
        {/if}

        <div class="buttons">
          <span class="spacer"></span>
          <button type="button" data-autofocus disabled={updater.installing} onclick={onClose}>Later</button>
          {#if update.canInstall}
            <button type="button" class="primary" disabled={updater.installing} onclick={() => void updater.install()}>
              {updater.installing ? "Installing…" : "Install and restart"}
            </button>
          {:else}
            <button type="button" class="primary" onclick={() => void updater.openReleases()}>Open Releases page</button>
          {/if}
        </div>
      </div>
    </div>
  </Modal>
{/if}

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
    width: 480px;
    max-width: calc(100vw - 32px);
    max-height: calc(100vh - 48px);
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
  .meta {
    color: var(--text-dim);
    font-size: 12px;
  }
  .notes {
    max-height: 220px;
    overflow-y: auto;
    padding: 10px 12px;
    border: 1px solid var(--border);
    border-radius: var(--radius);
    background: var(--bg);
    font-size: 12px;
    line-height: 1.45;
    white-space: pre-wrap;
    word-break: break-word;
  }
  .info {
    font-size: 13px;
    color: var(--text-dim);
  }
  .warn {
    padding: 8px 10px;
    border: 1px solid var(--danger);
    border-radius: var(--radius);
    color: var(--danger);
    font-size: 12px;
  }
  .error {
    color: var(--danger);
    font-size: 12px;
  }
  .progress-wrap {
    display: grid;
    gap: 6px;
  }
  .bar {
    height: 6px;
    border-radius: 3px;
    background: var(--border);
    overflow: hidden;
  }
  .fill {
    height: 100%;
    background: var(--accent);
    transition: width 120ms linear;
  }
  .fill.indeterminate {
    animation: slide 1.2s ease-in-out infinite;
  }
  @keyframes slide {
    0% {
      transform: translateX(-100%);
    }
    100% {
      transform: translateX(300%);
    }
  }
  .buttons {
    display: flex;
    gap: 8px;
  }
  .spacer {
    flex: 1;
  }
</style>
