use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::{FsError, Result};

/// An absolute, '/'-separated path. `LocalFs` maps it to a native path: on Windows the
/// root `/` lists the drives and `/C:/Users` is `C:\Users`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct FsPath(String);

impl FsPath {
    pub fn root() -> Self {
        Self("/".into())
    }

    /// Normalizes `path`: empty and `.` segments go, `..` goes up. A backslash is part of a
    /// name (a remote Linux name may hold one); `LocalFs::from_native` converts native
    /// Windows paths. Fails if the path is not absolute or contains a NUL byte.
    pub fn new(path: &str) -> Result<Self> {
        if !path.starts_with('/') || path.contains('\0') {
            return Err(FsError::InvalidPath(path.to_string()));
        }
        let mut parts: Vec<&str> = Vec::new();
        for segment in path.split('/') {
            match segment {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                s => parts.push(s),
            }
        }
        Ok(Self(format!("/{}", parts.join("/"))))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_root(&self) -> bool {
        self.0 == "/"
    }

    /// Last segment; empty for the root.
    pub fn name(&self) -> &str {
        self.0.rsplit('/').next().unwrap_or("")
    }

    pub fn parent(&self) -> Option<FsPath> {
        if self.is_root() {
            return None;
        }
        let cut = self.0.rfind('/').unwrap_or(0);
        Some(Self(if cut == 0 {
            "/".into()
        } else {
            self.0[..cut].into()
        }))
    }

    /// Appends one segment. `name` must be a single, valid name (see `check_name`).
    pub fn join(&self, name: &str) -> FsPath {
        if self.is_root() {
            Self(format!("/{name}"))
        } else {
            Self(format!("{}/{name}", self.0))
        }
    }

    /// True if `self` is `other` or lies somewhere inside it.
    pub fn starts_with(&self, other: &FsPath) -> bool {
        other.is_root() || self.0 == other.0 || self.0.starts_with(&format!("{}/", other.0))
    }
}

impl TryFrom<String> for FsPath {
    type Error = FsError;

    fn try_from(value: String) -> Result<Self> {
        Self::new(&value)
    }
}

impl From<FsPath> for String {
    fn from(path: FsPath) -> String {
        path.0
    }
}

impl fmt::Display for FsPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> FsPath {
        FsPath::new(s).unwrap()
    }

    #[test]
    fn normalizes() {
        assert_eq!(p("/a//b/./c/").as_str(), "/a/b/c");
        assert_eq!(p("/a/b/../c").as_str(), "/a/c");
        assert_eq!(p("/..").as_str(), "/");
        assert!(FsPath::new("relative").is_err());
        assert!(FsPath::new("/a\0b").is_err());
    }

    #[test]
    fn backslashes_are_part_of_a_name() {
        // A remote Linux name may contain a backslash; only local paths convert them.
        assert_eq!(p("/a\\b").as_str(), "/a\\b");
        assert_eq!(p("/a\\b").name(), "a\\b");
        assert_eq!(p("/x/a\\b").parent(), Some(p("/x")));
        assert!(FsPath::new("\\C:\\Users").is_err());
    }

    #[test]
    fn parent_name_and_join() {
        assert_eq!(p("/a/b").parent(), Some(p("/a")));
        assert_eq!(p("/a").parent(), Some(FsPath::root()));
        assert_eq!(FsPath::root().parent(), None);
        assert_eq!(p("/a/b.txt").name(), "b.txt");
        assert_eq!(FsPath::root().name(), "");
        assert_eq!(FsPath::root().join("x").as_str(), "/x");
        assert_eq!(p("/a").join("x").as_str(), "/a/x");
    }

    #[test]
    fn starts_with_respects_segments() {
        assert!(p("/a/b").starts_with(&p("/a")));
        assert!(p("/a").starts_with(&p("/a")));
        assert!(p("/a").starts_with(&FsPath::root()));
        assert!(!p("/ab").starts_with(&p("/a")));
    }

    #[test]
    fn converts_to_and_from_strings_like_serde_does() {
        assert_eq!(String::from(p("/a/b")), "/a/b");
        assert_eq!(FsPath::try_from("/a//b".to_string()).unwrap(), p("/a/b"));
        assert!(FsPath::try_from("a".to_string()).is_err());
    }
}
