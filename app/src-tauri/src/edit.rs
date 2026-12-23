//! Glue for opening files in other programs: per-process temporary folders, and opening
//! a file with its default program or the "Open with" dialog.

use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use helix_fs::{FsError, FsPath, LocalFs};

/// Extensions Helix never hands to the default program: it would run them.
const EXECUTABLE: &[&str] = &[
    "exe",
    "com",
    "bat",
    "cmd",
    "ps1",
    "psm1",
    "vbs",
    "vbe",
    "js",
    "jse",
    "wsf",
    "wsh",
    "msi",
    "msp",
    "lnk",
    "scr",
    "pif",
    "hta",
    "cpl",
    "jar",
    "reg",
    "chm",
    "url",
    "msc",
    "appref-ms",
    "application",
    "settingcontent-ms",
    "sct",
    "wsc",
    "inf",
    "scf",
    "appx",
    "msix",
    "appinstaller",
    "py",
    "pyw",
    "pyz",
    "pyzw",
    // Shells and interpreters a default program may be (Git Bash, Perl, …).
    "sh",
    "bash",
    "zsh",
    "ksh",
    "csh",
    "fish",
    "pl",
    "rb",
    "php",
    "tcl",
    "ahk",
    "vb",
    "ws",
    // Files Windows acts on when opened: add-ins, troubleshooters, connections, themes…
    "xll",
    "diagcab",
    "rdp",
    "wsb",
    "theme",
    "themepack",
    "desktopthemepack",
    "library-ms",
    "searchconnector-ms",
    "ps1xml",
    "psc1",
    "psd1",
    "msh",
    "msh1",
    "msh2",
    "mshxml",
    "msh1xml",
    "msh2xml",
    "gadget",
    "website",
    #[cfg(unix)]
    "desktop",
    #[cfg(unix)]
    "appimage",
];

/// Programs that run the file they are given: a default program like this (Git Bash
/// for `.sh`) gets the "Open with" dialog instead.
// Only the Windows open path asks for the handler; the tests run everywhere.
#[cfg_attr(not(windows), allow(dead_code))]
const SCRIPT_HOSTS: &[&str] = &[
    "bash",
    "sh",
    "git-bash",
    "zsh",
    "perl",
    "ruby",
    "php",
    "python",
    "pythonw",
    "py",
    "pyw",
    "node",
    "wscript",
    "cscript",
    "mshta",
    "msdt",
    // Not rundll32: Windows Photo Viewer shows images with it, and the risky types it
    // handles (.cpl, .url, .scf…) are in EXECUTABLE.
    "powershell",
    "pwsh",
    "cmd",
    "java",
    "javaw",
    "wsl",
    "regedit",
    "msiexec",
];

/// True if `handler_exe`, a file's default program, would run the file rather than
/// show it. Versions in the name count too: `python3.12.exe` is `python`.
#[cfg_attr(not(windows), allow(dead_code))]
fn runs_code(handler_exe: &Path) -> bool {
    let path = handler_exe.to_string_lossy();
    // Both separators, so a Windows path is understood on any system.
    let name = path.rsplit(['/', '\\']).next().unwrap_or_default();
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    let unversioned = stem.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    SCRIPT_HOSTS
        .iter()
        .any(|h| h.eq_ignore_ascii_case(stem) || h.eq_ignore_ascii_case(unversioned))
}

/// The programs Windows may start to "open" a file with extension `ext` (no dot): the
/// shell's choice and the classic class of the extension (`HKCR\.ext`). They differ when
/// the user never picked a program: the shell reports the "Open with" dialog, while the
/// class (Git Bash for `.sh`) is what a default open may still run.
#[cfg(windows)]
fn open_handlers(ext: &str) -> Vec<PathBuf> {
    let mut handlers: Vec<PathBuf> = open_handler(&format!(".{ext}")).into_iter().collect();
    if let Some(class) = extension_class(ext) {
        handlers.extend(open_handler(&class));
    }
    handlers
}

