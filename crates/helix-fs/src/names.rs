use crate::error::{FsError, Result};
use crate::path::FsPath;
use crate::types::FileSystem;

/// Splits off the extension, unless `name` is a folder or a dotfile without another dot.
fn split_ext(name: &str, is_dir: bool) -> (&str, &str) {
    if is_dir {
        return (name, "");
    }
    match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    }
}

/// `a.txt` → `a_1.txt`, `a_3.txt` → `a_4.txt`, `.bashrc` → `.bashrc_1`.
pub fn next_name(name: &str, is_dir: bool) -> String {
    let (base, ext) = split_ext(name, is_dir);
    if let Some((stem, digits)) = base.rsplit_once('_')
        && !stem.is_empty()
        && !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
        && let Ok(n) = digits.parse::<u32>()
    {
        return format!("{stem}_{}{ext}", n + 1);
    }
    format!("{base}_1{ext}")
}

pub async fn exists(fs: &dyn FileSystem, path: &FsPath) -> Result<bool> {
    match fs.stat(path).await {
        Ok(_) => Ok(true),
        Err(FsError::NotFound(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

/// The first `next_name` of `name` that is free in `dir` (at most 50 tries).
pub async fn free_name(
    fs: &dyn FileSystem,
    dir: &FsPath,
    name: &str,
    is_dir: bool,
) -> Result<String> {
    let mut candidate = name.to_string();
    for _ in 0..50 {
        candidate = next_name(&candidate, is_dir);
        if !exists(fs, &dir.join(&candidate)).await? {
            return Ok(candidate);
        }
    }
    Err(FsError::AlreadyExists(format!(
        "no free name for a copy of {name} in {dir}"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_names_like_xpipe() {
        assert_eq!(next_name("a.txt", false), "a_1.txt");
        assert_eq!(next_name("a_3.txt", false), "a_4.txt");
        assert_eq!(next_name(".bashrc", false), ".bashrc_1");
        assert_eq!(next_name("x.y", true), "x.y_1");
        assert_eq!(next_name("v_1x", false), "v_1x_1");
        assert_eq!(next_name("_7", false), "_7_1");
        assert_eq!(next_name("archive.tar.gz", false), "archive.tar_1.gz");
    }
}
