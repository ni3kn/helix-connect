//! Mapping failed commands to `FsError`.

use helix_fs::FsError;
use helix_shell::{Output, ShellError};

use crate::ExecClassifier;

/// A failure of the exec layer itself (no command result).
pub(crate) fn shell_error(e: ShellError, subject: &str) -> FsError {
    match e {
        ShellError::Timeout(_) => FsError::Io(format!("{subject}: timed out")),
        other => FsError::Disconnected(format!("{subject}: {other}")),
    }
}

/// A command that ran but failed. Order: no `sh` at all; the caller's classifier
/// (e.g. Docker's own errors); then the usual messages of the tools.
pub(crate) fn classify(out: &Output, subject: &str, custom: &ExecClassifier) -> FsError {
    let stderr = String::from_utf8_lossy(&out.stderr);
    // Docker (seen on 29.x) prints the OCI exec failure on stdout, not stderr. Only trust
    // stdout together with exit 127, since a script's stdout can hold any file name.
    let no_sh = |text: &[u8]| String::from_utf8_lossy(text).contains("exec: \"sh\"");
    if no_sh(&out.stderr) || (out.status == Some(127) && no_sh(&out.stdout)) {
        return FsError::Unsupported("no POSIX shell (sh)".into());
    }
    if let Some(e) = custom(out) {
        return e;
    }
    let lower = stderr.to_lowercase();
    let subject = subject.to_string();
    if lower.contains("permission denied") || lower.contains("operation not permitted") {
        FsError::PermissionDenied(subject)
    } else if lower.contains("no such file")
        || lower.contains("not a directory")
        || lower.contains("can't cd")
        || lower.contains("nonexistent")
    {
        FsError::NotFound(subject)
    } else if lower.contains("file exists") {
        FsError::AlreadyExists(subject)
    } else if lower.contains("not empty") {
        FsError::NotEmpty(subject)
    } else {
        let first = stderr.lines().map(str::trim).find(|l| !l.is_empty());
        FsError::Io(match first {
            Some(line) => format!("{subject}: {}", line.chars().take(200).collect::<String>()),
            None => match out.status {
                Some(n) => format!("{subject}: exit status {n}"),
                None => format!("{subject}: no exit status"),
            },
        })
    }
}

