use tsql_api::{walk_script, AstVisitor, EngineError, Generator, Lexer, Parser};
use tsql_engine::{HandwrittenGenerator, HandwrittenParser};
use tsql_lexer::TsqlLexer;
use tsql_model::{
    Dialect, FromSource, Literal, OpenJsonColumn, OpenJsonSource, Script, SelectStatement, Source,
    SqlServerVersion, Statement,
};

fn parse(sql: &str, version: SqlServerVersion) -> (Script, Vec<tsql_model::Diagnostic>) {
    let source = Source::new("openjson", "query.sql", sql);
    let dialect = Dialect::sql_server(version);
    let lexed = TsqlLexer.lex(&source, &dialect).expect("source lexes");
    let parsed = HandwrittenParser
        .parse(&source, &dialect, lexed)
        .expect("query parses");
    (parsed.script, parsed.diagnostics)
}

fn first_select(script: &Script) -> &SelectStatement {
    script
        .batches
        .iter()
        .flat_map(|batch| &batch.statements)
        .find_map(|statement| match statement {
            Statement::Select(select) => Some(select),
            _ => None,
        })
        .expect("script contains SELECT")
}

fn is_recovered_openjson(source: &FromSource) -> bool {
    match source {
        FromSource::Function { function, .. } => {
            function.name.parts.len() == 1 && function.name.parts[0].text == "OPENJSON"
        }
        FromSource::Join { left, right, .. } | FromSource::Apply { left, right, .. } => {
            is_recovered_openjson(left) || is_recovered_openjson(right)
        }
        _ => false,
    }
}

fn first_source(script: &Script) -> &FromSource {
    first_select(script)
        .from
        .first()
        .expect("SELECT has a FROM source")
}

#[test]
fn malformed_openjson_preserves_procedural_boundaries() {
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        for source in [
            "OPENJSON(@doc) WITH (id int",
            "OPENJSON(@doc) WITH (id int @path",
            "OPENJSON(@doc",
        ] {
            for block in [false, true] {
                for terminator in ["", ";"] {
                    let begin = if block { "BEGIN " } else { "" };
                    let end = if block { "END " } else { "" };
                    let sql = format!(
                        "IF 1 = 1 {begin}SELECT * FROM {source}{terminator} {end}ELSE SELECT 901; SELECT 902;"
                    );
                    let (script, diagnostics) = parse(&sql, version);
                    assert!(!diagnostics.is_empty(), "{sql}");
                    let statements: Vec<_> = script.batches[0]
                        .statements
                        .iter()
                        .filter(|statement| !matches!(statement, Statement::Empty { .. }))
                        .collect();
                    assert_eq!(statements.len(), 2, "{sql}: {statements:?}");
                    let Statement::If(branch) = statements[0] else {
                        panic!("expected IF");
                    };
                    let otherwise = branch.else_branch.as_ref().expect("ELSE retained");
                    assert!(matches!(otherwise.as_ref(), Statement::Select(_)));
                    assert_eq!(
                        &sql[otherwise.span().start..otherwise.span().end],
                        "SELECT 901"
                    );
                    let query = if block {
                        let Statement::Block(body) = branch.then_branch.as_ref() else {
                            panic!("expected BEGIN/END");
                        };
                        assert_eq!(&sql[body.span.end - 3..body.span.end], "END");
                        &body.statements[0]
                    } else {
                        branch.then_branch.as_ref()
                    };
                    let Statement::Select(select) = query else {
                        panic!("expected retained malformed query");
                    };
                    let FromSource::Function { function, span, .. } = &select.from[0] else {
                        panic!("expected malformed OPENJSON retained as a function source");
                    };
                    assert_eq!(function.name.parts[0].text, "OPENJSON");
                    assert_eq!(&sql[span.start..span.end], source);
                    assert!(matches!(
                        HandwrittenGenerator.generate(&script, &Dialect::sql_server(version)),
                        Err(EngineError::InvalidInput(_))
                    ));
                    let Statement::Select(following) = statements[1] else {
                        panic!("expected following SELECT");
                    };
                    assert_eq!(&sql[following.span.start..following.span.end], "SELECT 902");
                    for diagnostic in &diagnostics {
                        let span = diagnostic.span.expect("diagnostic has a source span");
                        assert!(span.start <= span.end && span.end <= sql.len());
                        assert!(sql.is_char_boundary(span.start) && sql.is_char_boundary(span.end));
                    }
                }
            }
        }
    }
}

