export type NodeId = string;
export type SecretRef = string;

export type ShellDialect = "pwsh" | "windows_powershell" | "cmd" | "bash" | "sh";

export type AuthMethod =
  | { method: "password"; secret: SecretRef }
  | { method: "key"; secret: SecretRef }
  | { method: "agent" };

export interface SshConfig {
  host: string;
  port: number;
  user: string;
  auth: AuthMethod;
}

export interface RdpConfig {
  host: string;
  port: number;
  user: string;
  /** null: asked for when connecting. */
  password: SecretRef | null;
  domain: string | null;
  /** A fixed desktop size: both set. Both null: the size follows the tab. */
  width: number | null;
  height: number | null;
}

/** Local (-L): a port here goes through the SSH host. Remote (-R): a port on the SSH host
 *  comes back here. Dynamic (-D): a SOCKS5 proxy here. */
export type ForwardDirection = "local" | "remote" | "dynamic";

export interface ForwardConfig {
  direction: ForwardDirection;
  /** Where to listen: this computer (local, dynamic) or the SSH host (remote). */
  bind_address: string;
  bind_port: number;
  /** null for dynamic. */
  target_host: string | null;
  target_port: number | null;
}

export type NodeKind =
  | { type: "group" }
  | { type: "local_shell"; dialect: ShellDialect }
  | ({ type: "ssh" } & SshConfig)
  | ({ type: "rdp" } & RdpConfig)
  | { type: "wsl"; distro: string; user?: string | null; start_dir?: string | null }
  | { type: "docker_host"; sudo: boolean }
  | { type: "docker_container"; id: string }
  | { type: "k8s_context"; context: string | null; namespace: string | null; sudo: boolean }
  | ({ type: "port_forward" } & ForwardConfig);

export interface Node {
  id: NodeId;
  parent: NodeId | null;
  name: string;
  tags: string[];
  kind: NodeKind;
}

export interface VaultChoice {
  id: string;
  name: string;
}

export interface VaultStatus {
  exists: boolean;
  unlocked: boolean;
  /** The active vault's id. */
  active: string;
  vaults: VaultChoice[];
  /** No vault yet at all. */
  firstRun: boolean;
  /** The active vault's folder. */
  dir: string;
  /** Why the vault list cannot be used. */
  error: string | null;
}

export interface AutoLockStatus {
  /** Configured delay; null means auto-lock is off. */
  minutes: number | null;
  /** Seconds until the vault locks; null when locked or off. */
  remaining_secs: number | null;
}

export interface ApiError {
  code: string;
  message: string;
  /** Structured data for errors the UI acts on, e.g. a host key to confirm. */
  details?: unknown;
}

/** Public description of a key; never contains private material. */
export interface KeyInfo {
  algorithm: string;
  fingerprint: string;
  /** OpenSSH public key line, ready for authorized_keys. */
  public_key: string;
}

export interface SshKey extends KeyInfo {
  id: SecretRef;
  label: string;
}

/** `details` of the `host_key_unknown` and `host_key_changed` errors. */
export interface HostKeyDetails {
  host: string;
  port: number;
  key: KeyInfo;
  /** Stored keys; only for `host_key_changed`. */
  known?: KeyInfo[];
}

export type FsKind = "file" | "dir" | "symlink" | "other";

/** One item in a folder listing (helix_fs::Entry). */
export interface FsEntry {
  name: string;
  kind: FsKind;
  /** Where a symlink points, as stored. */
  link_target: string | null;
  /** Kind of a symlink's target; null for a broken link or a non-link. */
  resolved: FsKind | null;
  size: number | null;
  /** Unix seconds. */
  modified: number | null;
  mode: number | null;
  owner: string | null;
  group: string | null;
  hidden: boolean;
}

export interface FsCaps {
  chmod: boolean;
  owner: boolean;
  server_copy: boolean;
}

export interface FsOpened {
  id: number;
  caps: FsCaps;
  /** Absolute '/' path of the folder to start in. */
  home: string;
}

export type TransferMode = "copy" | "move";

export type ConflictChoice = "cancel" | "skip" | "skip_all" | "replace" | "replace_all" | "rename" | "rename_all";

export type TransferEvent =
  | { type: "planned"; files: number; bytes: number }
  | { type: "progress"; file: string; done: number; total: number }
  | { type: "renamed"; from: string; to: string }
  | { type: "skipped"; path: string; reason: string }
  | { type: "failed"; path: string; code: string; message: string }
  | { type: "finished"; copied: number; skipped: number; failed: number; cancelled: boolean };

