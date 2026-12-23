<p align="center">
  <img src="app/src-tauri/icons/icon.png" width="96" height="96" alt="Helix logo">
</p>

<h1 align="center">Helix</h1>

<p align="center">
  <b>One desktop connection manager for SSH, SFTP, RDP, and nested containers.</b><br>
  Hosts, secrets, snippets, and port forwards in an encrypted vault with optional Git sync.<br>
  Built with Rust and Tauri 2 for Windows and Linux.
</p>

<p align="center">
  <img alt="Windows 10 and 11 (x64)" src="https://img.shields.io/badge/Windows-10_%7C_11_(x64)-0f141e?labelColor=090c12">
  <img alt="Linux (.deb and AppImage)" src="https://img.shields.io/badge/Linux-.deb_%7C_AppImage-0f141e?labelColor=090c12">
  <img alt="Built with Rust and Tauri 2" src="https://img.shields.io/badge/Rust_%2B_Tauri_2-38bdf8?labelColor=090c12">
  <a href="LICENSE"><img alt="License: Apache-2.0 with Commons Clause" src="https://img.shields.io/badge/license-Apache--2.0_%2B_Commons_Clause-0f141e?labelColor=090c12"></a>
</p>

<p align="center">
  <a href="https://github.com/ni3kn/helix-connect/releases/latest"><img alt="Download for Windows (.msi)" src="https://img.shields.io/badge/Download_for_Windows_(.msi)-38bdf8?style=for-the-badge&logo=windows11&logoColor=090c12"></a>
  <a href="https://github.com/ni3kn/helix-connect/releases/latest"><img alt="Download for Linux (.deb / .AppImage)" src="https://img.shields.io/badge/Download_for_Linux_(.deb_%2F_AppImage)-131a26?style=for-the-badge&logo=linux&logoColor=white"></a>
</p>

<table align="center">
  <tr>
    <td align="center" width="25%"><b>SSH · SFTP · RDP</b><br><sub>Terminals, dual-pane files, remote desktop &amp; jump hosts</sub></td>
    <td align="center" width="25%"><b>Docker · WSL · K8s</b><br><sub>Containers, distros &amp; pods in the same host tree</sub></td>
    <td align="center" width="25%"><b>Encrypted Vault</b><br><sub>Argon2id + XChaCha20-Poly1305, multi-vault &amp; Git sync</sub></td>
    <td align="center" width="25%"><b>Native &amp; Fast</b><br><sub>6 themes, pane splits, snippets &amp; port forwards</sub></td>
  </tr>
</table>

