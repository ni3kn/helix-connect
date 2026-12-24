//! The runner for the `git` CLI. Every call gets the same fixed `-c` flags and
//! environment; network calls (fetch, push, ls-remote) get the token through
//! `GIT_ASKPASS` and a timeout after which the whole process tree is killed.

use std::path::{Path, PathBuf};
use std::time::Duration;

use helix_shell::{LocalHost, Process, ShellError};
use secrecy::{ExposeSecret, SecretString};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

/// The oldest Git that sync supports.
pub const MIN_VERSION: (u32, u32) = (2, 39);
/// A fetch, push or ls-remote that takes longer is killed (with what it started).
pub const NETWORK_TIMEOUT: Duration = Duration::from_secs(60);
/// Local git commands also get a bounded deadline so corrupt/huge repos cannot hang forever.
pub const LOCAL_TIMEOUT: Duration = Duration::from_secs(120);
/// Maximum stdout bytes read from a single git invocation (prevents OOM from huge blobs).
pub const MAX_STDOUT_BYTES: usize = 64 * 1024 * 1024;
/// Set to `1` for the askpass process: helix-app then answers the prompt and exits.
pub const ASKPASS_ENV: &str = "HELIX_ASKPASS";
/// The token, for the askpass process only.
pub const TOKEN_ENV: &str = "HELIX_GIT_TOKEN";
/// Expected `https://host[:port]` origin for the askpass process.
pub const ORIGIN_ENV: &str = "HELIX_GIT_ORIGIN";
/// Longest stderr kept in an error message.
const MAX_MESSAGE: usize = 600;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GitError {
    /// `git` is not installed or older than `MIN_VERSION`.
    #[error("Sync needs Git 2.39 or newer. Install Git and restart Helix.")]
    Missing,
    /// HTTP 401/403: the token is wrong, expired or lacks rights.
    #[error("The repository refused the token. Check it under Change token.")]
    AuthFailed,
    /// DNS, connect, TLS or a timeout. `detail` is git's message (no user info).
    #[error("Could not reach the repository: {detail}")]
    Offline { detail: String },
    /// A push that is not a fast-forward: another device pushed first.
    #[error("The repository changed meanwhile")]
    Rejected,
    /// A fetch of `main` from a repository that has no `main` (an empty one).
    #[error("The repository has no main branch")]
    NoBranch,
    #[error("Cancelled")]
    Cancelled,
    /// Anything else: git's stderr without user info.
    #[error("{0}")]
    Failed(String),
}

pub type Result<T> = std::result::Result<T, GitError>;

/// What a finished git call printed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GitOutput {
    /// The exit code; `None` when killed by a signal.
    pub status: Option<i32>,
    pub stdout: Vec<u8>,
    /// Already scrubbed of URL user info and the token.
    pub stderr: String,
}

impl GitOutput {
    pub fn success(&self) -> bool {
        self.status == Some(0)
    }

    /// stdout as text, without the trailing newline.
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).trim_end().to_string()
    }
}

/// How to run `git`. Cheap to clone.
#[derive(Debug, Clone)]
pub struct Git {
    program: String,
    askpass: Option<PathBuf>,
    allow_file: bool,
    ca_file: Option<PathBuf>,
    env: Vec<(String, String)>,
    timeout: Duration,
}

impl Default for Git {
    fn default() -> Self {
        Self::new()
    }
}

impl Git {
    /// `git` from `PATH`, without askpass (no network auth).
    pub fn new() -> Self {
        Self {
            program: "git".into(),
            askpass: None,
            allow_file: false,
            ca_file: None,
            env: Vec::new(),
            timeout: NETWORK_TIMEOUT,
        }
    }

    /// The program git starts for the user name and password (helix-app itself).
    pub fn askpass(mut self, program: PathBuf) -> Self {
        self.askpass = Some(program);
        self
    }

    /// Another `git` binary (tests: a missing one).
    pub fn program(mut self, program: impl Into<String>) -> Self {
        self.program = program.into();
        self
    }

    /// Only for tests: also allow `file://` remotes.
    pub fn allow_file_protocol(mut self) -> Self {
        self.allow_file = true;
        self
    }

    /// Only for tests: trust the CA (or self-signed certificate) in this PEM file.
    pub fn ca_file(mut self, path: PathBuf) -> Self {
        self.ca_file = Some(path);
        self
    }

