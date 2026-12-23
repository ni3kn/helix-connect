import { describe, expect, it } from "vitest";
import { hostKeyPrompt, pendingHostKey } from "./errors";

const details = { host: "nas", port: 22, key: { algorithm: "ssh-ed25519", fingerprint: "SHA256:x", public_key: "AAAA" } };

describe("hostKeyPrompt", () => {
  it("maps the host key error codes", () => {
    expect(hostKeyPrompt({ code: "host_key_unknown", message: "m", details })?.kind).toBe("unknown");
    expect(hostKeyPrompt({ code: "host_key_changed", message: "m", details })?.kind).toBe("changed");
  });
  it("ignores other codes and malformed details", () => {
    expect(hostKeyPrompt({ code: "docker_not_found", message: "m", details })).toBeNull();
    expect(hostKeyPrompt({ code: "host_key_unknown", message: "m" })).toBeNull();
    expect(hostKeyPrompt({ code: "host_key_unknown", message: "m", details: { host: "x" } })).toBeNull();
  });
});

describe("pendingHostKey", () => {
  const err = () => ({ code: "host_key_unknown", message: "m", details });
  it("asks for a host key error, not for others", () => {
    const e = err();
    expect(pendingHostKey([{ key: "a", error: null }, { key: "b", error: e }], [])?.key).toBe("b");
    expect(pendingHostKey([{ key: "a", error: { code: "timeout", message: "m" } }], [])).toBeNull();
  });
  it("stays quiet for a dismissed error but asks again for a new one", () => {
    const first = err();
    expect(pendingHostKey([{ key: "a", error: first }], [first])).toBeNull();
    expect(pendingHostKey([{ key: "a", error: err() }], [first])?.key).toBe("a");
  });
});