/// The program that runs the "open" verb of `assoc` (`.ext` or a class name); `None`
/// when there is none or the query fails.
#[cfg(windows)]
fn open_handler(assoc: &str) -> Option<PathBuf> {
    use windows::Win32::UI::Shell::{ASSOCF_NONE, ASSOCSTR_EXECUTABLE, AssocQueryStringW};
    use windows::core::{HSTRING, PWSTR};
    let assoc = HSTRING::from(assoc);
    let verb = HSTRING::from("open");
    let mut buf = vec![0u16; 1024];
    let mut len = buf.len() as u32;
    // SAFETY: `buf` holds `len` u16s; both strings are NUL-terminated HSTRINGs.
    let hr = unsafe {
        AssocQueryStringW(
            ASSOCF_NONE,
            ASSOCSTR_EXECUTABLE,
            &assoc,
            &verb,
            Some(PWSTR(buf.as_mut_ptr())),
            &mut len,
        )
    };
    if hr.is_err() {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let exe = String::from_utf16_lossy(&buf[..end]);
    (!exe.is_empty()).then(|| PathBuf::from(exe))
}

/// The class name in `HKEY_CLASSES_ROOT\.ext` (`sh_auto_file`), if any.
#[cfg(windows)]
fn extension_class(ext: &str) -> Option<String> {
    use windows::Win32::System::Registry::{HKEY_CLASSES_ROOT, RRF_RT_REG_SZ, RegGetValueW};
    use windows::core::{HSTRING, PCWSTR};
    let key = HSTRING::from(format!(".{ext}"));
    let mut buf = vec![0u16; 512];
    let mut bytes = (buf.len() * 2) as u32;
    // SAFETY: `buf` holds `bytes` bytes; `key` is a NUL-terminated HSTRING.
    let status = unsafe {
        RegGetValueW(
            HKEY_CLASSES_ROOT,
            &key,
            PCWSTR::null(),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    if status.is_err() {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let class = String::from_utf16_lossy(&buf[..end]);
    (!class.is_empty()).then_some(class)
}

/// True if a default program for `native` would run it (Windows only).
fn handler_runs_code(native: &Path) -> bool {
    #[cfg(windows)]
    {
        native.extension().is_some_and(|e| {
            open_handlers(&e.to_string_lossy())
                .iter()
                .any(|exe| runs_code(exe))
        })
    }
    #[cfg(not(windows))]
    {
        let _ = native;
        false
    }
}

/// Name of the folder under the temp dir that holds all Helix roots. On Unix the temp
/// dir is shared, so the folder is per user.
#[cfg(unix)]
fn parent_name() -> String {
    // SAFETY: getuid has no preconditions and cannot fail.
    format!("Helix-{}", unsafe { libc::getuid() })
}

#[cfg(not(unix))]
fn parent_name() -> String {
    "Helix".to_string()
}

/// Creates `<temp>/Helix[-uid]`. On Unix it is private (0700); an existing one that is
/// not ours or is open to group/others is refused rather than tightened.
fn prepare_parent(parent: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt};
        match std::fs::symlink_metadata(parent) {
            Ok(m) => {
                // SAFETY: getuid has no preconditions and cannot fail.
                let uid = unsafe { libc::getuid() };
                if !m.is_dir() || m.uid() != uid || m.mode() & 0o077 != 0 {
                    return Err(std::io::Error::other(format!(
                        "{} is not a private folder of this user",
                        parent.display()
                    )));
                }
                Ok(())
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                std::fs::DirBuilder::new().mode(0o700).create(parent)
            }
            Err(e) => Err(e),
        }
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(parent)
    }
}

/// Creates this process's root folder, private on Unix.
fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().mode(0o700).create(dir)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir(dir)
    }
}

/// True if opening `name` with its default program would run it. Windows ignores
/// trailing dots and spaces, so `evil.bat.` counts as a batch file.
pub fn is_executable(name: &str) -> bool {
    let name = name.trim_end_matches(['.', ' ']);
    match name.rsplit_once('.') {
        Some((_, ext)) => EXECUTABLE.iter().any(|e| e.eq_ignore_ascii_case(ext)),
        None => false,
    }
}

