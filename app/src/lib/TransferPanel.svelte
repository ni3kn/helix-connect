<script lang="ts" module>
  import type { TransferMode } from "./types";

  export interface Job {
    key: string;
    label: string;
    mode: TransferMode;
    /** A drag-out download: not shown here and not counted as running. */
    hidden: boolean;
    status: "queued" | "running" | "done" | "failed" | "cancelled";
    files: number;
    bytes: number;
    done: number;
    file: string;
    /** ms timestamp of the Planned event, for the speed. */
    started: number;
    rate: number;
    copied: number;
    skipped: number;
    failed: number;
    failures: { path: string; message: string }[];
    renamed: { from: string; to: string }[];
    skippedItems: { path: string; reason: string }[];
    /** The job could not start at all. */
    error: string | null;
  }
</script>

<script lang="ts">
  import Icon from "./Icon.svelte";
  import { formatEta, formatRate, formatSize } from "./files";
  import { createAnnouncer, transferAnnouncement, type JobState } from "./transferAnnouncement";

  interface Props {
    jobs: Job[];
    open: boolean;
    onToggle: () => void;
    onCancel: (job: Job) => void;
    onClear: () => void;
  }
  let { jobs, open, onToggle, onCancel, onClear }: Props = $props();

  let expanded = $state<Record<string, boolean>>({});
  let busy = $derived(jobs.filter((j) => j.status === "queued" || j.status === "running").length);
  let finished = $derived(jobs.length - busy);

  // One quiet live message for transitions; percentages are never announced.
  let announcement = $state("");
  const announce = createAnnouncer((text) => (announcement = text));
  const seen = new Map<string, JobState>();
  $effect(() => {
    for (const job of jobs) {
      if (job.hidden) continue;
      const next: JobState = { label: job.label, status: job.status, failed: job.failed, error: job.error };
      const text = transferAnnouncement(seen.get(job.key), next);
      seen.set(job.key, next);
      if (text) announce(text);
    }
  });

  function percent(j: Job): number {
    if (j.status === "done") return 100;
    return j.bytes > 0 ? Math.min(100, Math.round((j.done / j.bytes) * 100)) : 0;
  }

  function summary(j: Job): string {
    switch (j.status) {
      case "queued":
        return "Waiting…";
      case "running": {
        const eta = j.rate > 0 ? ` · ${formatEta((j.bytes - j.done) / j.rate)}` : "";
        const rate = j.rate > 0 ? ` · ${formatRate(j.rate)}` : "";
        return `${percent(j)}% · ${formatSize(j.done)} of ${formatSize(j.bytes)}${rate}${eta}`;
      }
      case "done":
        return `${j.copied} copied${j.skipped ? `, ${j.skipped} skipped` : ""}`;
      case "failed":
        return j.error ?? `${j.copied} copied, ${j.failed} failed`;
      case "cancelled":
        return "Cancelled";
    }
  }

  function details(j: Job): number {
    return j.failures.length + j.renamed.length + j.skippedItems.length;
  }
</script>

<section class="transfers" aria-label="Transfers">
  <div class="sr-only" role="status">{announcement}</div>
  <header>
    <button class="toggle" class:shut={!open} aria-expanded={open} onclick={onToggle}>
      <Icon name="chevron" />
      Transfers
      {#if busy}<span class="count">{busy}</span>{/if}
    </button>
    <span class="grow"></span>
    {#if open && finished}<button class="small" onclick={onClear}>Clear finished</button>{/if}
  </header>
  {#if open}
    <ul>
      {#each jobs as job (job.key)}
        <li class={job.status}>
          <div class="line">
            <span class="label" title={job.label}>{job.mode === "move" ? "Move" : "Copy"} {job.label}</span>
            <span class="meta">{summary(job)}</span>
            {#if job.status === "queued" || job.status === "running"}
              <button class="icon" title="Cancel" aria-label={"Cancel " + job.label} onclick={() => onCancel(job)}>
                <Icon name="close" />
              </button>
            {/if}
          </div>
          {#if job.status === "running"}
            <div class="bar" role="progressbar" aria-label={job.label} aria-valuenow={percent(job)} aria-valuemin="0" aria-valuemax="100">
              <div style:width="{percent(job)}%"></div>
            </div>
            {#if job.file}<div class="file">{job.file}</div>{/if}
          {/if}
          {#if details(job)}
            <button class="link" onclick={() => (expanded[job.key] = !expanded[job.key])}>
              {expanded[job.key] ? "Hide details" : `Details (${details(job)})`}
            </button>
            {#if expanded[job.key]}
              <ul class="details">
                {#each job.failures as f, i (i)}<li class="bad">{f.path}: {f.message}</li>{/each}
                {#each job.renamed as r, i (i)}<li>{r.from} → {r.to} (name changed)</li>{/each}
                {#each job.skippedItems as s, i (i)}<li class="dim">{s.path}: skipped, {s.reason}</li>{/each}
              </ul>
            {/if}
          {/if}
        </li>
      {/each}
      {#if jobs.length === 0}<li class="dim">No transfers yet.</li>{/if}
    </ul>
  {/if}
</section>

<style>
  .transfers {
    border-top: 1px solid var(--border);
    background: var(--bg-chrome);
    max-height: 40%;
    display: flex;
    flex-direction: column;
    min-height: 0;
  }
  header {
    display: flex;
    align-items: center;
    padding: 4px 8px;
  }
  .toggle {
    display: flex;
    align-items: center;
    gap: 6px;
    border: none;
    background: none;
  }
  .toggle.shut :global(.ic) {
    transform: rotate(-90deg);
  }
  .count {
    padding: 0 6px;
    border-radius: 8px;
    background: var(--accent);
    color: var(--on-accent);
    font-size: 12px;
  }
  .grow {
    flex: 1;
  }
  ul {
    list-style: none;
    margin: 0;
    padding: 0 8px 8px;
    overflow-y: auto;
  }
  li {
    padding: 6px 4px;
    border-bottom: 1px solid var(--border);
  }
  .line {
    display: flex;
    align-items: center;
    gap: 10px;
  }
  .label {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .meta,
  .file,
  .dim {
    color: var(--text-dim);
    font-size: 12px;
  }
  li.failed .meta,
  .bad {
    color: var(--danger);
  }
  .bar {
    height: 4px;
    margin-top: 6px;
    border-radius: 2px;
    background: var(--bg-field);
    overflow: hidden;
  }
  .bar div {
    height: 100%;
    background: var(--accent);
  }
  button.icon {
    display: grid;
    place-items: center;
    width: 24px;
    height: 1.714rem;
    min-width: 24px;
    min-height: 24px;
    padding: 0;
    border: none;
    background: none;
    color: var(--text-dim);
  }
  .link {
    margin-top: 4px;
    padding: 0;
    border: none;
    background: none;
    color: var(--accent);
    font-size: 12px;
  }
  .details {
    padding: 4px 0 0 12px;
  }
  .details li {
    border: none;
    padding: 2px 0;
    font-size: 12px;
    overflow-wrap: anywhere;
  }
</style>
