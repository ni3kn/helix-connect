import { describe, expect, it } from "vitest";
import {
  DROPPED_LINE,
  appendCapped,
  checklist,
  chosenTargets,
  compatible,
  decodeBase64,
  dialectBadge,
  dialectName,
  durationText,
  emptyOutput,
  filterChecklist,
  findRow,
  firstMissing,
  groupState,
  initialValues,
  isRunnable,
  needsRunAgain,
  nextStatus,
  outputBytes,
  outputText,
  preselect,
  render,
  searchSnippets,
  statusDuration,
  statusText,
  summary,
  toggleGroup,
  trimTrailingNewlines,
  variables,
  variablesLine,
  type CheckRow,
  type Platform,
  type TargetKind,
  type TargetStatus,
} from "./snippets";
import { k8sPodsKey } from "./tree";
import type { Node, ScriptDialect } from "./types";

// Tests run in Node; the app has no Node types, so fs comes in untyped.
const fs = await import(/* @vite-ignore */ ["node", "fs"].join(":"));

// The fixture helix_scripts tests against too.
interface Fixture {
  templates: {
    name: string;
    body: string;
    variables: { name: string; default: string | null }[];
    renders: { values: Record<string, string>; result?: string; error?: string }[];
  }[];
  compatible: { target: TargetKind; dialect: ScriptDialect; platform: Platform; reason: string | null }[];
}
const fixture: Fixture = JSON.parse(
  fs.readFileSync(new URL("../../../crates/helix-scripts/tests/snippet-templates.json", import.meta.url), "utf8"),
);

describe("templates (shared fixture)", () => {
  it("has the cases", () => {
    expect(fixture.templates.length).toBeGreaterThanOrEqual(12);
    expect(fixture.compatible.length).toBeGreaterThanOrEqual(15);
  });

  for (const t of fixture.templates) {
    it(`variables: ${t.name}`, () => {
      expect(variables(t.body)).toEqual(t.variables);
    });
    it(`render: ${t.name}`, () => {
      for (const r of t.renders) {
        const out = render(t.body, r.values);
        if (r.error !== undefined) expect(out).toEqual({ ok: false, missing: r.error });
        else expect(out).toEqual({ ok: true, text: r.result });
      }
    });
  }

  for (const c of fixture.compatible) {
    it(`compatible: ${c.dialect} on ${c.target} (${c.platform})`, () => {
      expect(compatible(c.target, c.dialect, c.platform)).toBe(c.reason);
    });
  }
});

describe("render", () => {
  it("does not take values from the object prototype", () => {
    expect(render("{{constructor}}", {})).toEqual({ ok: false, missing: "constructor" });
  });
});

describe("variables dialog helpers", () => {
  const vars = variables("scp {{file}} {{host}}:{{dir:/tmp}} {{flags:}}");

  it("fills in the last values, else the defaults", () => {
    expect(initialValues(vars, undefined)).toEqual({ file: "", host: "", dir: "/tmp", flags: "" });
    expect(initialValues(vars, { host: "nas", dir: "" })).toEqual({ file: "", host: "nas", dir: "", flags: "" });
  });

  it("finds the first variable without a value and without a default", () => {
    expect(firstMissing(vars, { file: "", host: "", dir: "", flags: "" })).toBe("file");
    expect(firstMissing(vars, { file: "a", host: "", dir: "", flags: "" })).toBe("host");
    expect(firstMissing(vars, { file: "a", host: "b", dir: "", flags: "" })).toBeNull();
  });

  it("lists the variables under the body", () => {
    expect(variablesLine(variables("ssh -p {{port:22}} {{host}} {{x:}}"))).toBe("Variables: port (default 22), host, x (empty default)");
    expect(variablesLine([])).toBeNull();
  });
});

describe("trimTrailingNewlines", () => {
  it("drops only the line breaks at the end", () => {
    expect(trimTrailingNewlines("echo a\necho b\n\n")).toBe("echo a\necho b");
    expect(trimTrailingNewlines("dir\r\n")).toBe("dir");
    expect(trimTrailingNewlines("\nx  ")).toBe("\nx  ");
    expect(trimTrailingNewlines("\n\n")).toBe("");
  });
});

