<script lang="ts">
  import type { Rect, SplitDir } from "./panes";

  interface Props {
    /** `row`: the panes sit side by side, so the line is vertical. */
    dir: SplitDir;
    /** The share of the first pane, 0..1. */
    ratio: number;
    /** The split node's rect, in percent of the content area. */
    rect: Rect;
    /** The ratios the clamp allows (every pane keeps its minimum size). */
    min: number;
    max: number;
    /** A new ratio; the caller clamps it. */
    onRatio: (ratio: number) => void;
    /** Double-click: 50/50. */
    onEqualize: () => void;
  }
  let { dir, ratio, rect, min, max, onRatio, onEqualize }: Props = $props();

  /** Left/Right or Up/Down on the line. */
  const STEP = 0.05;

  let line: HTMLDivElement;
  const row = $derived(dir === "row");
  const at = $derived(row ? rect.x + rect.w * ratio : rect.y + rect.h * ratio);

  function onKey(e: KeyboardEvent) {
    const [less, more] = row ? ["ArrowLeft", "ArrowRight"] : ["ArrowUp", "ArrowDown"];
    let next: number;
    if (e.key === less) next = ratio - STEP;
    else if (e.key === more) next = ratio + STEP;
    else if (e.key === "Home") next = min;
    else if (e.key === "End") next = max;
    else return;
    e.preventDefault();
    onRatio(next);
  }

  /** Dragging: the ratio follows the pointer once per frame. */
  function onDown(e: PointerEvent) {
    if (e.button !== 0) return;
    line.setPointerCapture(e.pointerId);
    e.preventDefault();
    // The split node's place in px; it does not move while its own line is dragged.
    const area = (line.offsetParent ?? line.parentElement!).getBoundingClientRect();
    const start = row ? area.left + (area.width * rect.x) / 100 : area.top + (area.height * rect.y) / 100;
    const size = row ? (area.width * rect.w) / 100 : (area.height * rect.h) / 100;
    if (size <= 0) return;
    let raw = ratio;
    let frame = 0;
    const apply = () => {
      frame = 0;
      onRatio(raw);
    };
    const move = (ev: PointerEvent) => {
      raw = ((row ? ev.clientX : ev.clientY) - start) / size;
      frame ||= requestAnimationFrame(apply);
    };
    // The drag ends with pointerup or pointercancel, or when the capture goes some other way.
    const ends = ["pointerup", "pointercancel", "lostpointercapture"] as const;
    const up = () => {
      if (frame) {
        cancelAnimationFrame(frame);
        apply();
      }
      line.removeEventListener("pointermove", move);
      for (const type of ends) line.removeEventListener(type, up);
    };
    line.addEventListener("pointermove", move);
    for (const type of ends) line.addEventListener(type, up);
  }
</script>

<!-- A focusable separator is a widget in WAI-ARIA (the window splitter pattern); Svelte counts it as static. -->
<!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
<div
  class="divider"
  class:row
  role="separator"
  aria-orientation={row ? "vertical" : "horizontal"}
  aria-label="Resize panes"
  aria-valuenow={Math.round(ratio * 100)}
  aria-valuemin={Math.round(Math.min(min, max) * 100)}
  aria-valuemax={Math.round(Math.max(min, max) * 100)}
  tabindex="0"
  bind:this={line}
  style:left={row ? `calc(${at}% - 2px)` : `${rect.x}%`}
  style:top={row ? `${rect.y}%` : `calc(${at}% - 2px)`}
  style:width={row ? "4px" : `${rect.w}%`}
  style:height={row ? `${rect.h}%` : "4px"}
  onkeydown={onKey}
  onpointerdown={onDown}
  ondblclick={onEqualize}
></div>

<style>
  /* 4 px over the edge between two panes, a line on hover and focus. */
  .divider {
    position: absolute;
    z-index: 3;
    cursor: row-resize;
    touch-action: none;
    transition: background-color 120ms ease-out;
  }
  .divider.row {
    cursor: col-resize;
  }
  .divider:hover,
  .divider:focus-visible {
    background: var(--accent);
  }
  .divider:focus-visible {
    outline: none;
  }
</style>