/// An `FsError` inside an `io::Error` (for `Reader`/`Writer`), keeping the kind, so
/// `FsError::from_io` maps it back.
pub(crate) fn to_io(e: FsError) -> std::io::Error {
    use std::io::ErrorKind;
    let kind = match e {
        FsError::NotFound(_) => ErrorKind::NotFound,
        FsError::PermissionDenied(_) => ErrorKind::PermissionDenied,
        FsError::AlreadyExists(_) => ErrorKind::AlreadyExists,
        FsError::NotEmpty(_) => ErrorKind::DirectoryNotEmpty,
        FsError::Disconnected(_) => ErrorKind::ConnectionAborted,
        _ => ErrorKind::Other,
    };
    std::io::Error::new(kind, e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::no_classifier;
    use std::sync::Arc;

    fn out(status: i32, stderr: &str) -> Output {
        Output {
            status: Some(status),
            stdout: vec![],
            stderr: stderr.as_bytes().to_vec(),
        }
    }

    #[test]
    fn missing_sh_is_unsupported_before_the_custom_classifier() {
        let stderr = "OCI runtime exec failed: exec failed: unable to start container process: exec: \"sh\": executable file not found in $PATH: unknown";
        let custom: ExecClassifier = Arc::new(|_| Some(FsError::Disconnected("custom".into())));
        assert!(matches!(
            classify(&out(127, stderr), "/x", &custom),
            FsError::Unsupported(_)
        ));
    }

    #[test]
    fn missing_sh_on_stdout_with_exit_127_is_unsupported() {
        // Docker 29 writes the OCI exec failure to stdout.
        let msg = "OCI runtime exec failed: exec failed: unable to start container process: exec: \"sh\": executable file not found in $PATH
";
        let none = no_classifier();
        let on_stdout = |status| Output {
            status: Some(status),
            stdout: msg.as_bytes().to_vec(),
            stderr: vec![],
        };
        assert_eq!(
            classify(&on_stdout(127), "/x", &none),
            FsError::Unsupported("no POSIX shell (sh)".into())
        );
        // Other exits: stdout is script output (e.g. a file name), not an exec error.
        assert!(!matches!(
            classify(&on_stdout(1), "/x", &none),
            FsError::Unsupported(_)
        ));
    }

    #[test]
    fn custom_classifier_comes_before_the_generic_rules() {
        let custom: ExecClassifier = Arc::new(|_| Some(FsError::Disconnected("gone".into())));
        assert_eq!(
            classify(&out(1, "No such file or directory"), "/x", &custom),
            FsError::Disconnected("gone".into())
        );
    }

    #[test]
    fn generic_messages_map_to_fs_errors() {
        let none = no_classifier();
        let c = |s: &str| classify(&out(1, s), "/x", &none);
        assert_eq!(
            c("cat: can't open '/x': No such file or directory"),
            FsError::NotFound("/x".into())
        );
        assert_eq!(
            c("sh: cd: line 1: can't cd to /x: Permission denied"),
            FsError::PermissionDenied("/x".into())
        );
        assert_eq!(
            c("rm: cannot remove '/x': Operation not permitted"),
            FsError::PermissionDenied("/x".into())
        );
        assert_eq!(
            c("mkdir: can't create directory '/x': File exists"),
            FsError::AlreadyExists("/x".into())
        );
        assert_eq!(
            c("rmdir: '/x': Directory not empty"),
            FsError::NotEmpty("/x".into())
        );
        assert_eq!(c("cd: /x: Not a directory"), FsError::NotFound("/x".into()));
        assert_eq!(
            c("sh: can't create /a/b: nonexistent directory"),
            FsError::NotFound("/x".into())
        );
        assert_eq!(
            c("sh: 1: cannot create /a/b: Directory nonexistent"),
            FsError::NotFound("/x".into())
        );
        assert_eq!(
            c("weird failure\nmore"),
            FsError::Io("/x: weird failure".into())
        );
        assert_eq!(
            classify(&out(2, ""), "/x", &none),
            FsError::Io("/x: exit status 2".into())
        );
    }

    #[test]
    fn shell_errors_map_to_disconnected_or_timeout() {
        assert!(matches!(
            shell_error(ShellError::Transport("x".into()), "/x"),
            FsError::Disconnected(_)
        ));
        assert_eq!(
            shell_error(
                ShellError::Timeout(std::time::Duration::from_secs(30)),
                "/x"
            ),
            FsError::Io("/x: timed out".into())
        );
    }

    #[test]
    fn to_io_keeps_the_kind() {
        use std::io::ErrorKind;
        assert_eq!(
            to_io(FsError::NotFound("a".into())).kind(),
            ErrorKind::NotFound
        );
        assert_eq!(
            to_io(FsError::PermissionDenied("a".into())).kind(),
            ErrorKind::PermissionDenied
        );
        assert_eq!(
            to_io(FsError::AlreadyExists("a".into())).kind(),
            ErrorKind::AlreadyExists
        );
        assert_eq!(to_io(FsError::Io("a".into())).kind(), ErrorKind::Other);
    }

    #[test]
    fn disconnected_survives_the_io_round_trip() {
        let path = helix_fs::FsPath::new("/x").unwrap();
        let e = to_io(FsError::Disconnected("/x: gone".into()));
        assert_eq!(e.kind(), std::io::ErrorKind::ConnectionAborted);
        assert!(matches!(
            FsError::from_io(e, &path),
            FsError::Disconnected(_)
        ));
    }
}