    /// Only for tests: an extra environment variable for every call
    /// (e.g. `GIT_CONFIG_GLOBAL`, to keep the user's global config out).
    pub fn env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }

    /// Only for tests: a shorter network timeout.
    pub fn network_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// The installed version; `Missing` when there is no git or it is older than 2.30.
    pub fn version(&self) -> Result<(u32, u32, u32)> {
        let out = self.exec(None, &["--version"], None, None)?;
        let version = parse_version(&out.text()).ok_or(GitError::Missing)?;
        if (version.0, version.1) < MIN_VERSION {
            return Err(GitError::Missing);
        }
        Ok(version)
    }

    /// The `-c` flags every call gets; `dir` is the repository's work tree.
    pub fn flags(&self, dir: Option<&Path>) -> Vec<String> {
        // A directory that is never created: no hook runs, not even one from a global
        // `core.hooksPath`. (An empty value is undocumented.)
        let hooks = match dir {
            Some(dir) => absolute(dir).join(".git").join("helix-no-hooks"),
            None => std::env::temp_dir().join("helix-no-hooks"),
        };
        let mut settings = vec![
            // Empty: resets the helper list, so no Credential Manager stores or asks.
            "credential.helper=".to_string(),
            "core.autocrlf=false".to_string(),
            format!("core.hooksPath={}", hooks.display()),
            "protocol.allow=never".to_string(),
            "protocol.https.allow=always".to_string(),
            "http.sslVerify=true".to_string(),
            "user.name=Helix".to_string(),
            "user.email=helix@local".to_string(),
            "init.defaultBranch=main".to_string(),
            "commit.gpgsign=false".to_string(),
            // No daemon or background gc that keeps the vault folder open (the clone
            // renames it).
            "core.fsmonitor=false".to_string(),
            "gc.autoDetach=false".to_string(),
            "maintenance.autoDetach=false".to_string(),
        ];
        if self.allow_file {
            settings.push("protocol.file.allow=always".to_string());
        }
        if let Some(ca) = &self.ca_file {
            if cfg!(windows) {
                // schannel ignores sslCAInfo.
                settings.push("http.sslBackend=openssl".to_string());
            }
            settings.push(format!("http.sslCAInfo={}", ca.display()));
        }
        settings
            .into_iter()
            .flat_map(|s| ["-c".to_string(), s])
            .collect()
    }

    /// A local command in `dir`; a non-zero exit is an error.
    pub fn run(&self, dir: &Path, args: &[&str]) -> Result<GitOutput> {
        checked(self.exec(Some(dir), args, None, None)?)
    }

    /// A local command in `dir` whose exit code the caller reads (`merge-base`).
    pub fn run_status(&self, dir: &Path, args: &[&str]) -> Result<GitOutput> {
        self.exec(Some(dir), args, None, None)
    }

    /// `run` with `input` on stdin (`cat-file --batch`).
    pub fn run_input(&self, dir: &Path, args: &[&str], input: &[u8]) -> Result<GitOutput> {
        checked(self.exec(Some(dir), args, Some(input), None)?)
    }

    /// A network command (fetch, push, ls-remote): askpass answers with `token`, it is
    /// killed after the timeout or when `cancel` fires. A non-zero exit is classified.
    pub fn run_network(
        &self,
        dir: &Path,
        args: &[&str],
        token: Option<&SecretString>,
        cancel: &CancellationToken,
    ) -> Result<GitOutput> {
        let out = self.exec(Some(dir), args, None, Some((token, cancel)))?;
        if out.success() {
            Ok(out)
        } else {
            Err(classify(&out.stderr))
        }
    }

    fn exec(
        &self,
        dir: Option<&Path>,
        args: &[&str],
        input: Option<&[u8]>,
        network: Option<(Option<&SecretString>, &CancellationToken)>,
    ) -> Result<GitOutput> {
        let mut argv = vec![self.program.clone()];
        if let Some(dir) = dir {
            argv.push("-C".into());
            argv.push(dir.display().to_string());
        }
        argv.extend(self.flags(dir));
        argv.extend(args.iter().map(|a| a.to_string()));

        let mut env: Vec<(String, String)> = vec![
            ("GIT_TERMINAL_PROMPT".into(), "0".into()),
            // Isolate from user/system git config and inherited TLS/command overrides.
            ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
            ("GIT_CONFIG_GLOBAL".into(), null_device().into()),
            ("GIT_CONFIG_COUNT".into(), "0".into()),
            ("GIT_CONFIG_PARAMETERS".into(), String::new()),
            ("GIT_SSL_NO_VERIFY".into(), "false".into()),
            ("GIT_SSH_COMMAND".into(), String::new()),
            ("GIT_PROXY_COMMAND".into(), String::new()),
            ("GIT_EXTERNAL_DIFF".into(), String::new()),
            // English messages: errors are classified by their text.
            ("LC_ALL".into(), "C".into()),
            ("LANGUAGE".into(), "C".into()),
        ];
        let mut token_text = None;
        if let Some((token, _)) = network {
            if let Some(askpass) = &self.askpass {
                env.push(("GIT_ASKPASS".into(), askpass.display().to_string()));
                env.push((ASKPASS_ENV.into(), "1".into()));
            }
            if let Some(origin) = args.iter().find_map(|a| url_origin(a)) {
                env.push((ORIGIN_ENV.into(), origin));
            }
            if let Some(token) = token {
                env.push((TOKEN_ENV.into(), token.expose_secret().to_string()));
                token_text = Some(token.expose_secret());
            }
        }
        env.extend(self.env.iter().cloned());
        let host = LocalHost::with_env(env);

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| GitError::Failed(format!("Could not start git: {e}")))?;
        let timeout = match network {
            Some(_) => self.timeout,
            None => LOCAL_TIMEOUT,
        };
        let cancel = network.map(|(_, cancel)| cancel.clone());
        let (status, stdout, stderr) = runtime.block_on(async {
            let process = host.spawn(&argv).await.map_err(|e| match e {
                ShellError::NotFound(_) => GitError::Missing,
                e => GitError::Failed(format!("Could not start git: {e}")),
            })?;
            let run = collect(process, input);
            let expired = tokio::time::sleep(timeout);
            let cancelled = async {
                match &cancel {
                    Some(c) => c.cancelled().await,
                    None => std::future::pending().await,
                }
            };
            // Dropping `run` kills git and everything it started (job object or
            // process group, see helix-shell).
            tokio::select! {
                out = run => out,
                () = expired => Err(GitError::Offline {
                    detail: format!("no answer within {} s", timeout.as_secs()),
                }),
                () = cancelled => Err(GitError::Cancelled),
            }
        })?;
        Ok(GitOutput {
            status,
            stdout,
            stderr: scrub(&String::from_utf8_lossy(&stderr), token_text),
        })
    }
}

