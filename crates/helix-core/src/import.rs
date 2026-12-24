//! Parsers for importing connections from OpenSSH config (including XPipe),
//! mRemoteNG (XML & CSV), and Termius (CSV & OpenSSH config).

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// Maximum accepted import file size (5 MiB) to prevent memory exhaustion.
pub const MAX_IMPORT_BYTES: usize = 5 * 1024 * 1024;
/// Maximum number of hosts accepted in a single import batch.
pub const MAX_IMPORT_HOSTS: usize = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportFormat {
    SshConfig,
    MRemoteNgXml,
    Csv,
}

impl ImportFormat {
    pub fn default_group_name(self) -> &'static str {
        match self {
            Self::SshConfig => "Imported — SSH config",
            Self::MRemoteNgXml => "Imported — mRemoteNG",
            Self::Csv => "Imported — CSV",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportProtocol {
    Ssh,
    Rdp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedHost {
    pub name: String,
    pub groups: Vec<String>,
    pub protocol: ImportProtocol,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub domain: Option<String>,
    pub tags: Vec<String>,
    pub jump_host: Option<String>,
    /// Plaintext password from CSV; never sent back to the frontend in previews.
    #[serde(skip_serializing)]
    pub password: Option<String>,
    /// True when the source held an encrypted password (e.g. mRemoteNG XML) that was skipped.
    pub skipped_encrypted_password: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportBatch {
    pub format: ImportFormat,
    pub hosts: Vec<ImportedHost>,
    pub skipped: Vec<String>,
    pub password_count: usize,
    pub encrypted_password_count: usize,
}

/// Detects the import format from filename and content and parses it.
pub fn parse_import(
    filename: Option<&str>,
    content: &str,
    format: Option<ImportFormat>,
) -> Result<ImportBatch, String> {
    if content.len() > MAX_IMPORT_BYTES {
        return Err("Import file is larger than 5 MiB".into());
    }
    let text = content.strip_prefix('\u{feff}').unwrap_or(content);
    let fmt = format.unwrap_or_else(|| detect_format(filename, text));
    let mut batch = match fmt {
        ImportFormat::SshConfig => parse_ssh_config(text),
        ImportFormat::MRemoteNgXml => parse_mremoteng_xml(text)?,
        ImportFormat::Csv => parse_csv(text)?,
    };
    if batch.hosts.len() > MAX_IMPORT_HOSTS {
        return Err(format!(
            "Import contains more than {MAX_IMPORT_HOSTS} hosts"
        ));
    }
    batch.password_count = batch.hosts.iter().filter(|h| h.password.is_some()).count();
    batch.encrypted_password_count = batch
        .hosts
        .iter()
        .filter(|h| h.skipped_encrypted_password)
        .count();
    Ok(batch)
}

pub fn detect_format(filename: Option<&str>, text: &str) -> ImportFormat {
    let trimmed = text.trim_start();
    if let Some(name) = filename {
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".xml") {
            return ImportFormat::MRemoteNgXml;
        }
        if lower.ends_with(".csv") {
            return ImportFormat::Csv;
        }
    }
    if trimmed.starts_with('<') {
        return ImportFormat::MRemoteNgXml;
    }
    if let Some(first_line) = trimmed.lines().find(|l| !l.trim().is_empty()) {
        let lower = first_line.to_ascii_lowercase();
        if (lower.contains(',') || lower.contains(';'))
            && (lower.contains("hostname")
                || lower.contains("protocol")
                || lower.contains("label")
                || lower.contains("username"))
        {
            return ImportFormat::Csv;
        }
    }
    ImportFormat::SshConfig
}

// ---------------------------------------------------------------------------
// OpenSSH config (~/.ssh/config, XPipe, termius-export)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct SshBlock {
    patterns: Vec<String>,
    hostname: Option<String>,
    port: Option<u16>,
    user: Option<String>,
    jump_host: Option<String>,
}

pub fn parse_ssh_config(text: &str) -> ImportBatch {
    let mut blocks: Vec<SshBlock> = Vec::new();
    let mut current: Option<SshBlock> = None;

    for raw_line in text.lines() {
        let line = strip_ssh_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        let Some((key, value)) = split_ssh_kv(line) else {
            continue;
        };
        let key_lower = key.to_ascii_lowercase();
        if key_lower == "host" {
            if let Some(block) = current.take() {
                blocks.push(block);
            }
            let patterns = split_ssh_tokens(value);
            current = Some(SshBlock {
                patterns,
                ..Default::default()
            });
            continue;
        }
        if key_lower == "match" {
            if let Some(block) = current.take() {
                blocks.push(block);
            }
            continue;
        }
        let Some(block) = current.as_mut() else {
            continue;
        };
        let val = unquote(value.trim());
        match key_lower.as_str() {
            "hostname" if block.hostname.is_none() => block.hostname = Some(val),
            "port" if block.port.is_none() => {
                if let Ok(p) = val.parse::<u16>()
                    && p > 0
                {
                    block.port = Some(p);
                }
            }
            "user" if block.user.is_none() => block.user = Some(val),
            "proxyjump" if block.jump_host.is_none() => {
                // Take the first jump target (strip optional user@ and :port).
                let first = val.split(',').next().unwrap_or("").trim();
                if !first.is_empty() && !first.eq_ignore_ascii_case("none") {
                    let host_part = first.rsplit('@').next().unwrap_or(first);
                    let host_only = host_part.split(':').next().unwrap_or(host_part).trim();
                    if !host_only.is_empty() {
                        block.jump_host = Some(host_only.to_string());
                    }
                }
            }
            _ => {}
        }
    }
    if let Some(block) = current {
        blocks.push(block);
    }

    // Extract global defaults from `Host *` blocks.
    let mut default_user: Option<String> = None;
    let mut default_port: Option<u16> = None;
    for b in &blocks {
        if b.patterns.iter().any(|p| p == "*") {
            if default_user.is_none() {
                default_user = b.user.clone();
            }
            if default_port.is_none() {
                default_port = b.port;
            }
        }
    }

    let mut hosts = Vec::new();
    let mut skipped = Vec::new();
    for b in blocks {
        for pattern in &b.patterns {
            if pattern.contains('*') || pattern.contains('?') || pattern.starts_with('!') {
                continue;
            }
            let host = b
                .hostname
                .clone()
                .filter(|h| !h.is_empty())
                .unwrap_or_else(|| pattern.clone());
            if host.contains('%') {
                skipped.push(format!(
                    "Skipped '{pattern}' (dynamic OpenSSH token in HostName)"
                ));
                continue;
            }
            hosts.push(ImportedHost {
                name: pattern.clone(),
                groups: Vec::new(),
                protocol: ImportProtocol::Ssh,
                host,
                port: b.port.or(default_port).unwrap_or(22),
                user: b
                    .user
                    .clone()
                    .or_else(|| default_user.clone())
                    .unwrap_or_default(),
                domain: None,
                tags: Vec::new(),
                jump_host: b.jump_host.clone(),
                password: None,
                skipped_encrypted_password: false,
            });
        }
    }

    ImportBatch {
        format: ImportFormat::SshConfig,
        hosts,
        skipped,
        password_count: 0,
        encrypted_password_count: 0,
    }
}

fn strip_ssh_comment(line: &str) -> &str {
    let mut in_quotes = false;
    for (i, ch) in line.char_indices() {
        match ch {
            '"' => in_quotes = !in_quotes,
            '#' if !in_quotes => return &line[..i],
            _ => {}
        }
    }
    line
}

fn split_ssh_kv(line: &str) -> Option<(&str, &str)> {
    let mut split_at = None;
    for (i, ch) in line.char_indices() {
        if ch.is_whitespace() || ch == '=' {
            split_at = Some(i);
            break;
        }
    }
    let idx = split_at?;
    let key = &line[..idx];
    let rest = line[idx..].trim_start();
    let rest = rest.strip_prefix('=').unwrap_or(rest).trim_start();
    if key.is_empty() || rest.is_empty() {
        return None;
    }
    Some((key, rest))
}

fn split_ssh_tokens(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    for ch in s.chars() {
        match ch {
            '"' => in_quotes = !in_quotes,
            c if c.is_whitespace() && !in_quotes => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn unquote(s: &str) -> String {
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        s[1..s.len() - 1].to_string()
    } else {
        s.to_string()
    }
}

// ---------------------------------------------------------------------------
// mRemoteNG XML (confCons.xml)
// ---------------------------------------------------------------------------

pub fn parse_mremoteng_xml(text: &str) -> Result<ImportBatch, String> {
    let mut hosts = Vec::new();
    let mut skipped = Vec::new();
    let mut group_stack: Vec<String> = Vec::new();
    let mut open_kinds: Vec<bool> = Vec::new(); // true = pushed onto group_stack
    let mut saw_node = false;

    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let Some(rel_start) = text[i..].find('<') else {
            break;
        };
        i += rel_start;
        if text[i..].starts_with("<!--") {
            let Some(end) = text[i + 4..].find("-->") else {
                return Err("Unterminated XML comment".into());
            };
            i += 4 + end + 3;
            continue;
        }
        if text[i..].starts_with("<?") || text[i..].starts_with("<!") {
            let Some(end) = text[i..].find('>') else {
                return Err("Unterminated XML declaration".into());
            };
            i += end + 1;
            continue;
        }
        let Some(tag_end) = find_xml_tag_end(&text[i..]) else {
            return Err("Unterminated XML tag".into());
        };
        let tag = &text[i + 1..i + tag_end];
        i += tag_end + 1;

        let trimmed = tag.trim();
        if let Some(close_name) = trimmed.strip_prefix('/') {
            if close_name.trim().eq_ignore_ascii_case("node")
                && let Some(was_group) = open_kinds.pop()
                && was_group
            {
                group_stack.pop();
            }
            continue;
        }

        let self_closing = trimmed.ends_with('/');
        let inner = trimmed.strip_suffix('/').unwrap_or(trimmed).trim();
        let (tag_name, attr_str) = match inner.find(|c: char| c.is_whitespace()) {
            Some(pos) => (&inner[..pos], &inner[pos..]),
            None => (inner, ""),
        };
        if !tag_name.eq_ignore_ascii_case("node") {
            continue;
        }
        saw_node = true;
        let attrs = parse_xml_attrs(attr_str);
        let node_type = attrs.get("type").map(String::as_str).unwrap_or("");
        let name = attrs
            .get("name")
            .map(|s| s.trim().to_string())
            .unwrap_or_default();

        if node_type.eq_ignore_ascii_case("container") {
            if !self_closing {
                let pushed = !name.is_empty();
                if pushed {
                    group_stack.push(name);
                }
                open_kinds.push(pushed);
            }
            continue;
        }

        if !self_closing {
            open_kinds.push(false);
        }

        if !node_type.eq_ignore_ascii_case("connection") {
            continue;
        }

        let proto_raw = attrs.get("protocol").map(String::as_str).unwrap_or("");
        let protocol = match proto_raw.to_ascii_uppercase().as_str() {
            "SSH2" | "SSH1" | "SSH" => ImportProtocol::Ssh,
            "RDP" => ImportProtocol::Rdp,
            other => {
                let label = if name.is_empty() { "unnamed" } else { &name };
                skipped.push(format!(
                    "Skipped '{label}' (unsupported protocol '{other}')"
                ));
                continue;
            }
        };
        let host = attrs
            .get("hostname")
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        if host.is_empty() {
            let label = if name.is_empty() { "unnamed" } else { &name };
            skipped.push(format!("Skipped '{label}' (missing hostname)"));
            continue;
        }
        let default_port = match protocol {
            ImportProtocol::Ssh => 22,
            ImportProtocol::Rdp => 3389,
        };
        let port = attrs
            .get("port")
            .and_then(|p| p.trim().parse::<u16>().ok())
            .filter(|&p| p > 0)
            .unwrap_or(default_port);
        let user = attrs
            .get("username")
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let domain = attrs
            .get("domain")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let has_encrypted_pw = attrs.get("password").is_some_and(|p| !p.trim().is_empty());

        hosts.push(ImportedHost {
            name: if name.is_empty() { host.clone() } else { name },
            groups: group_stack.clone(),
            protocol,
            host,
            port,
            user,
            domain,
            tags: Vec::new(),
            jump_host: None,
            password: None,
            skipped_encrypted_password: has_encrypted_pw,
        });
    }

    if !saw_node {
        return Err("No mRemoteNG <Node> entries found in XML file".into());
    }

    Ok(ImportBatch {
        format: ImportFormat::MRemoteNgXml,
        hosts,
        skipped,
        password_count: 0,
        encrypted_password_count: 0,
    })
}

fn find_xml_tag_end(s: &str) -> Option<usize> {
    let mut quote: Option<char> = None;
    for (i, ch) in s.char_indices() {
        match (quote, ch) {
            (None, '"' | '\'') => quote = Some(ch),
            (Some(q), c) if q == c => quote = None,
            (None, '>') => return Some(i),
            _ => {}
        }
    }
    None
}

fn parse_xml_attrs(s: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let key_start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'=' {
            i += 1;
        }
        let key = s[key_start..i].to_ascii_lowercase();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let q = bytes[i];
        if q != b'"' && q != b'\'' {
            continue;
        }
        i += 1;
        let val_start = i;
        while i < bytes.len() && bytes[i] != q {
            i += 1;
        }
        let raw_val = &s[val_start..i];
        if i < bytes.len() {
            i += 1;
        }
        if !key.is_empty() {
            map.insert(key, decode_xml_entities(raw_val));
        }
    }
    map
}

fn decode_xml_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp + 1..];
        let Some(semi) = rest.find(';') else {
            out.push('&');
            break;
        };
        let entity = &rest[..semi];
        rest = &rest[semi + 1..];
        match entity {
            "amp" => out.push('&'),
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            num if num.starts_with('#') => {
                let code = if let Some(hex) = num.strip_prefix("#x").or(num.strip_prefix("#X")) {
                    u32::from_str_radix(hex, 16).ok()
                } else {
                    num[1..].parse::<u32>().ok()
                };
                if let Some(ch) = code.and_then(char::from_u32) {
                    out.push(ch);
                }
            }
            _ => {
                out.push('&');
                out.push_str(entity);
                out.push(';');
            }
        }
    }
    out.push_str(rest);
    out
}

