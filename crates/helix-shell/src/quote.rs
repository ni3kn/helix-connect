/// POSIX single-quote an argument. Safe characters pass through unchanged.
pub fn quote(arg: &str) -> String {
    if arg.is_empty() {
        return "''".to_string();
    }
    let safe = |c: char| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c);
    if arg.chars().all(safe) {
        return arg.to_string();
    }
    format!("'{}'", arg.replace('\'', r"'\''"))
}

/// Quote every argument and join with spaces.
pub fn join(argv: &[String]) -> String {
    argv.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quote_table() {
        let cases = [
            ("", "''"),
            ("abc", "abc"),
            ("a b", "'a b'"),
            ("it's", "'it'\\''s'"),
            ("$HOME", "'$HOME'"),
            ("a;rm -rf /", "'a;rm -rf /'"),
            ("line\nbreak", "'line\nbreak'"),
            ("--format", "--format"),
            ("{{json .}}", "'{{json .}}'"),
        ];
        for (input, want) in cases {
            assert_eq!(quote(input), want, "input {input:?}");
        }
    }

    #[test]
    fn join_quotes_each_arg() {
        let argv: Vec<String> = ["docker", "ps", "--format", "{{json .}}"]
            .map(String::from)
            .to_vec();
        assert_eq!(join(&argv), "docker ps --format '{{json .}}'");
    }
}
