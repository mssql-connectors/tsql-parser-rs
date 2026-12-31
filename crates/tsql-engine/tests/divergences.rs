//! Normal-suite half of the divergence registry (`conformance/divergences.json`).
//!
//! The CI oracle job asserts every listed fact against SQL Server and
//! `ScriptDom`. This test needs no oracle: it validates the registry structure
//! and asserts the parser-side facts exactly, so a listed divergence whose parser
//! behavior changes fails here until the entry is updated or removed.

use std::{collections::BTreeSet, fs, path::PathBuf};

use serde_json::Value;
use tsql_api::{Lexer, Parser};
use tsql_engine::HandwrittenParser;
use tsql_lexer::TsqlLexer;
use tsql_model::{Dialect, Source, SqlServerVersion, Statement};

const CATEGORIES: [&str; 4] = [
    "recovery-contract",
    "scriptdom-vs-sqlserver",
    "intentional-parser-limitation",
    "known-parser-gap",
];
const TRACKING: &str = "https://github.com/mssql-connectors/tsql-parser-rs/issues/";

fn conformance() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../conformance")
}

fn read_json(path: &PathBuf) -> Value {
    serde_json::from_str(&fs::read_to_string(path).expect("read JSON")).expect("valid JSON")
}

fn fixture_sql() -> std::collections::BTreeMap<String, String> {
    let root = conformance();
    let manifest = read_json(&root.join("manifest.json"));
    manifest["fixtures"]
        .as_array()
        .expect("fixtures")
        .iter()
        .map(|relative| {
            let fixture = read_json(&root.join(relative.as_str().expect("path")));
            let sql =
                fs::read_to_string(root.join(fixture["sql_file"].as_str().expect("sql_file")))
                    .expect("fixture SQL");
            (
                fixture["case_id"].as_str().expect("case_id").to_owned(),
                sql,
            )
        })
        .collect()
}

fn version(dialect: &str) -> SqlServerVersion {
    match dialect {
        "sqlserver-2022" => SqlServerVersion::SqlServer2022,
        "sqlserver-2025" => SqlServerVersion::SqlServer2025,
        other => panic!("unknown dialect {other}"),
    }
}

fn statement_kind(statement: &Statement) -> String {
    format!("{statement:?}")
        .chars()
        .take_while(|character| character.is_alphanumeric() || *character == '_')
        .collect()
}

/// (result, diagnostic start offsets, non-empty top-level statement kinds)
fn observe(sql: &str, dialect: &str) -> (&'static str, Vec<u64>, Vec<String>) {
    let source = Source::new("divergences", "divergence.sql", sql);
    let dialect = Dialect::sql_server(version(dialect));
    let lexed = TsqlLexer.lex(&source, &dialect).expect("SQL lexes");
    let parsed = HandwrittenParser
        .parse(&source, &dialect, lexed)
        .expect("parser recovers");
    let offsets = parsed
        .diagnostics
        .iter()
        .filter_map(|diagnostic| diagnostic.span.map(|span| span.start as u64))
        .collect();
    let kinds = parsed
        .script
        .batches
        .iter()
        .flat_map(|batch| &batch.statements)
        .filter(|statement| !matches!(statement, Statement::Empty { .. }))
        .map(statement_kind)
        .collect();
    let result = if parsed.diagnostics.is_empty() {
        "accepted"
    } else {
        "rejected"
    };
    (result, offsets, kinds)
}

fn result_of(entry: &Value, oracle: &str) -> String {
    entry["expected"][oracle]["result"]
        .as_str()
        .expect("result")
        .to_owned()
}

fn diverges(entry: &Value) -> bool {
    let expected = &entry["expected"];
    let results: BTreeSet<_> = ["parser", "scriptdom", "sqlserver"]
        .iter()
        .map(|oracle| result_of(entry, oracle))
        .collect();
    let (parser, dom) = (&expected["parser"], &expected["scriptdom"]);
    results.len() > 1
        || (parser.get("offsets").is_some()
            && dom.get("offsets").is_some()
            && parser["offsets"] != dom["offsets"])
        || (parser.get("statements").is_some()
            && dom.get("statements").is_some()
            && parser["statements"]
                .as_array()
                .and_then(|kinds| u64::try_from(kinds.len()).ok())
                != dom["statements"].as_u64())
}

