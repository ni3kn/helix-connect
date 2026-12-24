# Security Policy

## Supported Versions

Security fixes are released on the latest `v1.x` release. Older versions are not maintained.

## Reporting a Vulnerability

Please **do not** open a public GitHub issue for security vulnerabilities.

Report vulnerabilities privately through [GitHub Private Vulnerability Reporting](https://github.com/ni3kn/helix-connect/security/advisories/new). Include:

- Affected version and platform (Windows / Linux)
- Steps to reproduce or a proof of concept
- Impact assessment (what an attacker can read, modify, or execute)

You can expect an initial acknowledgement within 7 days.

## Scope & Known Limitations

- **Installers:** Windows `.msi` installers are not Authenticode-signed in `v1.x`. Verify downloads against `SHA256SUMS.txt` and GitHub build provenance attestations. In-app updates are cryptographically verified with Tauri's Ed25519 signing key.
- **Git sync history:** Git stores previous encrypted vault snapshots. Changing the master password re-wraps the vault key for new commits but does not make older Git history unreadable to someone who already obtained both the repository history and the previous password. If a repository and password are compromised, create a new repository and rotate stored host credentials.
- **Snippets / script runner:** Running a snippet intentionally executes shell commands on the selected hosts. Review snippets before running them, especially after syncing from a shared repository.
