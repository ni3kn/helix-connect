import { Channel, invoke as tauriInvoke } from "@tauri-apps/api/core";
import type {
  ApiError,
  AutoLockStatus,
  Cloned,
  ConflictChoice,
  ConflictCopy,
  FsEntry,
  Container,
  Distro,
  FsOpened,
  HostRef,
  ImportFormat,
  ImportPreview,
  ImportResult,
  ImportTarget,
  K8sContextInfo,
  K8sNamespaces,
  K8sScope,
  K8sTarget,
  DesktopSize,
  ForwardInfo,
  LockKeys,
  Node,
  NodeId,
  Pod,
  RdpInput,
  RdpOpened,
  RunEventMessage,
  RunTarget,
  SecretRef,
  Snippet,
  SnippetId,
  SshKey,
  SyncReport,
  SyncStatus,
  TransferConflict,
  TransferEvent,
  TransferMode,
  VaultStatus,
} from "./types";

export { errorMessage, isApiError } from "./errors";

let vaultLockedHandler: (() => void) | null = null;

/** Registers the callback run whenever any command fails with `vault_locked`. */
export function onVaultLockedError(cb: () => void): () => void {
  vaultLockedHandler = cb;
  return () => {
    if (vaultLockedHandler === cb) vaultLockedHandler = null;
  };
}

async function invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  try {
    return await tauriInvoke<T>(cmd, args);
  } catch (e) {
    if (typeof e === "object" && e !== null && (e as ApiError).code === "vault_locked") {
      vaultLockedHandler?.();
    }
    throw e;
  }
}

