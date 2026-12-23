import { Channel } from "@tauri-apps/api/core";
import { api, type UpdateInfo, type UpdateProgress } from "./api";
import { errorMessage } from "./errors";

const AUTO_CHECK_KEY = "helix-update-auto-check";

function readAutoCheck(): boolean {
  try {
    const raw = localStorage.getItem(AUTO_CHECK_KEY);
    return raw === null ? true : raw !== "false";
  } catch {
    return true;
  }
}

function writeAutoCheck(on: boolean) {
  try {
    localStorage.setItem(AUTO_CHECK_KEY, on ? "true" : "false");
  } catch {
    // Ignore storage errors (private mode / quota).
  }
}

export function formatBytes(n: number): string {
  if (!Number.isFinite(n) || n < 0) return "0 B";
  if (n < 1024) return `${Math.round(n)} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${(n / (1024 * 1024)).toFixed(1)} MB`;
}

export function progressPercent(p: UpdateProgress | null): number | null {
  if (!p) return null;
  if (p.finished) return 100;
  if (!p.total || p.total <= 0) return null;
  return Math.min(100, Math.max(0, Math.round((p.downloaded / p.total) * 100)));
}

class UpdaterStore {
  autoCheck = $state(readAutoCheck());
  available = $state<UpdateInfo | null>(null);
  checking = $state(false);
  installing = $state(false);
  progress = $state<UpdateProgress | null>(null);
  error = $state<string | null>(null);
  upToDate = $state(false);
  dialogOpen = $state(false);
  private started = false;

  setAutoCheck(on: boolean) {
    this.autoCheck = on;
    writeAutoCheck(on);
  }

  openDialog() {
    if (!this.available) return;
    this.error = null;
    this.dialogOpen = true;
  }

  closeDialog() {
    if (this.installing) return;
    this.dialogOpen = false;
  }

  /** Silent background check once on startup when enabled. */
  checkOnStartup() {
    if (this.started || !this.autoCheck) return;
    this.started = true;
    void this.check({ silent: true });
  }

  async check(opts: { silent?: boolean } = {}): Promise<UpdateInfo | null> {
    if (this.checking || this.installing) return this.available;
    const silent = opts.silent ?? false;
    this.checking = true;
    if (!silent) {
      this.error = null;
      this.upToDate = false;
    }
    try {
      const info = await api.updateCheck();
      this.available = info;
      if (info) {
        this.upToDate = false;
        if (!silent) this.dialogOpen = true;
      } else if (!silent) {
        this.upToDate = true;
      }
      return info;
    } catch (e) {
      if (!silent) this.error = errorMessage(e);
      return null;
    } finally {
      this.checking = false;
    }
  }

  async install() {
    if (this.installing || !this.available) return;
    this.installing = true;
    this.error = null;
    this.progress = { downloaded: 0, total: null, finished: false };
    const channel = new Channel<UpdateProgress>();
    channel.onmessage = (msg) => {
      this.progress = msg;
    };
    try {
      await api.updateInstall(channel);
    } catch (e) {
      this.error = errorMessage(e);
      this.installing = false;
    }
  }

  async openReleases() {
    this.error = null;
    try {
      await api.updateOpenReleases();
    } catch (e) {
      this.error = errorMessage(e);
    }
  }
}

export const updater = new UpdaterStore();
