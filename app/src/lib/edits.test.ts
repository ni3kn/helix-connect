import { describe, expect, it } from "vitest";
import { baseName, changedOnServer, closeTabText, dragKey, quitText, SaveGate, stampOf, switchText, uploadAskTitle } from "./edits";
import type { FsEntry } from "./types";

function file(size: number | null, modified: number | null): FsEntry {
  return {
    name: "a.txt",
    kind: "file",
    link_target: null,
    resolved: null,
    size,
    modified,
    mode: null,
    owner: null,
    group: null,
    hidden: false,
  };
}

describe("changedOnServer", () => {
  it("compares size and modification time", () => {
    const known = stampOf(file(5, 100));
    expect(changedOnServer(known, file(5, 100))).toBe(false);
    expect(changedOnServer(known, file(6, 100))).toBe(true);
    expect(changedOnServer(known, file(5, 101))).toBe(true);
    expect(changedOnServer({ size: null, modified: null }, file(null, null))).toBe(false);
  });
});

describe("SaveGate", () => {
  it("uploads once more after saves made during an upload", () => {
    const g = new SaveGate();
    expect(g.saved(false)).toBe(true);
    expect(g.saved(false)).toBe(false);
    expect(g.saved(false)).toBe(false);
    expect(g.finished(false)).toBe(true);
    expect(g.finished(false)).toBe(false);
    expect(g.saved(false)).toBe(true);
  });

  it("holds a save made while locked until unlock", () => {
    const g = new SaveGate();
    expect(g.saved(true)).toBe(false);
    expect(g.unlocked()).toBe(true);
    expect(g.unlocked()).toBe(false);
    expect(g.finished(false)).toBe(false);
  });

  it("an unlock during an upload uploads after it", () => {
    const g = new SaveGate();
    expect(g.saved(false)).toBe(true);
    expect(g.saved(true)).toBe(false);
    expect(g.unlocked()).toBe(false);
    expect(g.finished(false)).toBe(true);
  });

  it("a pending save waits again when the upload ends while locked", () => {
    const g = new SaveGate();
    expect(g.saved(false)).toBe(true);
    expect(g.saved(false)).toBe(false);
    expect(g.finished(true)).toBe(false);
    expect(g.unlocked()).toBe(true);
  });
});

describe("dragKey", () => {
  it("ignores the order of the selection and includes the session", () => {
    expect(dragKey(1, ["/a", "/b"])).toBe(dragKey(1, ["/b", "/a"]));
    expect(dragKey(1, ["/a"])).not.toBe(dragKey(2, ["/a"]));
    expect(dragKey(1, ["/a"])).not.toBe(dragKey(1, ["/a", "/b"]));
  });
});

describe("closeTabText", () => {
  it("names transfers, edited files, or both", () => {
    expect(closeTabText(0, 0)).toBeNull();
    expect(closeTabText(1, 0)).toEqual({
      message: "1 transfer is still running. Closing the tab cancels it.",
      confirm: "Cancel transfers",
    });
    expect(closeTabText(0, 2)).toEqual({
      message: "2 files are open in an editor. Changes you save after closing are not uploaded.",
      confirm: "Close tab",
    });
    expect(closeTabText(3, 1)).toEqual({
      message:
        "3 transfers are still running. Closing the tab cancels them. 1 file is open in an editor. Changes you save after closing are not uploaded.",
      confirm: "Cancel transfers",
    });
  });
});

describe("quitText", () => {
  it("names transfers, edited files, or both", () => {
    expect(quitText(0, 0)).toBeNull();
    expect(quitText(1, 0)).toEqual({
      message: "1 transfer is running. Quitting cancels it.",
      confirm: "Quit",
    });
    expect(quitText(0, 2)).toEqual({
      message: "2 files are open in an editor; changes you save after quitting are not uploaded.",
      confirm: "Quit",
    });
    expect(quitText(2, 1)).toEqual({
      message:
        "2 transfers are running. Quitting cancels them. 1 file is open in an editor; changes you save after quitting are not uploaded.",
      confirm: "Quit",
    });
  });

  it("counts a running vault sync", () => {
    expect(quitText(0, 0, 0, 0, false)).toBeNull();
    expect(quitText(0, 0, 0, 0, true)).toEqual({
      message: "Vault sync in progress. Quitting stops it; it runs again after the next unlock.",
      confirm: "Quit",
    });
    expect(quitText(1, 0, 0, 0, true)?.message).toBe(
      "1 transfer is running. Quitting cancels it. Vault sync in progress. Quitting stops it; it runs again after the next unlock.",
    );
  });
});