const BOTH: [SqlServerVersion; 2] = [
    SqlServerVersion::SqlServer2022,
    SqlServerVersion::SqlServer2025,
];

fn assert_round_trip(sql: &str, version: SqlServerVersion) -> String {
    let (script, diagnostics) = parse(sql, version);
    assert!(diagnostics.is_empty(), "{sql}: {diagnostics:?}");
    let dialect = Dialect::sql_server(version);
    let generated = HandwrittenGenerator
        .generate(&script, &dialect)
        .unwrap_or_else(|error| panic!("{sql}: {error}"));
    let (reparsed, reparsed_diagnostics) = parse(&generated, version);
    assert!(reparsed_diagnostics.is_empty(), "{generated}");
    assert_eq!(
        HandwrittenGenerator.generate(&reparsed, &dialect).unwrap(),
        generated
    );
    generated
}

#[test]
fn typed_openjson_round_trips_in_both_supported_profiles() {
    let sql = "SELECT * FROM OPENJSON(@doc, N'$.it''ems') \
        WITH (id int '$.id', payload nvarchar(max) N'$.payload''name' AS JSON) AS j";
    for version in BOTH {
        let (script, diagnostics) = parse(sql, version);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let FromSource::OpenJson(open_json) = first_source(&script) else {
            panic!("OPENJSON has a distinct source node");
        };
        assert_eq!(open_json.name.text, "OPENJSON");
        assert_eq!(open_json.columns.len(), 2);
        assert!(matches!(
            &open_json.path,
            Some(tsql_model::Expression::Literal(path)) if path.text == "N'$.it''ems'"
        ));
        assert_eq!(
            open_json.columns[1]
                .path
                .as_ref()
                .map(|path| path.text.as_str()),
            Some("N'$.payload''name'")
        );
        assert!(!open_json.columns[0].as_json);
        assert!(open_json.columns[1].as_json);
        let generated = assert_round_trip(sql, version);
        assert!(generated.contains(
            "OPENJSON(@doc, N'$.it''ems') WITH (id int '$.id', payload nvarchar(max) N'$.payload''name' AS JSON) AS j"
        ));
    }
}

#[test]
fn openjson_forms_follow_scriptdom_grammar() {
    for sql in [
        "SELECT * FROM OPENJSON(@doc)",
        "SELECT * FROM OPENJSON(@doc) j",
        "SELECT * FROM OPENJSON(@doc, @path) AS j",
        "SELECT * FROM OPENJSON(@doc, 'lax $.a') WITH (id int) AS j",
        "SELECT * FROM OPENJSON(@doc, 'strict $.a' + '.b') AS j",
        "SELECT * FROM OPENJSON(@doc) WITH (a int, b int '$.b', c nvarchar(10) '') AS j",
        "SELECT * FROM t CROSS APPLY OPENJSON(t.col) AS j",
        "SELECT * FROM t OUTER APPLY OPENJSON(t.col) WITH (a int) AS j",
        "SELECT * FROM OPENJSON(@a) AS x JOIN OPENJSON(@b) AS y ON x.id = y.id",
        "SELECT * FROM OPENJSON(@doc) WITH (a int, a int) AS [from]",
    ] {
        for version in BOTH {
            assert_round_trip(sql, version);
        }
    }

    let (script, _) = parse(
        "SELECT * FROM OPENJSON(@doc)",
        SqlServerVersion::SqlServer2022,
    );
    let FromSource::OpenJson(open_json) = first_source(&script) else {
        panic!("expected OPENJSON");
    };
    assert_eq!(open_json.columns, Vec::new());
    assert!(open_json.path.is_none());
    assert!(open_json.alias.is_none());
}

