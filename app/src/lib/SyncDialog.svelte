<script lang="ts">
  import { onMount, tick } from "svelte";
  import ConfirmDialog from "./ConfirmDialog.svelte";
  import Modal from "./Modal.svelte";
  import { errorMessage } from "./errors";
  import { library } from "./snippets.svelte";
  import { TURN_OFF_TEXT, ago, kindLabel, reportText, restoredNames, sync } from "./sync.svelte";
  import type { ConflictCopy, Node } from "./types";

  interface Props {
    /** For the names of restored items. */
    nodes: Node[];
    onClose: () => void;
  }
  let { nodes, onClose }: Props = $props();

  let url = $state("");
  let token = $state("");
  let changingToken = $state(false);
  let confirmOff = $state(false);
  let busy = $state<null | "enable" | "now" | "token" | "off" | "resolve">(null);
  let error = $state<string | null>(null);
  let message = $state("");
  let card: HTMLElement;

  let status = $derived(sync.status);
  let enabled = $derived(sync.enabled);
  let report = $derived(status?.last_report ?? null);
  let restored = $derived(report ? restoredNames(report.restored, nodes, library.list) : []);

  // The list follows the count the status reports (a sync or a resolve changed it).
  let conflictCount = $derived(status?.conflicts ?? 0);
  $effect(() => {
    if (!enabled) return;
    void conflictCount;
    void sync.loadConflicts().catch((e) => (error = errorMessage(e)));
  });

  onMount(() => {
    void sync.load().catch(() => {});
  });

  function time(at: number): string {
    return new Date(at * 1000).toLocaleString();
  }

  const pick = (selector: string) => () =>
    card.querySelector<HTMLElement>(selector) ?? card.querySelector<HTMLElement>("button:not([disabled])");

  /** Runs one action of the dialog. Its buttons are disabled meanwhile, so the focus
   *  moves (to `focus()`) only once they are enabled again; `always`: also after an error. */
  async function run(
    kind: NonNullable<typeof busy>,
    work: () => Promise<string>,
    focus?: () => HTMLElement | null,
    always = false,
  ) {
    busy = kind;
    error = null;
    message = "";
    let ok = false;
    try {
      message = await work();
      ok = true;
    } catch (err) {
      error = errorMessage(err);
    } finally {
      busy = null;
    }
    if ((ok || always) && focus) {
      await tick();
      focus()?.focus();
    }
  }

  function enable(e: SubmitEvent) {
    e.preventDefault();
    void run(
      "enable",
      async () => {
        const done = await sync.enable(url, token);
        token = "";
        return `Sync is on. ${reportText(done)}`;
      },
      pick("[data-sync-now]"),
    );
  }

  function syncNow() {
    void run("now", async () => `Synced. ${reportText(await sync.syncNow())}`, pick("[data-sync-now]"), true);
  }

  function saveToken(e: SubmitEvent) {
    e.preventDefault();
    void run(
      "token",
      async () => {
        await sync.setToken(token);
        token = "";
        changingToken = false;
        return "The new token is saved. It is used from the next sync on.";
      },
      pick("[data-change-token]"),
    );
  }

  async function cancelToken() {
    token = "";
    changingToken = false;
    error = null;
    await tick();
    pick("[data-change-token]")()?.focus();
  }

  function turnOff() {
    confirmOff = false;
    void run(
      "off",
      async () => {
        await sync.disable();
        return "Sync is off.";
      },
      pick("#sync-url"),
    );
  }

  function resolve(copy: ConflictCopy, keep: "current" | "copy", index: number) {
    const what = `${kindLabel(copy.kind)} ${copy.name}`.trim();
    void run(
      "resolve",
      async () => {
        await sync.resolve(copy.path, keep);
        return keep === "copy"
          ? `${what} now uses the other version; the replaced one is in the list.`
          : `The other version of ${what} was removed.`;
      },
      // The row is gone: the focus goes to the row that took its place, or on.
      () => {
        const rows = card.querySelectorAll<HTMLElement>(".conflicts li");
        return rows[Math.min(index, rows.length - 1)]?.querySelector<HTMLElement>("button") ?? pick("[data-sync-now]")();
      },
    );
  }
</script>

