import { api } from "./api";
import { errorMessage } from "./errors";
import { k8sScope, parseK8sKey } from "./tree";
import type { ApiError, Container, Distro, HostRef, K8sContextInfo, K8sNamespaces, NodeId, Pod } from "./types";

/** "local" (This computer), "local:docker", "local:wsl", "local:k8s", a Kubernetes key
 *  (`k8s:ns:…`, `k8s:pods:…`, see tree.ts), or the id of a docker_host node. */
export type LiveKey = string;

export type LiveState =
  | { status: "idle" }
  | { status: "loading" }
  | {
      status: "ok";
      containers?: Container[];
      docker?: boolean;
      wsl?: boolean;
      k8s?: boolean;
      distros?: Distro[];
      contexts?: K8sContextInfo[];
      namespaces?: K8sNamespaces;
      pods?: Pod[];
    }
  | { status: "error"; error: ApiError };

const IDLE: LiveState = { status: "idle" };

let states = $state<Record<LiveKey, LiveState>>({});
const running = new Set<LiveKey>();
// Bumped by clear(), so a load that finishes after a lock does not write its result back.
let epoch = 0;

export function hostRefFor(key: LiveKey): HostRef {
  return key === "local" || key === "local:docker" ? { type: "local" } : { type: "node", id: key as NodeId };
}

async function fetchState(key: LiveKey): Promise<LiveState> {
  if (key === "local") {
    const { docker, wsl, k8s } = await api.envLocalDetect();
    return { status: "ok", docker, wsl, k8s };
  }
  if (key === "local:wsl") return { status: "ok", distros: await api.wslList() };
  if (key === "local:k8s") return { status: "ok", contexts: await api.k8sContexts(null, false) };
  const k8s = parseK8sKey(key);
  if (k8s?.level === "ns") return { status: "ok", namespaces: await api.k8sNamespaces(k8sScope(k8s.scopeKey, k8s.context)) };
  if (k8s?.level === "pods") {
    return { status: "ok", pods: await api.k8sPods(k8sScope(k8s.scopeKey, k8s.context), k8s.namespace) };
  }
  return { status: "ok", containers: await api.dockerList(hostRefFor(key)) };
}

export const live = {
  get(key: LiveKey): LiveState {
    return states[key] ?? IDLE;
  },
  async load(key: LiveKey): Promise<void> {
    if (running.has(key)) return;
    running.add(key);
    const mine = epoch;
    states[key] = { status: "loading" };
    let next: LiveState;
    try {
      next = await fetchState(key);
    } catch (e) {
      next = {
        status: "error",
        error:
          typeof e === "object" && e !== null && "code" in e && "message" in e
            ? (e as ApiError)
            : { code: "unknown", message: errorMessage(e) },
      };
    }
    if (mine !== epoch) return;
    running.delete(key);
    states[key] = next;
  },
  /** The container and pod lists that are loaded now, by live key (the run dialog's targets). */
  lists(): Record<LiveKey, { containers?: Container[]; pods?: Pod[] }> {
    const out: Record<LiveKey, { containers?: Container[]; pods?: Pod[] }> = {};
    for (const [key, st] of Object.entries(states)) {
      if (st.status === "ok" && (st.containers || st.pods)) out[key] = { containers: st.containers, pods: st.pods };
    }
    return out;
  },
  /** Drops one key's result (back to idle) without touching the others. */
  forget(key: LiveKey): void {
    delete states[key];
  },
  /** Drops every Kubernetes list (namespaces, pods) that was loaded through this scope ("local" or an entry id). */
  forgetK8s(scopeKey: string): void {
    for (const key of Object.keys(states)) {
      if (parseK8sKey(key)?.scopeKey === scopeKey) delete states[key];
    }
  },
  clear(): void {
    epoch++;
    running.clear();
    states = {};
  },
};

export function containerLabel(c: Container, opts: { open: boolean }): string {
  const parts = [c.name, "container"];
  if (c.state === "stopped") parts.push("stopped");
  if (opts.open) parts.push("open");
  return parts.join(", ");
}

export function distroLabel(d: Distro, opts: { open: boolean }): string {
  const parts = [d.name, "WSL distribution", d.state];
  if (d.default) parts.push("default");
  if (d.version === 1) parts.push("WSL 1");
  if (opts.open) parts.push("open");
  return parts.join(", ");
}
