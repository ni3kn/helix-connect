//! How a script starts per dialect (see the spec, "Feiten" F1–F3 and F7): the argv
//! (without the target's exec prefix), what goes to stdin, and the temporary `.cmd`
//! file. The body never goes into argv.

use std::ffi::OsStr;
use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, SystemTime};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use helix_core::ScriptDialect;

/// What the `sh` and `pwsh` wrappers write first, before reading the script. Without
/// it the interpreter did not start (F7). STX, `helix`, ETX: invisible if it ever leaks.
pub const START_MARKER: &[u8] = b"\x02helix\x03";

/// `sh -c SH_WRAPPER`: writes the marker, merges stderr into stdout, reads the whole
/// script from stdin and runs it with `/dev/null` as stdin, so a command in the script
/// cannot eat the rest of it (F1).
pub const SH_WRAPPER: &str =
    r#"printf "\002helix\003"; exec 2>&1; s=$(cat) || exit 126; eval "$s" </dev/null"#;

/// The PowerShell wrapper (F2), sent as `-EncodedCommand`: UTF-8 out, the marker, the
/// script read from stdin as UTF-8 bytes and run as a script block with `*>&1`. Error
/// records become text in order; the exit code is `exit N` from the script, else a
/// non-zero `$LASTEXITCODE`, else 1 after an error, else 0. No `try` around the script:
/// that would make a failing statement stop the whole script.
pub const PWSH_WRAPPER: &str = r#"$ProgressPreference = 'SilentlyContinue'
$u = New-Object System.Text.UTF8Encoding $false
[Console]::OutputEncoding = $u
$OutputEncoding = $u
[Console]::Out.Write([string][char]2 + 'helix' + [char]3)
$m = New-Object System.IO.MemoryStream
[Console]::OpenStandardInput().CopyTo($m)
$t = $u.GetString($m.ToArray())
$global:LASTEXITCODE = $null
$failed = $false
& ([ScriptBlock]::Create($t)) *>&1 | ForEach-Object {
  if ($_ -is [System.Management.Automation.ErrorRecord]) {
    if ($_.FullyQualifiedErrorId -notlike 'NativeCommandError*') { $failed = $true }
    $c = $_.InvocationInfo.MyCommand
    if ($c -is [System.Management.Automation.CmdletInfo]) { $c.Name + ': ' + $_ } else { [string]$_ }
  } else { $_ }
} | Out-Default
if ($LASTEXITCODE) { exit $LASTEXITCODE }
if ($failed) { exit 1 }
exit 0
"#;

/// `PWSH_WRAPPER` as UTF-16LE in base64, for `-EncodedCommand`.
pub fn pwsh_encoded_wrapper() -> &'static str {
    static ENCODED: LazyLock<String> = LazyLock::new(|| {
        let utf16: Vec<u8> = PWSH_WRAPPER
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        B64.encode(utf16)
    });
    &ENCODED
}

/// The operating system Helix runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Windows,
    Unix,
}

impl Platform {
    pub fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else {
            Self::Unix
        }
    }
}

/// What kind of target a script runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetKind {
    /// A local shell entry: this computer itself.
    Local,
    Ssh,
    Wsl,
    /// A Docker container, saved or live.
    Container,
    /// A Kubernetes pod (its default container).
    Pod,
}

/// Why a dialect does not run on a target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Incompatible {
    #[error("sh doesn't run on Windows itself; use a WSL entry")]
    ShNotOnWindows,
    #[error("cmd runs only on Windows")]
    CmdNeedsWindows,
    #[error("cmd runs only on this PC")]
    CmdOnlyHere,
    #[error("PowerShell runs only on this PC and SSH hosts")]
    PwshOnlyHereAndSsh,
}

/// Whether `dialect` runs on `target` when Helix runs on `platform` (the spec's table
/// in §3). The TypeScript copy shares the cases in `tests/snippet-templates.json`.
pub fn compatible(
    target: TargetKind,
    dialect: ScriptDialect,
    platform: Platform,
) -> Result<(), Incompatible> {
    match (dialect, target) {
        (ScriptDialect::Sh, TargetKind::Local) if platform == Platform::Windows => {
            Err(Incompatible::ShNotOnWindows)
        }
        (ScriptDialect::Sh, _) => Ok(()),
        (ScriptDialect::Pwsh, TargetKind::Local | TargetKind::Ssh) => Ok(()),
        (ScriptDialect::Pwsh, _) => Err(Incompatible::PwshOnlyHereAndSsh),
        (ScriptDialect::Cmd, TargetKind::Local) if platform == Platform::Windows => Ok(()),
        (ScriptDialect::Cmd, TargetKind::Local) => Err(Incompatible::CmdNeedsWindows),
        (ScriptDialect::Cmd, _) => Err(Incompatible::CmdOnlyHere),
    }
}

