use super::*;
use helix_shell::testing::{FakeHost, FakeReply};
use std::time::Duration;

const FIXTURE: &[u8] = include_bytes!("../../tests/fixtures/docker_ps.jsonl");
const PS: [&str; 6] = ["docker", "ps", "-a", "--no-trunc", "--format", "{{json .}}"];

fn fail(status: i32, stderr: &str) -> helix_shell::Result<Output> {
    Ok(Output {
        status: Some(status),
        stdout: vec![],
        stderr: stderr.as_bytes().to_vec(),
    })
}

#[test]
fn parses_fixture_sorted() {
    let c = parse_ps(FIXTURE).unwrap();
    let names: Vec<_> = c.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["db", "web", "zz-worker"]);
    assert_eq!(c[0].state, ContainerState::Stopped);
    assert_eq!(c[0].image, "postgres:16");
    assert_eq!(c[0].status, "Exited (0) 3 days ago");
    assert_eq!(c[1].state, ContainerState::Running);
    assert_eq!(c[1].image, "nginx:1.27");
    assert_eq!(c[1].status, "Up 2 hours");
    assert_eq!(c[2].state, ContainerState::Running);
}

#[test]
fn parse_empty_and_broken() {
    assert_eq!(parse_ps(b"").unwrap(), vec![]);
    assert_eq!(parse_ps(b"\n \n").unwrap(), vec![]);
    assert!(matches!(parse_ps(b"{nope"), Err(DockerError::Other(_))));
}

#[test]
fn commands() {
    assert_eq!(detect_command().argv, ["docker", "--version"]);
    let p = ps_command(false);
    assert_eq!(p.argv, PS);
    assert_eq!(p.timeout, Duration::from_secs(30));
    assert_eq!(ps_command(true).argv[..3], ["sudo", "-n", "docker"]);
    assert_eq!(
        exec_shell_argv("web", false),
        ["docker", "exec", "-it", "web", "sh", "-c", BASH_OR_SH]
    );
    assert_eq!(
        exec_shell_argv("web", true),
        [
            "sudo", "-n", "docker", "exec", "-it", "web", "sh", "-c", BASH_OR_SH
        ]
    );
}

#[test]
fn classify_rules() {
    let ok: helix_shell::Result<Output> = Ok(Output {
        status: Some(0),
        ..Default::default()
    });
    assert_eq!(classify(&ok, false), None);
    assert_eq!(
        classify(&Err(ShellError::NotFound("docker".into())), false),
        Some(DockerError::NotFound)
    );
    assert_eq!(
        classify(&fail(127, "sh: docker: not found"), false),
        Some(DockerError::NotFound)
    );
    assert_eq!(
        classify(&Err(ShellError::Timeout(Duration::from_secs(30))), false),
        Some(DockerError::Timeout)
    );
    assert!(matches!(
        classify(&Err(ShellError::Transport("boom".into())), false),
        Some(DockerError::Other(m)) if m == "boom"
    ));
    let linux = "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?";
    assert_eq!(
        classify(&fail(1, linux), false),
        Some(DockerError::DaemonDown)
    );
    let win = "error during connect: Get \"http://%2F%2F.%2Fpipe%2FdockerDesktopLinuxEngine/v1.47/containers/json\": open //./pipe/dockerDesktopLinuxEngine: The system cannot find the file specified.";
    assert_eq!(
        classify(&fail(1, win), false),
        Some(DockerError::DaemonDown)
    );
    let perm = "permission denied while trying to connect to the Docker daemon socket at unix:///var/run/docker.sock";
    assert_eq!(
        classify(&fail(1, perm), false),
        Some(DockerError::PermissionDenied {
            sudo_password: false
        })
    );
    assert_eq!(
        classify(&fail(1, "sudo: a password is required"), true),
        Some(DockerError::PermissionDenied {
            sudo_password: true
        })
    );
    assert_eq!(
        classify(&fail(1, "\n  some failure\nmore"), false),
        Some(DockerError::Other("some failure".into()))
    );
    assert_eq!(
        classify(&fail(3, ""), false),
        Some(DockerError::Other("docker exited with status 3".into()))
    );
    let long = "x".repeat(300);
    assert!(matches!(
        classify(&fail(1, &long), false),
        Some(DockerError::Other(m)) if m.chars().count() == 200
    ));
}

#[tokio::test]
async fn list_with_fake_host() {
    let host = FakeHost::new();
    host.reply(
        &PS,
        FakeReply::Ok(Output {
            status: Some(0),
            stdout: FIXTURE.to_vec(),
            stderr: vec![],
        }),
    );
    assert_eq!(list(&host, false).await.unwrap().len(), 3);

    let down = FakeHost::new();
    down.reply(
        &PS,
        FakeReply::Ok(Output {
            status: Some(1),
            stdout: vec![],
            stderr: b"Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?".to_vec(),
        }),
    );
    assert_eq!(list(&down, false).await, Err(DockerError::DaemonDown));
}

#[tokio::test]
async fn detect_with_fake_host() {
    let host = FakeHost::new();
    host.reply(
        &["docker", "--version"],
        FakeReply::Ok(Output {
            status: Some(0),
            stdout: b"Docker version 27.3.1".to_vec(),
            stderr: vec![],
        }),
    );
    assert!(detect(&host).await);
    assert!(!detect(&FakeHost::new()).await);
}