<!-- The dialog itself takes focus when sync is on; the URL field when it is off. -->
<Modal labelledby="sync-title" initialFocus={enabled ? "[role='dialog']" : "#sync-url"} busy={busy !== null} onEscape={onClose}>
  <div class="backdrop">
    <div class="card" bind:this={card}>
      <h3 id="sync-title">Vault sync</h3>
      {#if !enabled}
        <form onsubmit={enable}>
          <p>
            Keeps this vault in a Git repository (for example a private GitLab project) and in step with your other
            computers. Only encrypted files and <code>vault.json</code> go there.
          </p>
          <label>
            Repository URL
            <input
              id="sync-url"
              bind:value={url}
              placeholder="https://gitlab.com/you/helix-vault.git"
              autocomplete="off"
              spellcheck="false"
            />
          </label>
          <label>
            Access token
            <input id="sync-token" type="password" bind:value={token} autocomplete="off" />
            <small>A token with read and write access to the repository (GitLab: read_repository and write_repository).</small>
          </label>
          {#if error}<div class="error" role="alert">{error}</div>{/if}
          <div class="buttons">
            <span class="spacer"></span>
            <button type="button" onclick={onClose} disabled={busy !== null}>Cancel</button>
            <button type="submit" class="primary" disabled={busy !== null || !url.trim() || !token.trim()}>
              {busy === "enable" ? "Turning on…" : "Turn on sync"}
            </button>
          </div>
        </form>
      {:else}
        <dl>
          <dt>Repository</dt>
          <dd class="mono">{status?.url}</dd>
          <dt>Last sync</dt>
          <dd>
            {#if status?.state === "syncing"}Syncing…{:else if status?.last_ok_at}{time(status.last_ok_at)} ({ago(
                status.last_ok_at,
                sync.now,
              )}){:else}Not synced yet{/if}
          </dd>
          {#if status?.last_error}
            <dt>Last error</dt>
            <dd class="error">{status.last_error.message}</dd>
          {/if}
          {#if report}
            <dt>Last result</dt>
            <dd>
              {reportText(report)}
              {#if restored.length}<br />Restored: {restored.join(", ")}.{/if}
              {#if report.unreadable.length}<br />Could not be read: {report.unreadable.join(", ")}.{/if}
            </dd>
          {/if}
        </dl>

        {#if sync.conflicts.length}
          <section class="conflicts" aria-labelledby="sync-conflicts-title">
            <h4 id="sync-conflicts-title">Conflicts ({sync.conflicts.length})</h4>
            <p>Another device changed the same item. The newer version won; the other one is kept here.</p>
            <ul>
              {#each sync.conflicts as copy, i (copy.path)}
                <li>
                  <div class="info">
                    <span class="name">{kindLabel(copy.kind)}: {copy.name || "(unreadable)"}</span>
                    <span class="times">
                      Current: {copy.current_at === null ? "gone" : time(copy.current_at)} · This version: {time(copy.copy_at)}
                    </span>
                  </div>
                  <button
                    type="button"
                    class="small"
                    disabled={busy !== null}
                    aria-label="Keep current {kindLabel(copy.kind)} {copy.name}"
                    onclick={() => resolve(copy, "current", i)}>Keep current</button
                  >
                  <button
                    type="button"
                    class="small"
                    disabled={busy !== null}
                    aria-label="Use this version of {kindLabel(copy.kind)} {copy.name}"
                    onclick={() => resolve(copy, "copy", i)}>Use this version</button
                  >
                </li>
              {/each}
            </ul>
          </section>
        {/if}

        {#if changingToken}
          <form onsubmit={saveToken}>
            <label>
              New access token
              <!-- svelte-ignore a11y_autofocus -->
              <input id="sync-new-token" type="password" bind:value={token} autocomplete="off" autofocus />
            </label>
            {#if error}<div class="error" role="alert">{error}</div>{/if}
            <div class="buttons">
              <span class="spacer"></span>
              <button type="button" onclick={cancelToken} disabled={busy !== null}>Cancel</button>
              <button type="submit" class="primary" disabled={busy !== null || !token.trim()}>Save token</button>
            </div>
          </form>
        {:else}
          {#if error}<div class="error" role="alert">{error}</div>{/if}
          <div class="buttons">
            <button type="button" data-sync-now onclick={syncNow} disabled={busy !== null}>
              {busy === "now" ? "Syncing…" : "Sync now"}
            </button>
            <button type="button" data-change-token onclick={() => (changingToken = true)} disabled={busy !== null}>
              Change token
            </button>
            <button type="button" class="danger" onclick={() => (confirmOff = true)} disabled={busy !== null}>
              Turn off sync
            </button>
            <span class="spacer"></span>
            <button type="button" class="primary" onclick={onClose} disabled={busy !== null}>Done</button>
          </div>
        {/if}
      {/if}
      <div class="sr-only" role="status">{message}</div>
      {#if message}<p class="message" aria-hidden="true">{message}</p>{/if}
    </div>
  </div>
</Modal>

{#if confirmOff}
  <ConfirmDialog
    title="Turn off sync?"
    message={TURN_OFF_TEXT}
    confirmLabel="Turn off sync"
    cancelLabel="Keep sync on"
    onConfirm={turnOff}
    onCancel={() => (confirmOff = false)}
  />
{/if}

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
    width: 560px;
    max-width: calc(100vw - 32px);
    max-height: calc(100vh - 32px);
    overflow-y: auto;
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
  h4,
  p {
    margin: 0;
  }
  h4 {
    font-size: 13px;
  }
  p,
  small {
    color: var(--text-dim);
    font-size: 13px;
  }
  small {
    font-size: 12px;
  }
  code,
  .mono {
    font-family: var(--font-mono);
    font-size: 12px;
    overflow-wrap: anywhere;
  }
  dl {
    display: grid;
    grid-template-columns: max-content 1fr;
    gap: 6px 14px;
    margin: 0;
    font-size: 13px;
  }
  dt {
    color: var(--text-dim);
  }
  dd {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .conflicts {
    display: grid;
    gap: 8px;
  }
  .conflicts ul {
    list-style: none;
    margin: 0;
    padding: 0;
    display: grid;
    gap: 4px;
    max-height: 240px;
    overflow: auto;
  }
  .conflicts li {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 10px;
    border-radius: var(--radius);
    background: var(--bg-field);
  }
  .info {
    flex: 1;
    min-width: 0;
    display: grid;
  }
  .name {
    font-weight: 600;
    overflow-wrap: anywhere;
  }
  .times {
    color: var(--text-dim);
    font-size: 12px;
  }
  .small {
    padding: 4px 8px;
    font-size: 12px;
    white-space: nowrap;
  }
  .message {
    font-size: 13px;
  }
  .buttons {
    display: flex;
    gap: 8px;
    flex-wrap: wrap;
  }
  .spacer {
    flex: 1;
  }
</style>
