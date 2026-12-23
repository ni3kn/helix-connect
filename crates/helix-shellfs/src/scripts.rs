//! The fixed `sh` scripts. Paths only ever arrive as positional arguments ("$1", "$2"),
//! and every command puts `--` before them.

/// Missing tools, the working directory (the image's WORKDIR) and $HOME.
pub(crate) const PROBE: &str = r#"missing=
for t in stat cat mkdir mv rm rmdir chmod cp touch readlink; do
  command -v "$t" >/dev/null 2>&1 || missing="$missing $t"
done
printf 'missing:%s\n' "$missing"
printf 'pwd:%s\n' "$(pwd)"
printf 'home:%s\n' "$HOME""#;

/// The entries of "$1": stat in batches of 200 names (all names in one call can pass
/// ARG_MAX), then `--links--` and three lines per symlink (`stat -L` of the target or `-`,
/// the link text, the name). Names with a newline are skipped.
/// The `-d`/`-x`/`-r` checks come first because dash's `cd` error does not say why it
/// failed, and an unreadable folder would glob to nothing and list as empty.
/// An entry that cannot be stat'ed (it vanished after the glob, e.g. in /proc or /tmp) is
/// left out instead of failing the whole folder.
pub(crate) const LIST: &str = r#"[ -d "$1" ] || { echo "No such file or directory: $1" >&2; exit 1; }
[ -x "$1" ] || { echo "Permission denied: $1" >&2; exit 1; }
[ -r "$1" ] || { echo "Permission denied: $1" >&2; exit 1; }
cd -- "$1" || exit 1
nl='
'
set --
for f in * .[!.]* ..?*; do
  case $f in *"$nl"*) continue ;; esac
  if [ -e "$f" ] || [ -L "$f" ]; then set -- "$@" "$f"; fi
  if [ "$#" -ge 200 ]; then stat -c '%f %s %Y %U %G %n' -- "$@" 2>/dev/null || :; set --; fi
done
if [ "$#" -gt 0 ]; then stat -c '%f %s %Y %U %G %n' -- "$@" 2>/dev/null || :; fi
echo '--links--'
for f in * .[!.]* ..?*; do
  case $f in *"$nl"*) continue ;; esac
  [ -L "$f" ] || continue
  t=$(readlink -- "$f")
  case $t in *"$nl"*) t= ;; esac
  r=$(stat -L -c '%f %s' -- "$f" 2>/dev/null) || r=-
  printf '%s\n%s\n%s\n' "$r" "$t" "$f"
done"#;

/// Like LIST, for the single path "$1".
pub(crate) const STAT: &str = r#"stat -c '%f %s %Y %U %G %n' -- "$1" || exit 1
echo '--links--'
if [ -L "$1" ]; then
  t=$(readlink -- "$1")
  r=$(stat -L -c '%f %s' -- "$1" 2>/dev/null) || r=-
  printf '%s\n%s\n%s\n' "$r" "$t" "$1"
fi"#;

pub(crate) const READ: &str = r#"cat -- "$1""#;
/// Opens "$1" first and prints the marker `R` once it is open, so the caller knows the
/// file exists (and an open error surfaces right away); after that stdout stays silent.
/// `cat` must not be the shell's last command (no `exec cat`): the shell has to keep its
/// stdout and stderr open until `cat` has read stdin to the end. Some exec layers close
/// the command's stdin as soon as its stdout or stderr reaches EOF (containerd's CRI exec,
/// so `kubectl exec`), which would silently cut the file short.
pub(crate) const WRITE: &str = r#"exec 3>"$1" || exit 1
printf R
cat >&3 || exit 1
exec 3>&-"#;

/// The byte WRITE prints once the target is open.
pub(crate) const WRITE_OPENED: u8 = b'R';
pub(crate) const MKDIR: &str = r#"mkdir -- "$1""#;
pub(crate) const RENAME: &str = r#"mv -- "$1" "$2""#;
pub(crate) const COPY: &str = r#"cp -p -- "$1" "$2""#;

/// "$2" is 1 for a recursive delete of a folder.
pub(crate) const REMOVE: &str = r#"[ -e "$1" ] || [ -L "$1" ] || { echo "No such file or directory: $1" >&2; exit 1; }
if [ -d "$1" ] && [ ! -L "$1" ]; then
  if [ "$2" = 1 ]; then rm -rf -- "$1"; else rmdir -- "$1"; fi
else
  rm -f -- "$1"
fi"#;

/// "$2" is the octal mode.
pub(crate) const CHMOD: &str = r#"chmod -- "$2" "$1""#;

