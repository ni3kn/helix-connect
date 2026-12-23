import { describe, expect, it } from "vitest";
import { createAnnouncer, transferAnnouncement, type JobState } from "./transferAnnouncement";

const job = (extra: Partial<JobState> = {}): JobState => ({
  label: "a.txt",
  status: "running",
  failed: 0,
  error: null,
  ...extra,
});

describe("transferAnnouncement", () => {
  it("announces a new job as started", () => {
    expect(transferAnnouncement(undefined, job({ status: "queued" }))).toBe("a.txt started");
    expect(transferAnnouncement(undefined, job())).toBe("a.txt started");
  });
  it("stays quiet for queued to running and for progress", () => {
    expect(transferAnnouncement(job({ status: "queued" }), job())).toBeNull();
    expect(transferAnnouncement(job(), job())).toBeNull();
  });
  it("announces finished, cancelled and failed", () => {
    expect(transferAnnouncement(job(), job({ status: "done" }))).toBe("a.txt finished");
    expect(transferAnnouncement(job(), job({ status: "cancelled" }))).toBe("a.txt cancelled");
    expect(transferAnnouncement(job(), job({ status: "failed", error: "disk full" }))).toBe("a.txt failed: disk full");
    expect(transferAnnouncement(job(), job({ status: "failed", failed: 2 }))).toBe("a.txt failed: 2 items failed");
    expect(transferAnnouncement(job(), job({ status: "failed", failed: 1 }))).toBe("a.txt failed: 1 item failed");
  });
  it("announces a job first seen already finished", () => {
    expect(transferAnnouncement(undefined, job({ status: "done" }))).toBe("a.txt finished");
  });
});

describe("createAnnouncer", () => {
  function setup() {
    const shown: string[] = [];
    const queue: (() => void)[] = [];
    const announce = createAnnouncer(
      (t) => shown.push(t),
      (fn) => queue.push(fn),
    );
    const flush = () => queue.splice(0).forEach((fn) => fn());
    return { shown, announce, flush };
  }

  it("clears the region, then sets the text on the next turn", () => {
    const { shown, announce, flush } = setup();
    announce("a.txt finished");
    expect(shown).toEqual([""]);
    flush();
    expect(shown).toEqual(["", "a.txt finished"]);
  });

  it("joins transitions that come before the text is set", () => {
    const { shown, announce, flush } = setup();
    announce("a.txt finished");
    announce("b.txt started");
    flush();
    expect(shown).toEqual(["", "a.txt finished. b.txt started"]);
  });

  it("announces the same text again", () => {
    const { shown, announce, flush } = setup();
    announce("a.txt cancelled");
    flush();
    announce("a.txt cancelled");
    flush();
    expect(shown).toEqual(["", "a.txt cancelled", "", "a.txt cancelled"]);
  });
});
