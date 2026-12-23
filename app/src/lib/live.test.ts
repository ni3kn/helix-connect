import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("./api", () => ({
  api: {
    envLocalDetect: vi.fn(),
    dockerList: vi.fn(),
    wslList: vi.fn(),
    k8sContexts: vi.fn(),
    k8sNamespaces: vi.fn(),
    k8sPods: vi.fn(),
  },
}));

import { api } from "./api";
import { containerLabel, distroLabel, hostRefFor, live } from "./live.svelte";
import { k8sNsKey, k8sPodsKey } from "./tree";
import type { Container, Distro, K8sContextInfo } from "./types";

const detect = vi.mocked(api.envLocalDetect);
const list = vi.mocked(api.dockerList);
const wslList = vi.mocked(api.wslList);
const k8sContexts = vi.mocked(api.k8sContexts);
const k8sNamespaces = vi.mocked(api.k8sNamespaces);
const k8sPods = vi.mocked(api.k8sPods);

const web: Container = { name: "web", image: "nginx", state: "running", status: "Up 2 hours" };
const ubuntu: Distro = { name: "Ubuntu", state: "Running", version: 2, default: true };
const legacy: Distro = { name: "Legacy", state: "Stopped", version: 1, default: false };
const db: Container = { name: "db", image: "postgres", state: "stopped", status: "Exited (0)" };

beforeEach(() => {
  live.clear();
  detect.mockReset();
  list.mockReset();
  k8sContexts.mockReset();
  k8sNamespaces.mockReset();
  k8sPods.mockReset();
});

describe("live lists", () => {
  it("gives the loaded container and pod lists, not the rest", async () => {
    list.mockResolvedValue([web, db]);
    detect.mockResolvedValue({ docker: true, wsl: false, k8s: false });
    k8sPods.mockResolvedValue([]);
    await live.load("local:docker");
    await live.load("local");
    const pods = k8sPodsKey("local", "kind", "default");
    await live.load(pods);
    expect(live.lists()).toEqual({ "local:docker": { containers: [web, db], pods: undefined }, [pods]: { containers: undefined, pods: [] } });
    live.clear();
    expect(live.lists()).toEqual({});
  });
});

describe("live", () => {
  it("starts idle", () => {
    expect(live.get("local")).toEqual({ status: "idle" });
  });

  it("loads local detection: loading first, then ok with docker", async () => {
    detect.mockResolvedValue({ docker: true, wsl: false, k8s: false });
    const p = live.load("local");
    expect(live.get("local")).toEqual({ status: "loading" });
    await p;
    expect(live.get("local")).toEqual({ status: "ok", docker: true, wsl: false, k8s: false });
  });

  it("lists containers for the local docker and for a node", async () => {
    list.mockResolvedValue([web, db]);
    await live.load("local:docker");
    expect(list).toHaveBeenCalledWith({ type: "local" });
    expect(live.get("local:docker")).toEqual({ status: "ok", containers: [web, db] });
    await live.load("node-1");
    expect(list).toHaveBeenLastCalledWith({ type: "node", id: "node-1" });
  });

  it("does not start a second load for the same key while one runs", async () => {
    let done!: (v: Container[]) => void;
    list.mockReturnValue(new Promise((r) => (done = r)));
    const a = live.load("local:docker");
    const b = live.load("local:docker");
    done([web]);
    await Promise.all([a, b]);
    expect(list).toHaveBeenCalledTimes(1);
  });

  it("stores the ApiError on failure", async () => {
    const err = { code: "docker_daemon_down", message: "Docker is not running" };
    list.mockRejectedValue(err);
    await live.load("local:docker");
    expect(live.get("local:docker")).toEqual({ status: "error", error: err });
  });

  it("turns a rejection that is not an ApiError into one", async () => {
    list.mockRejectedValue(new Error("boom"));
    await live.load("local:docker");
    expect(live.get("local:docker")).toEqual({ status: "error", error: { code: "unknown", message: "boom" } });
  });

  it("forget drops one key only", async () => {
    list.mockResolvedValue([web]);
    await live.load("a");
    await live.load("b");
    live.forget("a");
    expect(live.get("a")).toEqual({ status: "idle" });
    expect(live.get("b").status).toBe("ok");
  });

  it("a stale load does not clobber a new load started after clear", async () => {
    let first!: (v: Container[]) => void;
    list.mockReturnValueOnce(new Promise((r) => (first = r)));
    const stale = live.load("a");
    live.clear();
    list.mockResolvedValueOnce([db]);
    await live.load("a");
    first([web]);
    await stale;
    expect(live.get("a")).toEqual({ status: "ok", containers: [db] });
  });

  it("clear resets everything to idle", async () => {
    detect.mockResolvedValue({ docker: false, wsl: false, k8s: false });
    await live.load("local");
    live.clear();
    expect(live.get("local")).toEqual({ status: "idle" });
  });

  it("ignores a result that arrives after clear", async () => {
    let done!: (v: { docker: boolean; wsl: boolean; k8s: boolean }) => void;
    detect.mockReturnValue(new Promise((r) => (done = r)));
    const p = live.load("local");
    live.clear();
    done({ docker: true, wsl: false, k8s: false });
    await p;
    expect(live.get("local")).toEqual({ status: "idle" });
  });
});

