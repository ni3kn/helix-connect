//! Snippets: named scripts in the vault, run in a terminal or on several targets.

use std::fmt;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Stable identifier of a snippet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SnippetId(pub Uuid);

impl SnippetId {
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }
}

impl Default for SnippetId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for SnippetId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// The language a snippet is written in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScriptDialect {
    /// A POSIX shell script.
    Sh,
    /// PowerShell (`pwsh`, or Windows PowerShell on this computer without it).
    Pwsh,
    /// A Command Prompt batch script (this computer only, on Windows).
    Cmd,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snippet {
    pub id: SnippetId,
    pub name: String,
    /// Stored with LF line endings; may hold `{{variables}}`.
    pub body: String,
    pub dialect: ScriptDialect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SnippetValidationError {
    #[error("Name is required")]
    EmptyName,
    #[error("The script is empty")]
    EmptyBody,
}

/// Tidies `snippet` before it is saved: the name is trimmed and CRLF becomes LF.
pub fn normalize_snippet(mut snippet: Snippet) -> Snippet {
    snippet.name = snippet.name.trim().to_string();
    if snippet.body.contains("\r\n") {
        snippet.body = snippet.body.replace("\r\n", "\n");
    }
    snippet
}

/// A snippet needs a name and a script that is not only white space. Names may repeat.
pub fn validate_snippet(snippet: &Snippet) -> Result<(), SnippetValidationError> {
    if snippet.name.trim().is_empty() {
        return Err(SnippetValidationError::EmptyName);
    }
    if snippet.body.trim().is_empty() {
        return Err(SnippetValidationError::EmptyBody);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snippet(name: &str, body: &str) -> Snippet {
        Snippet {
            id: SnippetId::new(),
            name: name.into(),
            body: body.into(),
            dialect: ScriptDialect::Sh,
        }
    }

    #[test]
    fn dialects_serialize_in_lower_case() {
        for (dialect, json) in [
            (ScriptDialect::Sh, "\"sh\""),
            (ScriptDialect::Pwsh, "\"pwsh\""),
            (ScriptDialect::Cmd, "\"cmd\""),
        ] {
            assert_eq!(serde_json::to_string(&dialect).unwrap(), json);
            assert_eq!(
                serde_json::from_str::<ScriptDialect>(json).unwrap(),
                dialect
            );
        }
    }

    #[test]
    fn a_snippet_round_trips_with_a_string_id() {
        let s = snippet("uptime", "uptime\n");
        let json = serde_json::to_value(&s).unwrap();
        assert!(json["id"].is_string());
        assert_eq!(json["dialect"], "sh");
        let back: Snippet = serde_json::from_value(json).unwrap();
        assert_eq!(back, s);
    }

    #[test]
    fn name_and_body_are_required() {
        assert_eq!(validate_snippet(&snippet("ok", "ls")), Ok(()));
        assert_eq!(
            validate_snippet(&snippet("  ", "ls")),
            Err(SnippetValidationError::EmptyName)
        );
        assert_eq!(
            validate_snippet(&snippet("ok", " \r\n\t\n")),
            Err(SnippetValidationError::EmptyBody)
        );
        assert_eq!(
            SnippetValidationError::EmptyName.to_string(),
            "Name is required"
        );
        assert_eq!(
            SnippetValidationError::EmptyBody.to_string(),
            "The script is empty"
        );
    }

    #[test]
    fn normalizing_trims_the_name_and_stores_lf_line_endings() {
        let s = normalize_snippet(snippet("  deploy \t", "a\r\nb\r\n\r\nc  \n"));
        assert_eq!(s.name, "deploy");
        assert_eq!(s.body, "a\nb\n\nc  \n");
        // Already normalized: unchanged.
        assert_eq!(normalize_snippet(s.clone()), s);
    }
}
