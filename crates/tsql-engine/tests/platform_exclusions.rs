use tsql_api::{Generator, Lexer, Parser};
use tsql_engine::{HandwrittenGenerator, HandwrittenParser};
use tsql_lexer::TsqlLexer;
use tsql_model::{Diagnostic, Dialect, Script, Source, SqlServerVersion, Statement};

const VERSIONS: [SqlServerVersion; 2] = [
    SqlServerVersion::SqlServer2022,
    SqlServerVersion::SqlServer2025,
];

fn parse(sql: &str, version: SqlServerVersion) -> (Script, Vec<Diagnostic>) {
    let source = Source::new("platform-exclusions", "platform.sql", sql);
    let dialect = Dialect::sql_server(version);
    let lexed = TsqlLexer
        .lex(&source, &dialect)
        .expect("original SQL lexes");
    let parsed = HandwrittenParser
        .parse(&source, &dialect, lexed)
        .expect("framing remains recoverable");
    (parsed.script, parsed.diagnostics)
}

fn assert_retained(script: &Script, sql: &str) {
    let statements: Vec<_> = script
        .batches
        .iter()
        .flat_map(|batch| &batch.statements)
        .collect();
    for control in ["SELECT 901", "SELECT 902"] {
        assert!(
            statements.iter().any(|statement| matches!(
                statement,
                Statement::Select(select) if &sql[select.span.start..select.span.end] == control
            )),
            "{control} was lost: {script:#?}"
        );
    }
    assert_eq!(script.batches.len(), 2, "{script:#?}");
    assert_eq!(
        script.batches[0]
            .separator
            .as_ref()
            .expect("GO retained")
            .repeat_count,
        Some(2)
    );
}

#[test]
fn shared_sql_server_controls_remain_typed_and_generate() {
    for version in VERSIONS {
        for sql in [
            "CREATE TABLE dbo.stage (id int);",
            "SELECT 1 AS id INTO dbo.stage;",
            "WITH first_cte AS (SELECT 1 AS id), second_cte AS \
             (SELECT id FROM first_cte) SELECT id FROM second_cte;",
            "WITH recursive_cte AS (SELECT 1 AS id UNION ALL \
             SELECT id + 1 FROM recursive_cte WHERE id < 3) SELECT id FROM recursive_cte;",
            "WITH outer_cte AS (SELECT id FROM (SELECT 1 AS id) AS derived) \
             SELECT id FROM outer_cte;",
            "SELECT (SELECT 1) AS one WHERE EXISTS (SELECT 1) AND 1 IN (SELECT 1);",
            "SELECT [COPY], [INTO], [WITH] FROM dbo.stage WITH (NOLOCK);",
            "SELECT 'COPY INTO', 'WITH nested AS', 'CREATE TABLE AS SELECT';",
        ] {
            let (script, diagnostics) = parse(sql, version);
            assert!(
                diagnostics.is_empty(),
                "{version:?}: {sql}: {diagnostics:#?}"
            );
            assert!(matches!(
                script.batches[0].statements[0],
                Statement::Select(_) | Statement::Ddl(_)
            ));
            let generated = HandwrittenGenerator
                .generate(&script, &Dialect::sql_server(version))
                .expect("typed SQL Server AST generates");
            let (_, diagnostics) = parse(&generated, version);
            assert!(diagnostics.is_empty(), "{generated}: {diagnostics:#?}");
        }
    }
}

#[test]
fn ctas_is_rejected_and_following_statements_survive() {
    for version in VERSIONS {
        for ctas in [
            "CREATE TABLE dbo.stage AS SELECT 1 AS id;",
            "CREATE TABLE dbo.stage WITH (DISTRIBUTION = ROUND_ROBIN) AS SELECT 1 AS id;",
            "CREATE /* platform DDL */ TABLE dbo.stage AS\nSELECT 1 AS id;",
            "CREATE TABLE dbo.stage AS;",
        ] {
            let sql = format!("{ctas}\nSELECT 901;\nGO 2\nSELECT 902;");
            let (script, diagnostics) = parse(&sql, version);
            assert!(
                diagnostics.iter().any(|diagnostic| {
                    diagnostic.code == "PARSER_EXPECTED_TOKEN"
                        && diagnostic.message == "expected table element"
                }),
                "{version:?}: {sql}: {diagnostics:#?}"
            );
            assert_retained(&script, &sql);
        }
    }
}

