//! Parsing the output of the PROBE, LIST and STAT scripts.

use helix_fs::{Entry, FsPath, Kind};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Probe {
    pub missing: Vec<String>,
    pub pwd: String,
    pub home: String,
}

pub(crate) fn parse_probe(stdout: &str) -> Probe {
    let mut probe = Probe {
        missing: vec![],
        pwd: String::new(),
        home: String::new(),
    };
    for line in stdout.lines() {
        if let Some(rest) = line.strip_prefix("missing:") {
            probe.missing = rest.split_whitespace().map(str::to_string).collect();
        } else if let Some(rest) = line.strip_prefix("pwd:") {
            probe.pwd = rest.to_string();
        } else if let Some(rest) = line.strip_prefix("home:") {
            probe.home = rest.to_string();
        }
    }
    probe
}

/// The working directory (the image's WORKDIR) unless it is empty or `/`; then $HOME;
/// then `/`.
pub(crate) fn start_dir(probe: &Probe) -> FsPath {
    let usable = |p: &str| FsPath::new(p).ok().filter(|p| !p.is_root());
    usable(&probe.pwd)
        .or_else(|| usable(&probe.home))
        .unwrap_or_else(FsPath::root)
}

fn kind_of(raw_mode: u32) -> Kind {
    match raw_mode & 0o170000 {
        0o100000 => Kind::File,
        0o040000 => Kind::Dir,
        0o120000 => Kind::Symlink,
        _ => Kind::Other,
    }
}

/// `%f %s %Y %U %G %n`; everything after the fifth space is the name.
fn parse_stat_line(line: &str) -> Option<Entry> {
    let mut it = line.splitn(6, ' ');
    let raw = u32::from_str_radix(it.next()?, 16).ok()?;
    let size: u64 = it.next()?.parse().ok()?;
    let modified: i64 = it.next()?.parse().ok()?;
    let owner = it.next()?.to_string();
    let group = it.next()?.to_string();
    let name = it.next()?.to_string();
    if name.is_empty() {
        return None;
    }
    let kind = kind_of(raw);
    Some(Entry {
        hidden: name.starts_with('.'),
        name,
        kind,
        link_target: None,
        resolved: None,
        size: (kind == Kind::File).then_some(size),
        modified: Some(modified),
        mode: Some(raw & 0o7777),
        owner: Some(owner),
        group: Some(group),
    })
}

/// The output of LIST (or STAT): stat lines, `--links--`, then three lines per symlink.
pub(crate) fn parse_listing(stdout: &str) -> Vec<Entry> {
    // Split on a line that is exactly the marker, so a name like `x--links--` is harmless.
    let all: Vec<&str> = stdout.lines().collect();
    let split = all
        .iter()
        .position(|l| *l == "--links--")
        .unwrap_or(all.len());
    let (stats, links) = all.split_at(split);
    let links = links.get(1..).unwrap_or(&[]);
    let mut entries: Vec<Entry> = stats.iter().copied().filter_map(parse_stat_line).collect();
    for triple in links.chunks(3) {
        let [resolved, target, name] = triple else {
            continue;
        };
        let Some(entry) = entries.iter_mut().find(|e| e.name == *name) else {
            continue;
        };
        entry.link_target = Some(target.to_string());
        if let Some((raw, size)) = resolved.split_once(' ')
            && let (Ok(raw), Ok(size)) = (u32::from_str_radix(raw, 16), size.parse::<u64>())
        {
            let kind = kind_of(raw);
            entry.resolved = Some(kind);
            if kind == Kind::File {
                entry.size = Some(size);
            }
        }
    }
    entries
}