/// This process's temporary folders: `<temp>/Helix/<pid>/`, one numbered folder per
/// opened file or drag. A `<pid>.lock` file beside it stays locked while the process
/// lives, so a later start can tell which roots are left over and remove them.
pub struct TempRoot {
    root: PathBuf,
    lock_path: PathBuf,
    /// `<temp>/Helix` as the OS reports it (long names), to recognise dropped paths.
    helix_dir: PathBuf,
    next: AtomicU64,
    _lock: File,
}

impl TempRoot {
    /// Creates this process's root under `base` (normally `std::env::temp_dir()`) and
    /// removes the roots of processes that are gone.
    pub fn create(base: &Path) -> std::io::Result<Self> {
        let parent = base.join(parent_name());
        prepare_parent(&parent)?;
        let name = std::process::id().to_string();
        // The lock file comes before the folder: a folder without one is never live.
        let lock_path = parent.join(format!("{name}.lock"));
        let lock = File::create(&lock_path)?;
        lock.try_lock().map_err(|e| match e {
            TryLockError::Error(e) => e,
            TryLockError::WouldBlock => std::io::Error::other("the temporary folder is in use"),
        })?;
        let root = parent.join(&name);
        // A reused pid may find the folder of a process that is gone.
        let _ = std::fs::remove_dir_all(&root);
        create_private_dir(&root)?;
        sweep(&parent, &name);
        Ok(Self {
            helix_dir: std::fs::canonicalize(&parent)?,
            root,
            lock_path,
            next: AtomicU64::new(1),
            _lock: lock,
        })
    }

    /// A new, empty folder for one opened file or one drag.
    pub fn create_dir(&self) -> Result<FsPath, FsError> {
        let n = self.next.fetch_add(1, Ordering::Relaxed);
        let dir = self.root.join(n.to_string());
        std::fs::create_dir(&dir).map_err(|e| FsError::Io(format!("{}: {e}", dir.display())))?;
        LocalFs::from_native(&dir)
    }

    /// Removes a folder made by `create_dir`, with its contents. A file an editor still
    /// holds open keeps it; the next start removes it.
    pub fn remove_dir(&self, path: &FsPath) -> Result<(), FsError> {
        let native = LocalFs::native(path)?;
        if native.parent() != Some(self.root.as_path()) {
            return Err(FsError::InvalidPath(path.to_string()));
        }
        let _ = std::fs::remove_dir_all(&native);
        Ok(())
    }

    /// True if `native` lies in a Helix temporary folder (this process's or another's):
    /// a drag out of Helix that comes back in.
    pub fn contains(&self, native: &Path) -> bool {
        std::fs::canonicalize(native).is_ok_and(|p| p.starts_with(&self.helix_dir))
    }

    /// Empties the root and keeps it and its lock, so another Helix does not sweep it.
    /// A file an editor still holds open stays until exit or the next start.
    pub fn clear(&self) {
        let Ok(children) = std::fs::read_dir(&self.root) else {
            return;
        };
        for child in children.flatten() {
            let path = child.path();
            // Fails on a file, which the second call removes.
            if std::fs::remove_dir_all(&path).is_err() {
                let _ = std::fs::remove_file(&path);
            }
        }
    }

    /// Removes this process's root, at exit.
    pub fn remove_all(&self) {
        let _ = std::fs::remove_dir_all(&self.root);
        // Std opens files with FILE_SHARE_DELETE, so this works while we hold the lock.
        let _ = std::fs::remove_file(&self.lock_path);
    }
}

