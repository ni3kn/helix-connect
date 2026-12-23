//! Askpass mode. Sync runs `git` with `GIT_ASKPASS` set to this binary and
//! `HELIX_ASKPASS=1`; git then starts it with its prompt as the only argument and reads
//! the answer from stdout. The user name is always `oauth2`, so the token never shows
//! up as a user name in server logs.

use std::io::Write;

use helix_sync::git::{ASKPASS_ENV, TOKEN_ENV};

/// The answer to one of git's prompts (`Username for 'https://host': `,
/// `Password for 'https://oauth2@host': `); `None` for anything else.
pub fn answer(prompt: &str, token: Option<String>) -> Option<String> {
    if prompt.starts_with("Username") {
        Some("oauth2".to_string())
    } else if prompt.starts_with("Password") {
        token
    } else {
        None
    }
}

/// In askpass mode: answers the prompt and returns the exit code; otherwise `None`
/// (start the app).
pub fn main() -> Option<i32> {
    if std::env::var_os(ASKPASS_ENV).is_none_or(|v| v != "1") {
        return None;
    }
    let prompt = std::env::args_os()
        .nth(1)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let Some(text) = answer(&prompt, std::env::var(TOKEN_ENV).ok()) else {
        return Some(1);
    };
    let mut out = std::io::stdout().lock();
    let written = out
        .write_all(text.as_bytes())
        .and_then(|()| out.write_all(b"\n"))
        .and_then(|()| out.flush());
    Some(if written.is_ok() { 0 } else { 1 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_only_the_two_prompts() {
        let token = || Some("tok".to_string());
        assert_eq!(
            answer("Username for 'https://git.example.com': ", token()).as_deref(),
            Some("oauth2")
        );
        assert_eq!(
            answer("Password for 'https://oauth2@git.example.com': ", token()).as_deref(),
            Some("tok")
        );
        // A host named after the other prompt does not confuse it.
        assert_eq!(
            answer("Username for 'https://Password.example.com': ", token()).as_deref(),
            Some("oauth2")
        );
        assert_eq!(answer("Password for 'https://h': ", None), None);
        assert_eq!(answer("Are you sure (yes/no)? ", token()), None);
        assert_eq!(answer("", token()), None);
    }
}
