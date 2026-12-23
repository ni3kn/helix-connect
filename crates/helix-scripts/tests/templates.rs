//! The template and compatibility rules against `snippet-templates.json`, the fixture
//! the TypeScript copy in `app/src/lib/snippets.ts` tests against too.

use std::collections::HashMap;

use helix_core::ScriptDialect;
use helix_scripts::launch::{Platform, TargetKind, compatible};
use helix_scripts::template::{MissingValue, Variable, render, variables};
use serde::Deserialize;

#[derive(Deserialize)]
struct Fixture {
    templates: Vec<TemplateCase>,
    compatible: Vec<CompatibleCase>,
}

#[derive(Deserialize)]
struct TemplateCase {
    name: String,
    body: String,
    variables: Vec<VariableCase>,
    renders: Vec<RenderCase>,
}

#[derive(Deserialize)]
struct VariableCase {
    name: String,
    default: Option<String>,
}

#[derive(Deserialize)]
struct RenderCase {
    values: HashMap<String, String>,
    #[serde(default)]
    result: Option<String>,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Deserialize)]
struct CompatibleCase {
    target: String,
    dialect: ScriptDialect,
    platform: String,
    reason: Option<String>,
}

fn fixture() -> Fixture {
    let text = include_str!("snippet-templates.json");
    serde_json::from_str(text).expect("the fixture is valid JSON")
}

#[test]
fn variables_match_the_fixture() {
    for case in fixture().templates {
        let expected: Vec<Variable> = case
            .variables
            .iter()
            .map(|v| Variable {
                name: v.name.clone(),
                default: v.default.clone(),
            })
            .collect();
        assert_eq!(variables(&case.body), expected, "{}", case.name);
    }
}

#[test]
fn renders_match_the_fixture() {
    for case in fixture().templates {
        for r in &case.renders {
            let got = render(&case.body, &r.values);
            match (&r.result, &r.error) {
                (Some(result), None) => {
                    assert_eq!(got.as_deref(), Ok(result.as_str()), "{}", case.name)
                }
                (None, Some(name)) => {
                    assert_eq!(got, Err(MissingValue(name.clone())), "{}", case.name)
                }
                _ => panic!("{}: a render case has a result or an error", case.name),
            }
        }
    }
}

#[test]
fn a_missing_value_reads_as_a_prompt() {
    assert_eq!(
        MissingValue("host".into()).to_string(),
        "Enter a value for host"
    );
}

#[test]
fn compatibility_matches_the_fixture() {
    for case in fixture().compatible {
        let target = match case.target.as_str() {
            "local" => TargetKind::Local,
            "ssh" => TargetKind::Ssh,
            "wsl" => TargetKind::Wsl,
            "container" => TargetKind::Container,
            "pod" => TargetKind::Pod,
            other => panic!("unknown target {other}"),
        };
        let platform = match case.platform.as_str() {
            "windows" => Platform::Windows,
            "unix" => Platform::Unix,
            other => panic!("unknown platform {other}"),
        };
        let got = compatible(target, case.dialect, platform).map_err(|e| e.to_string());
        let expected = match &case.reason {
            None => Ok(()),
            Some(reason) => Err(reason.clone()),
        };
        assert_eq!(
            got, expected,
            "{} / {:?} / {}",
            case.target, case.dialect, case.platform
        );
    }
}
