<script lang="ts">
  import { onMount } from "svelte";
  import { api, errorMessage } from "./api";
  import KeyManager from "./KeyManager.svelte";
  import Modal from "./Modal.svelte";
  import SyncBanner from "./SyncBanner.svelte";
  import { editorBanner, sync } from "./sync.svelte";
  import { bindWarning, defaultBind, forwardLabel } from "./forwards.svelte";
  import {
    contextField,
    defaultDialect,
    executingNode,
    isWindows,
    k8sDefaultName,
    k8sParentAllowed,
    k8sSshHost,
    newId,
    type ContextLoad,
  } from "./tree";
  import type { AuthMethod, ForwardConfig, ForwardDirection, Node, NodeId, SecretRef, ShellDialect, SshKey } from "./types";

  interface Props {
    node: Node;
    nodes: Node[];
    isNew: boolean;
    error: string | null;
    /** Resolves once saved or failed; `password` is a new SSH password, or null. */
    onSave: (node: Node, password: string | null) => Promise<void>;
    onDelete: (id: NodeId) => void;
    onCancel: () => void;
    /** "Reload" after a sync changed the entry: open the editor anew on the stored version. */
    onReload: () => void;
  }
  let { node, nodes, isNew, error, onSave, onDelete, onCancel, onReload }: Props = $props();

  // A sync that changes this entry while the editor is open shows a banner.
  // svelte-ignore state_referenced_locally
  let seenChange = $state(sync.changeOf(node.id));
  let syncBanner = $derived(
    isNew ? null : editorBanner(sync.changeOf(node.id) > seenChange, nodes.some((n) => n.id === node.id)),
  );

  const DOCKER_NAME = "Docker";

  type EditableType = "group" | "local_shell" | "ssh" | "docker_host" | "wsl" | "k8s_context" | "rdp" | "port_forward";

  // Edit a copy so cancelling leaves the original untouched.
  // App remounts the editor per entry ({#key}), so capturing the initial props once is intended.
  // svelte-ignore state_referenced_locally
  let draft = $state<Node>($state.snapshot(node));
  // svelte-ignore state_referenced_locally
  const original = node.kind;
  const editable =
    original.type === "group" ||
    original.type === "local_shell" ||
    original.type === "ssh" ||
    original.type === "docker_host" ||
    original.type === "wsl" ||
    original.type === "k8s_context" ||
    original.type === "rdp" ||
    original.type === "port_forward";
  let kindType = $state<EditableType>(editable ? (original.type as EditableType) : "group");

  // SSH fields live outside `draft` so the form never binds into a union type.
  // A new SSH entry (the palette's "New host") starts empty, like a type switch to SSH.
  // svelte-ignore state_referenced_locally
  const savedSsh = original.type === "ssh" && !isNew ? original : null;
  const savedPassword: SecretRef | null = savedSsh?.auth.method === "password" ? savedSsh.auth.secret : null;
  // A new password is saved under this reference; it stays the same across retries.
  const passwordRef: SecretRef = savedPassword ?? newId();
  let docker = $state({ sudo: original.type === "docker_host" ? original.sudo : false });
  const savedWsl = original.type === "wsl" ? original : null;
  let wsl = $state({ distro: savedWsl?.distro ?? "", user: savedWsl?.user ?? "", startDir: savedWsl?.start_dir ?? "" });
  // Distribution names to choose from; typing another name is allowed (a synced vault).
  let distros = $state<string[]>([]);
  let distrosLoaded = false;
  $effect(() => {
    if (kindType !== "wsl" || distrosLoaded || !isWindows()) return;
    distrosLoaded = true;
    api
      .wslList()
      .then((list) => (distros = list.map((d) => d.name)))
      .catch(() => {});
  });
  const savedK8s = original.type === "k8s_context" ? original : null;
  let k8s = $state({ context: savedK8s?.context ?? "", namespace: savedK8s?.namespace ?? "", sudo: savedK8s?.sudo ?? false });
  // kubectl runs here, or on the SSH host the entry goes under.
  let k8sHost = $derived(k8sSshHost(nodes, draft.parent));
  // Contexts to choose from, from the kubeconfig where kubectl runs; typing another name is allowed.
  let contextLoad = $state<ContextLoad | null>(null);
  let contextRequest = 0;
  $effect(() => {
    if (kindType !== "k8s_context") return;
    const host = k8sHost?.id ?? null;
    const sudo = host ? k8s.sudo : false;
    const mine = ++contextRequest;
    contextLoad = { status: "loading" };
    api.k8sContexts(host, sudo).then(
      (list) => {
        if (mine === contextRequest) contextLoad = { status: "ok", contexts: list };
      },
      (e) => {
        if (mine === contextRequest) contextLoad = { status: "error", message: errorMessage(e) };
      },
    );
  });
  let ctxField = $derived(contextField(contextLoad));
  // A new Docker entry starts with a usable name.
  if (original.type === "docker_host" && !draft.name.trim()) draft.name = DOCKER_NAME;
  const savedRdp = original.type === "rdp" ? original : null;
  // A new remote desktop password is saved under this reference.
  const rdpPasswordRef: SecretRef = savedRdp?.password ?? newId();
  let rdp = $state({
    host: savedRdp?.host ?? "",
    port: savedRdp?.port ?? 3389,
    user: savedRdp?.user ?? "",
    domain: savedRdp?.domain ?? "",
    password: "",
    forget: false,
    fixed: savedRdp?.width != null && savedRdp?.height != null,
    width: savedRdp?.width ?? 1920,
    height: savedRdp?.height ?? 1080,
  });
  const savedForward = original.type === "port_forward" ? original : null;
  // Ports as the number fields give them: empty (a new forward has none yet) is null.
  let forward = $state<{
    direction: ForwardDirection;
    bindAddress: string;
    bindPort: number | null;
    targetHost: string;
    targetPort: number | null;
  }>({
    direction: savedForward?.direction ?? "local",
    bindAddress: savedForward?.bind_address ?? "127.0.0.1",
    bindPort: savedForward?.bind_port || null,
    targetHost: savedForward?.target_host ?? "",
    targetPort: savedForward?.target_port ?? null,
  });
  /** A number field's value; empty is NaN. */
  const portOf = (v: number | string | null | undefined): number => (v === null || v === undefined || v === "" ? Number.NaN : Number(v));
  // The SSH host a forward runs through, for the labels.
  let forwardHost = $derived.by(() => {
    const exec = executingNode(nodes, draft.parent);
    return exec?.kind.type === "ssh" ? exec : null;
  });
  let forwardConfig = $derived<ForwardConfig>({
    direction: forward.direction,
    bind_address: forward.bindAddress.trim() || defaultBind(forward.direction),
    bind_port: portOf(forward.bindPort),
    target_host: forward.direction === "dynamic" ? null : forward.targetHost.trim() || null,
    target_port: forward.direction === "dynamic" || Number.isNaN(portOf(forward.targetPort)) ? null : portOf(forward.targetPort),
  });
  let forwardWarning = $derived(bindWarning(forward.direction, forward.bindAddress));

  function setDirection(direction: ForwardDirection) {
    // A default bind address follows the direction; a typed one stays.
    if (forward.bindAddress.trim() === "" || forward.bindAddress.trim() === defaultBind(forward.direction)) {
      forward.bindAddress = defaultBind(direction);
    }
    forward.direction = direction;
  }

  let ssh = $state({
    host: savedSsh?.host ?? "",
    port: savedSsh?.port ?? 22,
    user: savedSsh?.user ?? "",
    method: (savedSsh?.auth.method ?? "password") as AuthMethod["method"],
    keyId: savedSsh?.auth.method === "key" ? savedSsh.auth.secret : "",
    password: "",
  });

  let keys = $state<SshKey[]>([]);
  let managingKeys = $state(false);
  let localError = $state<string | null>(null);
  let busy = $state(false);
  // First click arms the button, second click deletes.
  let confirmDelete = $state(false);

  function remove() {
    if (!confirmDelete) {
      confirmDelete = true;
      return;
    }
    confirmDelete = false;
    onDelete(draft.id);
  }

  async function loadKeys() {
    try {
      keys = await api.sshKeysList();
    } catch (e) {
      localError = errorMessage(e);
    }
  }

  onMount(loadKeys);

  function descendants(id: NodeId): Set<NodeId> {
    const out = new Set<NodeId>([id]);
    let grew = true;
    while (grew) {
      grew = false;
      for (const n of nodes) {
        if (n.parent && out.has(n.parent) && !out.has(n.id)) {
          out.add(n.id);
          grew = true;
        }
      }
    }
    return out;
  }
  // svelte-ignore state_referenced_locally
  const excluded = descendants(draft.id);
  // svelte-ignore state_referenced_locally
  const hasChildren = !isNew && nodes.some((n) => n.parent === draft.id);

  /** True when `id` is an SSH host or sits (through groups) under one. */
  function underHost(id: NodeId | null): boolean {
    const byId = new Map(nodes.map((n) => [n.id, n]));
    for (let n = id ? byId.get(id) : undefined, hops = 0; n && hops <= nodes.length; hops++) {
      if (n.kind.type === "ssh") return true;
      n = n.parent ? byId.get(n.parent) : undefined;
    }
    return false;
  }

  // Groups organise; an SSH host as parent means "connect through it" (jump host).
  // Local shells and WSL run on this machine, so they only go into groups outside hosts.
  let parents = $derived(
    nodes.filter((n) => {
      if (excluded.has(n.id)) return false;
      // Docker runs on an SSH host, so that is its only possible parent.
      if (kindType === "docker_host") return n.kind.type === "ssh";
      // kubectl runs here or on an SSH host: groups and SSH hosts outside other environments.
      if (kindType === "k8s_context") return (n.kind.type === "group" || n.kind.type === "ssh") && k8sParentAllowed(nodes, n.id);
      // A remote desktop connects directly or through an SSH host: the same places as Kubernetes.
      if (kindType === "rdp") return (n.kind.type === "group" || n.kind.type === "ssh") && k8sParentAllowed(nodes, n.id);
      // A port forward runs through an SSH host: the host itself, or a group under it.
      if (kindType === "port_forward") {
        return (n.kind.type === "group" || n.kind.type === "ssh") && executingNode(nodes, n.id)?.kind.type === "ssh";
      }
      if (kindType === "local_shell" || kindType === "wsl") return n.kind.type === "group" && !underHost(n.id);
      return n.kind.type === "group" || n.kind.type === "ssh";
    }),
  );

  let hasSshHost = $derived(nodes.some((n) => n.kind.type === "ssh" && !excluded.has(n.id)));

  const dialects: { value: ShellDialect; label: string }[] = [
    { value: "windows_powershell", label: "Windows PowerShell" },
    { value: "pwsh", label: "PowerShell 7 (pwsh)" },
    { value: "cmd", label: "Command Prompt (cmd)" },
    { value: "bash", label: "bash" },
    { value: "sh", label: "sh" },
  ];

  function setType(type: EditableType) {
    // Drop the auto-filled name when leaving Docker, unless the user changed it.
    if (kindType === "docker_host" && type !== "docker_host" && draft.name === DOCKER_NAME) draft.name = "";
    kindType = type;
    if (type === "group") draft.kind = { type: "group" };
    else if (type === "local_shell") draft.kind = { type: "local_shell", dialect: defaultDialect() };
    else if (type === "wsl") draft.kind = { type: "wsl", distro: wsl.distro, user: null, start_dir: null };
    else if (type === "k8s_context") {
      draft.kind = { type: "k8s_context", context: k8s.context.trim() || null, namespace: k8s.namespace.trim() || null, sudo: false };
    }
    else if (type === "rdp") {
      draft.kind = { type: "rdp", host: "", port: 3389, user: "", password: null, domain: null, width: null, height: null };
    }
    else if (type === "docker_host") {
      draft.kind = { type: "docker_host", sudo: docker.sudo };
      if (!draft.name.trim()) draft.name = DOCKER_NAME;
    }
    else if (type === "port_forward") draft.kind = { type: "port_forward", ...forwardConfig };
    // A parent the new type can't have would stay selected but invisible.
    if (draft.parent && !parents.some((p) => p.id === draft.parent)) draft.parent = null;
    if ((type === "docker_host" || type === "port_forward") && !draft.parent) draft.parent = parents[0]?.id ?? null;
  }

  function sshAuth(): AuthMethod | null {
    if (ssh.method === "agent") return { method: "agent" };
    if (ssh.method === "key") {
      if (!ssh.keyId) {
        localError = "Choose a key, or add one with Manage keys.";
        return null;
      }
      return { method: "key", secret: ssh.keyId };
    }
    if (!ssh.password && !savedPassword) {
      localError = "Enter a password.";
      return null;
    }
    return { method: "password", secret: passwordRef };
  }

  async function submit(e: SubmitEvent) {
    e.preventDefault();
    if (busy) return;
    localError = null;
    const out = $state.snapshot(draft) as Node;
    let password: string | null = null;
    if (kindType === "ssh") {
      const port = Number(ssh.port);
      if (!ssh.host.trim() || !ssh.user.trim()) {
        localError = "Host and user are required.";
        return;
      }
      if (!Number.isInteger(port) || port < 1 || port > 65535) {
        localError = "Port must be between 1 and 65535.";
        return;
      }
      const auth = sshAuth();
      if (!auth) return;
      out.kind = { type: "ssh", host: ssh.host.trim(), port, user: ssh.user.trim(), auth };
      // The backend stores it in the vault together with the node; the node keeps a reference.
      if (auth.method === "password" && ssh.password) password = ssh.password;
    }
    if (kindType === "docker_host") {
      if (!draft.parent) {
        localError = "Choose the SSH host this Docker runs on.";
        return;
      }
      out.name = out.name.trim() || DOCKER_NAME;
      out.kind = { type: "docker_host", sudo: docker.sudo };
    }
    if (kindType === "wsl") {
      const distro = wsl.distro.trim();
      if (!distro) {
        localError = "Enter a distribution.";
        return;
      }
      out.name = out.name.trim() || distro;
      out.kind = { type: "wsl", distro, user: wsl.user.trim() || null, start_dir: wsl.startDir.trim() || null };
    }
    if (kindType === "k8s_context") {
      const context = k8s.context.trim() || null;
      const namespace = k8s.namespace.trim() || null;
      out.name = out.name.trim() || k8sDefaultName(context ?? "Kubernetes", namespace);
      out.kind = { type: "k8s_context", context, namespace, sudo: k8sHost ? k8s.sudo : false };
    }
    if (kindType === "port_forward") {
      if (!draft.parent || !forwardHost) {
        localError = "A port forward runs through an SSH host, so it can only be placed under an SSH host (directly or in a group)";
        return;
      }
      const cfg = forwardConfig;
      const port = (v: number | null) => v !== null && Number.isInteger(v) && v >= 1 && v <= 65535;
      if (!port(cfg.bind_port)) {
        localError = "Port must be between 1 and 65535.";
        return;
      }
      if (cfg.direction !== "dynamic") {
        if (!cfg.target_host || cfg.target_port === null) {
          localError = "Enter the host and port to forward to";
          return;
        }
        if (!port(cfg.target_port)) {
          localError = "Port must be between 1 and 65535.";
          return;
        }
      }
      // An empty name becomes the automatic name on save.
      out.name = out.name.trim();
      out.kind = { type: "port_forward", ...cfg };
    }
    if (kindType === "rdp") {
      const port = Number(rdp.port);
      if (!rdp.host.trim() || !rdp.user.trim()) {
        localError = "Host and user are required.";
        return;
      }
      if (!Number.isInteger(port) || port < 1 || port > 65535) {
        localError = "Port must be between 1 and 65535.";
        return;
      }
      let width: number | null = null;
      let height: number | null = null;
      if (rdp.fixed) {
        width = Number(rdp.width);
        height = Number(rdp.height);
        const ok = (v: number) => Number.isInteger(v) && v >= 200 && v <= 8192;
        if (!ok(width) || !ok(height)) {
          localError = "Width and height must be between 200 and 8192.";
          return;
        }
      }
      const kept = savedRdp?.password && !rdp.forget ? savedRdp.password : null;
      out.kind = {
        type: "rdp",
        host: rdp.host.trim(),
        port,
        user: rdp.user.trim(),
        domain: rdp.domain.trim() || null,
        // A typed password is stored under the entry's reference with the save.
        password: rdp.password ? rdpPasswordRef : kept,
        width,
        height,
      };
      if (rdp.password) password = rdp.password;
    }
    busy = true;
    try {
      await onSave(out, password);
    } finally {
      busy = false;
    }
  }