export const api = {
  vaultStatus: () => invoke<VaultStatus>("vault_status"),
  vaultCreate: (password: string, name: string | null = null) => invoke<void>("vault_create", { password, name }),
  /** Locks, closes everything of the current vault and makes `id` the active one. */
  vaultSwitch: (id: string) => invoke<void>("vault_switch", { id }),
  vaultRename: (name: string) => invoke<void>("vault_rename", { name }),
  vaultUnlock: (password: string) => invoke<void>("vault_unlock", { password }),
  vaultLock: () => invoke<void>("vault_lock"),
  vaultProblems: () => invoke<string[]>("vault_problems"),
  nodesList: () => invoke<Node[]>("nodes_list"),
  /** `password`: a new password for an SSH host that signs in with one, saved with the node. */
  nodeSave: (node: Node, password: string | null = null) => invoke<Node>("node_save", { node, password }),
  nodeDelete: (id: NodeId) => invoke<void>("node_delete", { id }),
  /** Pins `id` to Home or unpins it: only its tag changes, in one step in the backend. */
  nodeSetPinned: (id: NodeId, pinned: boolean) => invoke<void>("node_set_pinned", { id, pinned }),
  importReadSshConfig: () => invoke<string | null>("import_read_ssh_config"),
  importPreview: (filename: string | null, content: string, format: ImportFormat | null = null) =>
    invoke<ImportPreview>("import_preview", { filename, content, format }),
  importCommit: (
    filename: string | null,
    content: string,
    format: ImportFormat | null,
    target: ImportTarget,
    importPasswords: boolean,
  ) => invoke<ImportResult>("import_commit", { filename, content, format, target, importPasswords }),
  termOpen: (
    nodeId: NodeId | null,
    cols: number,
    rows: number,
    onData: Channel<ArrayBuffer>,
    onExit: Channel<number | null>,
  ) => invoke<number>("term_open", { nodeId, cols, rows, onData, onExit }),
  envLocalDetect: () => invoke<{ docker: boolean; wsl: boolean; k8s: boolean }>("env_local_detect"),
  /** The contexts in the kubeconfig on this computer (`ssh` null) or on an SSH host. */
  k8sContexts: (ssh: NodeId | null, sudo: boolean) => invoke<K8sContextInfo[]>("k8s_contexts", { ssh, sudo }),
  k8sNamespaces: (scope: K8sScope) => invoke<K8sNamespaces>("k8s_namespaces", { scope }),
  k8sPods: (scope: K8sScope, namespace: string) => invoke<Pod[]>("k8s_pods", { scope, namespace }),
  termOpenK8s: (
    target: K8sTarget,
    cols: number,
    rows: number,
    onData: Channel<ArrayBuffer>,
    onExit: Channel<number | null>,
  ) => invoke<number>("term_open_k8s", { target, cols, rows, onData, onExit }),
  /** The files of a running container in a pod, through `kubectl exec`. */
  fsOpenK8s: (target: K8sTarget) => invoke<FsOpened>("fs_open_k8s", { target }),
  wslList: () => invoke<Distro[]>("wsl_list"),
  dockerList: (host: HostRef) => invoke<Container[]>("docker_list", { host }),
  termOpenContainer: (
    host: HostRef,
    name: string,
    cols: number,
    rows: number,
    onData: Channel<ArrayBuffer>,
    onExit: Channel<number | null>,
  ) => invoke<number>("term_open_container", { host, name, cols, rows, onData, onExit }),
  termOpenWsl: (
    distro: string,
    cols: number,
    rows: number,
    onData: Channel<ArrayBuffer>,
    onExit: Channel<number | null>,
  ) => invoke<number>("term_open_wsl", { distro, cols, rows, onData, onExit }),
  termInput: (sessionId: number, data: string) => invoke<void>("term_input", { sessionId, data }),
  termResize: (sessionId: number, cols: number, rows: number) =>
    invoke<void>("term_resize", { sessionId, cols, rows }),
  termClose: (sessionId: number) => invoke<void>("term_close", { sessionId }),
  /** One output batch is handled; the backend sends only a few ahead. */
  termAck: (sessionId: number) => invoke<void>("term_ack", { sessionId }),
  /** The clipboard's text ("" when it holds none); navigator.clipboard.readText() would make WebView2 ask. */
  clipboardReadText: () => invoke<string>("clipboard_read_text"),
  /** Connects a remote desktop entry; `openId` lets `rdpCancel` stop it. `size` in device pixels. */
  rdpOpen: (
    nodeId: NodeId,
    openId: string,
    size: DesktopSize,
    scale: number,
    password: string | null,
    savePassword: boolean,
    onData: Channel<ArrayBuffer>,
    onEnded: Channel<ApiError | null>,
  ) => invoke<RdpOpened>("rdp_open", { nodeId, openId, size, scale, password, savePassword, onData, onEnded }),
  rdpCancel: (openId: string) => invoke<void>("rdp_cancel", { openId }),
  rdpInput: (sessionId: number, events: RdpInput[]) => invoke<void>("rdp_input", { sessionId, events }),
  rdpAck: (sessionId: number) => invoke<void>("rdp_ack", { sessionId }),
  rdpResize: (sessionId: number, size: DesktopSize, scale: number) =>
    invoke<void>("rdp_resize", { sessionId, size, scale }),
  rdpFocus: (sessionId: number, locks: LockKeys) => invoke<void>("rdp_focus", { sessionId, locks }),
  rdpBlur: (sessionId: number) => invoke<void>("rdp_blur", { sessionId }),
  rdpClose: (sessionId: number) => invoke<void>("rdp_close", { sessionId }),
  /** Stores a certificate the server presented; `replace` for a changed one. */
  rdpCertTrust: (nodeId: NodeId, fingerprint: string, replace: boolean) =>
    invoke<void>("rdp_cert_trust", { nodeId, fingerprint, replace }),
  /** Starts a port forward; a second start while it starts or runs returns its info. */
  forwardStart: (nodeId: NodeId) => invoke<ForwardInfo>("forward_start", { nodeId }),
  /** Stops a forward, also one that is still starting. Works while the vault is locked. */
  forwardStop: (nodeId: NodeId) => invoke<void>("forward_stop", { nodeId }),
  /** Removes a failed forward from the overview. */
  forwardDismiss: (nodeId: NodeId) => invoke<void>("forward_dismiss", { nodeId }),
  /** Every forward that runs, starts or failed. */
  forwardList: () => invoke<ForwardInfo[]>("forward_list"),
  /** Holds off the auto-lock; does nothing while locked. */
  userActivity: () => invoke<void>("user_activity"),
  autoLockStatus: () => invoke<AutoLockStatus>("auto_lock_status"),
  autoLockSet: (minutes: number | null) => invoke<void>("auto_lock_set", { minutes }),
  sshKeysList: () => invoke<SshKey[]>("ssh_keys_list"),
  sshKeyGenerate: (label: string) => invoke<SshKey>("ssh_key_generate", { label }),
  sshKeyImport: (label: string, privateKey: string, passphrase: string | null) =>
    invoke<SshKey>("ssh_key_import", { label, privateKey, passphrase }),
  sshKeyDelete: (id: SecretRef) => invoke<void>("ssh_key_delete", { id }),
  knownHostTrust: (host: string, port: number, key: string) => invoke<void>("known_host_trust", { host, port, key }),
  knownHostForget: (host: string, port: number) => invoke<number>("known_host_forget", { host, port }),
  /** `nodeId` null opens the local disk. */
  fsOpen: (nodeId: NodeId | null) => invoke<FsOpened>("fs_open", { nodeId }),
  /** The files of a running container, through `docker exec`. */
  fsOpenContainer: (host: HostRef, name: string) => invoke<FsOpened>("fs_open_container", { host, name }),
  /** The files of a live WSL distribution, through `wsl.exe --exec`. */
  fsOpenWsl: (distro: string) => invoke<FsOpened>("fs_open_wsl", { distro }),
  fsClose: (id: number) => invoke<void>("fs_close", { id }),
  fsList: (id: number, dir: string) => invoke<FsEntry[]>("fs_list", { id, dir }),
  fsMkdir: (id: number, dir: string, name: string) => invoke<void>("fs_mkdir", { id, dir, name }),
  fsRename: (id: number, path: string, name: string) => invoke<void>("fs_rename", { id, path, name }),
  fsRemove: (id: number, paths: string[]) => invoke<void>("fs_remove", { id, paths }),
  fsSetMode: (id: number, paths: string[], mode: number, recursive: boolean) =>
    invoke<void>("fs_set_mode", { id, paths, mode, recursive }),
  fsFromNative: (paths: string[]) => invoke<string[]>("fs_from_native", { paths }),
  fsToNative: (paths: string[]) => invoke<string[]>("fs_to_native", { paths }),
  fsStat: (id: number, path: string) => invoke<FsEntry>("fs_stat", { id, path }),
  fsRealpath: (id: number, path: string) => invoke<string>("fs_realpath", { id, path }),
  /** A new empty local folder (a '/' path) for one opened file or one drag. */
  tempDirCreate: () => invoke<string>("temp_dir_create"),
  tempDirRemove: (path: string) => invoke<void>("temp_dir_remove", { path }),
  /** `choose` shows the "Open with" dialog; executables always get it. */
  openPath: (path: string, choose: boolean) => invoke<void>("open_path", { path, choose }),
  editWatch: (path: string, onChange: Channel<null>) => invoke<number>("edit_watch", { path, onChange }),
  editUnwatch: (id: number) => invoke<void>("edit_unwatch", { id }),
  transferStart: (
    srcId: number,
    sources: string[],
    dstId: number,
    targetDir: string,
    mode: TransferMode,
    onEvent: Channel<TransferEvent>,
    onConflict: Channel<TransferConflict>,
  ) => invoke<number>("transfer_start", { srcId, sources, dstId, targetDir, mode, onEvent, onConflict }),
  transferResolve: (jobId: number, choice: ConflictChoice) => invoke<void>("transfer_resolve", { jobId, choice }),
  transferCancel: (jobId: number) => invoke<void>("transfer_cancel", { jobId }),
  /** The saved snippets, by name. */
  snippetList: () => invoke<Snippet[]>("snippet_list"),
  /** Saves a new or changed snippet; returns it as stored (name trimmed, LF line endings). */
  snippetSave: (snippet: Snippet) => invoke<Snippet>("snippet_save", { snippet }),
  snippetDelete: (id: SnippetId) => invoke<void>("snippet_delete", { id }),
  /** Renders the snippet with `values` and runs it on every target; events go to `channel`. */
  runStart: (snippetId: SnippetId, values: Record<string, string>, targets: RunTarget[], channel: Channel<RunEventMessage>) =>
    invoke<number>("run_start", { snippetId, values, targets, channel }),
  /** Cancels one target (its index), or every target with null. */
  runCancel: (runId: number, target: number | null) => invoke<void>("run_cancel", { runId, target }),
  /** Queues a target of the run again (after Trust host key…). */
  runRetry: (runId: number, target: number) => invoke<void>("run_retry", { runId, target }),
  /** The runner tab closed: stops what still runs and forgets the run. */
  runClose: (runId: number) => invoke<void>("run_close", { runId }),
  /** Runs that still have a target queued or running. */
  runCount: () => invoke<number>("run_count"),
  syncStatus: () => invoke<SyncStatus>("sync_status"),
  /** Turn on sync: pushes to an empty repository or syncs with the same vault there. */
  syncEnable: (url: string, token: string) => invoke<SyncReport>("sync_enable", { url, token }),
  /** Turn off sync: forgets URL and token; `.git` stays. Works while locked. */
  syncDisable: () => invoke<void>("sync_disable"),
  /** "Sync now": resolves with the report of the next sync. */
  syncNow: () => invoke<SyncReport>("sync_now"),
  syncSetToken: (token: string) => invoke<void>("sync_set_token", { token }),
  /** Clones the vault at `url` as a new vault and switches to it, unlocked. */
  vaultClone: (url: string, token: string, password: string, name: string | null = null) =>
    invoke<Cloned>("vault_clone", { url, token, password, name }),
  syncConflicts: () => invoke<ConflictCopy[]>("sync_conflicts"),
  /** "Keep current" (`current`) or "Use this version" (`copy`). */
  syncResolve: (path: string, keep: "current" | "copy") => invoke<void>("sync_resolve", { path, keep }),
  updateCheck: () => invoke<UpdateInfo | null>("update_check"),
  updateInstall: (onProgress: Channel<UpdateProgress>) => invoke<void>("update_install", { onProgress }),
  updateOpenReleases: () => invoke<void>("update_open_releases"),
};

export interface UpdateInfo {
  version: string;
  currentVersion: string;
  body: string | null;
  date: string | null;
  canInstall: boolean;
  releasesUrl: string;
}

export interface UpdateProgress {
  downloaded: number;
  total: number | null;
  finished: boolean;
}