describe("dialects", () => {
  it("has a badge and a name per dialect", () => {
    expect(["sh", "pwsh", "cmd"].map((d) => dialectBadge(d as ScriptDialect))).toEqual(["sh", "ps", "cmd"]);
    expect(dialectName("sh")).toBe("Shell script");
    expect(dialectName("pwsh")).toBe("PowerShell script");
    expect(dialectName("cmd")).toBe("Command Prompt script");
  });

  it("searches names and bodies", () => {
    const list = [
      { name: "Disk usage", body: "df -h" },
      { name: "Uptime", body: "uptime" },
    ];
    expect(searchSnippets(list, "DF").map((s) => s.name)).toEqual(["Disk usage"]);
    expect(searchSnippets(list, "up").map((s) => s.name)).toEqual(["Uptime"]);
    expect(searchSnippets(list, " ")).toHaveLength(2);
  });
});

describe("status", () => {
  const err = { code: "auth_failed", message: "Sign-in failed" };

  it("follows the events", () => {
    let s: TargetStatus = { state: "queued" };
    s = nextStatus(s, { type: "running" }, 1000);
    expect(s).toEqual({ state: "running", since: 1000 });
    expect(nextStatus(s, { type: "output", data: "aGkK" }, 2000)).toBe(s);
    expect(nextStatus(s, { type: "exited", code: 3, durationMs: 1500 }, 2500)).toEqual({ state: "exited", code: 3, durationMs: 1500 });
    expect(nextStatus(s, { type: "cancelled", durationMs: null }, 0)).toEqual({ state: "cancelled", durationMs: null });
    expect(nextStatus(s, { type: "queued" }, 0)).toEqual({ state: "queued" });
  });

  it("says it in words", () => {
    expect(statusText({ state: "queued" })).toBe("Queued");
    expect(statusText({ state: "running", since: 0 })).toBe("Running…");
    expect(statusText({ state: "exited", code: 0, durationMs: 1 })).toBe("Exit 0");
    expect(statusText({ state: "exited", code: 3, durationMs: 1 })).toBe("Exit 3");
    expect(statusText({ state: "exited", code: null, durationMs: 1 })).toBe("Killed");
    expect(statusText({ state: "failed", error: err, durationMs: 0 })).toBe("Failed: Sign-in failed");
    expect(statusText({ state: "cancelled", durationMs: null })).toBe("Cancelled");
  });

  it("summarises the run", () => {
    const list: TargetStatus[] = [
      { state: "exited", code: 0, durationMs: 1 },
      { state: "exited", code: 0, durationMs: 1 },
      { state: "exited", code: 0, durationMs: 1 },
      { state: "exited", code: 3, durationMs: 1 },
      { state: "running", since: 0 },
    ];
    expect(summary(list)).toBe("3 succeeded, 1 failed, 1 running");
    expect(
      summary([
        { state: "failed", error: err, durationMs: 0 },
        { state: "exited", code: null, durationMs: 1 },
        { state: "cancelled", durationMs: null },
        { state: "queued" },
      ]),
    ).toBe("2 failed, 1 cancelled, 1 queued");
    expect(summary([])).toBe("");
  });

  it("knows what Run again Failed runs", () => {
    expect(needsRunAgain({ state: "exited", code: 0, durationMs: 1 })).toBe(false);
    expect(needsRunAgain({ state: "exited", code: 1, durationMs: 1 })).toBe(true);
    expect(needsRunAgain({ state: "exited", code: null, durationMs: 1 })).toBe(true);
    expect(needsRunAgain({ state: "failed", error: err, durationMs: 1 })).toBe(true);
    expect(needsRunAgain({ state: "cancelled", durationMs: null })).toBe(true);
    expect(needsRunAgain({ state: "running", since: 0 })).toBe(false);
    expect(needsRunAgain({ state: "queued" })).toBe(false);
  });

  it("shows durations", () => {
    expect(durationText(400)).toBe("0.4 s");
    expect(durationText(12_300)).toBe("12 s");
    expect(durationText(125_000)).toBe("2 min 5 s");
    expect(durationText(3_780_000)).toBe("1 h 3 min");
    expect(statusDuration({ state: "running", since: 1000 }, 3500)).toBe("2.5 s");
    expect(statusDuration({ state: "queued" }, 0)).toBe("");
    expect(statusDuration({ state: "cancelled", durationMs: null }, 0)).toBe("");
  });
});

