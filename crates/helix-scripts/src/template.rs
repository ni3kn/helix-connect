//! `{{name}}` and `{{name:default}}` in a snippet body, replaced literally.
//!
//! A variable is `{{`, optional spaces, a name (`[A-Za-z_][A-Za-z0-9_]*`), optional
//! spaces, and then `}}`, or `:` and a default up to the first `}}`. The default is
//! taken as is, spaces included. Everything else stays as it is, also a `{{` that does
//! not start a variable (`{{.Names}}`, `{{ .Status }}`). `app/src/lib/snippets.ts` has
//! the same rules; both test against `tests/snippet-templates.json`.

use std::collections::HashMap;

/// A variable of a body: its name and the default of its first occurrence that has one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Variable {
    pub name: String,
    pub default: Option<String>,
}

/// A variable without a default had no value (or an empty one).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("Enter a value for {0}")]
pub struct MissingValue(pub String);

/// One occurrence of a variable: where it is in the body, its name and its default.
struct Occurrence<'a> {
    start: usize,
    end: usize,
    name: &'a str,
    default: Option<&'a str>,
}

/// Reads the variable that starts at `start` (at a `{{`), if there is one.
fn occurrence_at(body: &str, start: usize) -> Option<Occurrence<'_>> {
    let bytes = body.as_bytes();
    let mut i = start + 2;
    while bytes.get(i) == Some(&b' ') {
        i += 1;
    }
    let name_start = i;
    match bytes.get(i) {
        Some(c) if c.is_ascii_alphabetic() || *c == b'_' => i += 1,
        _ => return None,
    }
    while bytes
        .get(i)
        .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
    {
        i += 1;
    }
    let name = &body[name_start..i];
    while bytes.get(i) == Some(&b' ') {
        i += 1;
    }
    if body[i..].starts_with("}}") {
        return Some(Occurrence {
            start,
            end: i + 2,
            name,
            default: None,
        });
    }
    if bytes.get(i) != Some(&b':') {
        return None;
    }
    let close = body[i + 1..].find("}}")? + i + 1;
    Some(Occurrence {
        start,
        end: close + 2,
        name,
        default: Some(&body[i + 1..close]),
    })
}

/// Every occurrence, in order. After a `{{` that starts no variable, the search goes on
/// at the next character, so `{{{x}}}` holds `x`.
fn occurrences(body: &str) -> Vec<Occurrence<'_>> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(offset) = body[from..].find("{{") {
        let start = from + offset;
        match occurrence_at(body, start) {
            Some(occurrence) => {
                from = occurrence.end;
                found.push(occurrence);
            }
            None => from = start + 1,
        }
    }
    found
}

/// The variables of `body` in the order they first appear, each once.
pub fn variables(body: &str) -> Vec<Variable> {
    let mut list: Vec<Variable> = Vec::new();
    for occurrence in occurrences(body) {
        match list.iter_mut().find(|v| v.name == occurrence.name) {
            Some(known) => {
                if known.default.is_none() {
                    known.default = occurrence.default.map(String::from);
                }
            }
            None => list.push(Variable {
                name: occurrence.name.to_string(),
                default: occurrence.default.map(String::from),
            }),
        }
    }
    list
}

/// Replaces every variable by its value, or else by its default; no quoting, and a value
/// is never replaced again. An empty value counts only for a variable with a default.
/// Fails on the first variable (in body order) without either.
pub fn render(body: &str, values: &HashMap<String, String>) -> Result<String, MissingValue> {
    let vars = variables(body);
    let mut out = String::with_capacity(body.len());
    let mut from = 0;
    for occurrence in occurrences(body) {
        let default = vars
            .iter()
            .find(|v| v.name == occurrence.name)
            .and_then(|v| v.default.as_deref());
        let value = match (values.get(occurrence.name), default) {
            (Some(value), Some(_)) => value.as_str(),
            (Some(value), None) if !value.is_empty() => value.as_str(),
            (_, Some(default)) => default,
            _ => return Err(MissingValue(occurrence.name.to_string())),
        };
        out.push_str(&body[from..occurrence.start]);
        out.push_str(value);
        from = occurrence.end;
    }
    out.push_str(&body[from..]);
    Ok(out)
}
