<script lang="ts">
  import Icon from "./Icon.svelte";
  import Modal from "./Modal.svelte";
  import type { RdpCertDetails } from "./types";

  interface Props {
    /** `unknown`: first connection. `changed`: the stored certificate does not match. */
    kind: "unknown" | "changed";
    details: RdpCertDetails;
    /** The server as the user knows it, e.g. `jan@win11`. */
    where: string;
    busy: boolean;
    error: string | null;
    onTrust: () => void;
    onReplace: () => void;
    onCancel: () => void;
  }
  let { kind, details, where, busy, error, onTrust, onReplace, onCancel }: Props = $props();

  const uid = $props.id();
  // Replacing a stored certificate is the risky path, so it takes a second click.
  let armed = $state(false);
  const day = (secs: number | null) => (secs === null ? "unknown" : new Date(secs * 1000).toISOString().slice(0, 10));
  let expired = $derived(details.not_after !== null && details.not_after * 1000 < Date.now());
</script>

<!-- Focus on the safe button: a key typed while waiting for the connection must not trust the server. -->
<Modal role="alertdialog" labelledby="{uid}-title" describedby="{uid}-body" initialFocus="[data-autofocus]" {busy} onEscape={onCancel}>
  <div class="overlay">
    <div class="prompt" class:changed={kind === "changed"}>
      <div class="mark"><Icon name={kind === "unknown" ? "shield" : "alert"} /></div>
      {#if kind === "unknown"}
        <h3 id="{uid}-title">Trust {where}?</h3>
        <p id="{uid}-body">
          This is the first connection to this remote desktop. Compare the thumbprint with the one on the server
          (<code>Get-ChildItem 'Cert:\LocalMachine\Remote Desktop'</code>) before you trust it.
        </p>
      {:else}
        <h3 id="{uid}-title">The certificate of {where} has changed</h3>
        <p id="{uid}-body">
          The server presents a different certificate than the one Helix stored. Windows renews its self-signed
          certificate about every six months; otherwise someone may be intercepting the connection.
        </p>
      {/if}
      <dl>
        {#if kind === "changed"}
          <dt>Stored SHA-256</dt>
          <dd>{details.stored_sha256 ?? "unknown"}</dd>
        {/if}
        <dt>SHA-256</dt>
        <dd>{details.sha256}</dd>
        <dt>Thumbprint</dt>
        <dd>{details.sha1}</dd>
        <dt>Subject</dt>
        <dd>{details.subject}</dd>
        <dt>Issuer</dt>
        <dd>{details.self_signed ? "self-signed" : details.issuer}</dd>
        <dt>Valid</dt>
        <dd>{day(details.not_before)} to {day(details.not_after)}{expired ? " (expired)" : ""}</dd>
      </dl>
      {#if expired}<div class="warning">This certificate has expired.</div>{/if}
      {#if error}<div class="error" role="alert">{error}</div>{/if}
      <div class="buttons">
        {#if kind === "unknown"}
          <span class="spacer"></span>
          <button type="button" onclick={onCancel} disabled={busy} data-autofocus>Cancel</button>
          <button type="button" class="primary" onclick={onTrust} disabled={busy}>Trust and connect</button>
        {:else}
          <button type="button" class="danger" onclick={() => (armed ? onReplace() : (armed = true))} disabled={busy}>
            {armed ? "Replace and connect" : "Replace stored certificate…"}
          </button>
          <span class="spacer"></span>
          <button type="button" class="primary" onclick={onCancel} disabled={busy} data-autofocus>Don't connect</button>
        {/if}
      </div>
    </div>
  </div>
</Modal>

<style>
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
    width: 520px;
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
  .warning {
    color: var(--danger);
    font-size: 13px;
  }
  .buttons {
    display: flex;
    gap: 8px;
  }
  .spacer {
    flex: 1;
  }
</style>
