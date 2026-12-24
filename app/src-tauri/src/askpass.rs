//! Askpass mode. Sync runs `git` with `GIT_ASKPASS` set to this binary and
//! `HELIX_ASKPASS=1`; git then starts it with its prompt as the only argument and reads
//! the answer from stdout. The user name is always `oauth2`, so the token never shows
//! up as a user name in server logs.

use std::io::Write;

use helix_sync::git::{ASKPASS_ENV, ORIGIN_ENV, TOKEN_ENV, url_origin};

/// The answer to one of git's prompts (`Username for 'https://host': `,
/// `Password for 'https://oauth2@host': `); `None` for anything else or when the
/// prompt's origin does not match `expected_origin`.
pub fn answer(
    prompt: &str,
    token: Option<String>,
    expected_origin: Option<&str>,
) -> Option<String> {
    let prompt_origin = prompt.split('\'').nth(1).and_then(url_origin);
    if prompt.starts_with("Username") {
        if let Some(expected) = expected_origin
            && prompt_origin.as_deref() != Some(expected)
        {
            return None;
        }
        Some("oauth2".to_string())
    } else if prompt.starts_with("Password") {
        let expected = expected_origin?;
        if prompt_origin.as_deref() != Some(expected) {
            return None;
        }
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
    let expected = std::env::var(ORIGIN_ENV).ok();
    let Some(text) = answer(&prompt, std::env::var(TOKEN_ENV).ok(), expected.as_deref()) else {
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
        let origin = Some("https://git.example.com");
        assert_eq!(
            answer("Username for 'https://git.example.com': ", token(), origin).as_deref(),
            Some("oauth2")
        );
        assert_eq!(
            answer(
                "Password for 'https://oauth2@git.example.com': ",
                token(),
                origin
            )
            .as_deref(),
            Some("tok")
        );
        // A host named after the other prompt does not confuse it.
        assert_eq!(
            answer(
                "Username for 'https://Password.example.com': ",
                token(),
                Some("https://password.example.com")
            )
            .as_deref(),
            Some("oauth2")
        );
        // Mismatched or missing expected origin never receives the token.
        assert_eq!(
            answer(
                "Password for 'https://oauth2@evil.example.com': ",
                token(),
                origin
            ),
            None
        );
        assert_eq!(
            answer(
                "Password for 'https://oauth2@git.example.com:8443': ",
                token(),
                origin
            ),
            None
        );
        assert_eq!(
            answer(
                "Password for 'https://oauth2@git.example.com': ",
                token(),
                None
            ),
            None
        );
        assert_eq!(
            answer("Password for 'https://h': ", None, Some("https://h")),
            None
        );
        assert_eq!(answer("Are you sure (yes/no)? ", token(), origin), None);
        assert_eq!(answer("", token(), origin), None);
    }
}
