//! helix-app as `GIT_ASKPASS`: the built binary, copied to a folder with a space in
//! its name, answers git's prompts on stdout through a pipe.

use std::path::PathBuf;
use std::process::{Command, Stdio};

fn copy_of_the_binary(dir: &tempfile::TempDir) -> PathBuf {
    let folder = dir.path().join("Helix test app");
    std::fs::create_dir(&folder).unwrap();
    let source = PathBuf::from(env!("CARGO_BIN_EXE_helix-app"));
    let copy = folder.join(source.file_name().unwrap());
    std::fs::copy(&source, &copy).unwrap();
    copy
}

fn ask(program: &PathBuf, prompt: &str) -> (Option<i32>, String) {
    let out = Command::new(program)
        .arg(prompt)
        .env("HELIX_ASKPASS", "1")
        .env("HELIX_GIT_TOKEN", "glpat-test-token")
        .env("HELIX_GIT_ORIGIN", "https://127.0.0.1:52410")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    (out.status.code(), String::from_utf8(out.stdout).unwrap())
}

#[test]
fn answers_git_from_a_path_with_a_space() {
    let dir = tempfile::tempdir().unwrap();
    let app = copy_of_the_binary(&dir);
    assert_eq!(
        ask(&app, "Username for 'https://127.0.0.1:52410': "),
        (Some(0), "oauth2\n".to_string())
    );
    assert_eq!(
        ask(&app, "Password for 'https://oauth2@127.0.0.1:52410': "),
        (Some(0), "glpat-test-token\n".to_string())
    );
    assert_eq!(
        ask(&app, "Password for 'https://oauth2@evil.example.com': "),
        (Some(1), String::new())
    );
    assert_eq!(
        ask(
            &app,
            "Are you sure you want to continue connecting (yes/no)? "
        ),
        (Some(1), String::new())
    );
}
