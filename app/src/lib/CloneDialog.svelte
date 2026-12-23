<script lang="ts">
  import { api } from "./api";
  import Modal from "./Modal.svelte";
  import { errorMessage } from "./errors";

  interface Props {
    /** No vault yet: the clone becomes the first one. Else it is added under its own name. */
    firstRun: boolean;
    /** Asks first when something would close; false: stay. */
    confirmLeave: () => Promise<boolean>;
    /** The clone is the active vault now, unlocked; `backup` is where a folder without a
     *  vault that was in its place went. */
    onCloned: (backup: string | null) => void;
    onCancel: () => void;
  }
  let { firstRun, confirmLeave, onCloned, onCancel }: Props = $props();

  let name = $state("");
  let url = $state("");
  let token = $state("");
  let password = $state("");
  let busy = $state(false);
  let error = $state<string | null>(null);

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    // Cloning a further vault switches to it, which closes what is open.
    if (!firstRun && !(await confirmLeave())) return;
    busy = true;
    error = null;
    try {
      const { backup } = await api.vaultClone(url, token, password, firstRun ? null : name);
      token = "";
      password = "";
      onCloned(backup);
    } catch (err) {
      error = errorMessage(err);
    } finally {
      busy = false;
    }
  }
</script>

<Modal labelledby="clone-title" describedby="clone-desc" initialFocus={firstRun ? "#clone-url" : "#clone-name"} {busy} onEscape={onCancel}>
  <div class="backdrop">
    <form class="card" onsubmit={submit}>
      <h3 id="clone-title">Clone vault from Git</h3>
      <p id="clone-desc">Gets the vault you synced from another computer. You need its master password.</p>
      {#if !firstRun}
        <label>
          Name
          <input id="clone-name" bind:value={name} maxlength="64" autocomplete="off" />
        </label>
      {/if}
      <label>
        Repository URL
        <input
          id="clone-url"
          bind:value={url}
          placeholder="https://gitlab.com/you/helix-vault.git"
          autocomplete="off"
          spellcheck="false"
        />
      </label>
      <label>
        Access token
        <input id="clone-token" type="password" bind:value={token} autocomplete="off" />
      </label>
      <label>
        Master password
        <input id="clone-password" type="password" bind:value={password} autocomplete="current-password" />
        <small>The password of the vault in the repository.</small>
      </label>
      {#if error}<div class="error" role="alert">{error}</div>{/if}
      <div class="buttons">
        <span class="spacer"></span>
        <button type="button" onclick={onCancel} disabled={busy}>Cancel</button>
        <button
          type="submit"
          class="primary"
          disabled={busy || !url.trim() || !token.trim() || !password || (!firstRun && !name.trim())}
        >
          {busy ? "Cloning…" : "Clone"}
        </button>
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
    z-index: 101;
  }
  .card {
    width: 440px;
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
  p,
  small {
    color: var(--text-dim);
    font-size: 13px;
  }
  small {
    font-size: 12px;
  }
  .buttons {
    display: flex;
    gap: 8px;
  }
  .spacer {
    flex: 1;
  }
</style>