describe("quitText with port forwards", () => {
  it("counts running forwards, alone or with the rest", () => {
    expect(quitText(0, 0, 0)).toBeNull();
    expect(quitText(0, 0, 1)).toEqual({ message: "1 port forward is running and will stop.", confirm: "Quit" });
    expect(quitText(0, 0, 2)).toEqual({ message: "2 port forwards are running and will stop.", confirm: "Quit" });
    expect(quitText(1, 0, 2)).toEqual({
      message: "1 transfer is running. Quitting cancels it. 2 port forwards are running and will stop.",
      confirm: "Quit",
    });
  });
});

describe("quitText with script runs", () => {
  it("counts running script runs, alone or with forwards", () => {
    expect(quitText(0, 0, 0, 0)).toBeNull();
    expect(quitText(0, 0, 0, 1)).toEqual({
      message: "1 script run is still running and will be cancelled.",
      confirm: "Quit",
    });
    expect(quitText(0, 0, 0, 3)).toEqual({
      message: "3 script runs are still running and will be cancelled.",
      confirm: "Quit",
    });
    expect(quitText(0, 0, 1, 2)).toEqual({
      message: "1 port forward is running and will stop. 2 script runs are still running and will be cancelled.",
      confirm: "Quit",
    });
  });
});

describe("unsent saves", () => {
  const lost = (names: string) => `Changes to ${names} are not uploaded yet and will be lost.`;

  it("are named when closing the tab", () => {
    expect(closeTabText(0, 1, ["a.txt"])?.message).toBe(
      `1 file is open in an editor. Changes you save after closing are not uploaded. ${lost("a.txt")}`,
    );
  });

  it("are named when quitting", () => {
    expect(quitText(0, 2, 0, 0, false, ["a.txt", "b.txt"])?.message).toBe(
      `2 files are open in an editor; changes you save after quitting are not uploaded. ${lost("a.txt and b.txt")}`,
    );
    // Asked for on their own, too.
    expect(quitText(0, 0, 0, 0, false, ["a.txt"])?.message).toBe(lost("a.txt"));
    expect(closeTabText(0, 0, ["a.txt"])?.message).toBe(lost("a.txt"));
  });

  it("are named by their full path when two tabs have the same name", () => {
    const paths = ["/etc/a.conf", "/srv/a.conf", "/x/b.conf"];
    expect(quitText(0, 0, 0, 0, false, paths)?.message).toBe(lost("/etc/a.conf, /srv/a.conf and b.conf"));
  });

  it("are named when switching vaults, at most three", () => {
    expect(switchText(0, 0, 0, 0, 0, false, ["a", "b", "c"])?.message).toBe(lost("a, b and c"));
    expect(switchText(0, 0, 0, 0, 0, false, ["a", "b", "c", "d", "e"])?.message).toBe(lost("a, b, c and 2 more"));
  });
});

describe("baseName", () => {
  it("is the last segment", () => {
    expect(baseName("/etc/nginx/nginx.conf")).toBe("nginx.conf");
    expect(baseName("/a")).toBe("a");
  });
});

describe("switchText", () => {
  it("asks nothing when nothing is open", () => {
    expect(switchText(0, 0, 0, 0, 0, false)).toBeNull();
  });

  it("names everything that stops", () => {
    expect(switchText(2, 1, 1, 1, 1, true)).toEqual({
      message:
        "2 open tabs will close. 1 transfer is running and will be cancelled. 1 file is open in an editor; changes you save after switching are not uploaded. 1 port forward is running and will stop. 1 script run is still running and will be cancelled. Vault sync in progress. Switching stops it; it runs again the next time you unlock this vault.",
      confirm: "Switch vault",
    });
  });

  it("uses plurals", () => {
    expect(switchText(1, 2, 2, 2, 2, false)?.message).toBe(
      "1 open tab will close. 2 transfers are running and will be cancelled. 2 files are open in an editor; changes you save after switching are not uploaded. 2 port forwards are running and will stop. 2 script runs are still running and will be cancelled.",
    );
  });
});

describe("uploadAskTitle", () => {
  it("names the file and the host", () => {
    expect(uploadAskTitle("report.txt", "web1")).toBe("report.txt on web1 changed on the server");
    expect(uploadAskTitle("report.txt", "")).toBe("report.txt changed on the server");
  });
});
