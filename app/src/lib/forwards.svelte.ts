import { listen } from "@tauri-apps/api/event";
import { SvelteMap } from "svelte/reactivity";
import { api } from "./api";
import type { ApiError, ForwardConfig, ForwardDirection, ForwardInfo, ForwardStatus, NodeId } from "./types";

/** The event that carries a `ForwardInfo` (commands/forwards.rs `EVENT`). */
export const FORWARD_EVENT = "forward-status";

// The forwards that run, start or failed, by entry id. Stopped means: not here.
const infos = new SvelteMap<NodeId, ForwardInfo>();
// Events that arrive while `forward_list` loads: replayed over its answer.
let pending: ForwardInfo[] | null = null;

function write(info: ForwardInfo) {
  if (info.status === "stopped") infos.delete(info.nodeId);
  else infos.set(info.nodeId, info);
}

/** The forwards as the Rust side reports them; follows `forward-status`. */
export const forwards = {
  get(id: NodeId): ForwardInfo | undefined {
    return infos.get(id);
  },
  /** Every forward, by name. */
  list(): ForwardInfo[] {
    return [...infos.values()].sort((a, b) => a.label.localeCompare(b.label) || a.nodeId.localeCompare(b.nodeId));
  },
  /** One `forward-status` event. */
  apply(info: ForwardInfo): void {
    pending?.push(info);
    write(info);
  },
  /** Loads the registry anew (at start and after a reload of the webview). */
  async load(): Promise<void> {
    const mine: ForwardInfo[] = [];
    pending = mine;
    try {
      const list = await api.forwardList();
      infos.clear();
      for (const info of list) write(info);
      // An event sent while the list was on its way is newer than the list.
      for (const info of mine) write(info);
    } finally {
      if (pending === mine) pending = null;
    }
  },
  /** Follows the events, then loads; resolves to the function that stops following. */
  async follow(): Promise<() => void> {
    const off = await listen<ForwardInfo>(FORWARD_EVENT, (e) => forwards.apply(e.payload));
    await forwards.load();
    return off;
  },
  /** Forgets every forward (tests). */
  clear(): void {
    pending = null;
    infos.clear();
  },
};

/** `host:port`, with brackets around an IPv6 host (helix_core::endpoint). */
export function endpoint(host: string, port: number | string): string {
  return host.includes(":") ? `[${host}]:${port}` : `${host}:${port}`;
}

function validPort(port: number | null | undefined): port is number {
  return typeof port === "number" && Number.isInteger(port) && port >= 1 && port <= 65535;
}

function target(cfg: ForwardConfig): string {
  const host = (cfg.target_host ?? "").trim().replace(/^\[(.*)\]$/, "$1");
  return host && validPort(cfg.target_port) ? endpoint(host, cfg.target_port) : "?";
}

/** The automatic name, as helix_core::forward_label makes it: `L 8080 → db:5432`,
 *  `R 9000 ← localhost:3000`, `D SOCKS 1080`. A missing part shows as `?`. */
export function forwardLabel(cfg: ForwardConfig): string {
  const port = validPort(cfg.bind_port) ? cfg.bind_port : "?";
  switch (cfg.direction) {
    case "local":
      return `L ${port} → ${target(cfg)}`;
    case "remote":
      return `R ${port} ← ${target(cfg)}`;
    case "dynamic":
      return `D SOCKS ${port}`;
  }
}

/** The overview text of a forward (commands/forwards.rs `endpoints_text`):
 *  `127.0.0.1:8080 → db:5432 via nas`, `nas:9000 ← localhost:3000`, `SOCKS 127.0.0.1:1080 via nas`. */
export function endpointsText(cfg: ForwardConfig, via: string): string {
  const port = validPort(cfg.bind_port) ? cfg.bind_port : "?";
  const bind = endpoint(cfg.bind_address.trim().replace(/^\[(.*)\]$/, "$1"), port);
  switch (cfg.direction) {
    case "local":
      return `${bind} → ${target(cfg)} via ${via}`;
    case "remote":
      return `${via}:${port} ← ${target(cfg)}`;
    case "dynamic":
      return `SOCKS ${bind} via ${via}`;
  }
}

/** The badge letter. */
export function badge(direction: ForwardDirection): "L" | "R" | "D" {
  return direction === "local" ? "L" : direction === "remote" ? "R" : "D";
}

/** What the badge stands for (its aria-label). */
export function directionName(direction: ForwardDirection): string {
  return direction === "local" ? "Local forward" : direction === "remote" ? "Remote forward" : "SOCKS proxy";
}