#[test]
fn as_json_and_collate_are_syntactic_like_scriptdom() {
    // ScriptDom and PARSEONLY accept these; SQL Server reports error 13618 or
    // 447 only during compilation, so the parser must not judge the type.
    for sql in [
        "SELECT * FROM OPENJSON(@doc) WITH (p int '$.p' AS JSON) AS j",
        "SELECT * FROM OPENJSON(@doc) WITH (p varchar(max) AS JSON) AS j",
        "SELECT * FROM OPENJSON(@doc) WITH (p nvarchar(100) '$.p' AS JSON) AS j",
        "SELECT * FROM OPENJSON(@doc) WITH (p [nvarchar](max) '$.p' AS JSON) AS j",
        "SELECT * FROM OPENJSON(@doc) WITH (p \"nvarchar\"(max) '$.p' AS JSON) AS j",
        "SELECT * FROM OPENJSON(@doc) WITH (p dbo.nvarchar(max) '$.p' AS JSON) AS j",
        "SELECT * FROM OPENJSON(@doc) WITH (p dbo.JsonFragment AS JSON) AS j",
        "SELECT * FROM OPENJSON(@doc) WITH (p nvarchar(max) '$.p' as json) AS j",
        "SELECT * FROM OPENJSON(@doc) WITH (p nvarchar(10) COLLATE Latin1_General_CI_AS '$.p') AS j",
        "SELECT * FROM OPENJSON(@doc) WITH (p int COLLATE Latin1_General_CI_AS AS JSON) AS j",
    ] {
        for version in BOTH {
            let (script, diagnostics) = parse(sql, version);
            assert_eq!(diagnostics, [], "{sql}");
            assert!(matches!(first_source(&script), FromSource::OpenJson(_)));
            assert_round_trip(sql, version);
        }
    }

    let (script, _) = parse(
        "SELECT * FROM OPENJSON(@doc) WITH (p nvarchar(10) COLLATE Latin1_General_CI_AS '$.p' AS JSON)",
        SqlServerVersion::SqlServer2025,
    );
    let FromSource::OpenJson(open_json) = first_source(&script) else {
        panic!("expected OPENJSON");
    };
    let column = &open_json.columns[0];
    assert_eq!(
        column.collation.as_ref().unwrap().parts[0].text,
        "Latin1_General_CI_AS"
    );
    assert!(column.as_json);
}

#[test]
fn malformed_openjson_is_rejected_with_a_retained_statement() {
    for sql in [
        "SELECT * FROM OPENJSON() WHERE id = 1; SELECT 2",
        "SELECT * FROM OPENJSON(@doc,) WHERE id = 1; SELECT 2",
        "SELECT * FROM OPENJSON(@doc, @path, @extra) WHERE id = 1; SELECT 2",
        "SELECT * FROM OPENJSON(@doc) WITH () WHERE id = 1; SELECT 2",
        "SELECT * FROM OPENJSON(@doc) WITH (a int,) WHERE id = 1; SELECT 2",
        "SELECT * FROM OPENJSON(@doc) WITH (a int '$.a' @p) WHERE id = 1; SELECT 2",
        "SELECT * FROM OPENJSON(@doc) WITH (a int AS JSON JSON) WHERE id = 1; SELECT 2",
        "SELECT * FROM OPENJSON(@doc) WITH (a int AS JSON '$.a') WHERE id = 1; SELECT 2",
        "SELECT * FROM OPENJSON(@doc) AS j(a) WHERE id = 1; SELECT 2",
    ] {
        let (script, diagnostics) = parse(sql, SqlServerVersion::SqlServer2025);
        assert_ne!(diagnostics, [], "expected diagnostic for {sql}");
        assert_eq!(
            script
                .batches
                .iter()
                .flat_map(|batch| &batch.statements)
                .filter(|statement| matches!(statement, Statement::Select(_)))
                .count(),
            2,
            "later SELECT survives recovery for {sql}"
        );
        assert!(
            !matches!(first_source(&script), FromSource::OpenJson(_)),
            "{sql}"
        );
        let dialect = Dialect::sql_server(SqlServerVersion::SqlServer2025);
        assert!(
            matches!(
                HandwrittenGenerator.generate(&script, &dialect),
                Err(EngineError::InvalidInput(_))
            ),
            "{sql}"
        );
    }
}

