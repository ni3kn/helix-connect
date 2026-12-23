<script lang="ts">
  import { tick } from "svelte";
  import { api, errorMessage } from "./api";
  import { focusables } from "./Modal.svelte";
  import { badge, connectionsText, directionName, forwards, shownName, statusText, statusTone } from "./forwards.svelte";
  import type { ForwardInfo } from "./types";

  interface Props {
    id: string;
    /** `escape`: the focus goes back to the button. `empty`: the last line left. */
    onClose: (reason: "escape" | "empty") => void;
  }
  let { id, onClose }: Props = $props();

  let list = $derived(forwards.list());
  let self = $state<HTMLElement | null>(null);
  let error = $state<string | null>(null);
  // The button that had the focus last: when its line leaves, the focus goes to the one now there.
  let focusIndex = 0;

  $effect(() => {
    if (list.length === 0) onClose("empty");
  });

  // On open, and after a line left, the focus goes to a button in the overview.
  $effect(() => {
    void list.length;
    tick().then(() => {
      if (!self?.isConnected) return;
      const active = document.activeElement;
      if (active instanceof Node && self.contains(active)) return;
      const buttons = focusables(self);
      buttons[Math.min(focusIndex, buttons.length - 1)]?.focus();
    });
  });

  async function act(info: ForwardInfo, button: HTMLElement) {
    focusIndex = Math.max(0, focusables(self!).indexOf(button));
    error = null;
    try {
      if (info.status === "failed") await api.forwardDismiss(info.nodeId);
      else await api.forwardStop(info.nodeId);
    } catch (e) {
      error = errorMessage(e);
    }
  }

  function onkeydown(e: KeyboardEvent) {
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      onClose("escape");
      return;
    }
    if (e.key !== "Tab" || e.ctrlKey || e.altKey || e.metaKey || !self) return;
    // Tab goes round the buttons of the overview.
    const buttons = focusables(self);
    if (!buttons.length) return;
    e.preventDefault();
    e.stopPropagation();
    const i = buttons.indexOf(document.activeElement as HTMLElement);
    const next = e.shiftKey ? (i <= 0 ? buttons.length - 1 : i - 1) : i === -1 || i === buttons.length - 1 ? 0 : i + 1;
    buttons[next].focus();
  }
</script>

<div class="popover" {id} role="dialog" aria-label="Port forwards" tabindex="-1" bind:this={self} {onkeydown}>
  <ul>
    {#each list as info (info.nodeId)}
      {@const name = shownName(info.label, info.direction)}
      <li>
        <div class="text">
          <div class="head">
            <span class="fwd-badge" role="img" aria-label={directionName(info.direction)}>{badge(info.direction)}</span>
            <span class="name">{name}</span>
          </div>
          <div class="endpoints">{info.endpoints}</div>
          <div class="status">
            <span class="fwd-dot tone-{statusTone(info.status)}" aria-hidden="true"></span>
            <span>{statusText(info)}{info.connections > 0 ? `, ${connectionsText(info.connections)}` : ""}</span>
          </div>
          {#if info.lastError}<div class="last-error">{info.lastError}</div>{/if}
        </div>
        <button type="button"
          aria-label="{info.status === 'failed' ? 'Dismiss' : 'Stop'} {name}"
          onclick={(e) => act(info, e.currentTarget)}
        >
          {info.status === "failed" ? "Dismiss" : "Stop"}
        </button>
      </li>
    {/each}
  </ul>
  {#if error}<div class="error" role="alert">{error}</div>{/if}
</div>

<style>
  .popover {
    position: absolute;
    right: 0;
    bottom: calc(100% + 6px);
    width: 400px;
    max-width: calc(100vw - 24px);
    max-height: 60vh;
    overflow: auto;
    z-index: 20;
    padding: 6px;
    font: 13px var(--font-ui);
    text-align: left;
    color: var(--text);
    background: var(--bg-raised);
    backdrop-filter: blur(var(--popup-blur));
    border: 1px solid var(--border);
    border-radius: var(--radius-lg);
    box-shadow: 0 16px 48px rgba(0, 0, 0, 0.45);
  }
  ul {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  li {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 8px;
    border-radius: var(--radius);
  }
  li + li {
    border-top: 1px solid var(--border);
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
  }
  .name,
  .endpoints {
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
  button {
    flex: none;
  }
  .error {
    margin: 6px 8px;
  }
</style>
