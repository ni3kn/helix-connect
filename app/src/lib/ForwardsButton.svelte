<script lang="ts">
  import ForwardsPopover from "./ForwardsPopover.svelte";
  import { forwards, summary } from "./forwards.svelte";

  interface Props {
    /** The status bar: the click shows the Port Forwards view. Without it (the lock screen,
     *  where there is no sidebar) the click opens the overview. */
    onOpen?: () => void;
    /** Where the focus goes when the last forward leaves the overview. */
    onEmpty?: () => void;
  }
  let { onOpen, onEmpty }: Props = $props();

  const uid = $props.id();
  let open = $state(false);
  let button = $state<HTMLButtonElement | null>(null);
  let anchor = $state<HTMLElement | null>(null);
  let text = $derived(summary(forwards.list()));

  function close(reason: "escape" | "empty" | "outside") {
    open = false;
    if (reason === "escape") button?.focus();
    else if (reason === "empty") onEmpty?.();
  }

  // A click elsewhere closes the overview (the focus stays where the click put it).
  $effect(() => {
    if (!open) return;
    const onDown = (e: PointerEvent) => {
      if (anchor && !anchor.contains(e.target as Node)) close("outside");
    };
    window.addEventListener("pointerdown", onDown, true);
    return () => window.removeEventListener("pointerdown", onDown, true);
  });
</script>

{#if text || open}
  <span class="anchor" bind:this={anchor}>
    {#if text && onOpen}
      <button type="button" class="forwards" title="Port forwards" onclick={onOpen}>{text}</button>
    {:else if text}
      <button type="button"
        class="forwards"
        bind:this={button}
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-controls={open ? `${uid}-overview` : undefined}
        title="Port forwards"
        onclick={() => (open = !open)}
      >
        {text}
      </button>
    {/if}
    {#if open}<ForwardsPopover id="{uid}-overview" onClose={close} />{/if}
  </span>
{/if}

<style>
  .anchor {
    position: relative;
    display: inline-flex;
  }
  .forwards {
    padding: 0 6px;
    border: none;
    background: none;
    font: inherit;
    color: inherit;
  }
  .forwards:hover,
  .forwards[aria-expanded="true"] {
    color: var(--text);
    background: var(--bg-hover);
  }
</style>