describe("output", () => {
  const bytes = (s: string) => new TextEncoder().encode(s);

  it("keeps everything under the cap", () => {
    const out = appendCapped(appendCapped(emptyOutput(), bytes("ab"), 8), bytes("cd"), 8);
    expect(new TextDecoder().decode(outputBytes(out))).toBe("abcd");
    expect(out.dropped).toBe(false);
  });

  it("drops the start above the cap, whole chunks and part of one", () => {
    let out = emptyOutput();
    for (const s of ["aaaa", "bbbb", "cccc"]) out = appendCapped(out, bytes(s), 6);
    expect(new TextDecoder().decode(outputBytes(out))).toBe("bbcccc");
    expect(out.size).toBe(6);
    expect(out.dropped).toBe(true);
    expect(outputText(out)).toBe(`${DROPPED_LINE}\nbbcccc`);
  });

  it("never starts in the middle of a character", () => {
    const out = appendCapped(emptyOutput(), bytes("é✓x"), 3);
    expect(new TextDecoder().decode(outputBytes(out))).toBe("x");
    expect(out.size).toBe(1);
  });

  it("is 1 MB by default", () => {
    const out = appendCapped(emptyOutput(), new Uint8Array(1024 * 1024 + 10).fill(65));
    expect(out.size).toBe(1024 * 1024);
    expect(out.dropped).toBe(true);
  });

  it("copies as plain text", () => {
    const out = appendCapped(emptyOutput(), bytes("\x1b[31mred\x1b[0m\r\nok \x1b]0;title\x07done\n"));
    expect(outputText(out)).toBe("red\nok done\n");
  });

  it("decodes base64 output", () => {
    expect(new TextDecoder().decode(decodeBase64("aGkK"))).toBe("hi\n");
    expect(new TextDecoder().decode(decodeBase64(btoa(String.fromCharCode(0xc3, 0xa9))))).toBe("é");
  });
});

// ---- The checklist ----

function node(id: string, parent: string | null, kind: Node["kind"], name = id): Node {
  return { id, parent, name, tags: [], kind };
}

const nodes: Node[] = [
  node("g", null, { type: "group" }, "Servers"),
  node("nas", "g", { type: "ssh", host: "nas", port: 22, user: "root", auth: { method: "agent" } }),
  node("pi", "g", { type: "ssh", host: "pi", port: 22, user: "pi", auth: { method: "agent" } }),
  node("dock", "nas", { type: "docker_host", sudo: true }, "Docker"),
  node("ps", "g", { type: "local_shell", dialect: "windows_powershell" }, "PowerShell"),
  node("ubu", null, { type: "wsl", distro: "Ubuntu" }, "Ubuntu"),
  node("desk", "g", { type: "rdp", host: "w", port: 3389, user: "u", password: null, domain: null, width: null, height: null }, "Desk"),
  node("k", null, { type: "k8s_context", context: "prod", namespace: "web", sudo: false }, "Prod"),
  node("empty", null, { type: "group" }, "Empty"),
];
const podsKey = k8sPodsKey("k", "prod", "web");
const localPods = k8sPodsKey("local", "kind", "default");
const lists = {
  "local:docker": { containers: [{ name: "redis", image: "redis", state: "running" as const, status: "Up" }] },
  dock: {
    containers: [
      { name: "web", image: "nginx", state: "running" as const, status: "Up" },
      { name: "old", image: "nginx", state: "stopped" as const, status: "Exited" },
    ],
  },
  [podsKey]: {
    pods: [
      { name: "api-7f9", status: "Running", ready: [2, 2] as [number, number], containers: [{ name: "app", running: true }, { name: "side", running: true }] },
      { name: "job-1", status: "Completed", ready: [0, 1] as [number, number], containers: [{ name: "job", running: false }] },
    ],
  },
  [localPods]: { pods: [{ name: "dns", status: "Running", ready: [1, 1] as [number, number], containers: [{ name: "coredns", running: true }] }] },
};

function shape(rows: CheckRow[], depth = 0): string[] {
  return rows.flatMap((r) => [
    `${"  ".repeat(depth)}${r.kind === "target" ? "[ ]" : r.kind === "group" ? "[~]" : "   "} ${r.text}${r.reason ? ` — ${r.reason}` : ""}`,
    ...shape(r.children, depth + 1),
  ]);
}

