/// The user and domain to sign in with. A separate domain wins and the user stays as
/// typed; otherwise `DOMAIN\user` and `user@domain` are split. Blank parts count as absent.
pub fn split_user(user: &str, domain: Option<&str>) -> (String, Option<String>) {
    let user = user.trim();
    if let Some(domain) = domain.map(str::trim).filter(|d| !d.is_empty()) {
        return (user.to_string(), Some(domain.to_string()));
    }
    if let Some((domain, name)) = user.split_once('\\')
        && !domain.is_empty()
        && !name.is_empty()
    {
        return (name.to_string(), Some(domain.to_string()));
    }
    if let Some((name, domain)) = user.rsplit_once('@')
        && !name.is_empty()
        && !domain.is_empty()
    {
        return (name.to_string(), Some(domain.to_string()));
    }
    (user.to_string(), None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(user: &str, domain: Option<&str>) -> (String, Option<String>) {
        split_user(user, domain)
    }

    #[test]
    fn plain_user_has_no_domain() {
        assert_eq!(split("admin", None), ("admin".into(), None));
        assert_eq!(split(" admin ", Some("  ")), ("admin".into(), None));
    }

    #[test]
    fn domain_backslash_user_is_split() {
        assert_eq!(
            split(r"CORP\jan", None),
            ("jan".into(), Some("CORP".into()))
        );
        assert_eq!(
            split(r"MicrosoftAccount\jan@outlook.com", None),
            ("jan@outlook.com".into(), Some("MicrosoftAccount".into()))
        );
    }

    #[test]
    fn user_at_domain_is_split() {
        assert_eq!(
            split("jan@corp.example", None),
            ("jan".into(), Some("corp.example".into()))
        );
    }

    #[test]
    fn a_separate_domain_wins_and_keeps_the_user_as_typed() {
        assert_eq!(
            split(r"CORP\jan", Some("OTHER")),
            (r"CORP\jan".into(), Some("OTHER".into()))
        );
    }

    #[test]
    fn half_forms_are_left_alone() {
        assert_eq!(split(r"\jan", None), (r"\jan".into(), None));
        assert_eq!(split("jan@", None), ("jan@".into(), None));
        assert_eq!(split("@corp", None), ("@corp".into(), None));
    }
}
