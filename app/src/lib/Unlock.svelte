<script lang="ts">
  import { tick } from "svelte";
  import { api, errorMessage } from "./api";
  import CloneDialog from "./CloneDialog.svelte";
  import ForwardsButton from "./ForwardsButton.svelte";
  import Icon from "./Icon.svelte";
  import Modal from "./Modal.svelte";
  import { PASSWORD_CHANGED_TEXT, sync } from "./sync.svelte";
  import type { VaultStatus } from "./types";

  interface Props {
    status: VaultStatus;
    /** Open terminal tabs; they keep running behind the lock. */
    sessions: number;
    /** Why the last switch failed. */
    switchError: string | null;
    /** Asks first when something would close; false: stay. */
    confirmLeave: () => Promise<boolean>;
    onSwitch: (id: string) => void;
    onUnlocked: () => void;
    /** A vault was created or cloned and is unlocked; `backup` holds a previous folder. */
    onAdded: (backup: string | null) => void;
    onRefresh: () => void;
  }
  let { status, sessions, switchError, confirmLeave, onSwitch, onUnlocked, onAdded, onRefresh }: Props = $props();

  let cloning = $state(false);
  let adding = $state(false);
  /** The vault chosen in the list; null: the active one. */
  let picked = $state<string | null>(null);

  let name = $state("");
  let password = $state("");
  let confirm = $state("");
  let busy = $state(false);
  let error = $state<string | null>(null);
  let passwordInput = $state<HTMLInputElement | null>(null);
  let nameInput = $state<HTMLInputElement | null>(null);
  let vaultSelect = $state<HTMLSelectElement | null>(null);

  let creating = $derived(adding || status.firstRun);
  let switching = $derived(!creating && picked !== null && picked !== status.active);
  let missing = $derived(!creating && !status.exists);
  let askPassword = $derived(creating || (!missing && !switching));
  let title = $derived(
    status.error
      ? "Vault list unreadable"
      : adding
        ? "New vault"
        : status.firstRun
          ? "Create your vault"
          : missing
            ? "Vault folder not found"
            : "Helix is locked",
  );

  /** The password field, or the vault list where there is none (folder not found, another vault chosen). */
  function focusForm() {
    (passwordInput ?? vaultSelect)?.focus();
  }

  function setAdding(on: boolean) {
    adding = on;
    picked = null;
    name = password = confirm = "";
    error = null;
    // The link that was used is gone; keep the focus in the form.
    void tick().then(() => (on ? nameInput?.focus() : focusForm()));
  }

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    error = null;
    if (switching) {
      password = "";
      onSwitch(picked!);
      return;
    }
    if (creating && password !== confirm) {
      error = "Passwords do not match";
      return;
    }
    if (adding && !(await confirmLeave())) return;
    busy = true;
    try {
      if (creating) {
        await api.vaultCreate(password, adding ? name : null);
        password = confirm = "";
        onAdded(null);
      } else {
        await api.vaultUnlock(password);
        password = "";
        onUnlocked();
      }
    } catch (err) {
      error = errorMessage(err);
      onRefresh();
    } finally {
      busy = false;
    }
  }
</script>

<!-- A modal over the whole app: nothing behind it can be reached until the vault is unlocked. -->
<Modal
  labelledby="unlock-title"
  describedby={!status.error && (creating || sessions > 0) ? "unlock-desc" : undefined}
  initialFocus="input"