#[test]
fn copy_into_is_rejected_and_following_statements_survive() {
    for version in VERSIONS {
        for copy in [
            "COPY INTO dbo.stage FROM 'https://example.invalid/input.csv' \
             WITH (FILE_TYPE = 'CSV');",
            "copy /* load */ into dbo.stage\nFROM 'https://example.invalid/input.parquet' \
             WITH (FILE_TYPE = 'PARQUET');",
            "COPY INTO;",
            "COPY INTO dbo.stage FROM;",
        ] {
            let sql = format!("{copy}\nSELECT 901;\nGO 2\nSELECT 902;");
            let (script, diagnostics) = parse(&sql, version);
            assert!(
                diagnostics.iter().any(|diagnostic| {
                    diagnostic.code == "PARSER_RECOVERED_ERROR"
                        && diagnostic.span.is_some_and(|span| span.start == 0)
                }),
                "{version:?}: {sql}: {diagnostics:#?}"
            );
            assert!(matches!(
                script.batches[0].statements[0],
                Statement::Error { .. }
            ));
            assert_retained(&script, &sql);
        }
    }
}

#[test]
fn nested_cte_is_not_successful_sql_server_syntax() {
    for version in VERSIONS {
        for nested in [
            "WITH outer_cte AS (WITH inner_cte AS (SELECT 1 AS id) \
             SELECT id FROM inner_cte) SELECT id FROM outer_cte;",
            "with outer_cte as (\n/* nested query */ with inner_cte as \
             (SELECT 1 AS id) SELECT id FROM inner_cte) SELECT id FROM outer_cte;",
            "WITH outer_cte AS (WITH inner_cte AS (WITH leaf AS (SELECT 1 AS id) \
             SELECT id FROM leaf) SELECT id FROM inner_cte) SELECT id FROM outer_cte;",
            "WITH outer_cte AS (WITH inner_cte AS (SELECT 1 AS id) \
             SELECT id FROM inner_cte) SELECT id FROM outer_cte",
            "WITH outer_cte AS (WITH inner_cte AS (SELECT) \
             SELECT id FROM inner_cte) SELECT id FROM outer_cte;",
        ] {
            let sql = format!("{nested}\nSELECT 901;\nGO 2\nSELECT 902;");
            let (script, diagnostics) = parse(&sql, version);
            assert!(
                diagnostics.iter().any(|diagnostic| {
                    diagnostic.code == "PARSER_EXPECTED_TOKEN"
                        && diagnostic.message
                            == "expected SELECT (a WITH clause is not allowed in a subquery in the SQL Server profile)"
                        && diagnostic.span.is_some_and(|span| {
                            sql[span.start..span.end].eq_ignore_ascii_case("WITH") && span.start > 0
                        })
                }),
                "{version:?}: nested CTE silently accepted: {diagnostics:#?}"
            );
            assert_retained(&script, &sql);
        }
    }
}

// Offsets are the first error offsets reported by Microsoft SqlScriptDom
// (Microsoft.SqlServer.TransactSql.ScriptDom 180.154.0, TSql160Parser and
// TSql170Parser, initialQuotedIdentifiers = true): CTE bodies and EXISTS report
// the WITH token, other subquery positions report the opening parenthesis.
#[test]
fn with_clause_in_any_subquery_is_rejected_at_scriptdom_offsets() {
    for version in VERSIONS {
        for (nested, offset) in [
            (
                "WITH o AS (SELECT id FROM (WITH i AS (SELECT 1 AS id) SELECT id FROM i) d) \
                 SELECT id FROM o;",
                26,
            ),
            (
                "SELECT id FROM (WITH i AS (SELECT 1 AS id) SELECT id FROM i) AS d;",
                15,
            ),
            ("SELECT (WITH i AS (SELECT 1 AS id) SELECT id FROM i);", 7),
            (
                "SELECT 1 WHERE EXISTS (WITH i AS (SELECT 1 AS id) SELECT id FROM i);",
                23,
            ),
            (
                "SELECT 1 WHERE 1 IN (WITH i AS (SELECT 1 AS id) SELECT id FROM i);",
                20,
            ),
            (
                "SELECT 1 FROM sys.objects AS o CROSS APPLY \
                 (WITH i AS (SELECT 1 AS id) SELECT id FROM i) AS d;",
                43,
            ),
            (
                "CREATE VIEW dbo.v AS WITH o AS (WITH i AS (SELECT 1 AS id) SELECT id FROM i) \
                 SELECT id FROM o;",
                32,
            ),
            (
                "DECLARE k CURSOR FOR WITH o AS (WITH i AS (SELECT 1 AS id) SELECT id FROM i) \
                 SELECT id FROM o;",
                32,
            ),
            (
                "CREATE TABLE #t(id int); INSERT #t WITH c AS (SELECT 1 AS id) SELECT id FROM c;",
                35,
            ),
        ] {
            let sql = format!("{nested}\nSELECT 901;\nGO 2\nSELECT 902;");
            let (script, diagnostics) = parse(&sql, version);
            assert!(
                diagnostics.iter().any(|diagnostic| {
                    diagnostic.code == "PARSER_EXPECTED_TOKEN"
                        && diagnostic.span.is_some_and(|span| span.start == offset)
                }),
                "{version:?}: {nested}: {diagnostics:#?}"
            );
            assert_retained(&script, &sql);
        }
    }
}