// ---------------------------------------------------------------------------
// CSV (Termius CSV & mRemoteNG CSV)
// ---------------------------------------------------------------------------

pub fn parse_csv(text: &str) -> Result<ImportBatch, String> {
    let first_line = text
        .lines()
        .find(|l| !l.trim().is_empty())
        .ok_or_else(|| "CSV file is empty".to_string())?;
    let delimiter = if first_line.matches(';').count() > first_line.matches(',').count() {
        ';'
    } else {
        ','
    };

    let rows = parse_csv_rows(text, delimiter);
    let Some((header_row, data_rows)) = rows.split_first() else {
        return Err("CSV file is empty".into());
    };

    let col = |names: &[&str]| -> Option<usize> {
        header_row.iter().position(|h| {
            let norm = h.trim().to_ascii_lowercase();
            names.iter().any(|n| norm == *n)
        })
    };

    let c_name = col(&["name", "label", "title"]);
    let c_host = col(&["hostname", "hostname/ip", "host", "ip", "address"]);
    let c_proto = col(&["protocol"]);
    let c_nodetype = col(&["nodetype", "type"]);
    let c_id = col(&["id"]);
    let c_parent = col(&["parent"]);
    let c_groups = col(&["groups", "group", "folder"]);
    let c_port = col(&["port"]);
    let c_user = col(&["username", "user"]);
    let c_domain = col(&["domain"]);
    let c_password = col(&["password"]);
    let c_tags = col(&["tags"]);

    let Some(c_host) = c_host else {
        return Err("CSV header is missing a Hostname/Host/IP column".into());
    };

    // mRemoteNG CSV encodes hierarchy via Id + Parent + NodeType=Container.
    let mut containers: HashMap<String, (String, Option<String>)> = HashMap::new();
    if let (Some(id_idx), Some(name_idx)) = (c_id, c_name) {
        for row in data_rows {
            let is_container = c_nodetype
                .and_then(|i| row.get(i))
                .is_some_and(|t| t.trim().eq_ignore_ascii_case("container"));
            if is_container {
                let id = row.get(id_idx).map(|s| s.trim()).unwrap_or("");
                let name = row.get(name_idx).map(|s| s.trim()).unwrap_or("");
                let parent = c_parent
                    .and_then(|i| row.get(i))
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                if !id.is_empty() && !name.is_empty() {
                    containers.insert(id.to_string(), (name.to_string(), parent));
                }
            }
        }
    }

    let get = |row: &[String], idx: Option<usize>| -> String {
        idx.and_then(|i| row.get(i))
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    };

    let mut hosts = Vec::new();
    let mut skipped = Vec::new();

    for row in data_rows {
        if row.iter().all(|c| c.trim().is_empty()) {
            continue;
        }
        let node_type = get(row, c_nodetype);
        if node_type.eq_ignore_ascii_case("container") || node_type.eq_ignore_ascii_case("folder") {
            continue;
        }
        let name = get(row, c_name);
        let host = get(row, Some(c_host));
        if host.is_empty() {
            if !name.is_empty() {
                skipped.push(format!("Skipped '{name}' (missing hostname)"));
            }
            continue;
        }
        let proto_str = get(row, c_proto);
        let protocol = match proto_str.to_ascii_uppercase().as_str() {
            "" | "SSH" | "SSH2" | "SSH1" => ImportProtocol::Ssh,
            "RDP" => ImportProtocol::Rdp,
            other => {
                let label = if name.is_empty() { &host } else { &name };
                skipped.push(format!(
                    "Skipped '{label}' (unsupported protocol '{other}')"
                ));
                continue;
            }
        };
        let default_port = match protocol {
            ImportProtocol::Ssh => 22,
            ImportProtocol::Rdp => 3389,
        };
        let port = get(row, c_port)
            .parse::<u16>()
            .ok()
            .filter(|&p| p > 0)
            .unwrap_or(default_port);
        let user = get(row, c_user);
        let domain = Some(get(row, c_domain)).filter(|s| !s.is_empty());
        let password = Some(get(row, c_password)).filter(|s| !s.is_empty());

        let mut groups = Vec::new();
        if let Some(parent_id) = c_parent.and_then(|i| row.get(i)).map(|s| s.trim())
            && !parent_id.is_empty()
            && !containers.is_empty()
        {
            let mut cur = Some(parent_id.to_string());
            let mut depth = 0;
            while let Some(id) = cur {
                depth += 1;
                if depth > 32 {
                    break;
                }
                if let Some((cname, next_parent)) = containers.get(&id) {
                    groups.push(cname.clone());
                    cur = next_parent.clone();
                } else {
                    break;
                }
            }
            groups.reverse();
        } else {
            let group_raw = get(row, c_groups);
            if !group_raw.is_empty() {
                groups = group_raw
                    .split(['/', '\\'])
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
            }
        }

        let tags = get(row, c_tags)
            .split([',', ';'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();

        hosts.push(ImportedHost {
            name: if name.is_empty() { host.clone() } else { name },
            groups,
            protocol,
            host,
            port,
            user,
            domain,
            tags,
            jump_host: None,
            password,
            skipped_encrypted_password: false,
        });
    }

    Ok(ImportBatch {
        format: ImportFormat::Csv,
        hosts,
        skipped,
        password_count: 0,
        encrypted_password_count: 0,
    })
}

fn parse_csv_rows(text: &str, delimiter: char) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = text.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(ch);
            }
        } else {
            match ch {
                '"' if field.is_empty() => in_quotes = true,
                c if c == delimiter => {
                    row.push(std::mem::take(&mut field));
                }
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut row));
                }
                '\n' => {
                    row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut row));
                }
                c => field.push(c),
            }
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_config_parses_hosts_defaults_and_proxyjump() {
        let cfg = r#"
# Global defaults
Host *
    User ops
    Port 2222

Host bastion
    HostName 203.0.113.10
    Port 22
    User admin

Host app-01 app-02
    HostName 10.0.1.5
    ProxyJump admin@bastion:22

Host *.internal
    User dev
"#;
        let batch = parse_import(Some("config"), cfg, None).unwrap();
        assert_eq!(batch.format, ImportFormat::SshConfig);
        assert_eq!(batch.hosts.len(), 3);
        assert_eq!(batch.hosts[0].name, "bastion");
        assert_eq!(batch.hosts[0].host, "203.0.113.10");
        assert_eq!(batch.hosts[0].port, 22);
        assert_eq!(batch.hosts[0].user, "admin");
        assert_eq!(batch.hosts[1].name, "app-01");
        assert_eq!(batch.hosts[1].port, 2222);
        assert_eq!(batch.hosts[1].user, "ops");
        assert_eq!(batch.hosts[1].jump_host.as_deref(), Some("bastion"));
        assert_eq!(batch.hosts[2].name, "app-02");
    }

    #[test]
    fn mremoteng_xml_preserves_folders_and_skips_unsupported_and_encrypted_pw() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<mrng:Connections Name="Connections" Export="true" xmlns:mrng="http://mremoteng.org">
  <Node Name="Production" Type="Container">
    <Node Name="Web &amp; API" Type="Connection" Protocol="SSH2" Hostname="10.0.0.1" Port="22" Username="deploy" Password="encrypted==" />
    <Node Name="WinBox" Type="Connection" Protocol="RDP" Hostname="10.0.0.2" Port="3389" Username="admin" Domain="CORP" />
    <Node Name="OldVnc" Type="Connection" Protocol="VNC" Hostname="10.0.0.3" Port="5900" />
  </Node>