/// Removes `<parent>/<pid>` folders whose lock file is missing or not locked.
fn sweep(parent: &Path, own: &str) {
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            if name == own {
                continue;
            }
            let lock_path = parent.join(format!("{name}.lock"));
            if unlocked(&lock_path) {
                let _ = std::fs::remove_dir_all(entry.path());
                let _ = std::fs::remove_file(&lock_path);
            }
        } else if let Some(pid) = name.strip_suffix(".lock")
            && pid != own
            && !parent.join(pid).exists()
            && unlocked(&entry.path())
        {
            // A lock file whose folder is gone: left by an exit that removed only the folder.
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// True if the lock file is missing or no process holds it.
fn unlocked(lock_path: &Path) -> bool {
    // The file is closed (and so unlocked again) when `file` drops.
    match File::open(lock_path) {
        Ok(file) => file.try_lock().is_ok(),
        Err(_) => true,
    }
}

/// Opens `native` in another program. Executables, files whose default program is a
/// script host (Git Bash for `.sh`), and `choose` get the "Open with" dialog; so does a
/// file without a default program.
pub fn open(native: &Path, choose: bool) -> Result<(), FsError> {
    if !native.is_file() {
        return Err(FsError::NotFound(native.display().to_string()));
    }
    let name = native
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if choose || is_executable(&name) || handler_runs_code(native) {
        return open_with_dialog(native);
    }
    #[cfg(windows)]
    {
        open_default(native).or_else(|_| open_with_dialog(native))
    }
    #[cfg(not(windows))]
    {
        open_default(native)
    }
}

fn open_default(native: &Path) -> Result<(), FsError> {
    tauri_plugin_opener::open_path(native, None::<&str>).map_err(|e| FsError::Io(e.to_string()))
}

#[cfg(windows)]
fn open_with_dialog(native: &Path) -> Result<(), FsError> {
    use std::os::windows::process::CommandExt;
    // OpenAs_RunDLL takes the rest of the command line as the path, without quotes.
    std::process::Command::new("rundll32.exe")
        .raw_arg(format!("shell32.dll,OpenAs_RunDLL {}", native.display()))
        .spawn()
        .map(|_| ())
        .map_err(|e| FsError::Io(format!("Could not show the Open with dialog: {e}")))
}

/// There is no such dialog elsewhere: the default program, but never for executables.
#[cfg(not(windows))]
fn open_with_dialog(native: &Path) -> Result<(), FsError> {
    let name = native
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if is_executable(&name) {
        return Err(FsError::Unsupported(format!(
            "Opening {name} is not supported on this system"
        )));
    }
    open_default(native)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn executables_are_recognised_by_their_last_extension() {
        for name in [
            "setup.exe",
            "RUN.BAT",
            "x.Ps1",
            "tool.jar",
            ".bat",
            "evil.bat. ",
            "help.CHM",
            "site.url",
            "tool.py",
            "x.appref-ms",
            "deploy.sh",
            "run.BASH",
            "x.zsh",
            "x.ksh",
            "x.csh",
            "x.fish",
            "x.pl",
            "x.rb",
            "x.php",
            "x.tcl",
            "x.ahk",
            "x.pyz",
            "x.pyzw",
            "x.xll",
            "x.diagcab",
            "x.rdp",
            "x.wsb",
            "x.theme",
            "x.themepack",
            "x.desktopthemepack",
            "x.library-ms",
            "x.searchconnector-ms",
            "x.ps1xml",
            "x.psc1",
            "x.psd1",
            "x.msh",
            "x.msh1",
            "x.msh2",
            "x.mshxml",
            "x.msh1xml",
            "x.msh2xml",
            "x.gadget",
            "x.vb",
            "x.ws",
            "x.website",
        ] {
            assert!(is_executable(name), "{name}");
        }
        for name in ["app.desktop", "tool.AppImage"] {
            assert_eq!(is_executable(name), cfg!(unix), "{name}");
        }
        for name in [
            "notes.txt",
            "x.tar.gz",
            "Makefile",
            "deploy.bat.txt",
            "nginx.conf",
            "",
        ] {
            assert!(!is_executable(name), "{name}");
        }
    }

    #[test]
    fn script_hosts_and_interpreters_run_code() {
        for exe in [
            r"C:\Program Files\Git\git-bash.exe",
            r"C:\Program Files\Git\usr\bin\BASH.EXE",
            r"C:\Windows\System32\WScript.exe",
            r"C:\Python312\python.exe",
            r"C:\Windows\py.exe",
            r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
            r"C:\Program Files\PowerShell\7\pwsh.exe",
            r"C:\Windows\System32\mshta.exe",
            r"C:\Windows\regedit.exe",
            r"C:\Windows\System32\msiexec.exe",
            r"C:\Program Files\nodejs\node.exe",
            "/usr/bin/perl",
        ] {
            assert!(runs_code(Path::new(exe)), "{exe}");
        }
        for exe in [
            r"C:\Windows\System32\notepad.exe",
            r"C:\Program Files\Microsoft VS Code\Code.exe",
            r"C:\Program Files\Notepad++\notepad++.exe",
            r"C:\Program Files\Microsoft Office\root\Office16\EXCEL.EXE",
            r"C:\tools\bashful.exe",
            // Windows Photo Viewer shows images through rundll32.
            r"C:\Windows\System32\rundll32.exe",
            "",
        ] {
            assert!(!runs_code(Path::new(exe)), "{exe}");
        }
    }

    /// Run by hand on a machine where `.sh` opens in Git Bash:
    /// `cargo test -p helix-app --lib -- --ignored --nocapture open_handler`.
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn open_handler_of_sh_is_a_script_host() {
        let sh = open_handlers("sh");
        println!(".sh opens with {sh:?}");
        assert!(sh.iter().any(|exe| runs_code(exe)));
        assert!(handler_runs_code(Path::new(r"C:\x\deploy.sh")));
        let txt = open_handlers("txt");
        println!(".txt opens with {txt:?}");
        assert!(!txt.is_empty() && !txt.iter().any(|exe| runs_code(exe)));
        assert!(!handler_runs_code(Path::new(r"C:\x\notes.txt")));
    }

    #[test]
    fn each_dir_is_new_empty_and_inside_the_root() {
        let base = tempfile::tempdir().unwrap();
        let temp = TempRoot::create(base.path()).unwrap();
        let a = temp.create_dir().unwrap();
        let b = temp.create_dir().unwrap();
        assert_ne!(a, b);
        let native = LocalFs::native(&a).unwrap();
        assert!(native.is_dir());
        assert_eq!(std::fs::read_dir(&native).unwrap().count(), 0);
        assert!(
            native.starts_with(
                base.path()
                    .join(parent_name())
                    .join(std::process::id().to_string())
            )
        );
    }

    #[test]
    fn remove_dir_removes_contents_but_only_inside_the_root() {
        let base = tempfile::tempdir().unwrap();
        let temp = TempRoot::create(base.path()).unwrap();
        let dir = temp.create_dir().unwrap();
        let native = LocalFs::native(&dir).unwrap();
        std::fs::write(native.join("a.txt"), b"x").unwrap();
        temp.remove_dir(&dir).unwrap();
        assert!(!native.exists());

        let elsewhere = tempfile::tempdir().unwrap();
        let outside = LocalFs::from_native(elsewhere.path()).unwrap();
        assert_eq!(temp.remove_dir(&outside).unwrap_err().code(), "invalid");
        assert!(elsewhere.path().exists());
        let root = LocalFs::from_native(
            &base
                .path()
                .join(parent_name())
                .join(std::process::id().to_string()),
        )
        .unwrap();
        assert_eq!(temp.remove_dir(&root).unwrap_err().code(), "invalid");
    }

    /// The parent folder as a previous run left it: private on Unix, or `create` refuses it.
    fn existing_parent(base: &Path) -> PathBuf {
        let parent = base.join(parent_name());
        std::fs::create_dir_all(&parent).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        parent
    }

    #[test]
    fn roots_of_gone_processes_are_swept_and_live_ones_kept() {
        let base = tempfile::tempdir().unwrap();
        let helix = existing_parent(base.path());
        // 999: no lock file. 998: lock file held by a "live" process. 997: lock file nobody holds.
        for pid in ["999", "998", "997"] {
            std::fs::create_dir_all(helix.join(pid)).unwrap();
            std::fs::write(helix.join(pid).join("a.txt"), b"x").unwrap();
        }
        let live = File::create(helix.join("998.lock")).unwrap();
        live.try_lock().unwrap();
        File::create(helix.join("997.lock")).unwrap();

        let _temp = TempRoot::create(base.path()).unwrap();
        assert!(!helix.join("999").exists());
        assert!(helix.join("998").exists());
        assert!(!helix.join("997").exists());
        assert!(!helix.join("997.lock").exists());
        drop(live);
    }

    #[test]
    fn paths_in_helix_temp_folders_are_recognised() {
        let base = tempfile::tempdir().unwrap();
        let temp = TempRoot::create(base.path()).unwrap();
        let dir = LocalFs::native(&temp.create_dir().unwrap()).unwrap();
        std::fs::write(dir.join("a.txt"), b"x").unwrap();
        assert!(temp.contains(&dir.join("a.txt")));
        let elsewhere = tempfile::tempdir().unwrap();
        std::fs::write(elsewhere.path().join("a.txt"), b"x").unwrap();
        assert!(!temp.contains(&elsewhere.path().join("a.txt")));
        assert!(!temp.contains(&elsewhere.path().join("missing.txt")));
    }

    #[test]
    fn orphan_lock_files_are_swept_unless_held() {
        let base = tempfile::tempdir().unwrap();
        let helix = existing_parent(base.path());
        File::create(helix.join("996.lock")).unwrap();
        let held = File::create(helix.join("995.lock")).unwrap();
        held.try_lock().unwrap();
        let _temp = TempRoot::create(base.path()).unwrap();
        assert!(!helix.join("996.lock").exists());
        assert!(helix.join("995.lock").exists());
        drop(held);
    }

    #[test]
    fn create_wipes_a_leftover_own_root() {
        let base = tempfile::tempdir().unwrap();
        let root = existing_parent(base.path()).join(std::process::id().to_string());
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("old.txt"), b"x").unwrap();
        let _temp = TempRoot::create(base.path()).unwrap();
        assert!(!root.join("old.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn root_is_private_and_foreign_parents_are_refused() {
        use std::os::unix::fs::PermissionsExt;
        let base = tempfile::tempdir().unwrap();
        let _temp = TempRoot::create(base.path()).unwrap();
        let parent = base.path().join(parent_name());
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&parent), 0o700);
        assert_eq!(mode(&parent.join(std::process::id().to_string())), 0o700);

        let loose = tempfile::tempdir().unwrap();
        let parent = loose.path().join(parent_name());
        std::fs::create_dir(&parent).unwrap();
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(TempRoot::create(loose.path()).is_err());
        assert_eq!(mode(&parent), 0o755);
    }

    #[test]
    fn clear_empties_the_root_and_keeps_it_live() {
        let base = tempfile::tempdir().unwrap();
        let temp = TempRoot::create(base.path()).unwrap();
        let dir = LocalFs::native(&temp.create_dir().unwrap()).unwrap();
        std::fs::write(dir.join("a.txt"), b"x").unwrap();
        std::fs::write(temp.root.join("loose.txt"), b"x").unwrap();
        temp.clear();
        assert!(temp.root.is_dir());
        assert!(temp.lock_path.exists());
        assert_eq!(std::fs::read_dir(&temp.root).unwrap().count(), 0);
        assert!(
            LocalFs::native(&temp.create_dir().unwrap())
                .unwrap()
                .is_dir()
        );
    }

    #[test]
    fn remove_all_removes_the_root() {
        let base = tempfile::tempdir().unwrap();
        let temp = TempRoot::create(base.path()).unwrap();
        let dir = LocalFs::native(&temp.create_dir().unwrap()).unwrap();
        let lock = dir.parent().unwrap().with_extension("lock");
        assert!(lock.exists());
        temp.remove_all();
        assert!(!dir.exists());
        assert!(!lock.exists());
    }

    #[test]
    fn opening_a_missing_file_fails_before_launching_anything() {
        let base = tempfile::tempdir().unwrap();
        let err = open(&base.path().join("missing.txt"), false).unwrap_err();
        assert_eq!(err.code(), "not_found");
    }
}
