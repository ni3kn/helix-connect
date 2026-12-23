//! WSL: `wsl.exe` commands, `wsl -l -v` parsing, error classification and the start
//! folder check. Pure apart from the helpers that run a command on a `CommandHost`;
//! compiles on every platform (the app decides whether WSL is available).

use helix_shell::{Command, CommandHost, Output, ShellError};
use serde::Serialize;

pub const WSL: &str = "wsl.exe";

/// Resolves `$1` to an absolute folder, or prints nothing when it is not one. `~` and
/// `~/` count from `$HOME`; a relative path is relative to the working directory, which
/// `--cd ~` makes `$HOME`.
pub const RESOLVE_START_DIR: &str = r#"case $1 in "~") d=$HOME ;; "~/"*) d=$HOME/${1#"~/"} ;; *) d=$1 ;; esac; [ -d "$d" ] && CDPATH= cd -- "$d" && pwd"#;

const DISTRO_NOT_FOUND: &str = "there is no distribution with the supplied name.";
const USER_NOT_FOUND: &str = "user not found.";
const ERROR_CODE: &str = "error code: wsl/";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Distro {
    pub name: String,
    /// As `wsl.exe` prints it (localized on a non-English Windows).
    pub state: String,
    pub version: u8,
    pub default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WslError {
    #[error("WSL isn't installed on this computer")]
    NotInstalled,
    #[error("there is no such WSL distribution")]
    DistroNotFound,
    #[error("the user does not exist in the distribution")]
    UserNotFound,
    #[error("WSL did not answer within 30 seconds")]
    Timeout,
    #[error("{0}")]
    Wsl(String),
}

/// `wsl.exe` writes UTF-16LE (older versions, or without `WSL_UTF8=1`) or UTF-8. UTF-8
/// from it never holds a NUL byte, so a BOM or any NUL means UTF-16LE. A lone last byte
/// (cut-off output) is dropped.
pub fn decode_output(bytes: &[u8]) -> String {
    let utf16 = bytes.starts_with(&[0xFF, 0xFE]) || bytes.contains(&0);
    if !utf16 {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    let body = bytes.strip_prefix(&[0xFF, 0xFE][..]).unwrap_or(bytes);
    let units: Vec<u16> = body
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    String::from_utf16_lossy(&units)
}

/// The distributions in `wsl -l -v` output. The first token is the name (without the `*`
/// default marker), the last is the version and everything between is the state (several
/// words in some languages). Lines without a numeric last token (headers, messages in
/// any language) are skipped.
pub fn parse_list(stdout: &[u8]) -> Vec<Distro> {
    decode_output(stdout)
        .lines()
        .filter_map(parse_line)
        .collect()
}

fn parse_line(line: &str) -> Option<Distro> {
    let mut tokens: Vec<&str> = line.split_whitespace().collect();
    let version: u8 = tokens.pop()?.parse().ok()?;
    let mut rest = tokens.into_iter();
    let mut first = rest.next()?;
    let mut default = false;
    if let Some(stripped) = first.strip_prefix('*') {
        default = true;
        first = stripped;
        if first.is_empty() {
            first = rest.next()?;
        }
    }
    let name = first.to_string();
    let state = rest.collect::<Vec<_>>().join(" ");
    if name.is_empty() || state.is_empty() {
        return None;
    }
    Some(Distro {
        name,
        state,
        version,
        default,
    })
}

/// WSL's rule for distribution names: letters, digits, `.`, `_` and `-`; never read as
/// an option.
pub fn valid_distro_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

/// A Linux user name for `wsl -u`: no spaces, never read as an option.
pub fn valid_user_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-' | '$'))
}

pub fn list_command() -> Command {
    Command::new([WSL, "-l", "-v"])
}

fn base_argv(distro: &str, user: Option<&str>) -> Vec<String> {
    let mut argv = vec![WSL.to_string(), "-d".into(), distro.into()];
    if let Some(user) = user {
        argv.push("-u".into());
        argv.push(user.into());
    }
    argv
}

/// `wsl.exe -d <distro> [-u <user>] --cd ~ --exec`: runs the rest without a shell,
/// starting in home (otherwise it would inherit Helix's Windows folder).
pub fn exec_prefix(distro: &str, user: Option<&str>) -> Vec<String> {
    let mut argv = base_argv(distro, user);
    argv.extend(["--cd", "~", "--exec"].map(String::from));
    argv
}

/// The login shell of the distribution in folder `cd` (absolute), or in home.
pub fn terminal_argv(distro: &str, user: Option<&str>, cd: Option<&str>) -> Vec<String> {
    let mut argv = base_argv(distro, user);
    argv.push("--cd".into());
    argv.push(cd.unwrap_or("~").into());
    argv
}

pub fn resolve_start_dir_argv(prefix: &[String], start_dir: &str) -> Vec<String> {
    let mut argv = prefix.to_vec();
    argv.extend(["sh", "-c", RESOLVE_START_DIR, "sh", start_dir].map(String::from));
    argv
}

/// WSL's own failure around a command (no such distribution or user, ...), or `None`
/// when the command inside the distribution failed by itself. WSL's errors come on
/// stdout in older versions, so stdout counts. An exit code outside 0-255 is always
/// WSL's own (Linux programs can't produce one); within it only WSL's exact messages
/// count, so a tool printing "user not found" in a sentence does not match.
pub fn exec_failure(out: &Output) -> Option<WslError> {
    let status = out.status?;
    if status == 0 {
        return None;
    }
    let mut text = decode_output(&out.stdout);
    text.push('\n');
    text.push_str(&decode_output(&out.stderr));
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let wsl_line = |line: &&str| {
        let lower = line.to_lowercase();
        lower == DISTRO_NOT_FOUND || lower == USER_NOT_FOUND || lower.starts_with(ERROR_CODE)
    };
    if (0..=255).contains(&status) && !lines.iter().any(wsl_line) {
        return None;
    }
    for line in &lines {
        let lower = line.to_lowercase();
        if lower == DISTRO_NOT_FOUND || lower.contains("wsl_e_distro_not_found") {
            return Some(WslError::DistroNotFound);
        }
        if lower == USER_NOT_FOUND {
            return Some(WslError::UserNotFound);
        }
    }
    Some(WslError::Wsl(
        lines
            .first()
            .map(|l| l.chars().take(200).collect())
            .unwrap_or_else(|| format!("wsl.exe exited with status {status}")),
    ))
}

async fn run(host: &dyn CommandHost, cmd: &Command) -> Result<Output, WslError> {
    match host.exec(cmd).await {
        Ok(out) => Ok(out),
        Err(ShellError::NotFound(_)) => Err(WslError::NotInstalled),
        Err(ShellError::Timeout(_)) => Err(WslError::Timeout),
        Err(e) => Err(WslError::Wsl(e.to_string())),
    }
}

/// The installed distributions. Only a missing `wsl.exe` is an error: with no
/// distributions the old `wsl.exe` prints a message and exits with -1, which is an
/// empty list.
pub async fn list(host: &dyn CommandHost) -> Result<Vec<Distro>, WslError> {
    let out = run(host, &list_command()).await?;
    Ok(parse_list(&out.stdout))
}

/// `start_dir` as an absolute folder in the distribution, or `None` when it is not a
/// folder there. Starts a stopped distribution.
pub async fn resolve_start_dir(
    host: &dyn CommandHost,
    distro: &str,
    user: Option<&str>,
    start_dir: &str,
) -> Result<Option<String>, WslError> {
    resolve_start_dir_with(host, &exec_prefix(distro, user), start_dir).await
}

/// `resolve_start_dir` through any exec prefix (tests use a local `sh`).
pub async fn resolve_start_dir_with(
    host: &dyn CommandHost,
    prefix: &[String],
    start_dir: &str,
) -> Result<Option<String>, WslError> {
    let out = run(
        host,
        &Command::new(resolve_start_dir_argv(prefix, start_dir)),
    )
    .await?;
    if let Some(e) = exec_failure(&out) {
        return Err(e);
    }
    if !out.success() {
        return Ok(None);
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let path = text.strip_suffix('\n').unwrap_or(&text);
    Ok((!path.is_empty()).then(|| path.to_string()))
}

#[cfg(test)]
mod tests;
