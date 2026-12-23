<script lang="ts">
  import Icon, { type IconName } from "./Icon.svelte";
  import { forwardsAttention, railLabel, syncAttention } from "./attention";
  import { forwards } from "./forwards.svelte";
  import { sync } from "./sync.svelte";
  import { VIEWS, VIEW_NAMES, railKey, type SidebarView } from "./sidebarLayout.svelte";

  interface Props {
    /** The view the sidebar shows (or would show, when collapsed). */
    view: SidebarView;
    collapsed: boolean;
    /** Home is shown over the tabs. */
    home: boolean;
    /** The Home button: shows Home, or hides it again. */
    onHome: () => void;
    /** A click, Enter or Space on a view's icon. */
    onSelect: (view: SidebarView) => void;
    onShortcuts: () => void;
    onSettings: () => void;
    onLock: () => void;
  }
  let { view, collapsed, home, onHome, onSelect, onShortcuts, onSettings, onLock }: Props = $props();

  const ICONS: Record<SidebarView, IconName> = {
    connections: "server",
    forwards: "arrows",
    snippets: "code",
    sync: "sync",
  };

  // What needs the user, per view: a dot on its icon.
  let attention = $derived<Partial<Record<SidebarView, string | null>>>({
    forwards: forwardsAttention(forwards.list()),
    sync: syncAttention(sync.status),
  });

  // Roving tabindex: the focused view's icon while the focus is in the list, else the active one.
  let focusIndex = $state<number | null>(null);
  let tabStop = $derived(focusIndex ?? VIEWS.indexOf(view));
  let list: HTMLElement;

  // Manual activation: the arrows only move the focus; Enter and Space click the icon.
  function onkeydown(e: KeyboardEvent, index: number) {
    if (e.ctrlKey || e.altKey || e.metaKey || e.shiftKey) return;
    const next = railKey(e.key, index, VIEWS.length);
    if (next === null) return;
    e.preventDefault();
    focusIndex = next;
    list.querySelectorAll<HTMLElement>('[role="tab"]')[next]?.focus();
  }
</script>

<nav class="rail" class:home-open={home} id="activity-bar" aria-label="Activity bar">
  <div class="top">
    <!-- Not one of the views: Home lies over the tabs, not in the sidebar. -->
    <button type="button" title="Home" aria-label="Home" aria-pressed={home} aria-current={home ? "page" : undefined} onclick={onHome}>
      <Icon name="home" />
    </button>
    <div
      class="views"
      role="tablist"
      aria-label="Sidebar views"
      aria-orientation="vertical"
      bind:this={list}
      onfocusout={(e) => {
        if (!list.contains(e.relatedTarget as Node | null)) focusIndex = null;
      }}
    >
      {#each VIEWS as v, i (v)}
        <button
          type="button"
          role="tab"
          id="rail-tab-{v}"
          aria-label={railLabel(VIEW_NAMES[v], attention[v] ?? null)}
          title={railLabel(VIEW_NAMES[v], attention[v] ?? null)}
          aria-selected={v === view}
          aria-expanded={v === view ? !collapsed : undefined}
          aria-controls="side-view-{v}"
          tabindex={i === tabStop ? 0 : -1}
          onfocus={() => (focusIndex = i)}
          onclick={() => onSelect(v)}
          onkeydown={(e) => onkeydown(e, i)}
        >
          <Icon name={ICONS[v]} />
          {#if attention[v]}<span class="dot" aria-hidden="true"></span>{/if}
        </button>
      {/each}
    </div>
  </div>
  <div class="tools">
    <button type="button" title="Keyboard shortcuts (F1)" aria-label="Keyboard shortcuts" aria-keyshortcuts="F1" onclick={onShortcuts}>
      <Icon name="keyboard" />
    </button>
    <button
      type="button"
      title="Settings (Ctrl+,)"
      aria-label="Settings"
      aria-haspopup="dialog"
      aria-keyshortcuts="Control+,"
      onclick={onSettings}
    >
      <Icon name="gear" />
    </button>
    <button type="button" title="Lock vault" aria-label="Lock vault" onclick={onLock}>
      <Icon name="lock" />
    </button>
  </div>
</nav>

<style>
  .rail {
    display: flex;
    flex-direction: column;
    justify-content: space-between;
    min-height: 0;
    padding: 6px 0;
    background: var(--bg-chrome);
    border-right: 1px solid var(--edge);
  }
  .top,
  .views,
  .tools {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 4px;
  }
  button {
    position: relative;
    display: grid;
    place-items: center;
    width: 36px;
    height: 36px;
    padding: 0;
    border: none;
    border-radius: var(--radius);
    background: none;
    color: var(--text-dim);
  }
  button:hover {
    color: var(--text);
    background: var(--bg-hover);
  }
  /* The active mark: the selection fill, and a bar that marks it by more than its colour.
     Home, when open, takes it from the active view, so only one icon is marked. */
  button[aria-pressed="true"],
  button[aria-pressed="true"]:hover,
  .rail:not(.home-open) button[aria-selected="true"],
  .rail:not(.home-open) button[aria-selected="true"]:hover {
    color: var(--sel-fg);
    background: var(--sel);
  }
  button[aria-pressed="true"]::before,
  .rail:not(.home-open) button[aria-selected="true"]::before {
    content: "";
    position: absolute;
    left: 2px;
    top: 8px;
    bottom: 8px;
    width: 3px;
    border-radius: 3px;
    background: var(--sel-mark);
  }
  .dot {
    position: absolute;
    top: 6px;
    right: 6px;
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--danger);
  }
  /* Red on Phosphor's bright green selection stays under 3:1 (theme.contrast.test.ts). */
  :global(:root[data-theme="phosphor"]) .rail:not(.home-open) button[aria-selected="true"] .dot {
    background: var(--sel-mark);
  }
</style>