/// Feeds `input`, reads stdout to the end and waits for the exit.
async fn collect(
    process: Process,
    input: Option<&[u8]>,
) -> Result<(Option<i32>, Vec<u8>, Vec<u8>)> {
    let Process {
        stdin,
        stdout,
        done,
    } = process;
    let write = async move {
        if let Some(mut stdin) = stdin {
            if let Some(input) = input {
                // git may stop reading early; its exit code says what went wrong.
                let _ = stdin.write_all(input).await;
            }
            let _ = stdin.shutdown().await;
        }
    };
    let read = async {
        let mut buf = Vec::new();
        let mut limited = stdout.take((MAX_STDOUT_BYTES + 1) as u64);
        limited.read_to_end(&mut buf).await.map(|_| buf)
    };
    let ((), out) = tokio::join!(write, read);
    let out = out.map_err(|e| GitError::Failed(format!("Could not read git's output: {e}")))?;
    if out.len() > MAX_STDOUT_BYTES {
        return Err(GitError::Failed(format!(
            "git output exceeded {} MiB limit",
            MAX_STDOUT_BYTES / (1024 * 1024)
        )));
    }
    let done = done
        .await
        .map_err(|e| GitError::Failed(format!("git failed: {e}")))?;
    Ok((done.status, out, done.stderr))
}

fn checked(out: GitOutput) -> Result<GitOutput> {
    if out.success() {
        Ok(out)
    } else {
        Err(GitError::Failed(message(&out.stderr)))
    }
}

fn absolute(dir: &Path) -> PathBuf {
    std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf())
}

fn null_device() -> &'static str {
    if cfg!(windows) { "NUL" } else { "/dev/null" }
}

/// Normalized `https://host[:port]` origin from an `https://` URL (stripping any
/// userinfo, path, query or fragment); `None` for non-HTTPS or malformed URLs.
pub fn url_origin(url: &str) -> Option<String> {
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let rest = url
        .get(..8)
        .filter(|s| s.eq_ignore_ascii_case("https://"))
        .map(|_| &url[8..])?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host_port = match authority.rfind('@') {
        Some(at) => &authority[at + 1..],
        None => authority,
    };
    if host_port.is_empty() || host_port.starts_with(':') {
        return None;
    }
    Some(format!("https://{}", host_port.to_ascii_lowercase()))
}

/// `git version 2.45.1.windows.1` → (2, 45, 1).
pub fn parse_version(text: &str) -> Option<(u32, u32, u32)> {
    let rest = text.trim().strip_prefix("git version ")?;
    let mut parts = rest.split(|c: char| !c.is_ascii_digit());
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    Some((major, minor, patch))
}

