use super::*;
use helix_shell::Output;

fn utf16(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect()
}

fn out(status: Option<i32>, stdout: &[u8], stderr: &[u8]) -> Output {
    Output {
        status,
        stdout: stdout.to_vec(),
        stderr: stderr.to_vec(),
    }
}

fn distro(name: &str, state: &str, version: u8, default: bool) -> Distro {
    Distro {
        name: name.into(),
        state: state.into(),
        version,
        default,
    }
}

// `wsl.exe -l -v` on the inbox WSL of the development PC: UTF-16LE without a BOM.
const REAL: &str = "  NAME      STATE           VERSION\r\n* Ubuntu    Stopped         2\r\n";

#[test]
fn decodes_utf8_and_utf16() {
    assert_eq!(decode_output(b"plain text\n"), "plain text\n");
    assert_eq!(decode_output(&utf16("Ubuntu")), "Ubuntu");
    let mut bom = vec![0xFF, 0xFE];
    bom.extend(utf16("Ubuntu"));
    assert_eq!(decode_output(&bom), "Ubuntu");
    let mut odd = utf16("ok");
    odd.push(b'x');
    assert_eq!(decode_output(&odd), "ok");
    assert_eq!(decode_output(b""), "");
}

#[test]
fn parses_the_real_list() {
    assert_eq!(
        parse_list(&utf16(REAL)),
        vec![distro("Ubuntu", "Stopped", 2, true)]
    );
    assert_eq!(
        parse_list(REAL.as_bytes()),
        vec![distro("Ubuntu", "Stopped", 2, true)]
    );
}

#[test]
fn parses_several_distros_from_the_right() {
    let text = "  NAME            STATE           VERSION\n\
                * Ubuntu-22.04    Running         2\n  \
                Debian          Stopped         1\n\
                *Alpine Running 2\n";
    assert_eq!(
        parse_list(text.as_bytes()),
        vec![
            distro("Ubuntu-22.04", "Running", 2, true),
            distro("Debian", "Stopped", 1, false),
            distro("Alpine", "Running", 2, true),
        ]
    );
}

#[test]
fn localized_header_and_state() {
    let text = "  NAAM      STATUS          VERSIE\r\n* Ubuntu    Gestopt         2\r\n";
    assert_eq!(
        parse_list(&utf16(text)),
        vec![distro("Ubuntu", "Gestopt", 2, true)]
    );
}

#[test]
fn multi_word_localized_states() {
    let text = "  NAME   STATE   VERSION\n\
                * Ubuntu-22.04   Wird ausgeführt 2\n  \
                Debian   En cours d'exécution   2\n\
                *Ubuntu Running 2\n";
    assert_eq!(
        parse_list(text.as_bytes()),
        vec![
            distro("Ubuntu-22.04", "Wird ausgeführt", 2, true),
            distro("Debian", "En cours d'exécution", 2, false),
            distro("Ubuntu", "Running", 2, true),
        ]
    );
}

#[test]
fn no_distros_message_is_an_empty_list_in_any_language() {
    let en = "Windows Subsystem for Linux has no installed distributions.\r\n\
              Distributions can be installed by visiting the Microsoft Store:\r\n\
              https://aka.ms/wslstore\r\n";
    assert!(parse_list(&utf16(en)).is_empty());
    let nl = "Windows-subsysteem voor Linux heeft geen geïnstalleerde distributies.\r\n";
    assert!(parse_list(&utf16(nl)).is_empty());
    assert!(parse_list(b"").is_empty());
}

#[test]
fn names_are_checked() {
    assert!(valid_distro_name("Ubuntu-22.04"));
    assert!(valid_distro_name("my_distro"));
    assert!(!valid_distro_name(""));
    assert!(!valid_distro_name("-d"));
    assert!(!valid_distro_name("two words"));
    assert!(valid_user_name("dev"));
    assert!(valid_user_name("_svc-1"));
    assert!(!valid_user_name(""));
    assert!(!valid_user_name("-u"));
    assert!(!valid_user_name("a b"));
}

#[test]
fn argv_shapes() {
    assert_eq!(list_command().argv, vec!["wsl.exe", "-l", "-v"]);
    assert_eq!(
        exec_prefix("Ubuntu", None),
        vec!["wsl.exe", "-d", "Ubuntu", "--cd", "~", "--exec"]
    );
    assert_eq!(
        exec_prefix("Ubuntu", Some("dev")),
        vec![
            "wsl.exe", "-d", "Ubuntu", "-u", "dev", "--cd", "~", "--exec"
        ]
    );
    assert_eq!(
        terminal_argv("Ubuntu", None, None),
        vec!["wsl.exe", "-d", "Ubuntu", "--cd", "~"]
    );
    assert_eq!(
        terminal_argv("Ubuntu", Some("dev"), Some("/srv/app")),
        vec!["wsl.exe", "-d", "Ubuntu", "-u", "dev", "--cd", "/srv/app"]
    );
    let argv = resolve_start_dir_argv(&exec_prefix("Ubuntu", None), "~/x");
    assert_eq!(&argv[..6], &exec_prefix("Ubuntu", None)[..]);
    assert_eq!(&argv[6..], &["sh", "-c", RESOLVE_START_DIR, "sh", "~/x"]);
}

