<script lang="ts">
  import Modal from "./Modal.svelte";
  import { displayPath, formatDate, formatSize, isDir } from "./files";
  import type { ConflictChoice, FsEntry, TransferConflict } from "./types";

  interface Props {
    conflict: TransferConflict;
    /** The target is on the Windows disk: show its path as `C:\…`. */
    windowsDisk: boolean;
    onChoose: (choice: ConflictChoice) => void;
  }
  let { conflict, windowsDisk, onChoose }: Props = $props();

  const uid = $props.id();
  let name = $derived(conflict.path.split("/").pop() ?? conflict.path);

  function describe(e: FsEntry): string {
    if (isDir(e)) return "Folder";
    return [formatSize(e.size), formatDate(e.modified)].filter(Boolean).join(" · ");
  }
</script>

<!-- Skip has the focus, so a quick Enter never overwrites anything. Escape skips this item too. -->
<Modal
  role="alertdialog"
  labelledby="{uid}-title"
  describedby="{uid}-details"
  initialFocus="[data-autofocus]"
  onEscape={() => onChoose("skip")}
>
  <div class="backdrop">
    <div class="card">
      <h3 id="{uid}-title">"{name}" already exists</h3>
      <div id="{uid}-details" class="details">
        <p class="path">{displayPath(conflict.path, windowsDisk)}</p>
        <dl>
          <dt>New</dt>
          <dd>{describe(conflict.source)}</dd>
          <dt>Existing</dt>
          <dd>{describe(conflict.target)}</dd>
        </dl>
        {#if conflict.kinds_differ}
          <p class="note">
            {conflict.is_dir ? "A folder can't replace a file" : "A file can't replace a folder"}. Skip it, or
            Rename to keep both.
          </p>
        {/if}
      </div>
      <div class="buttons">
        <button onclick={() => onChoose("cancel")}>Cancel</button>
        <span class="spacer"></span>
        <button data-autofocus onclick={() => onChoose("skip")}>Skip</button>
        <button onclick={() => onChoose("rename")}>Rename</button>
        {#if !conflict.kinds_differ}
          <button class="danger" onclick={() => onChoose("replace")}>Replace</button>
        {/if}
      </div>
      {#if conflict.multiple}
        <div class="buttons all">
          <span class="spacer"></span>
          <button onclick={() => onChoose("skip_all")}>Skip all</button>
          <button onclick={() => onChoose("rename_all")}>Rename all</button>
          {#if !conflict.kinds_differ}
            <button class="danger" onclick={() => onChoose("replace_all")}>Replace all</button>
          {/if}
        </div>
      {/if}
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
    z-index: 26;
  }
  .card {
    width: 480px;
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
    overflow-wrap: anywhere;
  }
  /* Groups the path, the sizes and the note for aria-describedby; the card's gap stays. */
  .details {
    display: grid;
    gap: 12px;
  }
  .path {
    margin: 0;
    font-family: var(--font-mono);
    font-size: 12px;
    color: var(--text-dim);
    overflow-wrap: anywhere;
  }
  dl {
    display: grid;
    grid-template-columns: auto 1fr;
    gap: 4px 16px;
    margin: 0;
  }
  dt {
    color: var(--text-dim);
  }
  .note {
    margin: 0;
    font-size: 13px;
    color: var(--text-dim);
  }
  dd {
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