/// Stderr texts (git 2.45, curl) per class. Checked in this order.
const AUTH: &[&str] = &[
    "Authentication failed",
    "returned error: 401",
    "returned error: 403",
    "could not read Username",
    "could not read Password",
    "HTTP Basic: Access denied",
];
const OFFLINE: &[&str] = &[
    "Could not resolve host",
    "Could not resolve proxy",
    "Failed to connect to",
    "Couldn't connect to server",
    "Connection timed out",
    "Operation timed out",
    "Connection refused",
    "Connection reset",
    "Network is unreachable",
    "No route to host",
    "Empty reply from server",
    "SSL certificate problem",
    "SSL connect error",
    "SSL_connect",
    "SSL_ERROR",
    "schannel:",
    "gnutls_handshake",
    "server certificate verification failed",
];

/// Sorts a failed network call's (scrubbed) stderr into a `GitError`.
pub fn classify(stderr: &str) -> GitError {
    let has = |needles: &[&str]| needles.iter().any(|n| stderr.contains(n));
    if has(AUTH) {
        GitError::AuthFailed
    } else if has(OFFLINE) {
        GitError::Offline {
            detail: message(stderr),
        }
    } else if stderr.contains("[rejected]") {
        // " ! [rejected]  main -> main (fetch first)" or "(non-fast-forward)". Not
        // "[remote rejected]": a server hook said no, retrying will not help.
        GitError::Rejected
    } else if stderr.contains("couldn't find remote ref") {
        GitError::NoBranch
    } else {
        GitError::Failed(message(stderr))
    }
}

/// The lines worth showing: the `fatal:`/`error:` ones when there are any, else all,
/// cut to `MAX_MESSAGE` characters.
fn message(stderr: &str) -> String {
    let lines: Vec<&str> = stderr
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let important: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|l| l.starts_with("fatal:") || l.starts_with("error:"))
        .collect();
    let chosen = if important.is_empty() {
        lines
    } else {
        important
    };
    let text = chosen
        .iter()
        .map(|l| {
            l.strip_prefix("fatal: ")
                .or_else(|| l.strip_prefix("error: "))
                .unwrap_or(l)
        })
        .collect::<Vec<_>>()
        .join("\n");
    if text.chars().count() > MAX_MESSAGE {
        let cut: String = text.chars().take(MAX_MESSAGE).collect();
        format!("{cut}…")
    } else if text.is_empty() {
        "git failed without a message".to_string()
    } else {
        text
    }
}