export interface TransferConflict {
  /** The target that already exists. */
  path: string;
  is_dir: boolean;
  /** More than one item is transferred, so the "…all" choices apply. */
  multiple: boolean;
  /** A file meets a folder (or the other way round): Replace is not offered. */
  kinds_differ: boolean;
  source: FsEntry;
  target: FsEntry;
}

export type HostRef = { type: "local" } | { type: "node"; id: NodeId };
export interface Container {
  name: string;
  image: string;
  state: "running" | "stopped";
  status: string;
}

/** A WSL distribution on this computer, as `wsl -l -v` lists it. */
export interface Distro {
  name: string;
  /** As wsl.exe prints it (localized on a non-English Windows). */
  state: string;
  version: number;
  default: boolean;
}

/** A context in the kubeconfig where kubectl runs. */
export interface K8sContextInfo {
  name: string;
  /** The context's namespace; null: kubectl uses "default". */
  namespace: string | null;
  /** The kubeconfig's current-context. */
  current: boolean;
}

export interface K8sNamespaces {
  /** null: no permission to list namespaces. */
  listed: string[] | null;
  /** The context's namespace, or "default". */
  context_namespace: string;
}

export interface PodContainer {
  name: string;
  running: boolean;
}

/** A pod as `kubectl get pods` shows it; only `spec.containers`, the default container first. */
export interface Pod {
  name: string;
  status: string;
  /** Ready containers, all containers. */
  ready: [number, number];
  containers: PodContainer[];
}

/** Where kubectl runs: this computer with a context (null: the current one), or a saved entry. */
export type K8sScope = { type: "local"; context: string | null } | { type: "node"; id: NodeId };

/** A container to open a terminal or files in. */
export interface K8sTarget {
  scope: K8sScope;
  namespace: string;
  pod: string;
  container: string;
}

/** `details` of the `rdp_cert_unknown` and `rdp_cert_changed` errors (helix_rdp::cert::CertDetails). */
export interface RdpCertDetails {
  /** The rdp_certs key, e.g. `win11:3389` or `win11:3389 via bastion:22`. */
  key: string;
  /** SHA-256, upper-case hex with colons. */
  sha256: string;
  /** The Windows thumbprint: SHA-1, upper-case hex. */
  sha1: string;
  subject: string;
  issuer: string;
  self_signed: boolean;
  /** Unix seconds. */
  not_before: number | null;
  not_after: number | null;
  /** The stored SHA-256; only for `rdp_cert_changed`. */
  stored_sha256: string | null;
}

export interface DesktopSize {
  width: number;
  height: number;
}

/** What `rdp_open` gives the tab. */
export interface RdpOpened {
  sessionId: number;
  security: "tls" | "nla";
  /** The size the server chose. */
  size: DesktopSize;
  /** False for a fixed size: the tab only scales. */
  resizable: boolean;
  /** Why the typed password could not be saved, when saving was asked. */
  passwordSaveError: string | null;
}

/** One input event for `rdp_input` (helix_rdp::InputEvent); positions in desktop pixels. */
export type RdpInput =
  | { type: "key"; code: number; extended: boolean; down: boolean }
  | { type: "unicode"; ch: string; down: boolean }
  | { type: "move"; x: number; y: number }
  | { type: "button"; button: number; down: boolean }
  | { type: "wheel"; vertical: boolean; delta: number };

/** The lock keys when the canvas gets the focus. */
export interface LockKeys {
  caps: boolean;
  num: boolean;
  scroll: boolean;
}

/** A forward's state (commands/forwards.rs `ForwardState`); "stopped" only comes in events,
 *  when the forward leaves the registry. */
export type ForwardStatus = "starting" | "active" | "reconnecting" | "waiting_for_unlock" | "failed" | "stopped";

/** A forward that runs, starts or failed, as `forward_list` and the `forward-status` event send it. */
export interface ForwardInfo {
  nodeId: NodeId;
  status: ForwardStatus;
  /** Open connections. */
  connections: number;
  /** Why the last connection failed; the forward goes on. */
  lastError: string | null;
  /** The entry's name. */
  label: string;
  /** E.g. `127.0.0.1:8080 → db:5432 via nas`. */
  endpoints: string;
  direction: ForwardDirection;
  /** Reconnecting: the wait before the next attempt. */
  retryInMs: number | null;
  /** Failed: why. */
  error: ApiError | null;
}