#[test]
fn scriptdom_accepted_with_placements_parse_without_diagnostics() {
    for version in VERSIONS {
        for sql in [
            "CREATE VIEW dbo.v AS WITH c AS (SELECT 1 AS id) SELECT id FROM c;",
            "DECLARE k CURSOR FOR WITH c AS (SELECT 1 AS id) SELECT id FROM c;",
            "CREATE TABLE #v (id int); WITH c AS (SELECT 1 AS id) INSERT #v SELECT id FROM c;",
        ] {
            let (_, diagnostics) = parse(sql, version);
            assert!(
                diagnostics.is_empty(),
                "{version:?}: {sql}: {diagnostics:#?}"
            );
        }
    }
}

#[test]
fn platform_exclusions_preserve_eof_and_unterminated_batch_boundaries() {
    for version in VERSIONS {
        for excluded in [
            "CREATE TABLE dbo.stage AS SELECT 1 AS id",
            "COPY INTO dbo.stage FROM 'https://example.invalid/input.csv' \
                 WITH (FILE_TYPE = 'CSV')",
            "WITH outer_cte AS (WITH inner_cte AS (SELECT 1 AS id) \
                 SELECT id FROM inner_cte) SELECT id FROM outer_cte",
        ] {
            let (_, diagnostics) = parse(excluded, version);
            assert!(!diagnostics.is_empty(), "{version:?}: {excluded}");
            let sql = format!("{excluded}\n-- batch boundary\nGO 2\nSELECT 902;");
            let (script, diagnostics) = parse(&sql, version);
            assert!(!diagnostics.is_empty(), "{version:?}: {sql}");
            assert_eq!(script.batches.len(), 2, "{script:#?}");
            assert_eq!(
                script.batches[0]
                    .separator
                    .as_ref()
                    .expect("unterminated excluded statement must not swallow GO")
                    .repeat_count,
                Some(2)
            );
            let Statement::Select(control) = &script.batches[1].statements[0] else {
                panic!("following batch lost: {script:#?}");
            };
            assert_eq!(&sql[control.span.start..control.span.end], "SELECT 902");
        }
    }
}

// Recovery contract (owner decision on PR 49): unlike Microsoft SqlScriptDom,
// which reports the first error and drops the rejected statement, the parser
// keeps a recovered statement, reports every nested WITH, and keeps following
// statements. These cases are also in conformance/divergences.json.
#[test]
fn recovery_contract_differs_from_scriptdom_by_design() {
    fn kinds(script: &Script) -> Vec<String> {
        script
            .batches
            .iter()
            .flat_map(|batch| &batch.statements)
            .filter(|statement| !matches!(statement, Statement::Empty { .. }))
            .map(|statement| {
                format!("{statement:?}")
                    .chars()
                    .take_while(|c| c.is_alphanumeric())
                    .collect()
            })
            .collect()
    }
    let offsets = |diagnostics: &[Diagnostic]| -> Vec<usize> {
        diagnostics
            .iter()
            .filter_map(|diagnostic| diagnostic.span.map(|span| span.start))
            .collect()
    };
    for version in VERSIONS {
        let triple = "WITH outer_cte AS (WITH inner_cte AS (WITH leaf AS (SELECT 1 AS id) \
                      SELECT id FROM leaf) SELECT id FROM inner_cte) SELECT id FROM outer_cte;\n\
                      SELECT 901;";
        let (script, diagnostics) = parse(triple, version);
        assert_eq!(
            offsets(&diagnostics),
            [19, 38],
            "{version:?}: {diagnostics:#?}"
        );
        assert_eq!(
            kinds(&script),
            ["Select", "Select"],
            "{version:?}: {script:#?}"
        );

        let insert = "CREATE TABLE #t (id int);\nINSERT #t WITH c AS (SELECT 1 AS id) \
                      SELECT id FROM c;\nSELECT 901;";
        let (script, diagnostics) = parse(insert, version);
        assert_eq!(
            offsets(&diagnostics),
            [26, 36, 61],
            "{version:?}: {diagnostics:#?}"
        );
        assert_eq!(
            kinds(&script),
            ["Ddl", "Error", "Select", "Error", "Select", "Select"],
            "{version:?}: {script:#?}"
        );
    }
}
