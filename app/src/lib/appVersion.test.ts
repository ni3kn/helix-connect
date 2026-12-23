import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/app", () => ({ getVersion: vi.fn() }));

import { getVersion } from "@tauri-apps/api/app";
import { versionLabel } from "./appVersion";

const version = vi.mocked(getVersion);

describe("versionLabel", () => {
  beforeEach(() => {
    version.mockReset();
  });

  it("names the app and its version", async () => {
    version.mockResolvedValueOnce("0.1.0");
    expect(await versionLabel()).toBe("Helix 0.1.0");
  });

  it("is null when the version cannot be read", async () => {
    version.mockRejectedValueOnce("Command plugin:app|version not allowed by ACL");
    expect(await versionLabel()).toBeNull();
  });
});
