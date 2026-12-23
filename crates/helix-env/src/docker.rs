//! Docker CLI commands, `docker ps` parsing and error classification.

use helix_shell::{Command, CommandHost, Output, ShellError};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ContainerState {
    Running,
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Container {
    pub name: String,
    pub image: String,
    pub state: ContainerState,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DockerError {
    #[error("Docker isn't installed on this host")]
    NotFound,
    #[error("Docker isn't running")]
    DaemonDown,
    #[error("permission denied")]
    PermissionDenied { sudo_password: bool },
    #[error("the container stopped or no longer exists")]
    ContainerGone,
    #[error("timed out")]
    Timeout,
    #[error("{0}")]
    Other(String),
}

pub const BASH_OR_SH: &str = "command -v bash >/dev/null && exec bash || exec sh";

fn docker_argv(sudo: bool, rest: &[&str]) -> Vec<String> {
    let mut argv: Vec<String> = Vec::new();
    if sudo {
        argv.push("sudo".into());
        argv.push("-n".into());
    }
    argv.push("docker".into());
    argv.extend(rest.iter().map(|s| s.to_string()));
    argv
}

pub fn detect_command() -> Command {
    Command::new(["docker", "--version"])
}

pub fn ps_command(sudo: bool) -> Command {
    Command::new(docker_argv(
        sudo,
        &["ps", "-a", "--no-trunc", "--format", "{{json .}}"],
    ))
}

#[derive(Deserialize)]
struct PsLine {
    #[serde(rename = "Names")]
    names: String,
    #[serde(rename = "Image", default)]
    image: String,
    #[serde(rename = "State", default)]
    state: String,
    #[serde(rename = "Status", default)]
    status: String,
}

pub fn parse_ps(stdout: &[u8]) -> Result<Vec<Container>, DockerError> {
    let text = String::from_utf8_lossy(stdout);
    let mut out = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let p: PsLine = serde_json::from_str(line)
            .map_err(|e| DockerError::Other(format!("unreadable docker ps line: {e}")))?;
        out.push(Container {
            name: p.names.split(',').next().unwrap_or("").to_string(),
            image: p.image,
            state: if p.state == "running" {
                ContainerState::Running
            } else {
                ContainerState::Stopped
            },
            status: p.status,
        });
    }
    out.sort_by_key(|c| c.name.to_lowercase());
    Ok(out)
}

/// Docker's rule for container names: `[a-zA-Z0-9][a-zA-Z0-9_.-]*`. Also keeps a name
/// from being read as an option (`-rm`).
pub fn valid_container_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

pub fn exec_shell_argv(name: &str, sudo: bool) -> Vec<String> {
    docker_argv(sudo, &["exec", "-it", name, "sh", "-c", BASH_OR_SH])
}

const DAEMON_DOWN: [&str; 6] = [
    "cannot connect to the docker daemon",
    "is the docker daemon running",
    "error during connect",
    "the system cannot find the file specified",
    "failed to connect to the docker api",
    "if the daemon is running",
];

/// `[sudo -n] docker exec -i <name>`: stdin open, no tty, the image's default user.
pub fn exec_prefix(name: &str, sudo: bool) -> Vec<String> {
    docker_argv(sudo, &["exec", "-i", name])
}

/// The Docker-level cause of a failed `docker exec` (daemon, socket, sudo, container
/// gone), or `None` when the command inside the container failed on its own. Docker 29
/// prints some exec errors on stdout, so stdout counts too, but only for Docker's own
/// exit codes (125-127): a failing script's stdout can hold arbitrary file names.
pub fn exec_failure(out: &Output, sudo: bool) -> Option<DockerError> {
    let mut text = String::from_utf8_lossy(&out.stderr).into_owned();
    if matches!(out.status, Some(125..=127)) {
        text.push('\n');
        text.push_str(&String::from_utf8_lossy(&out.stdout));
    }
    let lower = text.to_lowercase();
    if lower.contains("error response from daemon")
        && (lower.contains("is not running") || lower.contains("no such container"))
    {
        return Some(DockerError::ContainerGone);
    }
    // The CLI exits with 1 when the daemon is down, so the text decides. Docker's own
    // phrase counts anywhere; the generic ones only on a line that names Docker (its
    // socket, pipe or API), so a tool echoing a file name does not match.
    let daemon_down = lower.contains("cannot connect to the docker daemon")
        || lower
            .lines()
            .any(|line| line.contains("docker") && DAEMON_DOWN.iter().any(|p| line.contains(p)));
    if daemon_down {
        return Some(DockerError::DaemonDown);
    }
    if sudo && lower.contains("a password is required") {
        return Some(DockerError::PermissionDenied {
            sudo_password: true,
        });
    }
    if lower.lines().any(socket_permission_line) {
        return Some(DockerError::PermissionDenied {
            sudo_password: false,
        });
    }
    None
}

/// Docker's "permission denied while trying to connect to the Docker daemon socket"
/// starts its line (optionally after `Got ` or `docker: `); a tool's error starts with
/// the tool's name instead.
fn socket_permission_line(line: &str) -> bool {
    let line = line.trim_start();
    let line = line.strip_prefix("docker: ").unwrap_or(line);
    let line = line.strip_prefix("got ").unwrap_or(line);
    line.starts_with("permission denied while trying to connect to the docker")
}

/// `None` when the command succeeded.
pub fn classify(result: &helix_shell::Result<Output>, sudo: bool) -> Option<DockerError> {
    let o = match result {
        Ok(o) if o.success() => return None,
        Err(ShellError::NotFound(_)) => return Some(DockerError::NotFound),
        Ok(o) if o.status == Some(127) => return Some(DockerError::NotFound),
        Err(ShellError::Timeout(_)) => return Some(DockerError::Timeout),
        Err(e) => return Some(DockerError::Other(e.to_string())),
        Ok(o) => o,
    };
    let stderr = String::from_utf8_lossy(&o.stderr);
    let lower = stderr.to_lowercase();
    if sudo && lower.contains("command not found") {
        return Some(DockerError::NotFound);
    }
    if DAEMON_DOWN.iter().any(|p| lower.contains(p)) {
        return Some(DockerError::DaemonDown);
    }
    if sudo && lower.contains("a password is required") {
        return Some(DockerError::PermissionDenied {
            sudo_password: true,
        });
    }
    if lower.contains("permission denied") {
        return Some(DockerError::PermissionDenied {
            sudo_password: false,
        });
    }
    let first = stderr
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(|l| l.chars().take(200).collect::<String>());
    Some(DockerError::Other(first.unwrap_or_else(
        || match o.status {
            Some(n) => format!("docker exited with status {n}"),
            None => "docker exited without a status".to_string(),
        },
    )))
}

pub async fn detect(host: &dyn CommandHost) -> bool {
    classify(&host.exec(&detect_command()).await, false).is_none()
}

pub async fn list(host: &dyn CommandHost, sudo: bool) -> Result<Vec<Container>, DockerError> {
    let result = host.exec(&ps_command(sudo)).await;
    if let Some(e) = classify(&result, sudo) {
        return Err(e);
    }
    match result {
        Ok(o) => parse_ps(&o.stdout),
        Err(e) => Err(DockerError::Other(e.to_string())),
    }
}

#[cfg(test)]
mod tests;
