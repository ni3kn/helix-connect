<script lang="ts">
  import { api } from "./api";
  import { errorMessage } from "./errors";
  import { forwardStart } from "./forwardStart.svelte";
  import { badge, connectionsText, directionName, endpointsText, forwards, shownName, statusText, statusTone } from "./forwards.svelte";
  import { forwardButtons, forwardGroups, neighbourAfterRemoval, orphanButton, type ForwardButton } from "./forwardsView";
  import type { ForwardDirection, ForwardInfo, Node, NodeId } from "./types";

  interface Props {
    nodes: Node[];
    /** While locked `nodes` is empty: nothing shows (or every running forward would be an orphan). */
    locked: boolean;
    /** The view's heading: the focus goes there when the last row leaves. */
    heading: HTMLElement | undefined;
    onNotice: (text: string | null) => void;
  }
  let { nodes, locked, heading, onNotice }: Props = $props();

  let groups = $derived(locked ? { hosts: [], orphans: [] } : forwardGroups(nodes, forwards.list()));
  /** Every row, top to bottom, for the focus when one leaves. */
  let rowIds = $derived([...groups.hosts.flatMap((h) => h.rows.map((r) => r.node.id)), ...groups.orphans.map((o) => o.nodeId)]);
  let list: HTMLElement;

  function firstButton(id: NodeId): HTMLElement | null {
    return list.querySelector<HTMLElement>(`li[data-id="${CSS.escape(id)}"] button`);
  }

  /** A row leaves (under "Not in the vault"): the focus goes to the next row, the previous one, or the heading. */
  function moveFocusFrom(id: NodeId) {
    const next = neighbourAfterRemoval(rowIds, id);
    (next ? firstButton(next) : heading)?.focus();
  }

  /** `index`: the button's place in its row. */
  async function press(e: MouseEvent, button: ForwardButton, index: number, id: NodeId, orphan: boolean) {
    // A double-click's second click neither starts twice nor stops what just started.
    if (e.detail > 1 || !button.action) return;
    if (button.action === "start") return forwardStart.start(id, onNotice);
    // Before the row changes (the status event and the answer come in either order): an orphan's
    // row leaves; Dismiss and Cancel leave, and the first button becomes Start.
    if (orphan) moveFocusFrom(id);
    else if (index > 0) firstButton(id)?.focus();
    if (button.action === "stop") return forwardStart.stop(id, onNotice);
    try {
      await api.forwardDismiss(id);
    } catch (err) {
      onNotice(errorMessage(err));
    }
  }
</script>

{#snippet row(
  id: NodeId,
  name: string,
  direction: ForwardDirection,
  info: ForwardInfo | undefined,
  endpoints: string,
  buttons: ForwardButton[],
  orphan: boolean,
)}
  {@const shown = shownName(name, direction)}
  <li data-id={id}>
    <div class="text">
      <div class="head">
        <span class="fwd-badge" role="img" aria-label={directionName(direction)}>{badge(direction)}</span>
        <span class="name">{shown}</span>
      </div>
      <div class="endpoints">{endpoints}</div>
      <div class="status">
        <span class="fwd-dot tone-{statusTone(info?.status)}" aria-hidden="true"></span>
        <span>{statusText(info)}{info && info.connections > 0 ? `, ${connectionsText(info.connections)}` : ""}</span>
      </div>
      {#if info?.lastError}<div class="last-error">{info.lastError}</div>{/if}
    </div>
    <div class="buttons">
      <!-- Keyed by place: the first button stays the same element when its label changes. -->
      {#each buttons as b, i (i)}
        <button
          type="button"
          aria-disabled={b.action === null ? "true" : undefined}
          aria-label="{b.label} {shown}"
          onclick={(e) => press(e, b, i, id, orphan)}
        >
          {b.label}
        </button>
      {/each}
    </div>
  </li>
{/snippet}

<div class="forwards" bind:this={list}>
  {#each groups.hosts as host (host.id ?? "")}
    <h3 class="host">{host.name}</h3>
    <ul aria-label="Port forwards via {host.name}">
      {#each host.rows as r (r.node.id)}
        {@render row(
          r.node.id,
          r.node.name,
          r.node.kind.direction,
          r.info,
          r.info?.endpoints ?? endpointsText(r.node.kind, host.name),
          forwardButtons(r.info, forwardStart.isPending(r.node.id)),
          false,
        )}
      {/each}
    </ul>
  {/each}
  {#if groups.orphans.length}
    <h3 class="host">Not in the vault</h3>
    <ul aria-label="Port forwards not in the vault">
      {#each groups.orphans as info (info.nodeId)}
        {@render row(info.nodeId, info.label, info.direction, info, info.endpoints, [orphanButton(info)], true)}
      {/each}
    </ul>
  {/if}
  {#if !groups.hosts.length && !groups.orphans.length}
    <p class="empty">No port forwards yet. Add one to a host in Connections.</p>
  {/if}
</div>

<style>
  .forwards {
    flex: 1;
    min-height: 0;
    overflow: auto;
    padding: 0 8px 8px;
  }
  .host {
    margin: 10px 4px 4px;
    color: var(--text-dim);
    font-size: 12px;
    font-weight: 600;
  }
  ul {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  li {
    display: flex;
    align-items: flex-start;
    gap: 8px;
    padding: 8px 6px;
    border-radius: var(--radius);
  }
  li:hover {
    background: var(--bg-hover);
  }
  .text {
    flex: 1;
    min-width: 0;
    display: grid;
    gap: 3px;
  }
  .head,
  .status {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
  }
  .name,
  .endpoints,
  .status span:last-child {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .endpoints,
  .status {
    font: 12px var(--font-mono);
    color: var(--text-dim);
  }
  .last-error {
    font-size: 12px;
    color: var(--danger);
    overflow-wrap: anywhere;
  }
  .buttons {
    display: flex;
    flex-direction: column;
    gap: 4px;
    flex: none;
  }
  .buttons button {
    padding: 2px 8px;
    font-size: 12px;
  }
  .buttons button[aria-disabled="true"] {
    color: var(--text-dim);
    cursor: default;
  }
  .empty {
    margin: 0;
    padding: 12px 10px;
    color: var(--text-dim);
    font-size: 12px;
  }
</style>