#[test]
fn alias_column_list_is_reported_at_the_token_after_the_parenthesis() {
    for (sql, offset) in [
        ("SELECT * FROM OPENJSON(@doc) AS j(a)", 34),
        ("SELECT * FROM OPENJSON(@doc) j(a, b)", 31),
        ("SELECT * FROM OPENJSON(@doc) AS j()", 33),
    ] {
        let (script, diagnostics) = parse(sql, SqlServerVersion::SqlServer2022);
        assert_eq!(diagnostics.len(), 1, "{sql}: {diagnostics:?}");
        assert_eq!(diagnostics[0].span.unwrap().start, offset, "{sql}");
        assert_eq!(script.batches[0].statements.len(), 1, "{sql}");
    }
}

#[test]
fn qualified_and_quoted_function_sources_remain_function_sources() {
    for sql in [
        "SELECT * FROM dbo.OPENJSON(@doc) AS j",
        "SELECT * FROM [OPENJSON](@doc) AS j",
        "SELECT * FROM \"OPENJSON\"(@doc) AS j",
    ] {
        let (script, diagnostics) = parse(sql, SqlServerVersion::SqlServer2025);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert!(matches!(first_source(&script), FromSource::Function { .. }));
    }
}

#[test]
fn openjson_spans_cover_closing_with_parenthesis_and_alias() {
    let unaliased = "SELECT * FROM OPENJSON(@doc) WITH (id int '$.id')";
    let (script, diagnostics) = parse(unaliased, SqlServerVersion::SqlServer2022);
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let FromSource::OpenJson(open_json) = first_source(&script) else {
        panic!("expected OPENJSON source");
    };
    assert_eq!(open_json.span.start, unaliased.find("OPENJSON").unwrap());
    assert_eq!(open_json.span.end, unaliased.rfind(')').unwrap() + 1);
    assert_eq!(
        open_json.columns[0].span.end,
        unaliased.find("'$.id'").unwrap() + "'$.id'".len()
    );

    let aliased = "SELECT * FROM OPENJSON(@doc) WITH (id int '$.id') AS j";
    let (script, diagnostics) = parse(aliased, SqlServerVersion::SqlServer2025);
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let FromSource::OpenJson(open_json) = first_source(&script) else {
        panic!("expected OPENJSON source");
    };
    assert_eq!(open_json.span.end, aliased.len());
    assert_eq!(open_json.alias.as_ref().unwrap().name.text, "j");
}

