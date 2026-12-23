// The open modals, bottom first. Pure bookkeeping: Modal.svelte does the DOM work
// (inert, focus). Other code asks `size()` to know whether a modal is open.

export interface ModalEntry {
  /** Where focus goes back to when the modal closes. */
  restore: HTMLElement | null;
}

interface Slot extends ModalEntry {
  id: number;
}

const stack: Slot[] = [];
let nextId = 1;

export function push(entry: ModalEntry): number {
  const id = nextId++;
  stack.push({ id, restore: entry.restore });
  return id;
}

/**
 * Removes a modal, also one that is not on top. In that case the modal right above it
 * was usually opened from inside it, so its restore element is about to disappear:
 * when `owns` says so, the modal above takes over the restore element of the closing one.
 */
export function pop(id: number, owns?: (el: HTMLElement) => boolean): ModalEntry | null {
  const index = stack.findIndex((s) => s.id === id);
  if (index === -1) return null;
  const [slot] = stack.splice(index, 1);
  const above = stack[index];
  if (above?.restore && owns?.(above.restore)) above.restore = slot.restore;
  return { restore: slot.restore };
}

export function top(): number | null {
  return stack.at(-1)?.id ?? null;
}

export function size(): number {
  return stack.length;
}
