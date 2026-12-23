<script lang="ts">
  import { onMount, tick } from "svelte";
  import { api, errorMessage } from "./api";
  import Icon from "./Icon.svelte";
  import type { AutoLockStatus } from "./types";

  const CHOICES: { minutes: number | null; label: string }[] = [
    { minutes: 5, label: "5 minutes" },
    { minutes: 15, label: "15 minutes" },
    { minutes: 30, label: "30 minutes" },
    { minutes: 60, label: "1 hour" },
    { minutes: 240, label: "4 hours" },
    { minutes: null, label: "Never" },
  ];

  let status = $state<AutoLockStatus | null>(null);
  let open = $state(false);
  let error = $state<string | null>(null);
  let root: HTMLDivElement;
  let trigger: HTMLButtonElement;
  let menu = $state<HTMLDivElement>();

  function items(): HTMLButtonElement[] {
    return menu ? [...menu.querySelectorAll<HTMLButtonElement>('[role="menuitemradio"]')] : [];
  }

  /** Opens the menu with focus on the chosen item, or on the first or last one. */
  async function openMenu(at: "checked" | "first" | "last" = "checked") {
    error = null;
    open = true;
    await tick();
    const list = items();
    const checked = list.find((b) => b.getAttribute("aria-checked") === "true");
    (at === "first" ? list[0] : at === "last" ? list.at(-1) : (checked ?? list[0]))?.focus();
  }

  function closeMenu(refocus: boolean) {
    open = false;
    if (refocus) trigger.focus();
  }

  function onKey(e: KeyboardEvent) {
    if (!open) {
      if (e.target === trigger && (e.key === "ArrowDown" || e.key === "ArrowUp")) {
        e.preventDefault();
        openMenu(e.key === "ArrowDown" ? "first" : "last");
      }
      return;
    }
    if (e.key === "Escape") {
      e.stopPropagation();
      closeMenu(true);
    } else if (e.key === "Tab") {
      // Tab closes the menu and goes on from the button, before the menu leaves the DOM.
      closeMenu(true);
      return;
    } else if (menu?.contains(e.target as Node) && ["ArrowDown", "ArrowUp", "Home", "End"].includes(e.key)) {
      const list = items();
      const i = list.indexOf(document.activeElement as HTMLButtonElement);
      const n = list.length;
      const next = { ArrowDown: (i + 1) % n, ArrowUp: i === -1 ? n - 1 : (i - 1 + n) % n, Home: 0, End: n - 1 }[e.key]!;
      list[next]?.focus();
    } else {
      return;
    }
    e.preventDefault();
  }

  async function refresh() {
    try {
      status = await api.autoLockStatus();
    } catch {
      // Keep the last value; the next poll retries.
    }
  }

  async function choose(minutes: number | null) {
    error = null;
    try {
      await api.autoLockSet(minutes);
      closeMenu(true);
      await refresh();
    } catch (e) {
      error = errorMessage(e);
    }
  }

  function countdown(secs: number): string {
    const h = Math.floor(secs / 3600);
    const m = Math.floor((secs % 3600) / 60);
    const s = String(secs % 60).padStart(2, "0");
    return h > 0 ? `${h}:${String(m).padStart(2, "0")}:${s}` : `${m}:${s}`;
  }

  let label = $derived.by(() => {
    if (!status) return "";
    if (status.minutes === null) return "Off";
    return status.remaining_secs === null ? `${status.minutes} min` : countdown(status.remaining_secs);
  });

  onMount(() => {
    refresh();
    // The countdown is server-side idle time (typing resets it), so poll instead of counting locally.
    const timer = setInterval(refresh, 1000);
    const onPointer = (e: PointerEvent) => {
      if (open && !root.contains(e.target as Node)) open = false;
    };
    window.addEventListener("pointerdown", onPointer);
    return () => {
      clearInterval(timer);
      window.removeEventListener("pointerdown", onPointer);
    };
  });
</script>

<div
  class="autolock"
  bind:this={root}
  onkeydown={onKey}
  onfocusout={(e) => {
    // Focus moved out of the button and its menu (Ctrl+Tab, Ctrl+F6, F1): the menu closes.
    const to = e.relatedTarget as Node | null;
    if (open && to && !root.contains(to)) open = false;
  }}
  role="none"
>
  <button
    bind:this={trigger}
    class="trigger"
    class:off={status?.minutes === null}
    title="Auto-lock"
    aria-label="Auto-lock: {label}"
    aria-haspopup="menu"
    aria-expanded={open}
    onclick={() => (open ? closeMenu(false) : openMenu())}
  >
    <Icon name="clock" />
    <span>{label}</span>
  </button>
  {#if open}
    <div class="menu" role="menu" aria-label="Lock after inactivity" tabindex="-1" bind:this={menu}>
      <div class="heading" aria-hidden="true">Lock after inactivity</div>
      {#each CHOICES as choice (choice.label)}
        {@const current = status?.minutes === choice.minutes}
        <button
          type="button"
          role="menuitemradio"
          tabindex="-1"
          aria-checked={current}
          class:current
          onclick={() => choose(choice.minutes)}
        >
          <span class="tick">{#if current}<Icon name="check" />{/if}</span>
          {choice.label}
        </button>
      {/each}
      {#if error}<div class="error" role="alert">{error}</div>{/if}
    </div>
  {/if}
</div>

<style>
  .autolock {
    position: relative;
  }
  .trigger {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 5px 8px;
    border: none;
    background: none;
    color: var(--text-dim);
    font: 12px var(--font-mono);
    font-variant-numeric: tabular-nums;
  }
  .trigger:hover {
    color: var(--text);
    background: var(--bg-hover);
  }
  .trigger.off {
    color: var(--danger);
  }
  .menu {
    position: absolute;
    bottom: calc(100% + 6px);
    left: 0;
    z-index: 4;
    display: grid;
    min-width: 190px;
    padding: 6px;
    background: var(--bg-raised);
    backdrop-filter: blur(var(--popup-blur));
    border: 1px solid var(--border);
    border-radius: var(--radius-lg);
    box-shadow: 0 12px 32px rgba(0, 0, 0, 0.45);
  }
  .heading {
    padding: 6px 8px 8px;
    color: var(--text-dim);
    font-size: 12px;
  }
  .menu button {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 8px;
    border: none;
    background: none;
    text-align: left;
  }
  .menu button:hover,
  .menu button:focus-visible {
    background: var(--bg-hover);
  }
  .menu button.current {
    color: var(--accent);
  }
  .tick {
    display: grid;
    width: 15px;
  }
  .error {
    padding: 6px 8px;
  }
</style>