/// `secs` (Unix time) as `YYYYMMDDhhmm.ss` in UTC, for `TZ=UTC0 touch -t`.
pub(crate) fn touch_stamp(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (h, m, s) = (rem / 3600, rem % 3600 / 60, rem % 60);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(mo <= 2);
    format!("{y:04}{mo:02}{d:02}{h:02}{m:02}.{s:02}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use helix_fs::Kind;

    #[test]
    fn probe_lists_missing_tools_and_dirs() {
        let p = parse_probe("missing: stat readlink\npwd:/app\nhome:/root\n");
        assert_eq!(p.missing, vec!["stat", "readlink"]);
        assert_eq!(p.pwd, "/app");
        assert_eq!(p.home, "/root");
        let none = parse_probe("missing:\npwd:/\nhome:\n");
        assert!(none.missing.is_empty());
    }

    #[test]
    fn start_dir_prefers_workdir_then_home_then_root() {
        let p = |pwd: &str, home: &str| Probe {
            missing: vec![],
            pwd: pwd.into(),
            home: home.into(),
        };
        assert_eq!(start_dir(&p("/app", "/root")).as_str(), "/app");
        assert_eq!(start_dir(&p("/", "/home/u")).as_str(), "/home/u");
        assert_eq!(start_dir(&p("", "")).as_str(), "/");
        assert_eq!(start_dir(&p("relative", "also")).as_str(), "/");
    }

    #[test]
    fn listing_parses_busybox_and_gnu_lines() {
        // Regular file 0644, folder 0755, a name with spaces, a hidden file, a symlink to
        // a file and a broken symlink.
        let out = "81a4 12 1700000000 root root a.txt\n\
                   41ed 4096 1700000001 app app my dir\n\
                   81a4 0 1700000002 root root .hidden\n\
                   a1ff 5 1700000003 root root link\n\
                   a1ff 7 1700000004 root root broken\n\
                   garbage line\n\
                   --links--\n\
                   81a4 12\na.txt\nlink\n\
                   -\nmissing\nbroken\n";
        let mut entries = parse_listing(out);
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        let names: Vec<_> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec![".hidden", "a.txt", "broken", "link", "my dir"]);
        let get = |n: &str| entries.iter().find(|e| e.name == n).unwrap();
        let file = get("a.txt");
        assert_eq!(file.kind, Kind::File);
        assert_eq!(file.size, Some(12));
        assert_eq!(file.mode, Some(0o644));
        assert_eq!(file.modified, Some(1_700_000_000));
        assert_eq!(file.owner.as_deref(), Some("root"));
        assert!(!file.hidden);
        assert!(get(".hidden").hidden);
        let dir = get("my dir");
        assert_eq!(dir.kind, Kind::Dir);
        assert_eq!(dir.size, None);
        let link = get("link");
        assert_eq!(link.kind, Kind::Symlink);
        assert_eq!(link.link_target.as_deref(), Some("a.txt"));
        assert_eq!(link.resolved, Some(Kind::File));
        assert_eq!(link.size, Some(12));
        let broken = get("broken");
        assert_eq!(broken.link_target.as_deref(), Some("missing"));
        assert_eq!(broken.resolved, None);
    }

    #[test]
    fn empty_listing_is_empty() {
        assert!(parse_listing("--links--\n").is_empty());
        assert!(parse_listing("").is_empty());
    }

    #[test]
    fn marker_inside_a_name_does_not_split_the_listing() {
        let out = "81a4 1 1700000000 root root x--links--\n\
                   a1ff 3 1700000000 root root --links--y\n\
                   --links--\n\
                   81a4 1\nx--links--\n--links--y\n";
        let entries = parse_listing(out);
        let names: Vec<_> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["x--links--", "--links--y"]);
        assert_eq!(entries[1].link_target.as_deref(), Some("x--links--"));
        assert_eq!(entries[1].resolved, Some(Kind::File));
    }

    #[test]
    fn touch_stamp_is_utc() {
        assert_eq!(touch_stamp(0), "197001010000.00");
        assert_eq!(touch_stamp(1_700_000_000), "202311142213.20");
        assert_eq!(touch_stamp(951_782_400), "200002290000.00"); // leap day
    }
}
