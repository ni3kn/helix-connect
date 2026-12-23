<script lang="ts">
  import { onMount } from "svelte";
  import { formatOctal, parseOctal } from "./files";
  import Modal from "./Modal.svelte";

  interface Props {
    /** Number of selected items. */
    count: number;
    /** Mode of the first selected item. */
    initial: number;
    /** A folder is selected, so "Apply to subfolders" makes sense. */
    anyDir: boolean;
    error: string | null;
    busy: boolean;
    onApply: (mode: number, recursive: boolean) => void;
    onCancel: () => void;
  }
  let { count, initial, anyDir, error, busy, onApply, onCancel }: Props = $props();

  const WHO = [
    { label: "Owner", shift: 6 },
    { label: "Group", shift: 3 },
    { label: "Others", shift: 0 },
  ];
  const WHAT = [
    { label: "Read", bit: 4 },
    { label: "Write", bit: 2 },
    { label: "Execute", bit: 1 },
  ];

  const uid = $props.id();
  let mode = $state(0);
  let octal = $state("");
  let recursive = $state(false);
  let valid = $derived(parseOctal(octal) !== null);

  onMount(() => {
    mode = initial & 0o7777;
    octal = formatOctal(mode);
  });

  function toggle(mask: number) {
    mode ^= mask;
    octal = formatOctal(mode);
  }

  function onOctal() {
    const parsed = parseOctal(octal);
    if (parsed !== null) mode = parsed;
  }
</script>

<Modal labelledby="{uid}-title" {busy} onEscape={onCancel}>
  <div class="backdrop">
    <form
      class="card"
      onsubmit={(e) => {
        e.preventDefault();
        if (valid) onApply(mode, anyDir && recursive);
      }}
    >
      <h3 id="{uid}-title">Permissions{count > 1 ? ` of ${count} items` : ""}</h3>
      <table>
        <thead>
          <tr>
            <th></th>
            {#each WHAT as what (what.label)}<th>{what.label}</th>{/each}
          </tr>
        </thead>
        <tbody>
          {#each WHO as who (who.label)}
            <tr>
              <th scope="row">{who.label}</th>
              {#each WHAT as what (what.label)}
                {@const mask = what.bit << who.shift}
                <td>
                  <input
                    type="checkbox"
                    aria-label="{who.label} {what.label}"
                    checked={(mode & mask) !== 0}
                    onchange={() => toggle(mask)}
                  />
                </td>
              {/each}
            </tr>
          {/each}
        </tbody>
      </table>
      <label class="octal">
        Octal
        <input bind:value={octal} oninput={onOctal} maxlength="4" spellcheck="false" />
      </label>
      {#if anyDir}
        <label class="check"><input type="checkbox" bind:checked={recursive} /> Apply to subfolders</label>
      {/if}
      {#if error}<div class="error" role="alert">{error}</div>{/if}
      <div class="buttons">
        <span class="spacer"></span>
        <button type="button" disabled={busy} onclick={onCancel}>Cancel</button>
        <button type="submit" class="primary" disabled={busy || !valid}>Apply</button>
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
    width: 380px;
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
  table {
    border-collapse: collapse;
  }
  th {
    font-weight: 500;
    color: var(--text-dim);
    text-align: left;
    padding: 4px 8px 4px 0;
  }
  td {
    text-align: center;
  }
  .octal input {
    width: 90px;
    font-family: var(--font-mono);
  }
  .check {
    display: flex;
    flex-direction: row;
    align-items: center;
    gap: 8px;
  }
  .buttons {
    display: flex;
    gap: 8px;
  }
  .spacer {
    flex: 1;
  }
</style>
