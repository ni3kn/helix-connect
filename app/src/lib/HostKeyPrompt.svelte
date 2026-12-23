<script lang="ts">
  import Icon from "./Icon.svelte";
  import Modal from "./Modal.svelte";
  import type { HostKeyDetails } from "./types";

  interface Props {
    /** `unknown`: first connection. `changed`: the stored key does not match. */
    kind: "unknown" | "changed";
    details: HostKeyDetails;
    busy: boolean;
    error: string | null;
    onTrust: () => void;
    onForget: () => void;
    onCancel: () => void;
  }
  let { kind, details, busy, error, onTrust, onForget, onCancel }: Props = $props();

  const uid = $props.id();
  let where = $derived(details.port === 22 ? details.host : `${details.host}:${details.port}`);
  // Removing a stored key is the risky path, so it takes a second click.
  let armed = $state(false);
</script>

<!-- Focus on the safe button: a key typed while waiting for the connection must not trust the host. -->
<Modal role="alertdialog" labelledby="{uid}-title" describedby="{uid}-body" initialFocus="[data-autofocus]" {busy} onEscape={onCancel}>
  <div class="overlay">
    <div class="prompt" class:changed={kind === "changed"}>
      <div class="mark"><Icon name={kind === "unknown" ? "shield" : "alert"} /></div>
      {#if kind === "unknown"}
        <h3 id="{uid}-title">Trust {where}?</h3>
        <p id="{uid}-body">
          This is the first connection to this server. Compare the fingerprint with the one the server's admin gives
          you (<code>ssh-keygen -lf /etc/ssh/ssh_host_*_key.pub</code>) before you trust it.
        </p>
        <dl>
          <dt>{details.key.algorithm}</dt>
          <dd>{details.key.fingerprint}</dd>
        </dl>
      {:else}
        <h3 id="{uid}-title">The host key of {where} has changed</h3>
        <p id="{uid}-body">
          The server presents a different key than the one Helix stored. Someone may be intercepting the connection.
          Only continue if you know the server was reinstalled or its key was replaced.
        </p>
        <dl>
          {#each details.known ?? [] as k, i (i)}
            <dt>Stored</dt>
            <dd>{k.fingerprint}</dd>
          {/each}
          <dt>Presented</dt>
          <dd>{details.key.fingerprint}</dd>
        </dl>
      {/if}
      {#if error}<div class="error" role="alert">{error}</div>{/if}
      <div class="buttons">
        {#if kind === "unknown"}
          <span class="spacer"></span>
          <button type="button" onclick={onCancel} disabled={busy} data-autofocus>Cancel</button>
          <button type="button" class="primary" onclick={onTrust} disabled={busy}>Trust and connect</button>
        {:else}
          <button type="button" class="danger" onclick={() => (armed ? onForget() : (armed = true))} disabled={busy}>
            {armed ? "Remove stored key and reconnect" : "Remove stored key…"}
          </button>
          <span class="spacer"></span>
          <button type="button" class="primary" onclick={onCancel} disabled={busy} data-autofocus>Don't connect</button>
        {/if}
      </div>
    </div>
  </div>
</Modal>

<style>
  /* A modal over the whole window: it lives in <body> now, not inside the tab. */
  .overlay {
    position: fixed;
    inset: 0;
    display: grid;
    place-items: center;
    padding: 16px;
    background: var(--scrim);
    backdrop-filter: blur(var(--scrim-blur));
    z-index: 25;
  }
  .prompt {
    width: 460px;
    max-width: 100%;
    display: grid;
    gap: 12px;
    padding: 24px;
    background: var(--bg-raised);
    backdrop-filter: blur(var(--popup-blur));
    border: 1px solid var(--border);
    border-radius: var(--radius-lg);
    box-shadow: 0 16px 48px rgba(0, 0, 0, 0.45);
  }
  .prompt.changed {
    border-color: var(--danger);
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
  .changed .mark {
    color: var(--danger);
  }
  h3,
  p,
  dl {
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
  dl {
    display: grid;
    grid-template-columns: auto 1fr;
    gap: 4px 12px;
    padding: 10px 12px;
    border-radius: var(--radius);
    background: var(--bg-field);
    font: 12px var(--font-mono);
  }
  dt {
    color: var(--text-dim);
  }
  dd {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .buttons {
    display: flex;
    gap: 8px;
  }
  .spacer {
    flex: 1;
  }
</style>