/// The PowerShell to start on this computer: `pwsh` when `pwsh.exe` is in a folder of
/// `path` (Windows), else `powershell.exe`. Elsewhere always `pwsh`.
pub fn local_pwsh(platform: Platform, path: Option<&OsStr>) -> &'static str {
    if platform == Platform::Unix {
        return "pwsh";
    }
    let found = path
        .is_some_and(|path| std::env::split_paths(path).any(|dir| dir.join("pwsh.exe").is_file()));
    if found { "pwsh" } else { "powershell.exe" }
}

/// This computer's shells: the platform, the PowerShell program and the folder for the
/// temporary `.cmd` files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalShells {
    pub platform: Platform,
    pub pwsh: String,
    pub temp_dir: PathBuf,
}

impl LocalShells {
    /// The current platform, `PATH` and `%TEMP%` (`std::env::temp_dir`).
    pub fn detect() -> Self {
        let platform = Platform::current();
        Self {
            platform,
            pwsh: local_pwsh(platform, std::env::var_os("PATH").as_deref()).to_string(),
            temp_dir: std::env::temp_dir(),
        }
    }
}

/// Where the interpreter runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// On this computer, with its own shells (a local shell entry).
    Local(LocalShells),
    /// Behind SSH or an exec prefix (WSL, a container, a pod): `sh` and `pwsh` by name.
    Remote,
}

/// How to start a script. The caller puts the target's exec prefix before `argv`.
pub struct LaunchSpec {
    pub argv: Vec<String>,
    /// Written to stdin, which is then closed.
    pub stdin: Option<Vec<u8>>,
    /// The `.cmd` file `argv` runs; it must live until the process has ended.
    pub temp_file: Option<TempScript>,
    /// Windows: `argv[1..]` go on the command line as they are, without quoting
    /// (`helix_shell::LocalHost::spawn_raw`); needed by `cmd.exe /C` (F3).
    pub raw_args: bool,
    /// The interpreter writes `START_MARKER` first (F7).
    pub marker: bool,
}

