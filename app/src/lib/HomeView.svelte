<script lang="ts">
  import { tick } from "svelte";
  import Icon from "./Icon.svelte";
  import { homeModel, hostSubtitle, isPinned, nextFocus } from "./home";
  import type { PaletteHost } from "./palette";
  import { kindLabel, kindTone } from "./tree";
  import type { Node } from "./types";

  interface Props {
    nodes: Node[];
    /** The recently opened node ids of this vault, newest first. */
    recent: readonly string[];
    /** The palette with hosts only; Escape there gives the focus back to the button. */
    onQuickConnect: () => void;
    onOpenShell: () => void;
    /** Terminal or Desktop, as a double-click in the tree. */
    onOpen: (node: Node) => void;
    onFiles: (node: Node) => void;
    /** Pins or unpins as asked; false when it failed (the card stays as it was). */
    onPin: (node: Node, pinned: boolean) => Promise<boolean>;
    /** Escape with the focus in Home. */
    onEscape: () => void;
  }
  let { nodes, recent, onQuickConnect, onOpenShell, onOpen, onFiles, onPin, onEscape }: Props = $props();

  let model = $derived(homeModel(nodes, recent));
  let sections = $derived(
    [
      { id: "pinned", title: "Pinned", hosts: model.pinned },
      { id: "recent", title: "Recent", hosts: model.recent },
    ].filter((s) => s.hosts.length),
  );

  /** Home only lists vault hosts. */
  const nodeOf = (h: PaletteHost) => (h.target.type === "node" ? h.target.node : null);

  let root: HTMLElement;
  let quick: HTMLButtonElement;
  const pinButton = (section: string, id: string) =>
    root.querySelector<HTMLElement>(`[data-section="${section}"] [data-pin="${CSS.escape(id)}"]`);

  /** A card that leaves its section hands the focus to the next card's pin button there, else
   *  the previous one's, else Quick Connect. */
  async function pin(section: { id: string; hosts: PaletteHost[] }, host: PaletteHost, node: Node) {
    const next = nextFocus(section.hosts.map((h) => h.id), host.id);
    if (!(await onPin(node, !isPinned(node)))) return;
    await tick();
    if (!root?.isConnected) return; // Home closed meanwhile.
    if (pinButton(section.id, host.id)) return;
    ((next && pinButton(section.id, next)) || quick).focus();
  }
</script>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<section
  id="home"
  class="home"
  bind:this={root}
  aria-labelledby="home-title"
  onkeydown={(e) => {
    if (e.key === "Escape" && !e.defaultPrevented) onEscape();
  }}
>
  <h1 id="home-title" tabindex="-1">Home</h1>
  <div class="actions">
    <button class="primary" aria-haspopup="dialog" bind:this={quick} onclick={onQuickConnect}>Quick Connect</button>
    <button onclick={onOpenShell}>Open local shell</button>
  </div>
  {#each sections as section (section.id)}
    <h2 id="home-{section.id}">{section.title}</h2>
    <ul class="cards" aria-labelledby="home-{section.id}" data-section={section.id}>
      {#each section.hosts as host (host.id)}
        {@const node = nodeOf(host)}
        {#if node}
          {@const sub = hostSubtitle(node)}
          {@const pinned = isPinned(node)}
          {@const tone = kindTone(node)}
          <li class="card">
            <span class={["kind-badge", tone && `kind-${tone}`]}>{kindLabel(node)}</span>
            <span class="name">{host.name}</span>
            {#if sub}<span class="sub">{sub}</span>{/if}
            {#if host.path}<span class="path">{host.path}</span>{/if}
            <div class="buttons">
              {#if node.kind.type === "rdp"}
                <button aria-label="Open desktop on {host.name}" onclick={() => onOpen(node)}>Desktop</button>
              {:else}
                <button aria-label="Open terminal on {host.name}" onclick={() => onOpen(node)}>Terminal</button>
                {#if host.files}
                  <button aria-label="Open files on {host.name}" onclick={() => onFiles(node)}>Files</button>
                {/if}
              {/if}
              <!-- The label says what it does, so no aria-pressed. -->
              <button
                class="pin"
                class:on={pinned}
                data-pin={host.id}
                title={pinned ? "Unpin from Home" : "Pin to Home"}
                aria-label={pinned ? `Unpin ${host.name} from Home` : `Pin ${host.name} to Home`}
                onclick={() => void pin(section, host, node)}
              >
                <Icon name="pin" />
              </button>
            </div>
          </li>
        {/if}
      {/each}
    </ul>
  {:else}
    <p class="empty">No pinned or recent hosts yet. Pin a host from the tree, or use Quick Connect.</p>
  {/each}
</section>

<style>
  /* Over the tab content, the same size; notices and banners stay above it. */
  .home {
    position: absolute;
    inset: 0;
    z-index: 4;
    overflow-y: auto;
    padding: 24px 32px;
    background: var(--term-bg);
    border-top-left-radius: var(--panel-radius);
  }
  h1 {
    margin: 0 0 16px;
    font-size: 20px;
    font-weight: 600;
  }
  h1:focus {
    outline: none;
  }
  h1:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }
  h2 {
    margin: 24px 0 8px;
    color: var(--text-dim);
    font-size: 12px;
    font-weight: 600;
  }
  .cards {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(220px, 1fr));
    gap: 10px;
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .card {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-width: 0;
    padding: 12px;
    background: var(--bg-raised);
    border: 1px solid var(--border);
    border-radius: var(--radius-lg);
  }
  .kind-badge {
    align-self: flex-start;
  }
  .name,
  .sub,
  .path {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .name {
    font-weight: 600;
  }
  .sub {
    font: 12px var(--font-mono);
    color: var(--text-dim);
  }
  .path {
    color: var(--text-dim);
    font-size: 12px;
  }
  /* At the bottom of the card, so the buttons in a row of cards line up. */
  .buttons {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-top: auto;
    padding-top: 6px;
  }
  .pin {
    display: grid;
    place-items: center;
    margin-left: auto;
    padding: 5px;
    color: var(--text-dim);
  }
  .pin.on {
    color: var(--accent);
  }
  .pin.on :global(.ic) {
    fill: currentColor;
  }
  .empty {
    margin: 24px 0 0;
    color: var(--text-dim);
  }
</style>