/// "$2" is `YYYYMMDDhhmm.ss` in UTC.
pub(crate) const TOUCH: &str = r#"TZ=UTC0 touch -c -t "$2" -- "$1""#;

pub(crate) const REALPATH: &str = r#"[ -e "$1" ] || { echo "No such file or directory: $1" >&2; exit 1; }
readlink -f -- "$1""#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_checks_existence_and_access_before_cd() {
        // dash's `cd` error does not say why, so the reason is reported up front.
        let cd = LIST.find(r#"cd -- "$1""#).unwrap();
        let exists = LIST.find(r#"[ -d "$1" ] || { echo "No such file or directory: $1" >&2"#);
        let access = LIST.find(r#"[ -x "$1" ] || { echo "Permission denied: $1" >&2"#);
        let read = LIST.find(r#"[ -r "$1" ] || { echo "Permission denied: $1" >&2"#);
        assert!(exists.is_some_and(|i| i < cd));
        assert!(access.is_some_and(|i| i < cd));
        assert!(read.is_some_and(|i| i < cd));
    }

    /// LIST run by the real `sh`, as `ShellFileSystem` runs it.
    #[cfg(unix)]
    mod real_shell {
        use std::os::unix::fs::PermissionsExt;
        use std::path::Path;
        use std::process::{Command, Output};

        use helix_fs::Kind;

        use super::LIST;
        use crate::parse::parse_listing;

        fn list(dir: &Path) -> Output {
            Command::new("sh")
                .args(["-c", LIST, "sh"])
                .arg(dir)
                .output()
                .unwrap()
        }

        #[test]
        fn a_folder_whose_names_pass_arg_max_lists_every_entry() {
            let out = Command::new("getconf").arg("ARG_MAX").output().unwrap();
            let arg_max: usize = String::from_utf8_lossy(&out.stdout).trim().parse().unwrap();
            let name = "x".repeat(200);
            let count = arg_max / name.len() + 100;
            if count > 200_000 {
                eprintln!("skipped: ARG_MAX {arg_max} would need {count} files");
                return;
            }
            let dir = tempfile::tempdir().unwrap();
            for i in 0..count {
                std::fs::File::create(dir.path().join(format!("{name}{i}"))).unwrap();
            }
            std::os::unix::fs::symlink(format!("{name}0"), dir.path().join("link")).unwrap();
            let out = list(dir.path());
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            let entries = parse_listing(&String::from_utf8_lossy(&out.stdout));
            assert_eq!(entries.len(), count + 1);
            let link = entries.iter().find(|e| e.name == "link").unwrap();
            assert_eq!(link.link_target, Some(format!("{name}0")));
            assert_eq!(link.resolved, Some(Kind::File));
        }

        #[test]
        fn an_unreadable_folder_is_refused_instead_of_listed_as_empty() {
            let dir = tempfile::tempdir().unwrap();
            let locked = dir.path().join("locked");
            std::fs::create_dir(&locked).unwrap();
            std::fs::File::create(locked.join("a")).unwrap();
            let mode = |m| std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(m));
            mode(0o300).unwrap();
            // Root (as in CI) reads the folder anyway.
            let readable = std::fs::read_dir(&locked).is_ok();
            let out = (!readable).then(|| list(&locked));
            mode(0o700).unwrap();
            let Some(out) = out else {
                eprintln!("skipped: this user can read a folder without read permission");
                return;
            };
            assert!(
                !out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stdout)
            );
            assert_eq!(
                String::from_utf8_lossy(&out.stderr).trim(),
                format!("Permission denied: {}", locked.display())
            );
        }
    }

    #[test]
    fn list_skips_entries_that_cannot_be_stated() {
        assert!(LIST.contains(r#"-- "$@" 2>/dev/null || :"#));
    }

    #[test]
    fn write_prints_the_marker_only_after_opening() {
        let open = WRITE.find(r#"exec 3>"$1" || exit 1"#).unwrap();
        let marker = WRITE.find("printf R").unwrap();
        let cat = WRITE.find("cat >&3 || exit 1").unwrap();
        assert!(open < marker && marker < cat);
        assert_eq!(WRITE_OPENED, b'R');
    }

    #[test]
    fn write_keeps_the_shell_and_its_output_alive_until_cat_ends() {
        // stdout/stderr reaching EOF early makes containerd's CRI exec close stdin.
        assert!(!WRITE.contains("exec cat"));
        assert!(!WRITE.trim_end().ends_with("cat >&3"));
    }
}