/// Never shows the script: it may hold rendered secrets.
impl fmt::Debug for LaunchSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LaunchSpec")
            .field("argv", &self.argv)
            .field(
                "stdin",
                &self.stdin.as_ref().map(|s| format!("<{} bytes>", s.len())),
            )
            .field("temp_file", &self.temp_file)
            .field("raw_args", &self.raw_args)
            .field("marker", &self.marker)
            .finish()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum LaunchError {
    #[error(transparent)]
    Unsupported(#[from] Incompatible),
    #[error("couldn't write the temporary script: {0}")]
    TempFile(#[from] std::io::Error),
}

/// How `body` (rendered) starts in `dialect` at `place`. Only `cmd` touches the disk:
/// it writes the temporary `.cmd` file.
pub fn launch_spec(
    dialect: ScriptDialect,
    body: &str,
    place: &Place,
) -> Result<LaunchSpec, LaunchError> {
    match (dialect, place) {
        (ScriptDialect::Sh, Place::Local(local)) if local.platform == Platform::Windows => {
            Err(Incompatible::ShNotOnWindows.into())
        }
        (ScriptDialect::Sh, _) => Ok(LaunchSpec {
            argv: vec!["sh".into(), "-c".into(), SH_WRAPPER.into()],
            stdin: Some(body.as_bytes().to_vec()),
            temp_file: None,
            raw_args: false,
            marker: true,
        }),
        (ScriptDialect::Pwsh, place) => {
            let program = match place {
                Place::Local(local) => local.pwsh.clone(),
                Place::Remote => "pwsh".to_string(),
            };
            Ok(LaunchSpec {
                argv: vec![
                    program,
                    "-NoProfile".into(),
                    "-NonInteractive".into(),
                    "-EncodedCommand".into(),
                    pwsh_encoded_wrapper().to_string(),
                ],
                stdin: Some(body.as_bytes().to_vec()),
                temp_file: None,
                raw_args: false,
                marker: true,
            })
        }
        (ScriptDialect::Cmd, Place::Local(local)) if local.platform == Platform::Windows => {
            let script = TempScript::create(&local.temp_dir, &cmd_file_contents(body))?;
            let path = script.path().to_string_lossy().into_owned();
            Ok(LaunchSpec {
                argv: vec![
                    "cmd.exe".into(),
                    "/D".into(),
                    "/Q".into(),
                    "/C".into(),
                    format!("\"\"{path}\" 2>&1\""),
                ],
                stdin: None,
                temp_file: Some(script),
                raw_args: true,
                marker: false,
            })
        }
        (ScriptDialect::Cmd, Place::Local(_)) => Err(Incompatible::CmdNeedsWindows.into()),
        (ScriptDialect::Cmd, Place::Remote) => Err(Incompatible::CmdOnlyHere.into()),
    }
}

/// The `.cmd` file for `body`: `@echo off`, UTF-8 output (`chcp 65001`), then the body
/// with CRLF line endings, ending in one. UTF-8 without BOM.
pub fn cmd_file_contents(body: &str) -> Vec<u8> {
    let mut text = String::from("@echo off\r\nchcp 65001 >nul\r\n");
    text.push_str(&body.replace("\r\n", "\n").replace('\n', "\r\n"));
    if !text.ends_with("\r\n") {
        text.push_str("\r\n");
    }
    text.into_bytes()
}

const TEMP_PREFIX: &str = "helix-snippet-";
const TEMP_SUFFIX: &str = ".cmd";

/// A temporary `.cmd` file that is removed when the guard is dropped: after the run,
/// on cancel, on a failed start and on a panic. It may hold rendered secrets.
pub struct TempScript {
    path: PathBuf,
}

impl TempScript {
    /// Writes `contents` to a new `helix-snippet-<pid>-<uuid>.cmd` in `dir`; the handle
    /// is closed when this returns. The process id tells another Helix's startup sweep
    /// that the file is still in use.
    pub fn create(dir: &Path, contents: &[u8]) -> std::io::Result<Self> {
        let path = dir.join(format!(
            "{TEMP_PREFIX}{}-{}{TEMP_SUFFIX}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        let script = Self { path };
        file.write_all(contents)?;
        file.flush()?;
        Ok(script)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl fmt::Debug for TempScript {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("TempScript").field(&self.path).finish()
    }
}

/// Removes `path`; true when it is gone (also when it was already gone).
fn remove(path: &Path) -> bool {
    match std::fs::remove_file(path) {
        Ok(()) => true,
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}

/// How long a dropped guard keeps trying when the file is still in use (a `cmd.exe`
/// that was just stopped may not have let go of it yet).
const REMOVE_RETRY: Duration = Duration::from_millis(100);
const REMOVE_TRIES: u32 = 30;

impl Drop for TempScript {
    fn drop(&mut self) {
        if remove(&self.path) {
            return;
        }
        let path = std::mem::take(&mut self.path);
        std::thread::spawn(move || {
            for _ in 0..REMOVE_TRIES {
                std::thread::sleep(REMOVE_RETRY);
                if remove(&path) {
                    return;
                }
            }
        });
    }
}

/// Who wrote a `helix-snippet-*.cmd` file, from its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Owner {
    /// `helix-snippet-<pid>-<uuid>.cmd`.
    Pid(u32),
    /// Any other `helix-snippet-*.cmd`, such as the older `helix-snippet-<uuid>.cmd`.
    Unknown,
}

/// The owner of a temp script by its file name; `None` when it is not one.
fn owner_pid(name: &str) -> Option<Owner> {
    let middle = name.strip_prefix(TEMP_PREFIX)?.strip_suffix(TEMP_SUFFIX)?;
    let owner = middle
        .split_once('-')
        .and_then(|(pid, id)| Some((pid.parse::<u32>().ok()?, uuid::Uuid::parse_str(id).ok()?)))
        .map_or(Owner::Unknown, |(pid, _)| Owner::Pid(pid));
    Some(owner)
}

/// A temp script without a readable owner is swept once it is this old.
const SWEEP_AGE: Duration = Duration::from_secs(24 * 3600);

/// Removes leftover `helix-snippet-*.cmd` files in `dir` (after a crash); how many.
/// A file whose process still runs is kept: it may be another Helix's running script
/// (a test instance next to the real app). A file without a process id in its name
/// goes only when it is older than 24 hours.
pub fn sweep_temp_scripts(dir: &Path) -> usize {
    sweep_with(dir, SystemTime::now(), process_alive)
}

fn sweep_with(dir: &Path, now: SystemTime, alive: impl Fn(u32) -> bool) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let old = |entry: &std::fs::DirEntry| {
        entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age > SWEEP_AGE)
    };
    entries
        .filter_map(Result::ok)
        .filter(|e| match e.file_name().to_str().and_then(owner_pid) {
            Some(Owner::Pid(pid)) => !alive(pid),
            Some(Owner::Unknown) => old(e),
            None => false,
        })
        .filter(|e| std::fs::remove_file(e.path()).is_ok())
        .count()
}

/// Whether a process with this id runs. When unsure (no access), it counts as running.
#[cfg(windows)]
fn process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, GetLastError, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };
    // SAFETY: plain Win32 calls; the handle is closed before returning.
    unsafe {
        let handle = OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            0,
            pid,
        );
        if handle.is_null() {
            return GetLastError() == ERROR_ACCESS_DENIED;
        }
        let running = WaitForSingleObject(handle, 0) == WAIT_TIMEOUT;
        CloseHandle(handle);
        running
    }
}