describe("checklist", () => {
  it("shows targets in the tree, live rows that are loaded, and parents only above targets", () => {
    expect(shape(checklist(nodes, lists, "sh", "windows"))).toEqual([
      "    This computer",
      "      Docker",
      "    [ ] redis",
      "      Kubernetes",
      "        kind",
      "          default",
      "        [ ] dns (container: coredns)",
      "[~] Servers",
      "  [ ] nas",
      "        Docker",
      "      [ ] web",
      "      [ ] old — Not running",
      "  [ ] pi",
      "  [ ] PowerShell — sh doesn't run on Windows itself; use a WSL entry",
      "    Prod",
      "  [ ] api-7f9 (container: app)",
      "  [ ] job-1 (container: job) — Not running",
      "[ ] Ubuntu",
    ]);
  });

  it("greys out targets that can't run the dialect, with the reason", () => {
    const rows = checklist(nodes, lists, "pwsh", "windows");
    expect(findRow(rows, "ubu")?.reason).toBe("PowerShell runs only on this PC and SSH hosts");
    expect(findRow(rows, "live:dock:web")?.reason).toBe("PowerShell runs only on this PC and SSH hosts");
    expect(findRow(rows, "ps")?.reason).toBeNull();
    expect(findRow(checklist(nodes, lists, "cmd", "windows"), "nas")?.reason).toBe("cmd runs only on this PC");
  });

  it("makes run targets with labels for the runner tab", () => {
    const rows = checklist(nodes, lists, "sh", "windows");
    expect(findRow(rows, "live:dock:web")).toMatchObject({
      label: "web @ nas",
      target: { type: "container", host: { type: "node", id: "dock" }, name: "web", sudo: false },
    });
    expect(findRow(rows, "live:local:docker:redis")?.target).toEqual({
      type: "container",
      host: { type: "local" },
      name: "redis",
      sudo: false,
    });
    expect(findRow(rows, `live:${podsKey}:api-7f9`)).toMatchObject({
      label: "api-7f9 (container: app)",
      target: { type: "pod", scope: { type: "node", id: "k" }, namespace: "web", pod: "api-7f9", container: "app" },
    });
    expect(findRow(rows, `live:${localPods}:dns`)?.target).toEqual({
      type: "pod",
      scope: { type: "local", context: "kind" },
      namespace: "default",
      pod: "dns",
      container: "coredns",
    });
    expect(findRow(rows, "nas")?.target).toEqual({ type: "node", id: "nas" });
  });

  it("checks a group tri-state over its saved entries that fit", () => {
    const rows = checklist(nodes, lists, "sh", "windows");
    const servers = findRow(rows, "g")!;
    expect(groupState(servers, new Set())).toBe("unchecked");
    expect(groupState(servers, new Set(["nas"]))).toBe("mixed");
    const all = toggleGroup(servers, new Set(["nas"]));
    // PowerShell does not fit sh, and the live container is not part of the group's choice.
    expect([...all].sort()).toEqual(["nas", "pi"]);
    expect(groupState(servers, all)).toBe("checked");
    expect(toggleGroup(servers, all).size).toBe(0);
  });

  it("takes only chosen targets that fit, in checklist order", () => {
    const rows = checklist(nodes, lists, "sh", "windows");
    const chosen = chosenTargets(rows, new Set(["ubu", "ps", "live:dock:old", "pi", "nas", "live:dock:web", "gone"]));
    expect(chosen.map((c) => c.label)).toEqual(["nas", "web @ nas", "pi", "Ubuntu"]);
  });

  it("preselects the row from a sidebar menu, or a group's entries", () => {
    const rows = checklist(nodes, lists, null, "windows");
    expect([...preselect(rows, "pi")]).toEqual(["pi"]);
    expect([...preselect(rows, "live:dock:web")]).toEqual(["live:dock:web"]);
    expect([...preselect(rows, "g")].sort()).toEqual(["nas", "pi", "ps"]);
    expect(preselect(rows, "desk").size).toBe(0);
  });

  it("filters by name and keeps the parents", () => {
    const rows = checklist(nodes, lists, "sh", "windows");
    expect(shape(filterChecklist(rows, "WEB"))).toEqual(["[~] Servers", "  [ ] nas", "        Docker", "      [ ] web"]);
    expect(shape(filterChecklist(rows, "servers"))[0]).toBe("[~] Servers");
    expect(filterChecklist(rows, "nothing")).toEqual([]);
  });

  it("says which entries have Run snippet…", () => {
    expect(nodes.filter(isRunnable).map((n) => n.id)).toEqual(["g", "nas", "pi", "ps", "ubu", "empty"]);
  });
});