#[test]
fn malformed_with_clause_recovers_to_join_where_and_batch_boundary() {
    let sql = "SELECT * FROM OPENJSON(@doc) WITH (id int '$.id' \
        JOIN t ON t.id = 1 WHERE t.id = 1; SELECT 2;\nGO\nSELECT 3";
    let (script, diagnostics) = parse(sql, SqlServerVersion::SqlServer2025);
    assert_ne!(diagnostics, []);
    assert_eq!(script.batches.len(), 2);
    let first = first_select(&script);
    assert!(first.where_clause.is_some());
    let FromSource::Join { left, .. } = &first.from[0] else {
        panic!("JOIN following malformed WITH remains in the source tree");
    };
    assert!(is_recovered_openjson(left));
    assert!(script.batches[1]
        .statements
        .iter()
        .any(|statement| matches!(statement, Statement::Select(_))));

    let (applied, apply_diagnostics) = parse(
        "SELECT * FROM OPENJSON(@doc) WITH (id int '$.id' \
            CROSS APPLY dbo.f(1) AS f WHERE f.id = 1",
        SqlServerVersion::SqlServer2025,
    );
    assert_ne!(apply_diagnostics, []);
    let apply_select = first_select(&applied);
    assert!(apply_select.where_clause.is_some());
    assert!(matches!(apply_select.from[0], FromSource::Apply { .. }));

    let (nested, nested_diagnostics) = parse(
        "SELECT * FROM (SELECT * FROM OPENJSON() WHERE id = 1) AS q; SELECT 2",
        SqlServerVersion::SqlServer2025,
    );
    assert_ne!(nested_diagnostics, []);
    let outer = first_select(&nested);
    let FromSource::Derived { query, .. } = &outer.from[0] else {
        panic!("derived query delimiter survives malformed OPENJSON");
    };
    assert!(query.where_clause.is_some());
    assert_eq!(
        nested
            .batches
            .iter()
            .flat_map(|batch| &batch.statements)
            .filter(|statement| matches!(statement, Statement::Select(_)))
            .count(),
        2,
        "malformed OPENJSON keeps its enclosing derived-table delimiter"
    );

    let (missing_call_close, close_diagnostics) = parse(
        "SELECT * FROM (SELECT * FROM OPENJSON(@doc WITH (id int '$.id' \
            WHERE id = 1) AS q; SELECT 2",
        SqlServerVersion::SqlServer2025,
    );
    assert_ne!(close_diagnostics, []);
    let outer = first_select(&missing_call_close);
    let FromSource::Derived { query, .. } = &outer.from[0] else {
        panic!("derived-table source remains available after missing call delimiter");
    };
    assert!(query.where_clause.is_some());
    assert!(is_recovered_openjson(&query.from[0]));
}

#[test]
fn visitors_and_fingerprints_reach_typed_openjson_fields() {
    #[derive(Default)]
    struct OpenJsonVisitor {
        sources: usize,
        columns: usize,
        literals: Vec<String>,
    }

    impl AstVisitor for OpenJsonVisitor {
        fn visit_open_json_source(&mut self, _source: &OpenJsonSource) {
            self.sources += 1;
        }

        fn visit_open_json_column(&mut self, _column: &OpenJsonColumn) {
            self.columns += 1;
        }

        fn visit_literal(&mut self, literal: &Literal) {
            self.literals.push(literal.text.clone());
        }
    }

    let sql = "SELECT * FROM OPENJSON(@doc, '$.items') WITH (id int '$.id', \
        payload nvarchar(max) COLLATE Latin1_General_CI_AS '$.payload' AS JSON)";
    let (script, diagnostics) = parse(sql, SqlServerVersion::SqlServer2025);
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let mut visitor = OpenJsonVisitor::default();
    walk_script(&mut visitor, &script);
    assert_eq!(visitor.sources, 1);
    assert_eq!(visitor.columns, 2);
    assert_eq!(visitor.literals, ["'$.items'", "'$.id'", "'$.payload'"]);

    let fingerprint: tsql_differential::FromSourceFingerprint = first_source(&script).into();
    let tsql_differential::FromSourceFingerprint::OpenJson(open_json) = fingerprint else {
        panic!("normalized source retains the typed OPENJSON form");
    };
    assert!(matches!(
        open_json.path,
        Some(tsql_differential::ExpressionFingerprint::Literal { text, .. })
            if text == "'$.items'"
    ));
    assert_eq!(
        open_json
            .columns
            .iter()
            .map(|column| (
                column.path.as_ref().map(|path| path.text.as_str()),
                column.collation.is_some(),
                column.as_json
            ))
            .collect::<Vec<_>>(),
        [
            (Some("'$.id'"), false, false),
            (Some("'$.payload'"), true, true)
        ]
    );
}