/// `cmd` scripts exist only on Windows; elsewhere a named owner is never swept.
#[cfg(not(windows))]
fn process_alive(_pid: u32) -> bool {
    true
}

/// stderr as text for the output. PowerShell writes a fatal error (`throw`) as CLIXML
/// when started with `-EncodedCommand` (F2): then only the text of its `<S …>` elements
/// is kept, decoded. Anything else is returned as it is.
pub fn decode_stderr(stderr: &[u8]) -> Vec<u8> {
    let text = String::from_utf8_lossy(stderr);
    let Some(xml) = text.trim_start().strip_prefix("#< CLIXML") else {
        return stderr.to_vec();
    };
    let mut out = String::new();
    let mut rest = xml;
    while let Some(open) = rest.find("<S ") {
        let after = &rest[open..];
        let Some(tag_end) = after.find('>') else {
            break;
        };
        let content = &after[tag_end + 1..];
        let Some(close) = content.find("</S>") else {
            break;
        };
        out.push_str(&unescape_clixml(&content[..close]));
        rest = &content[close + 4..];
    }
    out.into_bytes()
}

/// `_xHHHH_` (UTF-16 code units) and the XML entities of a CLIXML string.
fn unescape_clixml(s: &str) -> String {
    let xml = s
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&");
    let mut units: Vec<u16> = Vec::with_capacity(xml.len());
    let mut i = 0;
    while i < xml.len() {
        let rest = &xml[i..];
        let escaped = rest
            .strip_prefix("_x")
            .filter(|r| r.len() >= 5 && r.as_bytes()[4] == b'_')
            .and_then(|r| u16::from_str_radix(&r[..4], 16).ok());
        if let Some(unit) = escaped {
            units.push(unit);
            i += 7;
        } else {
            let c = rest.chars().next().expect("not at the end");
            let mut buf = [0u16; 2];
            units.extend_from_slice(c.encode_utf16(&mut buf));
            i += c.len_utf8();
        }
    }
    String::from_utf16_lossy(&units)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn windows(temp_dir: &Path, pwsh: &str) -> Place {
        Place::Local(LocalShells {
            platform: Platform::Windows,
            pwsh: pwsh.into(),
            temp_dir: temp_dir.to_path_buf(),
        })
    }

    #[test]
    fn sh_reads_the_body_from_stdin_behind_the_wrapper() {
        let spec = launch_spec(ScriptDialect::Sh, "echo {{x}}\n", &Place::Remote).unwrap();
        assert_eq!(spec.argv, ["sh", "-c", SH_WRAPPER]);
        assert_eq!(spec.stdin.as_deref(), Some(&b"echo {{x}}\n"[..]));
        assert!(spec.temp_file.is_none());
        assert!(!spec.raw_args);
        assert!(spec.marker);
        // On a Unix computer a local shell takes sh too; on Windows it does not.
        let unix = Place::Local(LocalShells {
            platform: Platform::Unix,
            pwsh: "pwsh".into(),
            temp_dir: std::env::temp_dir(),
        });
        assert_eq!(
            launch_spec(ScriptDialect::Sh, "true", &unix).unwrap().argv[0],
            "sh"
        );
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            launch_spec(ScriptDialect::Sh, "true", &windows(dir.path(), "pwsh")),
            Err(LaunchError::Unsupported(Incompatible::ShNotOnWindows))
        ));
    }

    #[test]
    fn pwsh_runs_the_encoded_wrapper_with_the_local_program_or_pwsh() {
        let dir = tempfile::tempdir().unwrap();
        let tail = [
            "-NoProfile",
            "-NonInteractive",
            "-EncodedCommand",
            pwsh_encoded_wrapper(),
        ];
        let local = launch_spec(
            ScriptDialect::Pwsh,
            "Get-Date",
            &windows(dir.path(), "powershell.exe"),
        )
        .unwrap();
        assert_eq!(local.argv[0], "powershell.exe");
        assert_eq!(local.argv[1..], tail);
        assert_eq!(local.stdin.as_deref(), Some(&b"Get-Date"[..]));
        assert!(local.marker && !local.raw_args && local.temp_file.is_none());
        let remote = launch_spec(ScriptDialect::Pwsh, "Get-Date", &Place::Remote).unwrap();
        assert_eq!(remote.argv[0], "pwsh");
        assert_eq!(remote.argv[1..], tail);
        // Nothing left in a temp folder.
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn the_encoded_wrapper_is_the_wrapper_in_utf16_and_passes_ssh_quoting() {
        let bytes = B64.decode(pwsh_encoded_wrapper()).unwrap();
        let units: Vec<u16> = bytes
            .chunks(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        assert_eq!(String::from_utf16(&units).unwrap(), PWSH_WRAPPER);
        // No quoting needed, in a POSIX shell or in cmd.exe on a Windows SSH host.
        assert_eq!(
            helix_shell::quote(pwsh_encoded_wrapper()),
            pwsh_encoded_wrapper()
        );
    }

    #[test]
    fn the_local_pwsh_is_pwsh_when_on_path_else_windows_powershell() {
        let with = tempfile::tempdir().unwrap();
        std::fs::write(with.path().join("pwsh.exe"), b"").unwrap();
        let without = tempfile::tempdir().unwrap();
        let path = |dirs: &[&Path]| std::env::join_paths(dirs).unwrap();
        assert_eq!(
            local_pwsh(
                Platform::Windows,
                Some(&path(&[without.path(), with.path()]))
            ),
            "pwsh"
        );
        assert_eq!(
            local_pwsh(Platform::Windows, Some(&path(&[without.path()]))),
            "powershell.exe"
        );
        assert_eq!(local_pwsh(Platform::Windows, None), "powershell.exe");
        assert_eq!(local_pwsh(Platform::Unix, None), "pwsh");
    }

    #[test]
    fn cmd_writes_a_crlf_utf8_file_and_runs_it_raw() {
        let dir = tempfile::tempdir().unwrap();
        let spec = launch_spec(
            ScriptDialect::Cmd,
            "echo é ✓\nexit /b 3",
            &windows(dir.path(), "pwsh"),
        )
        .unwrap();
        let file = spec.temp_file.as_ref().unwrap().path().to_path_buf();
        assert_eq!(file.parent(), Some(dir.path()));
        let name = file.file_name().unwrap().to_str().unwrap();
        assert!(
            name.starts_with("helix-snippet-") && name.ends_with(".cmd"),
            "{name}"
        );
        assert_eq!(
            std::fs::read(&file).unwrap(),
            "@echo off\r\nchcp 65001 >nul\r\necho é ✓\r\nexit /b 3\r\n".as_bytes()
        );
        assert_eq!(
            spec.argv,
            [
                "cmd.exe".to_string(),
                "/D".into(),
                "/Q".into(),
                "/C".into(),
                format!("\"\"{}\" 2>&1\"", file.display()),
            ]
        );
        assert!(spec.raw_args);
        assert!(!spec.marker);
        assert!(spec.stdin.is_none());
        drop(spec);
        assert!(!file.exists(), "the guard removes the file");
    }

    #[test]
    fn cmd_is_refused_outside_windows_and_remotely() {
        let unix = Place::Local(LocalShells {
            platform: Platform::Unix,
            pwsh: "pwsh".into(),
            temp_dir: std::env::temp_dir(),
        });
        assert!(matches!(
            launch_spec(ScriptDialect::Cmd, "ver", &unix),
            Err(LaunchError::Unsupported(Incompatible::CmdNeedsWindows))
        ));
        assert!(matches!(
            launch_spec(ScriptDialect::Cmd, "ver", &Place::Remote),
            Err(LaunchError::Unsupported(Incompatible::CmdOnlyHere))
        ));
    }

    #[test]
    fn cmd_file_contents_normalise_line_endings() {
        assert_eq!(
            cmd_file_contents("a\r\nb\n\nc\n"),
            b"@echo off\r\nchcp 65001 >nul\r\na\r\nb\r\n\r\nc\r\n"
        );
    }

    #[test]
    fn a_failed_temp_file_is_an_error() {
        let missing = Path::new("this folder does not exist").join("nested");
        let err = launch_spec(ScriptDialect::Cmd, "ver", &windows(&missing, "pwsh"))
            .err()
            .unwrap();
        assert!(matches!(err, LaunchError::TempFile(_)), "{err:?}");
    }

    #[test]
    fn the_guard_removes_the_file_also_after_a_panic() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let result = std::panic::catch_unwind(move || {
            let script = TempScript::create(&path, b"echo secret").unwrap();
            assert!(script.path().exists());
            panic!("a test that fails while the script exists");
        });
        assert!(result.is_err());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn debug_never_shows_the_script() {
        let spec = launch_spec(ScriptDialect::Sh, "export TOKEN=s3cret", &Place::Remote).unwrap();
        let shown = format!("{spec:?}");
        assert!(!shown.contains("s3cret"), "{shown}");
        assert!(shown.contains("<19 bytes>"), "{shown}");
    }

    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn write_aged(dir: &Path, name: &str, age: Duration) {
        let path = dir.join(name);
        std::fs::write(&path, b"x").unwrap();
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(SystemTime::now() - age).unwrap();
    }

    #[test]
    fn a_temp_script_name_carries_the_process_id() {
        let dir = tempfile::tempdir().unwrap();
        let script = TempScript::create(dir.path(), b"x").unwrap();
        let name = script.path().file_name().unwrap().to_str().unwrap();
        assert_eq!(
            owner_pid(name),
            Some(Owner::Pid(std::process::id())),
            "{name}"
        );
    }

    #[test]
    fn the_owner_is_parsed_from_the_name() {
        let uuid = "0d5c2a4e-8f1b-4c3a-9e7d-123456789abc";
        assert_eq!(
            owner_pid(&format!("helix-snippet-4242-{uuid}.cmd")),
            Some(Owner::Pid(4242))
        );
        // The old pattern, without a process id: its first uuid part may be digits.
        assert_eq!(
            owner_pid(&format!("helix-snippet-{uuid}.cmd")),
            Some(Owner::Unknown)
        );
        assert_eq!(
            owner_pid("helix-snippet-12345678-1234-1234-1234-123456789abc.cmd"),
            Some(Owner::Unknown)
        );
        assert_eq!(owner_pid("helix-snippet-x-y.cmd"), Some(Owner::Unknown));
        assert_eq!(owner_pid("helix-snippet-1.txt"), None);
        assert_eq!(owner_pid("other.cmd"), None);
    }

    #[test]
    fn sweeping_keeps_scripts_of_running_processes() {
        let dir = tempfile::tempdir().unwrap();
        let uuid = "0d5c2a4e-8f1b-4c3a-9e7d-123456789abc";
        let alive = format!("helix-snippet-100-{uuid}.cmd");
        let dead = format!("helix-snippet-200-{uuid}.cmd");
        // Old enough to be swept by age: a running process keeps it anyway.
        write_aged(dir.path(), &alive, Duration::from_secs(3 * 24 * 3600));
        write_aged(dir.path(), &dead, Duration::ZERO);
        for name in ["other.cmd", "helix-snippet-3.txt"] {
            std::fs::write(dir.path().join(name), b"x").unwrap();
        }
        let removed = sweep_with(dir.path(), SystemTime::now(), |pid| pid == 100);
        assert_eq!(removed, 1);
        assert_eq!(
            names_in(dir.path()),
            [alive.as_str(), "helix-snippet-3.txt", "other.cmd"]
        );
    }

    #[test]
    fn sweeping_removes_scripts_without_an_owner_only_when_old() {
        let dir = tempfile::tempdir().unwrap();
        let old = "helix-snippet-0d5c2a4e-8f1b-4c3a-9e7d-123456789abc.cmd";
        let new = "helix-snippet-1d5c2a4e-8f1b-4c3a-9e7d-123456789abc.cmd";
        let junk = "helix-snippet-junk.cmd";
        write_aged(dir.path(), old, SWEEP_AGE + Duration::from_secs(60));
        write_aged(dir.path(), new, SWEEP_AGE - Duration::from_secs(60));
        write_aged(dir.path(), junk, SWEEP_AGE + Duration::from_secs(60));
        let removed = sweep_with(dir.path(), SystemTime::now(), |_| true);
        assert_eq!(removed, 2);
        assert_eq!(names_in(dir.path()), [new]);
        assert_eq!(sweep_temp_scripts(&dir.path().join("missing")), 0);
    }

    #[cfg(windows)]
    #[test]
    fn sweeping_checks_real_processes() {
        let dir = tempfile::tempdir().unwrap();
        let mine = TempScript::create(dir.path(), b"x").unwrap();
        let mut child = std::process::Command::new("cmd.exe")
            .args(["/D", "/C", "exit 0"])
            .spawn()
            .unwrap();
        let gone = child.id();
        child.wait().unwrap();
        let dead = format!("helix-snippet-{gone}-0d5c2a4e-8f1b-4c3a-9e7d-123456789abc.cmd");
        std::fs::write(dir.path().join(&dead), b"x").unwrap();
        assert!(process_alive(std::process::id()));
        assert_eq!(sweep_temp_scripts(dir.path()), 1);
        assert!(mine.path().exists());
        assert!(!dir.path().join(&dead).exists());
    }

    #[test]
    fn clixml_errors_are_decoded_and_progress_is_dropped() {
        // As Windows PowerShell 5.1 wrote it for `throw "boom é"`, shortened.
        let ps5 = "#< CLIXML\r\n<Objs Version=\"1.1.0.1\" xmlns=\"http://schemas.microsoft.com/powershell/2004/04\"><Obj S=\"progress\" RefId=\"0\"><TN RefId=\"0\"><T>System.Management.Automation.PSCustomObject</T></TN><MS><I64 N=\"SourceId\">1</I64></MS></Obj><S S=\"Error\">boom é_x000D__x000A_</S><S S=\"Error\">At line:1 char:1_x000D__x000A_</S><S S=\"Error\">+ throw &quot;boom&quot; &lt;x&gt; &amp; _x005F_x_x000D__x000A_</S></Objs>";
        assert_eq!(
            String::from_utf8(decode_stderr(ps5.as_bytes())).unwrap(),
            "boom é\r\nAt line:1 char:1\r\n+ throw \"boom\" <x> & _x\r\n"
        );
        // PowerShell 7 keeps its colours.
        let ps7 = "#< CLIXML\n<Objs Version=\"1.1.0.1\" xmlns=\"http://schemas.microsoft.com/powershell/2004/04\"><S S=\"Error\">_x001B_[31;1mException: _x001B_[31;1mboom ✓_x001B_[0m_x000A_</S></Objs>";
        assert_eq!(
            String::from_utf8(decode_stderr(ps7.as_bytes())).unwrap(),
            "\x1b[31;1mException: \x1b[31;1mboom ✓\x1b[0m\n"
        );
        // A surrogate pair and plain text.
        assert_eq!(
            decode_stderr(b"#< CLIXML\n<Objs><S S=\"Error\">_xD83D__xDE00_</S></Objs>"),
            "😀".as_bytes()
        );
        assert_eq!(
            decode_stderr(b"sh: pwsh: not found\n"),
            b"sh: pwsh: not found\n"
        );
        assert_eq!(decode_stderr(b""), b"");
    }

    #[test]
    fn compatibility_follows_the_table() {
        use ScriptDialect::*;
        use TargetKind::*;
        let w = Platform::Windows;
        assert_eq!(compatible(Local, Pwsh, w), Ok(()));
        assert_eq!(compatible(Ssh, Sh, w), Ok(()));
        assert_eq!(
            compatible(Pod, Pwsh, w),
            Err(Incompatible::PwshOnlyHereAndSsh)
        );
        assert_eq!(compatible(Wsl, Cmd, w), Err(Incompatible::CmdOnlyHere));
    }
}
