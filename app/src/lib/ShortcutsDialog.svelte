<script lang="ts">
  import Modal from "./Modal.svelte";
  import { SHORTCUTS, type Shortcut } from "./shortcuts";

  interface Props {
    onClose: () => void;
  }
  let { onClose }: Props = $props();

  const uid = $props.id();
  const AREAS: Shortcut["where"][] = [
    "Everywhere",
    "Terminal",
    "Host list",
    "Snippet list",
    "Sidebar edge",
    "File list",
    "Menus",
    "Remote desktop",
  ];
  const groups = AREAS.map((where) => ({ where, rows: SHORTCUTS.filter((s) => s.where === where) })).filter(
    (g) => g.rows.length > 0,
  );
</script>

<Modal labelledby="{uid}-title" initialFocus="[data-autofocus]" onEscape={onClose}>
  <div class="backdrop">
    <div class="card">
      <h3 id="{uid}-title">Keyboard shortcuts</h3>
      <!-- Scrollable from the keyboard: the tables hold nothing focusable. -->
      <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
      <div class="body" role="region" aria-label="Shortcuts" tabindex="0">
        {#each groups as group (group.where)}
          <table>
            <caption>{group.where}</caption>
            <thead>
              <tr><th scope="col">Keys</th><th scope="col">Action</th></tr>
            </thead>
            <tbody>
              {#each group.rows as row (row.keys + row.action)}
                <tr><td><kbd>{row.keys}</kbd></td><td>{row.action}</td></tr>
              {/each}
            </tbody>
          </table>
        {/each}
        <p class="note">The Everywhere keys go to a remote desktop while it has the keyboard: press Ctrl+Alt+Home first.</p>
      </div>
      <div class="buttons">
        <button type="button" class="primary" data-autofocus onclick={onClose}>Close</button>
      </div>
    </div>
  </div>
</Modal>

<style>
  .note {
    margin: 0.75rem 0 0;
    font-size: 0.9em;
  }
  .backdrop {
    position: fixed;
    inset: 0;
    display: grid;
    place-items: center;
    background: var(--scrim);
    backdrop-filter: blur(var(--scrim-blur));
  }
  .card {
    width: 560px;
    max-width: calc(100vw - 32px);
    max-height: calc(100vh - 48px);
    display: grid;
    grid-template-rows: auto 1fr auto;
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
  .body {
    min-height: 0;
    overflow-y: auto;
    display: grid;
    gap: 16px;
  }
  table {
    width: 100%;
    border-collapse: collapse;
  }
  caption {
    text-align: left;
    font-weight: 600;
    padding-bottom: 4px;
  }
  th {
    text-align: left;
    font-weight: normal;
    color: var(--text-dim);
    padding: 4px 0;
    border-bottom: 1px solid var(--border);
  }
  td {
    padding: 4px 0;
    vertical-align: top;
  }
  td:first-child {
    width: 40%;
    padding-right: 12px;
  }
  kbd {
    font: 12px var(--font-mono);
  }
  .buttons {
    display: flex;
    justify-content: flex-end;
  }
</style>
