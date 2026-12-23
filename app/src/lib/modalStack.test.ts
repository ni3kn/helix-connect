import { afterEach, describe, expect, it } from "vitest";
import { pop, push, size, top } from "./modalStack";

// Stand-ins for elements: the stack only stores and hands them back.
const el = (name: string) => ({ name }) as unknown as HTMLElement;

const open: number[] = [];
function pushed(restore: HTMLElement | null): number {
  const id = push({ restore });
  open.push(id);
  return id;
}

afterEach(() => {
  for (const id of open.splice(0)) pop(id);
});

describe("modalStack", () => {
  it("is empty at the start", () => {
    expect(size()).toBe(0);
    expect(top()).toBeNull();
  });

  it("tracks the top modal and the size", () => {
    const a = pushed(el("a"));
    expect(top()).toBe(a);
    expect(size()).toBe(1);
    const b = pushed(el("b"));
    expect(b).not.toBe(a);
    expect(top()).toBe(b);
    expect(size()).toBe(2);
  });

  it("returns the restore element on pop", () => {
    const opener = el("opener");
    const a = pushed(opener);
    expect(pop(a)?.restore).toBe(opener);
    expect(size()).toBe(0);
    expect(top()).toBeNull();
  });

  it("keeps a null restore element", () => {
    const a = pushed(null);
    const entry = pop(a);
    expect(entry).not.toBeNull();
    expect(entry?.restore).toBeNull();
  });

  it("returns null for an unknown or already popped id", () => {
    const a = pushed(el("a"));
    expect(pop(a + 1000)).toBeNull();
    pop(a);
    expect(pop(a)).toBeNull();
  });

  it("pops a modal that is not on top and leaves the top in place", () => {
    const a = pushed(el("a"));
    const restoreB = el("b");
    const b = pushed(restoreB);
    const c = pushed(el("c"));
    expect(pop(b)?.restore).toBe(restoreB);
    expect(top()).toBe(c);
    expect(size()).toBe(2);
    pop(c);
    expect(top()).toBe(a);
  });

  it("hands the restore element to the modal above when its own one lies inside the closing modal", () => {
    const opener = el("opener");
    const insideA = el("button in a");
    const a = pushed(opener);
    const b = pushed(insideA);
    pop(a, (e) => e === insideA);
    expect(top()).toBe(b);
    expect(pop(b)?.restore).toBe(opener);
  });

  it("keeps the restore element of the modal above when the closing modal does not own it", () => {
    const elsewhere = el("elsewhere");
    const a = pushed(el("opener"));
    const b = pushed(elsewhere);
    pop(a, () => false);
    expect(pop(b)?.restore).toBe(elsewhere);
  });

  it("does not hand anything over when the top modal closes", () => {
    const restoreA = el("a");
    const a = pushed(restoreA);
    const b = pushed(el("b"));
    pop(b, () => true);
    expect(pop(a)?.restore).toBe(restoreA);
  });
});