/** The language of a snippet (helix_core::ScriptDialect). */
export type ScriptDialect = "sh" | "pwsh" | "cmd";

export type SnippetId = string;

/** A saved script (helix_core::Snippet); the body is stored with LF line endings. */
export interface Snippet {
  id: SnippetId;
  name: string;
  body: string;
  dialect: ScriptDialect;
}

/** One target of a run, as `run_start` takes it (commands/snippets.rs `RunTarget`). */
export type RunTarget =
  | { type: "node"; id: NodeId }
  | { type: "container"; host: HostRef; name: string; sudo: boolean }
  | { type: "pod"; scope: K8sScope; namespace: string; pod: string; container: string };

/** What happened to one target (commands/snippets.rs `EventBody`); output is base64. */
export type TargetEvent =
  | { type: "queued" }
  | { type: "running" }
  | { type: "output"; data: string }
  | { type: "exited"; code: number | null; durationMs: number }
  | { type: "failed"; error: ApiError; durationMs: number }
  | { type: "cancelled"; durationMs: number | null };

/** A run event: `target` is the index in the `targets` given to `run_start`. */
export interface RunEventMessage {
  target: number;
  event: TargetEvent;
}

// ---- Vault sync (commands/sync.rs) ----

/** What the status bar shows (commands/sync.rs `SyncState`). */
export type SyncState = "off" | "idle" | "syncing" | "ok" | "offline" | "failed" | "paused";

/** The three kinds of vault items (helix_vault::ItemKind). */
export type ItemKind = "node" | "secret" | "snippet";

/** An item named in a sync report (helix_sync::merge::ItemRef). */
export interface ItemRef {
  kind: ItemKind;
  id: string;
}

/** What a sync did (helix_sync::SyncReport): the `vault-synced` event. */
export interface SyncReport {
  /** Synced files that came in from the remote. */
  pulled: number;
  /** Synced files that went out to the remote. */
  pushed: number;
  /** Conflict copies made. */
  conflicts: number;
  /** Items that came back: kept against a delete, or restored for a reference. */
  restored: ItemRef[];
  /** `vault.json` came in with another master password. */
  password_changed: boolean;
  /** Ids of the items the sync changed locally (open editors show a banner). */
  changed_ids: string[];
  /** Items that could not be opened (relative paths). */
  unreadable: string[];
}

/** `sync_status` and the `sync-status` event (commands/sync.rs `SyncStatus`). */
export interface SyncStatus {
  enabled: boolean;
  url: string | null;
  state: SyncState;
  /** Unix seconds of the last successful sync. */
  last_ok_at: number | null;
  last_error: ApiError | null;
  last_report: SyncReport | null;
  /** Conflict copies in the vault (0 while locked). */
  conflicts: number;
}

/** A conflict copy in the sync dialog's list (helix_vault::ConflictCopy). */
export interface ConflictCopy {
  /** Relative to the vault, e.g. `nodes/<id>.conflict-<ts>.json.enc`. */
  path: string;
  kind: ItemKind;
  id: string;
  /** The node or snippet name, or the secret's label; empty when unreadable. */
  name: string;
  /** `updated_at` of the copy (unix seconds). */
  copy_at: number;
  /** `updated_at` of the current item; null when it is gone or unreadable. */
  current_at: number | null;
}

/** `vault_clone`: where a folder without a vault went (`vault.bak-<ts>`) on a first start. */
export interface Cloned {
  backup: string | null;
}

export type ImportFormat = "ssh_config" | "m_remote_ng_xml" | "csv";
export type ImportProtocol = "ssh" | "rdp";

export interface ImportedHost {
  name: string;
  groups: string[];
  protocol: ImportProtocol;
  host: string;
  port: number;
  user: string;
  domain: string | null;
  tags: string[];
  jumpHost: string | null;
  skippedEncryptedPassword: boolean;
}

export interface ImportPreview {
  format: ImportFormat;
  defaultGroupName: string;
  hosts: ImportedHost[];
  skipped: string[];
  passwordCount: number;
  encryptedPasswordCount: number;
}

export type ImportTarget =
  | { mode: "new_group"; name: string }
  | { mode: "existing_group"; id: NodeId }
  | { mode: "root" };

export interface ImportResult {
  importedHosts: number;
  createdGroups: number;
  importedPasswords: number;
  skipped: string[];
}
