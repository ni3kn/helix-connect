<script lang="ts">
  import { onMount } from "svelte";
  import { api, errorMessage, isApiError } from "./api";
  import Icon from "./Icon.svelte";
  import Modal from "./Modal.svelte";
  import type { SshKey } from "./types";

  interface Props {
    onClose: () => void;
  }
  let { onClose }: Props = $props();

  type Mode = "list" | "generate" | "import";

  let keys = $state<SshKey[]>([]);
  let mode = $state<Mode>("list");
  let label = $state("");
  let privateKey = $state("");
  let passphrase = $state("");
  let needsPassphrase = $state(false);
  let busy = $state(false);
  let error = $state<string | null>(null);
  let copied = $state<string | null>(null);
  let confirmDelete = $state<string | null>(null);

  async function refresh() {
    try {
      keys = await api.sshKeysList();
    } catch (e) {
      error = errorMessage(e);
    }
  }

  onMount(() => {
    refresh();
  });

  function show(next: Mode) {
    mode = next;
    label = "";
    privateKey = "";
    passphrase = "";
    needsPassphrase = false;
    error = null;
  }

  async function generate(e: SubmitEvent) {
    e.preventDefault();
    busy = true;
    error = null;
    try {
      await api.sshKeyGenerate(label);
      show("list");
      await refresh();
    } catch (err) {
      error = errorMessage(err);
    } finally {
      busy = false;
    }
  }

  async function importKey(e: SubmitEvent) {
    e.preventDefault();
    busy = true;
    error = null;
    try {
      await api.sshKeyImport(label, privateKey, passphrase || null);
      show("list");
      await refresh();
    } catch (err) {
      if (isApiError(err, "passphrase_required")) {
        needsPassphrase = true;
        error = "This key is protected. Enter its passphrase.";
      } else {
        error = errorMessage(err);
      }
    } finally {
      busy = false;
    }
  }

  async function loadFile(e: Event) {
    const file = (e.currentTarget as HTMLInputElement).files?.[0];
    if (!file) return;
    privateKey = await file.text();
    if (!label) label = file.name.replace(/\.(pem|key|ppk)$/i, "");
  }

  async function copy(key: SshKey) {
    try {
      await navigator.clipboard.writeText(key.public_key);
      copied = key.id;
      setTimeout(() => {
        if (copied === key.id) copied = null;
      }, 1500);
    } catch {
      error = "Could not copy to the clipboard.";
    }
  }

  // First click arms the button, second click deletes.
  async function remove(key: SshKey) {
    if (confirmDelete !== key.id) {
      confirmDelete = key.id;
      return;
    }
    confirmDelete = null;
    error = null;
    try {
      await api.sshKeyDelete(key.id);
      await refresh();
    } catch (e) {
      error = errorMessage(e);
    }
  }
</script>