> [!NOTE]
> **Installers & Windows SmartScreen:** Download the `.msi` (Windows) or `.deb` / `.AppImage` (Linux) along with `SHA256SUMS.txt` from the [Releases](https://github.com/ni3kn/helix-connect/releases) page.
> The v1 installers are not code-signed, so Windows SmartScreen may warn when you run the MSI — choose **More info** → **Run anyway**.

---

<p align="center">
  <img src="docs/screenshots/terminal.png" alt="Helix: the host tree next to a terminal">
</p>

<p align="center">
  <img src="docs/screenshots/files.png" alt="Helix: local and remote files side by side">
</p>

## Features

### Connections & Nested Environments
- **SSH & Jump Hosts** — pooled SSH connections, password and key authentication, encrypted `known_hosts` inside the vault, and chained jump hosts.
- **Docker** — browse containers on **This computer** or under any SSH host (with optional passwordless `sudo -n docker`). Open a shell or browse container files over `docker exec`.
- **WSL (Windows)** — list distributions with their state, launch terminals (starting stopped distros automatically), browse files via `wsl.exe --exec`, or save a distro as a host with custom user and start folder.
- **Kubernetes** — browse kubeconfig contexts, namespaces, and pods (locally or on an SSH host, including `sudo -n kubectl` for k3s). Open shells in running containers or browse files over `kubectl exec`.
- **Remote Desktop (RDP)** — connect to Windows or `xrdp` directly or through an SSH tunnel. Supports TLS and NLA (NTLM), dynamic tab resizing or fixed resolution, bidirectional text clipboard, server certificate trust in the vault, and a toolbar for `Ctrl+Alt+Del` / `Win` (`Ctrl+Alt+Home` returns keyboard focus to Helix). Kerberos-only servers, smartcards, and RD Gateway are not supported.

### Dual-Pane File Browser & Remote Editing
- **Side-by-side local & remote browsing** — open a file tab next to your terminals for SFTP, Docker containers, WSL, or Kubernetes pods. Copy/move with drag-and-drop, conflict prompts, and cancellable transfers.
- **Edit remote files in local apps** — double-click a remote file to open it locally; saving uploads it back automatically, prompting first if the server copy changed meanwhile. Permissions and symlinks (editing the target) are preserved.
- **Safety defaults** — executables and script-host files never auto-run (they open "Open with"). Drag remote files (up to 50 MB) straight out to Windows Explorer. Note: downloaded files carry no Mark-of-the-Web, so only open documents you trust.

### Port Forwards
- **Local (`-L`), Remote (`-R`), and Dynamic (`-D` SOCKS5)** forwards attached to SSH hosts, sharing the host's SSH connection without opening a tab.
- **Resilient** — automatic reconnect with backoff (1 s to 30 s) while keeping the listener open; forwards keep running when the vault locks and clean up on quit.
- **Dedicated Port Forwards view** — start, stop, cancel, retry, or dismiss forwards per host (including orphaned forwards removed by sync), with status bar indicator and lock-screen overview.

### Snippets & Parallel Script Runner
- **Reusable templates** — store `sh`, PowerShell (`pwsh` / Windows PowerShell), and `cmd` snippets in the vault with `{{var}}` and `{{var:default}}` placeholders (literal substitution, so Go templates like `{{.Names}}` keep working).
- **Terminal picker (`Ctrl+Shift+S`)** — paste into the active terminal (`Enter`) or paste and run (`Ctrl+Enter`).
- **Parallel runner** — run a snippet across up to 8 targets at once (local shells, SSH hosts, groups, WSL, Docker containers, Kubernetes pods) with per-target status, live combined output (up to 1 MB/target), individual or global cancel, host-key trust prompts, and one-click retry of failed targets.

### Encrypted Vault, Multi-Vault & Git Sync
- **Strong encryption** — hosts, passwords, SSH keys, snippets, and trusted host/RDP certificates are encrypted with **Argon2id + XChaCha20-Poly1305** and protected by auto-lock.
- **Multiple vaults** — each vault has its own master password and sync repository. Switch vaults from the status bar, command palette, or lock screen (automatically closing active sessions and forwards).
- **Optional Git sync** — sync encrypted vault files over HTTPS using any private Git repo (Git 2.30+ on `PATH`). Tokens stay encrypted locally and never enter `.git/config`. Syncs on unlock, 10 s after edits, every 5 min, and on demand, with three-way merge and a **Conflicts** resolver in the Sync dialog.

### Workspace & Appearance
- **Activity bar & Home** — switch between **Connections**, **Port Forwards**, **Snippets**, and **Sync**; open **Home** over running tabs for **Quick Connect**, **Pinned** hosts (synced via tags), and per-vault **Recent** hosts.
- **Command palette (`Ctrl+K`)** — fuzzy-search hosts and actions (`>` for actions only; Quick Connect for hosts only).
- **Pane splits** — split terminal tabs side-by-side (`Alt+Shift+=`) or stacked (`Alt+Shift+-`), split with another host, resize with mouse or `Alt+Shift+Arrows`, and zoom a pane (`Ctrl+Shift+Enter`).
- **6 themes** — **Mica**, **Mica Alt**, **Acrylic** (Dark / Light / System), **Graphite**, **Phosphor**, and **Obsidian**, plus independent terminal color schemes (Solarized, Dracula, Nord, Gruvbox, One Half Light), protocol-colored badges, indent guides, custom font/zoom, and screen reader mode.

## Planned

- **AI Agent Chat** — built-in opt-in assistant alongside your terminals to help troubleshoot output, explain errors, and draft commands or snippets across your hosts.
- **Enhanced pane splits** — broadcast input to all panes in a tab, split file browsers/RDP/script runner alongside terminals, and restore split layouts across restarts.

---

## Keyboard shortcuts

<details>
<summary><b>Show all keyboard shortcuts</b> (press <code>F1</code> in the app for the same list)</summary>

`Ctrl+W` is left alone so it never closes a tab by accident, and so is `Ctrl+B` (the tmux prefix and backward-char in shells).

| Keys | Action | Where |
| --- | --- | --- |
| Ctrl+Tab | Next tab | Everywhere |
| Ctrl+Shift+Tab | Previous tab | Everywhere |
| Ctrl+1 … Ctrl+9 | Go to tab 1 to 9 | Everywhere |
| Ctrl+Shift+W | Close pane or tab | Everywhere |
| Ctrl+F6 | Next area (activity bar, sidebar, tab bar, tab content, transfers) | Everywhere |
| Ctrl+Shift+F6 | Previous area | Everywhere |
| Ctrl+K | Command palette | Everywhere |
| F1 | Keyboard shortcuts | Everywhere |
| Ctrl+, | Settings | Everywhere |
| Ctrl+Shift+B | Toggle sidebar | Everywhere |
| Ctrl+= / Ctrl+- / Ctrl+0 | Zoom terminal in, out, reset | Everywhere |
| Ctrl+Shift+S | Paste a snippet | Terminal |
| Alt+Shift+= | Split right | Terminal |
| Alt+Shift+- | Split down | Terminal |
| Alt+Left / Alt+Right / Alt+Up / Alt+Down | Go to the pane on that side (with more than one pane) | Terminal |
| Alt+Shift+Left / Alt+Shift+Right / Alt+Shift+Up / Alt+Shift+Down | Resize the pane (with more than one pane) | Terminal |
| Ctrl+Shift+Enter | Zoom pane | Terminal |
| Enter / Space | Open terminal | Host list |
| Up / Down | Previous or next host | Host list |
| Home / End | First or last host | Host list |
| Right | Expand a group, or go to its first host | Host list |
| Left | Collapse a group, or go to its parent | Host list |
| A letter | Next host that starts with it | Host list |
| Enter | Paste into the active terminal, or else Run… | Snippet list |
| Up / Down | Previous or next snippet | Snippet list |
| Left / Right | Narrower or wider sidebar | Sidebar edge |
| Home / End | Narrowest or widest sidebar | Sidebar edge |
| Enter | Collapse the sidebar | Sidebar edge |
| Ctrl+Left / Ctrl+Right | Go to the other pane | File list |
| Ctrl+L / F4 | Type a path | File list |
| Enter | Open | File list |
| Backspace | Up one folder | File list |
| F5 | Copy to other side | File list |
| F6 | Move to other side | File list |
| F7 | New folder | File list |
| F2 | Rename | File list |
| Delete | Delete | File list |
| Ctrl+A | Select all | File list |
| Shift+F10 / Menu | Open the context menu | Menus |
| Up / Down | Previous or next item | Menus |
| Home / End | First or last item | Menus |
| A letter | Next item that starts with it | Menus |
| Escape | Close the menu | Menus |
| Ctrl+Alt+Home | Give the keyboard back to Helix (focus the tab bar) | Remote desktop |

Keys marked **Everywhere** are intercepted by Helix inside terminals too. While an RDP session has keyboard focus, keys go to the remote desktop until you press `Ctrl+Alt+Home`.

</details>

## Development & Reference

<details>
<summary><b>Building from source &amp; testing</b></summary>

### Requirements
- Rust stable (`rustup`); on Windows with Visual Studio C++ Build Tools
- Node.js 22+
- **Windows:** WebView2 (built into Windows 11)
- **Linux:** `libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev libssl-dev`

### Develop

```sh
cd app
npm install
npm run tauri dev
```

Use a throwaway vault during development so your real settings and vaults stay untouched:

```powershell
$env:HELIX_VAULT_DIR = "$env:TEMP\helix-dev-vault"; npm run tauri dev
```

### Test

```sh
cargo test --workspace
cd app && npm run check && npm test
```

SSH and SFTP tests run in-process with no Docker or system `sshd`. Additional opt-in integration tests (`--ignored`) cover live Docker, WSL, Kubernetes, IronRDP/xrdp, port forwards, parallel scripts, HTTPS Git sync, and Windows orphaned-conhost checks:

```sh
# Docker-backed live tests
cargo test -p helix-env -- --ignored
cargo test -p helix-shellfs --test live_docker -- --ignored
cargo test -p helix-ssh --test forward_live -- --ignored --test-threads=1
cargo test -p helix-scripts --test live -- --ignored --test-threads=1
cargo test -p helix-app --test sync_live -- --ignored --test-threads=1
cargo test -p helix-rdp --test xrdp -- --ignored

# Local IronRDP server / WSL / Kubernetes / Windows conhost
cargo test -p helix-rdp --test server -- --ignored
HELIX_WSL_DISTRO=Ubuntu cargo test -p helix-shellfs --test live_wsl -- --ignored
HELIX_K8S_CONTEXT=kind-helix cargo test -p helix-env --test k8s_live -- --ignored
HELIX_K8S_CONTEXT=kind-helix cargo test -p helix-shellfs --test live_k8s -- --ignored
cargo test -p helix-pty --test orphans -- --ignored
```

</details>

<details>
<summary><b>Releasing</b></summary>

Versions follow `X.Y.Z` (digits only, no prerelease suffix; MSI limits: major/minor ≤ 255, patch ≤ 65535) and are kept in sync across `Cargo.toml`, `app/src-tauri/tauri.conf.json`, and `app/package.json` (`npm run check-version` verifies them).

On a clean, up-to-date `main`:

```sh
cd app
npm run release -- 1.0.0 --dry-run   # preview changes
npm run release -- 1.0.0             # bump files, commit, and tag v1.0.0
git push origin main v1.0.0
```

Pushing `vX.Y.Z` triggers `.github/workflows/release.yml`: verifies version parity, builds and tests the Windows `.msi` and Linux `.deb` + `.AppImage`, generates `SHA256SUMS.txt`, and creates a **draft** GitHub Release ready for manual review and publishing.

</details>

<details>
<summary><b>Workspace layout</b></summary>

- `crates/helix-core` — node model and tree helpers
- `crates/helix-vault` — encrypted storage (Argon2id + XChaCha20-Poly1305)
- `crates/helix-pty` — local pseudo-terminals
- `crates/helix-ssh` — SSH authentication, `known_hosts`, shells, jump hosts, connection pool
- `crates/helix-fs` — filesystem trait, local disk, transfer engine (copy/move, conflicts, cancel)
- `crates/helix-sftp` — SFTP filesystem over pooled SSH connections
- `crates/helix-shell` — command and PTY execution (local or over SSH), POSIX quoting
- `crates/helix-shellfs` — container filesystem over `sh` scripts
- `crates/helix-env` — Docker, WSL, and Kubernetes discovery and commands
- `crates/helix-scripts` — snippet templates, dialect launchers, parallel runner
- `crates/helix-sync` — Git CLI vault sync, three-way merge, sync scheduler
- `crates/helix-rdp` — RDP client (TLS, NLA) over TCP or SSH tunnel
- `app/src-tauri` — thin Tauri 2 command layer
- `app/src` — Svelte 5 UI

</details>

---

## License

Helix is licensed under **Apache-2.0 with the Commons Clause**: you may use, fork, and modify it, but you may not sell the software or a hosted/consulting service substantially based on it. See [LICENSE](LICENSE), [NOTICE](NOTICE), and [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md) (also bundled inside the installers).