/** The name next to the badge: an automatic name loses its letter, which the badge shows. */
export function shownName(name: string, direction: ForwardDirection): string {
  const prefix = `${badge(direction)} `;
  return name.startsWith(prefix) && name.length > prefix.length ? name.slice(prefix.length) : name;
}

/** The status in words; no info means stopped. */
export function statusText(info: ForwardInfo | undefined): string {
  switch (info?.status ?? "stopped") {
    case "starting":
      return "Starting…";
    case "active":
      return "Active";
    case "reconnecting":
      return `Reconnecting in ${Math.max(1, Math.round((info?.retryInMs ?? 0) / 1000))} s`;
    case "waiting_for_unlock":
      return "Waiting for unlock";
    case "failed":
      return `Failed: ${info?.error?.message ?? "unknown error"}`;
    case "stopped":
      return "Stopped";
  }
}

/** The colour of the status dot. */
export function statusTone(status: ForwardStatus | undefined): "idle" | "starting" | "ok" | "warn" | "error" {
  switch (status ?? "stopped") {
    case "starting":
      return "starting";
    case "active":
      return "ok";
    case "reconnecting":
    case "waiting_for_unlock":
      return "warn";
    case "failed":
      return "error";
    default:
      return "idle";
  }
}

export function connectionsText(open: number): string {
  return open === 1 ? "1 connection" : `${open} connections`;
}

/** A tree row's aria-label and tooltip: "Local forward 8080 → db:5432, active, 2 connections". */
export function rowLabel(name: string, direction: ForwardDirection, info: ForwardInfo | undefined): string {
  const status = statusText(info);
  const parts = [`${directionName(direction)} ${shownName(name, direction)}`, status[0].toLowerCase() + status.slice(1)];
  if (info && info.connections > 0) parts.push(connectionsText(info.connections));
  return parts.join(", ");
}

/** Starting, active, reconnecting or waiting: the forward holds a port (or will). */
export function isRunning(info: ForwardInfo): boolean {
  return info.status !== "failed" && info.status !== "stopped";
}

/** Forwards that stop when Helix quits. */
export function runningCount(list: readonly ForwardInfo[]): number {
  return list.filter(isRunning).length;
}

/** The status bar button: `⇄ 2 forwards`, `⇄ 1 forward`, `⇄ 2 forwards (1 failed)`; null when there are none. */
export function summary(list: readonly ForwardInfo[]): string | null {
  if (!list.length) return null;
  const failed = list.filter((f) => f.status === "failed").length;
  return `⇄ ${list.length} ${list.length === 1 ? "forward" : "forwards"}${failed ? ` (${failed} failed)` : ""}`;
}

/** The bind address an empty field becomes on save. */
export function defaultBind(direction: ForwardDirection): string {
  return direction === "remote" ? "localhost" : "127.0.0.1";
}

/** Whether a bind address only listens on loopback (an empty one gets the loopback default). */
export function isLoopbackBind(address: string): boolean {
  const a = address.trim().replace(/^\[(.*)\]$/, "$1").toLowerCase();
  return a === "" || a === "localhost" || a === "::1" || /^127\.\d{1,3}\.\d{1,3}\.\d{1,3}$/.test(a);
}

/** The editor's warning for a bind address other computers can reach. */
export function bindWarning(direction: ForwardDirection, address: string): string | null {
  if (isLoopbackBind(address)) return null;
  const text = "Other computers on the network can use this forward.";
  return direction === "remote" ? `${text} The server needs GatewayPorts for this.` : text;
}

/** Enter, double-click and the hover button: stop a running forward, start the rest. */
export function toggleAction(info: ForwardInfo | undefined): "start" | "stop" {
  return info && isRunning(info) ? "stop" : "start";
}

/** What a failed `forwardStart` shows: nothing (stopped meanwhile, or the vault locked and
 *  Unlock shows), the host key prompt, or the message line. */
export function startFailure(
  e: unknown,
): { show: "nothing" } | { show: "host_key"; error: ApiError } | { show: "notice"; text: string } {
  const error: ApiError =
    typeof e === "object" && e !== null && "code" in e && "message" in e
      ? (e as ApiError)
      : { code: "unknown", message: e instanceof Error ? e.message : String(e) };
  if (error.code === "cancelled" || error.code === "vault_locked") return { show: "nothing" };
  if (error.code === "host_key_unknown" || error.code === "host_key_changed") return { show: "host_key", error };
  return { show: "notice", text: error.message };
}