</mrng:Connections>"#;
        let batch = parse_import(Some("confCons.xml"), xml, None).unwrap();
        assert_eq!(batch.format, ImportFormat::MRemoteNgXml);
        assert_eq!(batch.hosts.len(), 2);
        assert_eq!(batch.skipped.len(), 1);
        assert_eq!(batch.encrypted_password_count, 1);
        assert_eq!(batch.hosts[0].name, "Web & API");
        assert_eq!(batch.hosts[0].groups, vec!["Production"]);
        assert_eq!(batch.hosts[0].protocol, ImportProtocol::Ssh);
        assert!(batch.hosts[0].password.is_none());
        assert!(batch.hosts[0].skipped_encrypted_password);
        assert_eq!(batch.hosts[1].protocol, ImportProtocol::Rdp);
        assert_eq!(batch.hosts[1].domain.as_deref(), Some("CORP"));
    }

    #[test]
    fn csv_parses_termius_and_mremoteng_formats() {
        let termius = "Groups,Label,Tags,Hostname/IP,Protocol,Port,Username,Password\nProd/EU,db-1,\"prod,pg\",10.1.2.3,ssh,22,postgres,s3cr3t\n";
        let batch = parse_import(Some("termius.csv"), termius, None).unwrap();
        assert_eq!(batch.format, ImportFormat::Csv);
        assert_eq!(batch.hosts.len(), 1);
        assert_eq!(batch.password_count, 1);
        assert_eq!(batch.hosts[0].groups, vec!["Prod", "EU"]);
        assert_eq!(batch.hosts[0].tags, vec!["prod", "pg"]);
        assert_eq!(batch.hosts[0].password.as_deref(), Some("s3cr3t"));

        let mremote = "Name;Id;Parent;NodeType;Protocol;Hostname;Port;Username;Domain\nOffice;g1;;Container;;;;;\nDC01;n1;g1;Connection;RDP;dc01.local;3389;admin;CORP\n";
        let batch2 = parse_import(Some("mremote.csv"), mremote, None).unwrap();
        assert_eq!(batch2.hosts.len(), 1);
        assert_eq!(batch2.hosts[0].groups, vec!["Office"]);
        assert_eq!(batch2.hosts[0].protocol, ImportProtocol::Rdp);
        assert_eq!(batch2.hosts[0].domain.as_deref(), Some("CORP"));
    }
}