#[test]
fn classify_newer_cli_daemon_messages() {
    let linux = "failed to connect to the docker API at unix:///var/run/docker.sock; check if the path is correct and if the daemon is running: dial unix /var/run/docker.sock: connect: no such file or directory";
    assert_eq!(
        classify(&fail(1, linux), false),
        Some(DockerError::DaemonDown)
    );
    let win = "failed to connect to the docker API at npipe:////./pipe/dockerDesktopLinuxEngine; check if the path is correct and if the daemon is running: open //./pipe/dockerDesktopLinuxEngine: The system cannot find the file specified.";
    assert_eq!(
        classify(&fail(1, win), false),
        Some(DockerError::DaemonDown)
    );
}

#[test]
fn classify_sudo_without_docker() {
    assert_eq!(
        classify(&fail(1, "sudo: docker: command not found"), true),
        Some(DockerError::NotFound)
    );
    assert_eq!(
        classify(&fail(1, "sudo: a password is required"), false),
        Some(DockerError::Other("sudo: a password is required".into()))
    );
}

#[test]
fn container_names_follow_docker_rule() {
    for ok in ["web-1", "my_app.2", "a", "A9"] {
        assert!(valid_container_name(ok), "{ok}");
    }
    for bad in ["-rm", "", "a b", ".x", "_x", "x/y", "x;y", "é"] {
        assert!(!valid_container_name(bad), "{bad}");
    }
}

#[test]
fn exec_prefix_is_interactive_without_tty_or_user() {
    assert_eq!(exec_prefix("web", false), ["docker", "exec", "-i", "web"]);
    assert_eq!(
        exec_prefix("web", true),
        ["sudo", "-n", "docker", "exec", "-i", "web"]
    );
}

#[test]
fn exec_failure_only_recognises_docker_level_errors() {
    let out = |status: i32, stdout: &str, stderr: &str| Output {
        status: Some(status),
        stdout: stdout.as_bytes().to_vec(),
        stderr: stderr.as_bytes().to_vec(),
    };
    let err = |stderr: &str| out(1, "", stderr);
    assert_eq!(
        exec_failure(
            &err("Error response from daemon: container abc is not running"),
            false
        ),
        Some(DockerError::ContainerGone)
    );
    assert_eq!(
        exec_failure(
            &err("Error response from daemon: No such container: web"),
            false
        ),
        Some(DockerError::ContainerGone)
    );
    assert_eq!(
        exec_failure(
            &err(
                "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?"
            ),
            false
        ),
        Some(DockerError::DaemonDown)
    );
    assert_eq!(
        exec_failure(
            &err(
                "permission denied while trying to connect to the Docker daemon socket at unix:///var/run/docker.sock"
            ),
            false
        ),
        Some(DockerError::PermissionDenied {
            sudo_password: false
        })
    );
    assert_eq!(
        exec_failure(&err("sudo: a password is required"), true),
        Some(DockerError::PermissionDenied {
            sudo_password: true
        })
    );
    // Errors of the tools inside the container are not Docker's.
    assert_eq!(
        exec_failure(&err("cat: can't open '/x': Permission denied"), false),
        None
    );
    assert_eq!(exec_failure(&err("No such file or directory"), false), None);
    // Paths echoed by in-container tools must not match Docker's patterns.
    assert_eq!(
        exec_failure(&err("cat: /var/run/docker.sock: Permission denied"), false),
        None
    );
    assert_eq!(
        exec_failure(
            &err("cat: /no such container/is not running: No such file or directory"),
            false
        ),
        None
    );
    // The CLI exits with 1 when the daemon is down (Windows, Docker 29).
    assert_eq!(
        exec_failure(
            &err(
                "failed to connect to the docker API at npipe:////./pipe/dockerDesktopLinuxEngine; check if the path is correct and if the daemon is running: open //./pipe/dockerDesktopLinuxEngine: The system cannot find the file specified."
            ),
            false
        ),
        Some(DockerError::DaemonDown)
    );
    assert_eq!(
        exec_failure(
            &err(
                "error during connect: Get \"http://%2F%2F.%2Fpipe%2FdockerDesktopLinuxEngine/v1.47/containers/web/json\": open //./pipe/dockerDesktopLinuxEngine: The system cannot find the file specified."
            ),
            false
        ),
        Some(DockerError::DaemonDown)
    );
    assert_eq!(
        exec_failure(
            &err(
                "Got permission denied while trying to connect to the Docker daemon socket at unix:///var/run/docker.sock: Post ..."
            ),
            false
        ),
        Some(DockerError::PermissionDenied {
            sudo_password: false
        })
    );
    // Generic daemon phrases inside a tool's message are not Docker's.
    assert_eq!(
        exec_failure(
            &err("cat: /x/the system cannot find the file specified: No such file or directory"),
            false
        ),
        None
    );
    assert_eq!(
        exec_failure(
            &err("ls: /error during connect/if the daemon is running: No such file or directory"),
            false
        ),
        None
    );
    assert_eq!(
        exec_failure(
            &err(
                "cat: /permission denied while trying to connect to the docker: No such file or directory"
            ),
            false
        ),
        None
    );
    // Docker 29 prints some exec errors on stdout, but only with Docker's exit codes.
    let msg = "Error response from daemon: container abc is not running";
    assert_eq!(
        exec_failure(&out(125, msg, ""), false),
        Some(DockerError::ContainerGone)
    );
    assert_eq!(
        exec_failure(&out(126, msg, ""), false),
        Some(DockerError::ContainerGone)
    );
    assert_eq!(exec_failure(&out(1, msg, ""), false), None);
}