#[test]
fn wsl_own_errors_are_recognised() {
    let distro_gone = utf16("There is no distribution with the supplied name.\r\n");
    assert_eq!(
        exec_failure(&out(Some(-1), &distro_gone, b"")),
        Some(WslError::DistroNotFound)
    );
    let no_user = utf16("User not found.\r\n");
    assert_eq!(
        exec_failure(&out(Some(-1), &no_user, b"")),
        Some(WslError::UserNotFound)
    );
    // Some versions exit with 1 here.
    assert_eq!(
        exec_failure(&out(Some(1), &no_user, b"")),
        Some(WslError::UserNotFound)
    );
    let store = b"The distribution could not be found.\r\nError code: Wsl/Service/WSL_E_DISTRO_NOT_FOUND\r\n";
    assert_eq!(
        exec_failure(&out(Some(1), store, b"")),
        Some(WslError::DistroNotFound)
    );
    let other = b"Something broke.\nError code: Wsl/Service/CreateInstance/E_FAIL\n";
    assert_eq!(
        exec_failure(&out(Some(1), other, b"")),
        Some(WslError::Wsl("Something broke.".into()))
    );
    // A localized message with WSL's own exit code: shown as it is.
    let nl = utf16("Kan de distributie niet vinden.\r\n");
    assert_eq!(
        exec_failure(&out(Some(-1), &nl, b"")),
        Some(WslError::Wsl("Kan de distributie niet vinden.".into()))
    );
    assert_eq!(
        exec_failure(&out(Some(-1), b"", b"")),
        Some(WslError::Wsl("wsl.exe exited with status -1".into()))
    );
}

#[test]
fn tool_errors_inside_the_distro_are_not_wsl_errors() {
    assert_eq!(
        exec_failure(&out(
            Some(1),
            b"",
            b"id: 'x': user not found in this database\n"
        )),
        None
    );
    assert_eq!(
        exec_failure(&out(
            Some(1),
            b"",
            b"ls: cannot access 'x': No such file or directory\n"
        )),
        None
    );
    assert_eq!(exec_failure(&out(Some(255), b"", b"boom\n")), None);
    assert_eq!(
        exec_failure(&out(Some(0), &utf16("User not found.\r\n"), b"")),
        None
    );
    assert_eq!(exec_failure(&out(None, b"", b"")), None);
}

/// The start-folder script against a real `sh`, with `$HOME` set and the working
/// directory there, as `--cd ~` does in WSL.
#[cfg(unix)]
#[tokio::test]
async fn start_folder_script_resolves_to_absolute_folders() {
    use helix_shell::LocalHost;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let home = std::env::temp_dir().join(format!("helix-wsl-home-{}-{nanos}", std::process::id()));
    for sub in ["proj", "a b", "-dash"] {
        std::fs::create_dir_all(home.join(sub)).unwrap();
    }
    let home_s = home.to_str().unwrap().to_string();
    let host = LocalHost::with_env([("HOME", home_s.as_str())]);
    let prefix: Vec<String> = ["sh", "-c", "cd \"$HOME\" && exec \"$@\"", "sh"]
        .map(String::from)
        .to_vec();
    let resolve = |dir: &'static str| {
        let host = host.clone();
        let prefix = prefix.clone();
        async move { resolve_start_dir_with(&host, &prefix, dir).await.unwrap() }
    };
    let at = |sub: &str| Some(format!("{home_s}/{sub}"));
    assert_eq!(resolve("~").await, Some(home_s.clone()));
    assert_eq!(resolve("~/proj").await, at("proj"));
    assert_eq!(resolve("proj").await, at("proj"));
    assert_eq!(resolve("~/a b").await, at("a b"));
    assert_eq!(resolve("-dash").await, at("-dash"));
    assert_eq!(resolve("~/-dash").await, at("-dash"));
    let abs: &'static str = Box::leak(format!("{home_s}/a b").into_boxed_str());
    assert_eq!(resolve(abs).await, at("a b"));
    assert_eq!(resolve("~/nope").await, None);
    assert_eq!(resolve("/nonexistent-helix-dir").await, None);
    std::fs::remove_dir_all(&home).unwrap();
}