</script>

<!-- Focus on the name, or on Cancel when the entry can't be edited. -->
<Modal labelledby="editor-title" initialFocus="[data-autofocus]" onEscape={onCancel}>
  <div class="backdrop">
    <form class="card" onsubmit={submit}>
      <h3 id="editor-title">{isNew ? "New entry" : `Edit ${node.name}`}</h3>
      {#if syncBanner}
        <SyncBanner
          banner={syncBanner}
          {onReload}
          onKeep={() => {
            seenChange = sync.changeOf(node.id);
            // The banner's buttons go away; the focus goes back to the form.
            document.querySelector<HTMLElement>("#node-name, .card [data-autofocus]")?.focus();
          }}
        />
      {/if}
      {#if editable}
        <label>
          Name
          <input
            id="node-name"
            bind:value={draft.name}
            data-autofocus
            placeholder={kindType === "port_forward" ? forwardLabel(forwardConfig) : undefined}
          />
        </label>
        <label>
          Parent
          <select id="node-parent" bind:value={draft.parent}>
            {#if kindType !== "docker_host" && kindType !== "port_forward"}<option value={null}>— top level —</option>{/if}
            {#each parents as p (p.id)}
              <option value={p.id}>{p.kind.type === "ssh" ? `${p.name} (connect through)` : p.name}</option>
            {/each}
          </select>
        </label>
        <label>
          Type
          <select id="node-type" value={kindType} disabled={hasChildren} onchange={(e) => setType(e.currentTarget.value as EditableType)}>
            <option value="group">Group</option>
            <option value="local_shell">Local shell</option>
            <option value="ssh">SSH host</option>
            {#if isWindows() || kindType === "wsl"}<option value="wsl">WSL distribution</option>{/if}
            {#if hasSshHost || kindType === "docker_host"}<option value="docker_host">Docker</option>{/if}
            <option value="k8s_context">Kubernetes context</option>
            <option value="rdp">Remote desktop</option>
            {#if hasSshHost || kindType === "port_forward"}<option value="port_forward">Port forward</option>{/if}
          </select>
          {#if hasChildren}<small>An entry with entries under it can't change type.</small>{/if}
        </label>
        {#if kindType === "local_shell" && draft.kind.type === "local_shell"}
          <label>
            Shell
            <select id="node-dialect" bind:value={draft.kind.dialect}>
              {#each dialects as d (d.value)}
                <option value={d.value}>{d.label}</option>
              {/each}
            </select>
          </label>
        {:else if kindType === "docker_host"}
          <label class="check">
            <input id="docker-sudo" type="checkbox" bind:checked={docker.sudo} aria-describedby="docker-sudo-help" />
            Use sudo (passwordless)
          </label>
          <small id="docker-sudo-help">Runs docker with sudo -n. Only works when sudo needs no password.</small>
        {:else if kindType === "wsl"}
          <label>
            Distribution
            <input id="wsl-distro" list="wsl-distros" bind:value={wsl.distro} placeholder="Ubuntu" autocomplete="off" spellcheck="false" />
            <datalist id="wsl-distros">
              {#each distros as d (d)}<option value={d}></option>{/each}
            </datalist>
          </label>
          <label>
            User
            <input id="wsl-user" bind:value={wsl.user} placeholder="Default user" autocomplete="off" spellcheck="false" />
          </label>
          <label>
            Start folder
            <input id="wsl-start" bind:value={wsl.startDir} placeholder="~ (home)" autocomplete="off" spellcheck="false" aria-describedby="wsl-start-help" />
          </label>
          <small id="wsl-start-help">A folder in the distribution, like ~/projects. Home is used when it doesn't exist.</small>
        {:else if kindType === "k8s_context"}
          <label>
            Context
            <input
              id="k8s-context"
              list={ctxField.error ? undefined : "k8s-contexts"}
              bind:value={k8s.context}
              placeholder={ctxField.loading ? "Loading contexts…" : "Current context"}
              autocomplete="off"
              spellcheck="false"
              aria-describedby={ctxField.error ? "k8s-context-error" : undefined}
            />
            {#if !ctxField.error}
              <datalist id="k8s-contexts">
                {#each ctxField.options as c (c)}<option value={c}></option>{/each}
              </datalist>
            {/if}
          </label>
          {#if ctxField.error}<small id="k8s-context-error">{ctxField.error}</small>{/if}
          <label>
            Namespace
            <input id="k8s-namespace" bind:value={k8s.namespace} placeholder="All namespaces" autocomplete="off" spellcheck="false" />
          </label>
          {#if k8sHost}
            <label class="check">
              <input id="k8s-sudo" type="checkbox" bind:checked={k8s.sudo} aria-describedby="k8s-sudo-help" />
              Use sudo (passwordless)
            </label>
            <small id="k8s-sudo-help">Runs kubectl with sudo -n on {k8sHost.name}, for a kubeconfig only root may read (k3s).</small>
          {/if}
        {:else if kindType === "rdp"}
          <div class="row">
            <label class="grow">
              Host
              <input id="rdp-host" bind:value={rdp.host} placeholder="win11.local or 10.0.0.5" autocomplete="off" spellcheck="false" />
            </label>
            <label class="port">
              Port
              <input id="rdp-port" type="number" min="1" max="65535" bind:value={rdp.port} />
            </label>
          </div>
          {#if k8sHost}<small>Connects through {k8sHost.name}: the host and port as {k8sHost.name} sees them.</small>{/if}
          <label>
            User
            <input id="rdp-user" bind:value={rdp.user} placeholder="user, DOMAIN\user or user@domain" autocomplete="off" spellcheck="false" />
          </label>
          <label>
            Domain
            <input id="rdp-domain" bind:value={rdp.domain} placeholder="Optional" autocomplete="off" spellcheck="false" />
          </label>
          <label>
            Password
            <input
              id="rdp-password"
              type="password"
              bind:value={rdp.password}
              autocomplete="new-password"
              placeholder={savedRdp?.password ? "Leave empty to keep the saved password" : "Leave empty to be asked when connecting"}
            />
          </label>
          {#if savedRdp?.password}
            <label class="check">
              <input id="rdp-forget" type="checkbox" bind:checked={rdp.forget} />
              Forget the saved password
            </label>
          {/if}
          <label>
            Resolution
            <select id="rdp-resolution" bind:value={rdp.fixed}>
              <option value={false}>Fit to tab</option>
              <option value={true}>Fixed</option>
            </select>
          </label>
          {#if rdp.fixed}
            <div class="row">
              <label class="grow">
                Width
                <input id="rdp-width" type="number" min="200" max="8192" bind:value={rdp.width} />
              </label>
              <label class="grow">
                Height
                <input id="rdp-height" type="number" min="200" max="8192" bind:value={rdp.height} />
              </label>
            </div>
          {/if}
        {:else if kindType === "port_forward"}
          {@const via = forwardHost?.name ?? "the SSH host"}
          <fieldset class="directions">
            <legend>Direction</legend>
            <label class="check">
              <input type="radio" name="forward-direction" value="local" checked={forward.direction === "local"} onchange={() => setDirection("local")} />
              Local
            </label>
            <label class="check">
              <input type="radio" name="forward-direction" value="remote" checked={forward.direction === "remote"} onchange={() => setDirection("remote")} />
              Remote
            </label>
            <label class="check">
              <input type="radio" name="forward-direction" value="dynamic" checked={forward.direction === "dynamic"} onchange={() => setDirection("dynamic")} />
              Dynamic (SOCKS)
            </label>
          </fieldset>
          <fieldset>
            <legend>
              {forward.direction === "local"
                ? "Listen on this computer"
                : forward.direction === "remote"
                  ? `Listen on ${via}`
                  : "SOCKS proxy on this computer"}
            </legend>
            <div class="row">
              <label class="grow">
                Address
                <input
                  id="forward-bind-address"
                  bind:value={forward.bindAddress}
                  placeholder={defaultBind(forward.direction)}
                  autocomplete="off"
                  spellcheck="false"
                  aria-describedby={forwardWarning ? "forward-bind-warning" : undefined}
                />
              </label>
              <label class="port">
                Port
                <input id="forward-bind-port" type="number" min="1" max="65535" bind:value={forward.bindPort} />
              </label>
            </div>
            {#if forwardWarning}<small id="forward-bind-warning" class="warning">{forwardWarning}</small>{/if}
          </fieldset>
          {#if forward.direction !== "dynamic"}
            <fieldset>
              <legend>{forward.direction === "local" ? `Forward to, as ${via} sees it` : "Forward to, as this computer sees it"}</legend>
              <div class="row">
                <label class="grow">
                  Host
                  <input id="forward-target-host" bind:value={forward.targetHost} placeholder="db or 10.0.0.5" autocomplete="off" spellcheck="false" />
                </label>
                <label class="port">
                  Port
                  <input id="forward-target-port" type="number" min="1" max="65535" bind:value={forward.targetPort} />
                </label>
              </div>
            </fieldset>
          {/if}
        {:else if kindType === "ssh"}
          <div class="row">
            <label class="grow">
              Host
              <input id="ssh-host" bind:value={ssh.host} placeholder="nas.local or 10.0.0.5" autocomplete="off" spellcheck="false" />
            </label>
            <label class="port">
              Port
              <input id="ssh-port" type="number" min="1" max="65535" bind:value={ssh.port} />
            </label>
          </div>
          <label>
            User
            <input id="ssh-user" bind:value={ssh.user} placeholder="root" autocomplete="off" spellcheck="false" />
          </label>
          <label>
            Sign in with
            <select id="ssh-method" bind:value={ssh.method}>
              <option value="password">Password</option>
              <option value="key">SSH key from the vault</option>
              <option value="agent">SSH agent</option>
            </select>
          </label>
          {#if ssh.method === "password"}
            <label>
              Password
              <input
                id="ssh-password"
                type="password"
                bind:value={ssh.password}
                autocomplete="new-password"
                placeholder={savedPassword ? "Leave empty to keep the saved password" : ""}
              />
            </label>
          {:else if ssh.method === "key"}
            <div class="row end">
              <label class="grow">
                Key
                <select id="ssh-key" bind:value={ssh.keyId}>
                  <option value="" disabled>{keys.length ? "Choose a key" : "No keys yet"}</option>
                  {#each keys as k (k.id)}
                    <option value={k.id}>{k.label} ({k.algorithm})</option>
                  {/each}
                </select>
              </label>
              <button type="button" onclick={() => (managingKeys = true)}>Manage keys…</button>
            </div>
          {:else}
            <small>Uses the keys of the running SSH agent: the Windows OpenSSH agent or Pageant, or <code>SSH_AUTH_SOCK</code> on Linux.</small>
          {/if}
        {/if}
      {:else}
        <p>This entry type can't be edited in this version yet.</p>
      {/if}
      {#if localError ?? error}<div class="error" role="alert">{localError ?? error}</div>{/if}
      <div class="buttons">
        {#if !isNew}
          <button type="button" class="danger" class:armed={confirmDelete} onclick={remove}>
            {confirmDelete ? "Delete?" : "Delete"}
          </button>
        {/if}
        <span class="spacer"></span>
        <button type="button" onclick={onCancel} data-autofocus>Cancel</button>
        {#if editable}<button type="submit" class="primary" disabled={busy}>Save</button>{/if}
      </div>
      <div class="sr-only" role="status">{confirmDelete ? "Press Delete again to delete this entry." : ""}</div>
    </form>
  </div>
</Modal>

{#if managingKeys}
  <KeyManager
    onClose={() => {
      managingKeys = false;
      loadKeys();
    }}
  />
{/if}

<style>
  .backdrop {
    position: fixed;
    inset: 0;
    display: grid;
    place-items: center;
    background: var(--scrim);
    backdrop-filter: blur(var(--scrim-blur));
    z-index: 5;
  }
  .card {
    width: 440px;
    max-width: calc(100vw - 32px);
    display: grid;
    gap: 12px;
    padding: 24px;
    background: var(--bg-raised);
    backdrop-filter: blur(var(--popup-blur));
    border: 1px solid var(--border);
    border-radius: var(--radius-lg);
    box-shadow: 0 16px 48px rgba(0, 0, 0, 0.45);
  }
  h3 {
    margin: 0;
  }
  small {
    color: var(--text-dim);
  }
  code {
    font-family: var(--font-mono);
    font-size: 12px;
  }
  p {
    margin: 0;
    color: var(--text-dim);
  }
  .row {
    display: flex;
    gap: 10px;
  }
  .row.end {
    align-items: flex-end;
  }
  .check {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .check input {
    width: auto;
    margin: 0;
  }
  .grow {
    flex: 1;
    min-width: 0;
  }
  .port {
    width: 90px;
  }
  .buttons {
    display: flex;
    gap: 8px;
  }
  .spacer {
    flex: 1;
  }
  .danger.armed {
    border-color: var(--danger);
  }
  fieldset {
    display: grid;
    gap: 8px;
    margin: 0;
    padding: 0;
    border: none;
  }
  legend {
    padding: 0;
    margin-bottom: 6px;
    color: var(--text-dim);
    font-size: 12px;
  }
  .directions {
    display: flex;
    flex-wrap: wrap;
    gap: 16px;
  }
  .directions legend {
    width: 100%;
  }
  .warning {
    color: var(--danger);
  }
</style>
