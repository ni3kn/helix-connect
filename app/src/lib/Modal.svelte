<script module lang="ts">
  import { pop, push, size, top } from "./modalStack";

  // The open modals' elements, by stack id.
  const elements = new Map<number, HTMLElement>();

  /**
   * The app renders into #app (see main.ts); a modal moves itself to <body>, next to it.
   * While any modal is open #app is inert, and so is every modal below the top one, so
   * Tab, the mouse and assistive technology only reach the top modal.
   */
  function sync() {
    const root = document.getElementById("app");
    if (root) root.inert = size() > 0;
    const current = top();
    for (const [id, el] of elements) el.inert = id !== current;
  }

  const FOCUSABLE = [
    "a[href]",
    "button:not([disabled])",
    "input:not([disabled]):not([type='hidden'])",
    "select:not([disabled])",
    "textarea:not([disabled])",
    "[tabindex]:not([tabindex='-1'])",
  ].join(",");

  /** The visible elements in `container` that Tab can reach, in document order. */
  export function focusables(container: HTMLElement): HTMLElement[] {
    return [...container.querySelectorAll<HTMLElement>(FOCUSABLE)].filter((el) => el.getClientRects().length > 0);
  }
</script>

<script lang="ts">
  import type { Snippet } from "svelte";

  interface Props {
    role?: "dialog" | "alertdialog";
    labelledby: string;
    describedby?: string;
    /** CSS selector of the element that gets focus on open; it may match the modal itself. */
    initialFocus?: string;
    /** Escape does nothing while busy. */
    busy?: boolean;
    onEscape?: () => void;
    children: Snippet;
  }
  let { role = "dialog", labelledby, describedby, initialFocus, busy = false, onEscape, children }: Props = $props();

  let self: HTMLElement | null = null;
  let id: number | null = null;

  function initialTarget(node: HTMLElement): HTMLElement {
    const chosen = initialFocus ? (node.matches(initialFocus) ? node : node.querySelector<HTMLElement>(initialFocus)) : null;
    return chosen ?? focusables(node)[0] ?? node;
  }

  function modal(node: HTMLElement) {
    const active = document.activeElement;
    const restore = active instanceof HTMLElement && active !== document.body ? active : null;
    document.body.appendChild(node);
    const mine = push({ restore });
    self = node;
    id = mine;
    elements.set(mine, node);
    sync();
    initialTarget(node).focus();

    // Focus can drop to <body> (a focused button that turns disabled while busy); the
    // keys must still reach the top modal then.
    function onDocumentKey(e: KeyboardEvent) {
      if (top() !== mine || (e.target instanceof Node && node.contains(e.target))) return;
      handleKey(e, node);
    }
    document.addEventListener("keydown", onDocumentKey, true);

    return {
      destroy() {
        document.removeEventListener("keydown", onDocumentKey, true);
        self = null;
        id = null;
        const wasTop = top() === mine;
        const entry = pop(mine, (el) => node.contains(el));
        elements.delete(mine);
        sync();
        node.remove();
        if (!wasTop) return;
        const back = entry?.restore;
        if (back?.isConnected && !back.closest("[inert]")) back.focus();
        else {
          const next = top();
          if (next !== null) elements.get(next)?.focus();
          else {
            // The opener is gone (a context menu item) or there was none (Unlock at start).
            const root = document.getElementById("app");
            if (root) focusables(root)[0]?.focus();
          }
        }
      },
    };
  }

  // When busy ends while focus is outside the modal (it was on a button that got
  // disabled) or parked on the modal itself, put it back where the modal starts.
  $effect(() => {
    if (busy) return;
    const node = self;
    if (!node || id === null || top() !== id) return;
    const active = document.activeElement;
    if (active === node || !node.contains(active)) initialTarget(node).focus();
  });

  function handleKey(e: KeyboardEvent, node: HTMLElement) {
    if (e.key === "Escape") {
      e.stopPropagation();
      if (!busy) onEscape?.();
      return;
    }
    if (e.key !== "Tab" || e.ctrlKey || e.altKey || e.metaKey) return;
    // #app is inert, so Tab can only leave the modal towards the window edge; wrap instead.
    const list = focusables(node);
    const active = document.activeElement;
    const inside = active instanceof Node && node.contains(active);
    if (!list.length) {
      e.preventDefault();
      node.focus();
    } else if (!inside) {
      e.preventDefault();
      (e.shiftKey ? list[list.length - 1] : list[0]).focus();
    } else if (e.shiftKey && (active === list[0] || active === node)) {
      e.preventDefault();
      list[list.length - 1].focus();
    } else if (!e.shiftKey && active === list[list.length - 1]) {
      e.preventDefault();
      list[0].focus();
    }
  }

  function onkeydown(e: KeyboardEvent) {
    handleKey(e, e.currentTarget as HTMLElement);
  }
</script>

<!-- The modal moves itself to <body>; this empty element marks where it was declared. -->
<div hidden>
  <div
    class="modal"
    {role}
    aria-modal="true"
    aria-labelledby={labelledby}
    aria-describedby={describedby}
    tabindex="-1"
    use:modal
    {onkeydown}
  >
    {@render children()}
  </div>
</div>

<style>
  /* A layer over the whole window, above everything in #app. Modals share one z-index:
     they are appended to <body> in the order they open, so the top of the stack paints last.
     The dialog draws its own backdrop inside; focus on the layer itself shows nothing. */
  .modal {
    position: fixed;
    inset: 0;
    z-index: 100;
  }
  .modal:focus,
  .modal:focus-visible {
    outline: none;
  }
</style>
