<script lang="ts">
  import { api } from "./api";
  import { errorMessage } from "./errors";
  import Modal from "./Modal.svelte";
  import type { ImportFormat, ImportPreview, ImportResult, ImportTarget, Node, NodeId } from "./types";

  interface Props {
    nodes: Node[];
    onImported: (result: ImportResult) => void;
    onClose: () => void;
  }
  let { nodes, onImported, onClose }: Props = $props();

  const FORMAT_LABEL: Record<ImportFormat, string> = {
    ssh_config: "OpenSSH config",
    m_remote_ng_xml: "mRemoteNG XML",
    csv: "CSV (Termius / mRemoteNG)",
  };

  let groups = $derived(
    nodes
      .filter((n) => n.kind.type === "group")
      .slice()
      .sort((a, b) => a.name.localeCompare(b.name)),
  );

  let fileInput: HTMLInputElement;
  let filename = $state<string | null>(null);
  let content = $state<string>("");
  let preview = $state<ImportPreview | null>(null);
  let targetMode = $state<"new_group" | "existing_group" | "root">("new_group");
  let groupName = $state("");
  let existingGroupId = $state<NodeId>("");
  let importPasswords = $state(true);
  let busy = $state(false);
  let error = $state<string | null>(null);

  async function loadContent(name: string | null, text: string) {
    busy = true;
    error = null;
    try {
      const res = await api.importPreview(name, text, null);
      filename = name;
      content = text;
      preview = res;
      groupName = res.defaultGroupName;
      if (!existingGroupId && groups.length > 0) {
        existingGroupId = groups[0].id;
      }
    } catch (err) {
      preview = null;
      error = errorMessage(err);
    } finally {
      busy = false;
    }
  }

  async function onFileChange(e: Event) {
    const file = (e.currentTarget as HTMLInputElement).files?.[0];
    if (!file) return;
    if (file.size > 5 * 1024 * 1024) {
      error = "File is larger than 5 MiB";
      return;
    }
    const text = await file.text();
    await loadContent(file.name, text);
  }

  async function loadSshConfig() {
    busy = true;
    error = null;
    try {
      const text = await api.importReadSshConfig();
      if (text === null) {
        error = "No ~/.ssh/config file found on this computer";
        return;
      }
      await loadContent("config", text);
    } catch (err) {
      error = errorMessage(err);
    } finally {
      busy = false;
    }
  }

  async function commit(e: SubmitEvent) {
    e.preventDefault();
    if (!preview || preview.hosts.length === 0) return;
    let target: ImportTarget;
    if (targetMode === "new_group") {
      target = { mode: "new_group", name: groupName.trim() || preview.defaultGroupName };
    } else if (targetMode === "existing_group") {
      if (!existingGroupId) {
        error = "Choose a target group";
        return;
      }
      target = { mode: "existing_group", id: existingGroupId };
    } else {
      target = { mode: "root" };
    }

    busy = true;
    error = null;
    try {
      const res = await api.importCommit(filename, content, preview.format, target, importPasswords);
      content = "";
      onImported(res);
    } catch (err) {
      error = errorMessage(err);
    } finally {
      busy = false;
    }
  }
</script>