>
  <div class="backdrop">
    <form class="card" onsubmit={submit}>
      <div class="mark"><Icon name="lock" /></div>
      <h2 id="unlock-title">{title}</h2>
      {#if status.error}
        <div class="error" role="alert">{status.error}</div>
      {:else}
        {#if !creating && status.exists && sync.passwordChanged}
          <p class="hint">{PASSWORD_CHANGED_TEXT}</p>
        {/if}
        {#if creating}
          <p id="unlock-desc">Your hosts and secrets are encrypted with this master password. It cannot be recovered.</p>
        {:else if sessions > 0}
          <p id="unlock-desc">
            {sessions} {sessions === 1 ? "tab keeps" : "tabs keep"} running. Input is paused until you unlock.
          </p>
        {/if}
        {#if !creating}
          <label>
            Vault
            <select bind:this={vaultSelect} value={picked ?? status.active} onchange={(e) => (picked = e.currentTarget.value)} disabled={busy}>
              {#each status.vaults as v (v.id)}
                <option value={v.id}>{v.name}</option>
              {/each}
            </select>
          </label>
        {/if}
        {#if missing && !switching}<p class="path">{status.dir}</p>{/if}
        {#if adding}
          <label>
            Name
            <input bind:value={name} bind:this={nameInput} maxlength="64" autocomplete="off" />
          </label>
        {/if}
        {#if askPassword}
          <label>
            Master password
            <input type="password" bind:value={password} autocomplete="current-password" bind:this={passwordInput} />
          </label>
        {/if}
        {#if creating}
          <label>
            Confirm password
            <input type="password" bind:value={confirm} autocomplete="new-password" />
          </label>
        {/if}
        {#if error ?? (adding ? null : switchError)}<div class="error" role="alert">{error ?? switchError}</div>{/if}
        {#if switching || askPassword}
          <button class="primary" type="submit" disabled={busy || (!switching && (!password || (adding && !name.trim())))}>
            {busy ? "Working…" : switching ? "Switch vault" : creating ? "Create vault" : "Unlock"}
          </button>
        {/if}
        {#if adding}
          <button type="button" class="link" onclick={() => setAdding(false)} disabled={busy}>Cancel</button>
        {:else}
          {#if !status.firstRun}
            <button type="button" class="link" onclick={() => setAdding(true)} disabled={busy}>New vault</button>
          {/if}
          <button type="button" class="link" onclick={() => (cloning = true)} disabled={busy}>Clone vault from Git</button>
        {/if}
        <!-- Port forwards keep running while locked; their overview stays usable here. -->
        {#if !creating}
          <div class="forwards"><ForwardsButton onEmpty={focusForm} /></div>
        {/if}
      {/if}
    </form>
  </div>
</Modal>

{#if cloning}
  <CloneDialog
    firstRun={status.firstRun}
    {confirmLeave}
    onCloned={(backup) => {
      cloning = false;
      password = confirm = "";
      onAdded(backup);
    }}
    onCancel={() => {
      cloning = false;
      onRefresh();
    }}
  />
{/if}

<style>
  /* Frosted glass over the app: sessions stay visible as shapes, never as readable text. */
  .backdrop {
    position: fixed;
    inset: 0;
    display: grid;
    place-items: center;
    background: var(--scrim);
    backdrop-filter: blur(var(--scrim-blur));
    z-index: 100;
  }
  .link {
    justify-self: center;
    padding: 2px 4px;
    border: none;
    background: none;
    color: var(--accent);
    font-size: 13px;
    text-decoration: underline;
  }
  .hint {
    color: var(--text);
    padding: 8px 10px;
    border-left: 3px solid var(--accent);
    border-radius: var(--radius);
    background: var(--bg-field);
  }
  .forwards {
    display: flex;
    justify-content: flex-end;
    font: 12px var(--font-mono);
    color: var(--text-dim);
  }
  .forwards:empty {
    display: none;
  }
  .card {
    width: 360px;
    display: grid;
    gap: 14px;
    padding: 28px;
    background: var(--bg-card);
    border: 1px solid var(--border);
    border-radius: var(--radius-lg);
    box-shadow: 0 24px 64px rgba(0, 0, 0, 0.28);
  }
  .mark {
    display: grid;
    place-items: center;
    width: 40px;
    height: 40px;
    border-radius: var(--radius);
    background: var(--bg-field);
    color: var(--accent);
  }
  h2 {
    margin: 0;
    font-size: 18px;
    font-weight: 600;
  }
  p {
    margin: 0;
    color: var(--text-dim);
    font-size: 13px;
  }
  :global(:root[data-theme="graphite"]) h2 {
    font: 600 12px var(--font-mono);
    letter-spacing: 0.22em;
    text-transform: uppercase;
    color: var(--accent);
  }
  :global(:root[data-theme="phosphor"]) h2 {
    color: var(--accent);
    font-size: 14px;
    text-transform: lowercase;
    text-shadow: 0 0 8px rgba(61, 255, 143, 0.4);
  }
  :global(:root[data-theme="phosphor"]) h2::before {
    content: "> ";
  }
  :global(:root[data-theme="phosphor"]) .card {
    border-style: dashed;
    box-shadow: none;
  }
  .path {
    overflow-wrap: anywhere;
    font-family: var(--font-mono);
  }
</style>