fn check_expected(entry: &Value, id: &str, category: &str) {
    let expected = entry["expected"].as_object().expect("expected");
    assert_eq!(
        expected.keys().map(String::as_str).collect::<BTreeSet<_>>(),
        BTreeSet::from(["parser", "scriptdom", "sqlserver"]),
        "{id}: expected oracles"
    );
    for (oracle, facts) in expected {
        let extra: &[&str] = if oracle == "sqlserver" {
            &["errors"]
        } else {
            &["offsets", "statements"]
        };
        for key in facts.as_object().expect("facts").keys() {
            assert!(
                key == "result" || extra.contains(&key.as_str()),
                "{id}: {oracle}.{key}"
            );
        }
        assert!(
            ["accepted", "rejected"].contains(&result_of(entry, oracle).as_str()),
            "{id}: {oracle} result"
        );
    }
    assert!(
        diverges(entry),
        "{id}: expected facts do not describe a divergence"
    );
    let (parser, dom, server) = (
        result_of(entry, "parser"),
        result_of(entry, "scriptdom"),
        result_of(entry, "sqlserver"),
    );
    let fits = match category {
        "recovery-contract" => parser == "rejected" && dom == "rejected",
        "scriptdom-vs-sqlserver" => dom != server,
        _ => parser != dom,
    };
    assert!(fits, "{id}: facts do not fit category {category}");
}

#[test]
fn registry_is_well_formed() {
    let registry = read_json(&conformance().join("divergences.json"));
    assert_eq!(registry["schema_version"], 1);
    let fixtures = fixture_sql();
    let mut ids = BTreeSet::new();
    let mut subjects = BTreeSet::new();
    for entry in registry["entries"].as_array().expect("entries") {
        let id = entry["id"].as_str().expect("id");
        assert!(
            ids.insert(id)
                && !fixtures.contains_key(id)
                && !id.is_empty()
                && id.split('-').all(|part| !part.is_empty()
                    && part
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())),
            "{id}: id must be unique kebab-case and not a fixture id"
        );
        let allowed = [
            "id",
            "fixture",
            "sql",
            "dialects",
            "category",
            "expected",
            "reason",
            "tracking_issue",
        ];
        for key in entry.as_object().expect("object").keys() {
            assert!(allowed.contains(&key.as_str()), "{id}: unknown key {key}");
        }
        assert!(
            entry.get("fixture").is_some() != entry.get("sql").is_some(),
            "{id}: give exactly one of fixture or sql"
        );
        let subject = entry
            .get("fixture")
            .map(|name| name.as_str().expect("fixture").to_owned());
        if let Some(name) = &subject {
            assert!(fixtures.contains_key(name), "{id}: unknown fixture {name}");
        } else {
            assert!(!entry["sql"].as_str().expect("sql").trim().is_empty());
        }
        let dialects = entry["dialects"].as_array().expect("dialects");
        assert!(!dialects.is_empty(), "{id}: dialects");
        for dialect in dialects {
            let dialect = dialect.as_str().expect("dialect");
            version(dialect);
            assert!(
                subjects.insert((
                    subject.clone().unwrap_or_else(|| id.to_owned()),
                    dialect.to_owned()
                )),
                "{id}: subject already listed for {dialect}"
            );
        }
        let category = entry["category"].as_str().expect("category");
        assert!(CATEGORIES.contains(&category), "{id}: category {category}");
        assert!(
            entry["reason"].as_str().expect("reason").trim().len() >= 40,
            "{id}: reason"
        );
        if let Some(issue) = entry.get("tracking_issue") {
            assert!(
                issue.as_str().expect("issue").starts_with(TRACKING),
                "{id}: tracking_issue"
            );
        }
        check_expected(entry, id, category);
    }
}

#[test]
fn registry_parser_facts_hold_exactly() {
    let registry = read_json(&conformance().join("divergences.json"));
    let fixtures = fixture_sql();
    for entry in registry["entries"].as_array().expect("entries") {
        let id = entry["id"].as_str().expect("id");
        let sql = match entry.get("fixture") {
            Some(name) => fixtures[name.as_str().expect("fixture")].clone(),
            None => entry["sql"].as_str().expect("sql").to_owned(),
        };
        let parser = &entry["expected"]["parser"];
        for dialect in entry["dialects"].as_array().expect("dialects") {
            let dialect = dialect.as_str().expect("dialect");
            let (result, offsets, kinds) = observe(&sql, dialect);
            assert_eq!(
                parser["result"], result,
                "{id} [{dialect}]: parser result changed; update or remove the registry entry"
            );
            if let Some(expected) = parser.get("offsets") {
                assert_eq!(
                    *expected,
                    serde_json::json!(offsets),
                    "{id} [{dialect}]: offsets"
                );
            }
            if let Some(expected) = parser.get("statements") {
                assert_eq!(
                    *expected,
                    serde_json::json!(kinds),
                    "{id} [{dialect}]: statements"
                );
            }
        }
    }
}