<Modal labelledby="import-title" describedby="import-desc" initialFocus="#import-pick" {busy} onEscape={onClose}>
  <div class="backdrop">
    <form class="card" onsubmit={commit}>
      <h3 id="import-title">Import connections</h3>
      <p id="import-desc">
        Import hosts from <strong>mRemoteNG</strong> (XML / CSV), <strong>Termius</strong> (CSV / SSH config), or
        <strong>XPipe / OpenSSH</strong> (<code>~/.ssh/config</code>).
      </p>

      <input
        bind:this={fileInput}
        type="file"
        accept=".xml,.csv,.txt,.conf,*"
        hidden
        onchange={onFileChange}
      />

      <div class="sources">
        <button id="import-pick" type="button" onclick={() => fileInput.click()} disabled={busy}>
          Choose file…
        </button>
        <button type="button" onclick={loadSshConfig} disabled={busy}>
          Load ~/.ssh/config
        </button>
        {#if filename}
          <span class="file-label" title={filename}>{filename}</span>
        {/if}
      </div>

      {#if preview}
        <div class="summary">
          <span><strong>{preview.hosts.length}</strong> {preview.hosts.length === 1 ? "host" : "hosts"}</span>
          <span class="sep">·</span>
          <span>{FORMAT_LABEL[preview.format]}</span>
          {#if preview.skipped.length > 0}
            <span class="sep">·</span>
            <span class="warn">{preview.skipped.length} skipped</span>
          {/if}
        </div>

        {#if preview.encryptedPasswordCount > 0}
          <div class="note">
            {preview.encryptedPasswordCount} encrypted {preview.encryptedPasswordCount === 1 ? "password" : "passwords"} in XML will be skipped — hosts will use SSH agent or prompt on connect.
          </div>
        {/if}

        {#if preview.hosts.length > 0}
          <ul class="list" aria-label="Hosts to import">
            {#each preview.hosts.slice(0, 50) as h}
              <li>
                <span class="badge">{h.protocol.toUpperCase()}</span>
                <span class="hname" title={h.name}>{h.name}</span>
                <span class="target" title={`${h.user ? `${h.user}@` : ""}${h.host}:${h.port}`}>
                  {#if h.groups.length > 0}<span class="grp">{h.groups.join(" / ")} · </span>{/if}{h.user ? `${h.user}@` : ""}{h.host}:{h.port}
                </span>
              </li>
            {/each}
            {#if preview.hosts.length > 50}
              <li class="more">…and {preview.hosts.length - 50} more</li>
            {/if}
          </ul>

          <div class="options">
            <label>
              Place in
              <select bind:value={targetMode} disabled={busy}>
                <option value="new_group">New group</option>
                {#if groups.length > 0}
                  <option value="existing_group">Existing group</option>
                {/if}
                <option value="root">Root (no wrapper group)</option>
              </select>
            </label>

            {#if targetMode === "new_group"}
              <label>
                Group name
                <input bind:value={groupName} maxlength="64" autocomplete="off" disabled={busy} />
              </label>
            {:else if targetMode === "existing_group"}
              <label>
                Target group
                <select bind:value={existingGroupId} disabled={busy}>
                  {#each groups as g (g.id)}
                    <option value={g.id}>{g.name}</option>
                  {/each}
                </select>
              </label>
            {/if}

            {#if preview.passwordCount > 0}
              <label class="check">
                <input type="checkbox" bind:checked={importPasswords} disabled={busy} />
                <span>Import {preview.passwordCount} plaintext {preview.passwordCount === 1 ? "password" : "passwords"} into vault</span>
              </label>
            {/if}
          </div>
        {:else}
          <div class="note">No supported SSH or RDP hosts found in this file.</div>
        {/if}
      {/if}

      {#if error}<div class="error" role="alert">{error}</div>{/if}

      <div class="buttons">
        <span class="spacer"></span>
        <button type="button" onclick={onClose} disabled={busy}>Cancel</button>
        <button
          type="submit"
          class="primary"
          disabled={busy || !preview || preview.hosts.length === 0}
        >
          {busy ? "Importing…" : preview ? `Import ${preview.hosts.length}` : "Import"}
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
    width: 520px;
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
    overflow: auto;
  }
  h3,
  p {
    margin: 0;
  }
  p {
    color: var(--text-dim);
    font-size: 13px;
  }
  .sources {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .file-label {
    color: var(--text-dim);
    font-size: 12px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    max-width: 220px;
  }
  .summary {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: 13px;
  }
  .sep {
    color: var(--text-dim);
  }
  .warn {
    color: var(--warning, #d99b26);
  }
  .note {
    font-size: 12px;
    color: var(--text-dim);
    padding: 8px 10px;
    border-radius: var(--radius-sm, 6px);
    background: var(--bg-hover);
  }
  .list {
    list-style: none;
    margin: 0;
    padding: 4px;
    max-height: 190px;
    overflow: auto;
    border: 1px solid var(--border);
    border-radius: var(--radius-sm, 6px);
    background: var(--bg);
    display: grid;
    gap: 2px;
  }
  .list li {
    display: grid;
    grid-template-columns: auto minmax(90px, 1fr) minmax(0, 1.4fr);
    align-items: center;
    gap: 8px;
    padding: 4px 6px;
    font-size: 12px;
  }
  .list li.more {
    grid-template-columns: 1fr;
    color: var(--text-dim);
    text-align: center;
  }
  .badge {
    font-size: 10px;
    font-weight: 600;
    padding: 1px 5px;
    border-radius: 4px;
    background: var(--bg-hover);
    color: var(--text-dim);
  }
  .hname {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-weight: 500;
  }
  .target {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--text-dim);
    text-align: right;
  }
  .grp {
    opacity: 0.75;
  }
  .options {
    display: grid;
    gap: 10px;
  }
  .check {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: 13px;
  }
  .check input {
    width: auto;
  }
  .buttons {
    display: flex;
    gap: 8px;
  }
  .spacer {
    flex: 1;
  }
</style>