<!-- The dialog itself takes focus: no button is a better first stop than another. -->
<Modal labelledby="keys-title" initialFocus="[role='dialog']" onEscape={onClose}>
  <div class="backdrop">
    <div class="card">
      <h3 id="keys-title">SSH keys</h3>

      {#if mode === "list"}
        {#if keys.length === 0}
          <p class="empty">No keys yet. Generate a new one or import an existing private key.</p>
        {:else}
          <ul class="keys">
            {#each keys as key (key.id)}
              <li>
                <span class="icon"><Icon name="key" /></span>
                <div class="info">
                  <span class="label">{key.label}</span>
                  <span class="fp" title={key.fingerprint}>{key.algorithm} · {key.fingerprint}</span>
                </div>
                <button type="button" class="small" title="Copy public key" onclick={() => copy(key)}>
                  <Icon name={copied === key.id ? "check" : "copy"} />
                  {copied === key.id ? "Copied" : "Public key"}
                </button>
                <button
                  type="button"
                  class="small danger"
                  class:armed={confirmDelete === key.id}
                  aria-label="Delete {key.label}"
                  onclick={() => remove(key)}
                >
                  {confirmDelete === key.id ? "Delete?" : "Delete"}
                </button>
              </li>
            {/each}
          </ul>
        {/if}
        {#if error}<div class="error" role="alert">{error}</div>{/if}
        <div class="sr-only" role="status">
          {confirmDelete ? "Press Delete again to delete this key." : ""}
        </div>
        <div class="buttons">
          <button type="button" onclick={() => show("generate")}>Generate key</button>
          <button type="button" onclick={() => show("import")}>Import key</button>
          <span class="spacer"></span>
          <button type="button" class="primary" onclick={onClose}>Done</button>
        </div>
      {:else if mode === "generate"}
        <form onsubmit={generate}>
          <p>Creates a new Ed25519 key in the vault. Copy its public key to the server's <code>~/.ssh/authorized_keys</code>.</p>
          <label>
            Name
            <!-- svelte-ignore a11y_autofocus -->
            <input id="key-label" bind:value={label} placeholder="e.g. laptop" autofocus />
          </label>
          {#if error}<div class="error" role="alert">{error}</div>{/if}
          <div class="buttons">
            <span class="spacer"></span>
            <button type="button" onclick={() => show("list")}>Back</button>
            <button type="submit" class="primary" disabled={busy || !label.trim()}>Generate</button>
          </div>
        </form>
      {:else}
        <form onsubmit={importKey}>
          <p>Paste a private key (OpenSSH, PEM or PuTTY) or pick the file. Helix stores it encrypted in the vault.</p>
          <label>
            Name
            <input id="import-label" bind:value={label} placeholder="e.g. id_ed25519" />
          </label>
          <label>
            Private key
            <textarea id="import-key" bind:value={privateKey} rows="6" spellcheck="false" placeholder="-----BEGIN OPENSSH PRIVATE KEY-----"></textarea>
          </label>
          <label class="file">
            <input id="import-file" type="file" onchange={loadFile} />
          </label>
          {#if needsPassphrase}
            <label>
              Passphrase
              <!-- svelte-ignore a11y_autofocus -->
              <input id="import-passphrase" type="password" bind:value={passphrase} autocomplete="off" autofocus />
            </label>
          {/if}
          {#if error}<div class="error" role="alert">{error}</div>{/if}
          <div class="buttons">
            <span class="spacer"></span>
            <button type="button" onclick={() => show("list")}>Back</button>
            <button type="submit" class="primary" disabled={busy || !label.trim() || !privateKey.trim()}>Import</button>
          </div>
        </form>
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
    z-index: 6;
  }
  .card {
    width: 520px;
    max-width: calc(100vw - 32px);
    display: grid;
    gap: 14px;
    padding: 24px;
    background: var(--bg-raised);
    backdrop-filter: blur(var(--popup-blur));
    border: 1px solid var(--border);
    border-radius: var(--radius-lg);
    box-shadow: 0 16px 48px rgba(0, 0, 0, 0.45);
  }
  form {
    display: grid;
    gap: 12px;
  }
  h3,
  p {
    margin: 0;
  }
  p {
    color: var(--text-dim);
    font-size: 13px;
  }
  code {
    font-family: var(--font-mono);
    font-size: 12px;
  }
  .keys {
    list-style: none;
    margin: 0;
    padding: 0;
    display: grid;
    gap: 4px;
    max-height: 320px;
    overflow: auto;
  }
  .keys li {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 10px;
    border-radius: var(--radius);
    background: var(--bg-field);
  }
  .icon {
    display: grid;
    color: var(--accent);
  }
  .info {
    flex: 1;
    min-width: 0;
    display: grid;
  }
  .label {
    font-weight: 600;
  }
  .fp {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--text-dim);
    font: 12px var(--font-mono);
  }
  .small {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 4px 8px;
    font-size: 12px;
  }
  .danger.armed {
    border-color: var(--danger);
  }
  textarea {
    font: 12px var(--font-mono);
    color: var(--text);
    background: var(--bg-field);
    border: 1px solid var(--border-input);
    border-radius: var(--radius);
    padding: 8px 10px;
    resize: vertical;
  }
  textarea:focus {
    outline: none;
    border-color: var(--accent);
    box-shadow: 0 0 0 3px var(--term-sel);
  }
  .file input {
    padding: 4px 0;
    border: none;
    background: none;
    box-shadow: none;
  }
  .empty {
    padding: 12px 0;
  }
  .buttons {
    display: flex;
    gap: 8px;
  }
  .spacer {
    flex: 1;
  }
</style>