describe("hostRefFor", () => {
  it("maps the local keys and node ids", () => {
    expect(hostRefFor("local:docker")).toEqual({ type: "local" });
    expect(hostRefFor("local")).toEqual({ type: "local" });
    expect(hostRefFor("abc")).toEqual({ type: "node", id: "abc" });
  });
});

describe("containerLabel", () => {
  it("names running, stopped and open containers", () => {
    expect(containerLabel(web, { open: false })).toBe("web, container");
    expect(containerLabel(db, { open: false })).toBe("db, container, stopped");
    expect(containerLabel(web, { open: true })).toBe("web, container, open");
  });
});

describe("live WSL", () => {
  it("detects WSL next to Docker", async () => {
    detect.mockResolvedValue({ docker: false, wsl: true, k8s: false });
    await live.load("local");
    expect(live.get("local")).toEqual({ status: "ok", docker: false, wsl: true, k8s: false });
  });

  it("lists distributions under local:wsl", async () => {
    wslList.mockReset();
    wslList.mockResolvedValue([ubuntu, legacy]);
    await live.load("local:wsl");
    expect(wslList).toHaveBeenCalledTimes(1);
    expect(live.get("local:wsl")).toEqual({ status: "ok", distros: [ubuntu, legacy] });
  });
});

describe("distroLabel", () => {
  it("names state, default, WSL 1 and open", () => {
    expect(distroLabel(ubuntu, { open: false })).toBe("Ubuntu, WSL distribution, Running, default");
    expect(distroLabel(legacy, { open: true })).toBe("Legacy, WSL distribution, Stopped, WSL 1, open");
  });
});

describe("live Kubernetes", () => {
  const EKS = "arn:aws:eks:eu-west-1:123456789012:cluster/prod";
  const kind: K8sContextInfo = { name: "kind-helix", namespace: null, current: true };

  it("detects kubectl next to Docker and WSL", async () => {
    detect.mockResolvedValue({ docker: false, wsl: false, k8s: true });
    await live.load("local");
    expect(live.get("local")).toEqual({ status: "ok", docker: false, wsl: false, k8s: true });
  });

  it("lists the contexts on this computer", async () => {
    k8sContexts.mockResolvedValue([kind]);
    await live.load("local:k8s");
    expect(k8sContexts).toHaveBeenCalledWith(null, false);
    expect(live.get("local:k8s")).toEqual({ status: "ok", contexts: [kind] });
  });

  it("loads namespaces and pods of an EKS context by its key", async () => {
    k8sNamespaces.mockResolvedValue({ listed: ["default"], context_namespace: "default" });
    await live.load(k8sNsKey("local", EKS));
    expect(k8sNamespaces).toHaveBeenCalledWith({ type: "local", context: EKS });
    expect(live.get(k8sNsKey("local", EKS))).toEqual({
      status: "ok",
      namespaces: { listed: ["default"], context_namespace: "default" },
    });
    k8sPods.mockResolvedValue([]);
    await live.load(k8sPodsKey("local", EKS, "shop"));
    expect(k8sPods).toHaveBeenCalledWith({ type: "local", context: EKS }, "shop");
    expect(live.get(k8sPodsKey("local", EKS, "shop"))).toEqual({ status: "ok", pods: [] });
    expect(list).not.toHaveBeenCalled();
  });

  it("loads through a saved entry by its id", async () => {
    k8sPods.mockResolvedValue([]);
    await live.load(k8sPodsKey("entry-1", null, "web"));
    expect(k8sPods).toHaveBeenCalledWith({ type: "node", id: "entry-1" }, "web");
  });

  it("forgets the Kubernetes lists of one scope only", async () => {
    k8sNamespaces.mockResolvedValue({ listed: [], context_namespace: "default" });
    k8sPods.mockResolvedValue([]);
    await live.load(k8sNsKey("entry-1", null));
    await live.load(k8sPodsKey("entry-1", "a", "web"));
    await live.load(k8sNsKey("entry-2", null));
    await live.load(k8sNsKey("local", "a"));
    live.forgetK8s("entry-1");
    expect(live.get(k8sNsKey("entry-1", null)).status).toBe("idle");
    expect(live.get(k8sPodsKey("entry-1", "a", "web")).status).toBe("idle");
    expect(live.get(k8sNsKey("entry-2", null)).status).toBe("ok");
    expect(live.get(k8sNsKey("local", "a")).status).toBe("ok");
    live.forgetK8s("local");
    expect(live.get(k8sNsKey("local", "a")).status).toBe("idle");
  });

  it("stores a kubectl error", async () => {
    const err = { code: "k8s_unreachable", message: "Can't reach the cluster for 'kind-helix'" };
    k8sNamespaces.mockRejectedValue(err);
    await live.load(k8sNsKey("local", "kind-helix"));
    expect(live.get(k8sNsKey("local", "kind-helix"))).toEqual({ status: "error", error: err });
  });
});
