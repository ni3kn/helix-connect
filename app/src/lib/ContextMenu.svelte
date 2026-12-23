<script lang="ts" module>
  import { shortcutFor } from "./shortcuts";

  export interface MenuItem {
    label: string;
    action: () => void;
    danger?: boolean;
    disabled?: boolean;
    /** Why a disabled item can't be used, as its tooltip and description. Such an item stays
     *  in the arrow-key order, so a keyboard user hears why. */
    hint?: string;
    /** Keys as shown, e.g. "F2"; shown on the right and given as aria-keyshortcuts. */
    shortcut?: string;
  }

  /** A menu item with its key from the shortcut list, when it has one. */
  export function menuItem(label: string, action: () => void, extra: Partial<MenuItem> = {}): MenuItem {
    return { label, action, shortcut: shortcutFor(label)?.keys, ...extra };
  }
</script>

<script lang="ts">
  import { onMount } from "svelte";
  import { ariaFor } from "./shortcuts";

  interface Props {
    /** Viewport position of the pointer. */
    x: number;
    y: number;
    items: (MenuItem | "separator")[];
    /** The menu's accessible name. */
    label: string;
    /** Also on Tab and Escape: the opener puts focus back where the menu came from. `to`: where
     *  the focus went, when moving it out of the menu closed it (during focusout the document's
     *  active element is already the body). */
    onClose: (to?: Node) => void;
  }
  let { x, y, items, label, onClose }: Props = $props();
  const uid = $props.id();

  let menu: HTMLDivElement;
  // Where the menu really sits, clamped to the window on all sides.
  let pos = $state({ left: 0, top: 0 });
  $effect.pre(() => {
    pos = { left: x, top: y };
  });

  onMount(() => {
    const r = menu.getBoundingClientRect();
    pos = {
      left: Math.max(4, Math.min(x, window.innerWidth - r.width - 4)),
      top: Math.max(4, Math.min(y, window.innerHeight - r.height - 4)),
    };
    menu.querySelector<HTMLButtonElement>("button:not(:disabled):not([aria-disabled='true'])")?.focus();
    const away = (e: PointerEvent) => {
      if (!menu.contains(e.target as Node)) onClose();
    };
    const blur = () => onClose();
    window.addEventListener("pointerdown", away, true);
    window.addEventListener("blur", blur);
    return () => {
      window.removeEventListener("pointerdown", away, true);
      window.removeEventListener("blur", blur);
    };
  });

  function onKey(e: KeyboardEvent) {
    const buttons = [...menu.querySelectorAll<HTMLButtonElement>("button:not(:disabled)")];
    const i = buttons.indexOf(document.activeElement as HTMLButtonElement);
    if (e.key === "Escape") {
      e.stopPropagation();
      onClose();
    } else if (e.key === "Tab") {
      onClose();
    } else if (e.key === "ArrowDown") {
      buttons[(i + 1) % buttons.length]?.focus();
    } else if (e.key === "ArrowUp") {
      buttons[(i - 1 + buttons.length) % buttons.length]?.focus();
    } else if (e.key === "Home") {
      buttons[0]?.focus();
    } else if (e.key === "End") {
      buttons.at(-1)?.focus();
    } else if (e.key.length === 1 && e.key !== " " && !e.ctrlKey && !e.altKey && !e.metaKey) {
      // The next item after the focused one that starts with the letter, wrapping around.
      const letter = e.key.toLowerCase();
      const n = buttons.length;
      for (let step = 1; step <= n; step++) {
        const b = buttons[(i + step + n) % n];
        if (b.dataset.label?.toLowerCase().startsWith(letter)) {
          b.focus();
          break;
        }
      }
    } else {
      return;
    }
    e.preventDefault();
  }

  /** Focus moved elsewhere (Ctrl+Tab, Ctrl+F6, F1, a click): the menu closes. */
  function onFocusOut(e: FocusEvent) {
    const to = e.relatedTarget as Node | null;
    // No target: the window lost focus (its blur closes the menu) or the menu is being removed.
    if (to && !menu.contains(to)) onClose(to);
  }

  function run(item: MenuItem) {
    if (item.disabled) return;
    onClose();
    item.action();
  }
</script>

<div
  class="menu"
  role="menu"
  aria-label={label}
  tabindex="-1"
  bind:this={menu}
  style:left="{pos.left}px"
  style:top="{pos.top}px"
  onkeydown={onKey}
  onfocusout={onFocusOut}
  oncontextmenu={(e) => e.preventDefault()}
>
  {#each items as item, i (i)}
    {#if item === "separator"}
      <hr />
    {:else}
      <button
        type="button"
        role="menuitem"
        class:danger={item.danger}
        class:dimmed={item.disabled && item.hint}
        disabled={item.disabled && !item.hint}
        aria-disabled={item.disabled && item.hint ? "true" : undefined}
        title={item.hint}
        aria-describedby={item.hint ? `${uid}-hint-${i}` : undefined}
        data-label={item.label}
        aria-keyshortcuts={item.shortcut ? ariaFor(item.shortcut) : undefined}
        onclick={() => run(item)}
      >
        <span class="label">{item.label}</span>
        {#if item.shortcut}<kbd aria-hidden="true">{item.shortcut}</kbd>{/if}
        {#if item.hint}<span class="sr-only" id="{uid}-hint-{i}">{item.hint}</span>{/if}
      </button>
    {/if}
  {/each}
</div>

<style>
  .menu {
    position: fixed;
    z-index: 30;
    max-height: calc(100vh - 8px);
    overflow-y: auto;
    min-width: 190px;
    display: flex;
    flex-direction: column;
    padding: 4px;
    background: var(--bg-raised);
    backdrop-filter: blur(var(--popup-blur));
    border: 1px solid var(--border);
    border-radius: var(--radius);
    box-shadow: 0 12px 32px rgba(0, 0, 0, 0.4);
  }
  button {
    justify-content: flex-start;
    gap: 24px;
    padding: 6px 10px;
    border: none;
    background: none;
    text-align: left;
  }
  button:hover:not(:disabled),
  button:focus-visible {
    background: var(--bg-hover);
  }
  .label {
    flex: 1;
  }
  .dimmed {
    color: var(--text-dim);
    cursor: default;
  }
  kbd {
    font: 12px var(--font-mono);
    color: var(--text-dim);
  }
  hr {
    width: 100%;
    margin: 4px 0;
    border: none;
    border-top: 1px solid var(--border);
  }
</style>