/// Removes the user info from every URL (`https://user:token@host` → `https://host`)
/// and every occurrence of `token`.
pub fn scrub(text: &str, token: Option<&str>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find("://") {
        let (head, tail) = rest.split_at(i + 3);
        out.push_str(head);
        let end = tail
            .find(|c: char| {
                matches!(c, '/' | '\'' | '"' | '<' | '>' | '?' | '#') || c.is_whitespace()
            })
            .unwrap_or(tail.len());
        let authority = &tail[..end];
        out.push_str(match authority.rfind('@') {
            Some(at) => &authority[at + 1..],
            None => authority,
        });
        rest = &tail[end..];
    }
    out.push_str(rest);
    match token {
        Some(token) if !token.is_empty() => out.replace(token, "***"),
        _ => out,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_parsed() {
        assert_eq!(
            parse_version("git version 2.45.1.windows.1\n"),
            Some((2, 45, 1))
        );
        assert_eq!(
            parse_version("git version 2.39.3 (Apple Git-145)"),
            Some((2, 39, 3))
        );
        assert_eq!(parse_version("git version 2.30"), Some((2, 30, 0)));
        assert_eq!(parse_version("hg version 6"), None);
        assert_eq!(parse_version(""), None);
    }

    #[test]
    fn user_info_and_token_are_scrubbed() {
        assert_eq!(
            scrub(
                "fatal: unable to access 'https://oauth2:s3cret@git.example.com/v.git/': 403",
                None
            ),
            "fatal: unable to access 'https://git.example.com/v.git/': 403"
        );
        assert_eq!(
            scrub("Password for 'https://oauth2@127.0.0.1:52410': ", None),
            "Password for 'https://127.0.0.1:52410': "
        );
        // A token with an @ in it: the last @ ends the user info.
        assert_eq!(
            scrub("https://a:b@c@host:8443/x and http://plain/y", None),
            "https://host:8443/x and http://plain/y"
        );
        assert_eq!(scrub("no url here", None), "no url here");
        assert_eq!(
            scrub("echo tok123 leaked", Some("tok123")),
            "echo *** leaked"
        );
        assert_eq!(scrub("https://u@h", Some("")), "https://h");
    }

    #[test]
    fn measured_messages_are_classified() {
        let auth = [
            "fatal: Authentication failed for 'https://127.0.0.1:52410/vault.git/'",
            "fatal: unable to access 'https://h/forbidden/x.git/': The requested URL returned error: 403",
            "fatal: could not read Username for 'https://127.0.0.1:52410': terminal prompts disabled",
        ];
        for text in auth {
            assert_eq!(classify(text), GitError::AuthFailed, "{text}");
        }
        let offline = [
            "fatal: unable to access 'https://h/v.git/': SSL certificate problem: self-signed certificate",
            "fatal: unable to access 'https://h/v.git/': schannel: SEC_E_UNTRUSTED_ROOT (0x80090325) - The certificate chain was issued by an authority that is not trusted.",
            "fatal: unable to access 'https://nonexistent.invalid/x.git/': Could not resolve host: nonexistent.invalid",
            "fatal: unable to access 'https://127.0.0.1:1/x.git/': Failed to connect to 127.0.0.1 port 1 after 2101 ms: Couldn't connect to server",
        ];
        for text in offline {
            assert!(matches!(classify(text), GitError::Offline { .. }), "{text}");
        }
        let rejected = "To file:///r/bare.git\n ! [rejected]        main -> main (fetch first)\nerror: failed to push some refs to 'file:///r/bare.git'\nhint: Updates were rejected";
        assert_eq!(classify(rejected), GitError::Rejected);
        assert_eq!(
            classify(
                " ! [remote rejected] main -> main (pre-receive hook declined)\nerror: failed to push some refs to 'x'"
            ),
            GitError::Failed("failed to push some refs to 'x'".into())
        );
        assert_eq!(
            classify("fatal: couldn't find remote ref refs/heads/main"),
            GitError::NoBranch
        );
        assert_eq!(
            classify("fatal: repository 'https://h/nope.git/' not found"),
            GitError::Failed("repository 'https://h/nope.git/' not found".into())
        );
    }

    #[test]
    fn messages_keep_the_fatal_lines_and_are_bounded() {
        assert_eq!(message("hint: x\nfatal: boom\n"), "boom");
        assert_eq!(message("just this\n"), "just this");
        assert_eq!(message(""), "git failed without a message");
        assert!(message(&"x".repeat(2000)).chars().count() <= MAX_MESSAGE + 1);
    }

    #[test]
    fn every_call_gets_the_fixed_flags() {
        let flags = Git::new().flags(Some(Path::new("vault")));
        let settings: Vec<&str> = flags
            .chunks(2)
            .map(|pair| {
                assert_eq!(pair[0], "-c");
                pair[1].as_str()
            })
            .collect();
        for expected in [
            "credential.helper=",
            "core.autocrlf=false",
            "protocol.allow=never",
            "protocol.https.allow=always",
            "http.sslVerify=true",
            "user.name=Helix",
            "user.email=helix@local",
            "init.defaultBranch=main",
            "commit.gpgsign=false",
        ] {
            assert!(settings.contains(&expected), "{expected} missing");
        }
        let hooks = settings
            .iter()
            .find_map(|s| s.strip_prefix("core.hooksPath="))
            .unwrap();
        assert!(Path::new(hooks).is_absolute());
        assert!(hooks.ends_with("helix-no-hooks"));
        assert!(!settings.iter().any(|s| s.starts_with("protocol.file")));
        let test = Git::new()
            .allow_file_protocol()
            .ca_file(PathBuf::from("ca.pem"))
            .flags(None);
        assert!(test.contains(&"protocol.file.allow=always".to_string()));
        assert!(test.contains(&"http.sslCAInfo=ca.pem".to_string()));
    }

    #[test]
    fn a_missing_git_is_git_missing() {
        let git = Git::new().program("helix-no-such-git");
        assert_eq!(git.version(), Err(GitError::Missing));
    }

    #[test]
    fn url_origin_normalizes_https_and_rejects_others() {
        assert_eq!(
            url_origin("https://Git.Example.com/team/vault.git").as_deref(),
            Some("https://git.example.com")
        );
        assert_eq!(
            url_origin("https://oauth2@127.0.0.1:8443/v.git?x=1").as_deref(),
            Some("https://127.0.0.1:8443")
        );
        assert_eq!(url_origin("http://git.example.com/v.git"), None);
        assert_eq!(url_origin("https://"), None);
        assert_eq!(url_origin("https://:443/v.git"), None);
    }
}
