// Starting and stopping a port forward, for the host tree and the Port Forwards view alike:
// one set of starts on their way, and one host key question.
import { SvelteSet } from "svelte/reactivity";
import { api } from "./api";
import { errorMessage, hostKeyPrompt } from "./errors";
import { forwards, startFailure, toggleAction } from "./forwards.svelte";
import type { HostKeyDetails, NodeId } from "./types";

/** Where a start's message goes: the message line; null clears it. */
export type Notice = (text: string | null) => void;

/** A forward whose SSH host's key is unknown or changed: Trust starts it again, Cancel leaves it stopped. */
export interface ForwardAsk {
  id: NodeId;
  kind: "unknown" | "changed";
  details: HostKeyDetails;
  onNotice: Notice;
}

// The forwards whose `forward_start` has not answered yet.
const pending = new SvelteSet<NodeId>();
let ask = $state<ForwardAsk | null>(null);
let busy = $state(false);
let error = $state<string | null>(null);

export const forwardStart = {
  /** A start of this forward is on its way. */
  isPending(id: NodeId): boolean {
    return pending.has(id);
  },
  get ask(): ForwardAsk | null {
    return ask;
  },
  get busy(): boolean {
    return busy;
  },
  get error(): string | null {
    return error;
  },
  /** Starts the forward; a second start while the first is on its way does nothing. */
  async start(id: NodeId, onNotice: Notice): Promise<void> {
    if (pending.has(id)) return;
    pending.add(id);
    onNotice(null);
    try {
      await api.forwardStart(id);
    } catch (e) {
      const failure = startFailure(e);
      if (failure.show === "notice") onNotice(failure.text);
      if (failure.show === "host_key") {
        const prompt = hostKeyPrompt(failure.error);
        if (prompt) ask = { id, ...prompt, onNotice };
        else onNotice(failure.error.message);
      }
    } finally {
      pending.delete(id);
    }
  },
  async stop(id: NodeId, onNotice: Notice): Promise<void> {
    try {
      await api.forwardStop(id);
    } catch (e) {
      onNotice(errorMessage(e));
    }
  },
  /** Enter, double-click, the hover button and the menu: start a stopped or failed forward, stop
   *  the rest, also one that is still starting. */
  async toggle(id: NodeId, onNotice: Notice): Promise<void> {
    if (toggleAction(forwards.get(id)) === "start") return forwardStart.start(id, onNotice);
    return forwardStart.stop(id, onNotice);
  },
  /** Trust or Forget on the question; the forward starts again when it worked. */
  async resolve(act: (host: string, port: number, key: string) => Promise<void>): Promise<void> {
    const current = ask;
    if (!current) return;
    const { host, port, key } = current.details;
    busy = true;
    error = null;
    try {
      await act(host, port, key.public_key);
    } catch (e) {
      error = errorMessage(e);
      busy = false;
      return;
    }
    busy = false;
    ask = null;
    void forwardStart.start(current.id, current.onNotice);
  },
  cancel(): void {
    ask = null;
    error = null;
  },
  /** Forgets everything (tests). */
  clear(): void {
    pending.clear();
    ask = null;
    busy = false;
    error = null;
  },
};
