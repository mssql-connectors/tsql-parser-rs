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

fn first_openjson(source: &FromSource) -> Option<&OpenJsonSource> {
    match source {
        FromSource::OpenJson(open_json) => Some(open_json),
        FromSource::Join { left, right, .. } | FromSource::Apply { left, right, .. } => {
            first_openjson(left).or_else(|| first_openjson(right))
        }
        FromSource::Pivot { source, .. } => first_openjson(source),
        FromSource::Named { .. }
        | FromSource::Derived { .. }
        | FromSource::Function { .. }
        | FromSource::Values { .. } => None,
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
                    let FromSource::OpenJson(openjson) = &select.from[0] else {
                        panic!("expected retained OPENJSON source");
                    };
                    assert!(!openjson.valid);
                    assert_eq!(&sql[openjson.span.start..openjson.span.end], source);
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

#[test]
fn typed_openjson_round_trips_in_both_supported_profiles() {
    let sql = "SELECT * FROM OPENJSON(@doc, N'$.it''ems') \
        WITH (id int '$.id', payload nvarchar(max) N'$.payload''name' AS JSON) AS j";
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        let (script, diagnostics) = parse(sql, version);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let FromSource::OpenJson(open_json) = first_source(&script) else {
            panic!("OPENJSON has a distinct source node");
        };
        assert_eq!(open_json.name.text, "OPENJSON");
        assert!(open_json.valid);
        assert!(open_json.has_with_clause);
        assert_eq!(open_json.columns.len(), 2);
        assert_eq!(
            open_json.path.as_ref().map(|path| match path {
                tsql_model::Expression::Literal(path) => path.text.as_str(),
                _ => panic!("path literal is retained as a literal"),
            }),
            Some("N'$.it''ems'")
        );
        assert_eq!(
            open_json.columns[1]
                .path
                .as_ref()
                .map(|path| path.text.as_str()),
            Some("N'$.payload''name'")
        );
        assert!(open_json.columns[1].as_json);

        let dialect = Dialect::sql_server(version);
        let generated = HandwrittenGenerator
            .generate(&script, &dialect)
            .expect("valid typed OPENJSON generates");
        assert!(generated.contains(
            "OPENJSON(@doc, N'$.it''ems') WITH (id int '$.id', payload nvarchar(max) N'$.payload''name' AS JSON) AS j"
        ));
        assert!(!generated.contains(" PATH "));
        let (reparsed, reparsed_diagnostics) = parse(&generated, version);
        assert!(reparsed_diagnostics.is_empty(), "{reparsed_diagnostics:?}");
        assert_eq!(
            HandwrittenGenerator.generate(&reparsed, &dialect).unwrap(),
            generated
        );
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
        open_json.columns[0].span.start,
        unaliased.find("id int").unwrap()
    );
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
fn missing_json_expression_and_invalid_as_json_type_are_recovered_and_rejected() {
    for sql in [
        "SELECT * FROM OPENJSON() WHERE id = 1; SELECT 2",
        "SELECT * FROM OPENJSON(@doc, @path, @extra) WHERE id = 1; SELECT 2",
        "SELECT * FROM OPENJSON(@doc) WITH (payload int AS JSON) WHERE id = 1; SELECT 2",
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
        let dialect = Dialect::sql_server(SqlServerVersion::SqlServer2025);
        assert!(HandwrittenGenerator.generate(&script, &dialect).is_err());
    }

    let (mut script, diagnostics) = parse(
        "SELECT * FROM OPENJSON(@doc) WITH (payload int)",
        SqlServerVersion::SqlServer2025,
    );
    assert_eq!(diagnostics, []);
    let Statement::Select(select) = &mut script.batches[0].statements[0] else {
        panic!("expected SELECT");
    };
    let FromSource::OpenJson(open_json) = &mut select.from[0] else {
        panic!("expected OPENJSON");
    };
    open_json.columns[0].as_json = true;
    let error = HandwrittenGenerator
        .generate(
            &script,
            &Dialect::sql_server(SqlServerVersion::SqlServer2025),
        )
        .expect_err("generator rejects a manually invalid OPENJSON AST");
    assert!(matches!(error, EngineError::InvalidInput(_)));
}

#[test]
fn user_defined_qualified_and_quoted_function_sources_remain_tvfs() {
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
fn variable_paths_are_retained_and_unverified_alias_types_are_not_called_invalid() {
    let sql = "SELECT * FROM OPENJSON(@doc, @path) \
        WITH (payload dbo.JsonFragment AS JSON)";
    let (script, diagnostics) = parse(sql, SqlServerVersion::SqlServer2022);
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(
        diagnostics[0].code,
        "PARSER_UNVERIFIED_OPENJSON_AS_JSON_TYPE"
    );
    assert!(diagnostics[0].message.contains("cannot verify"));
    let FromSource::OpenJson(open_json) = first_source(&script) else {
        panic!("expected OPENJSON source");
    };
    assert!(matches!(
        open_json.path,
        Some(tsql_model::Expression::Variable { ref text, .. }) if text == "@path"
    ));
    assert!(open_json.valid);
    let error = HandwrittenGenerator
        .generate(
            &script,
            &Dialect::sql_server(SqlServerVersion::SqlServer2022),
        )
        .expect_err("alias type cannot be verified without metadata");
    assert!(matches!(error, EngineError::Unsupported(_)));
}

#[test]
fn quoted_nvarchar_type_spelling_remains_unverified() {
    let sql = "SELECT * FROM OPENJSON(@doc) \
        WITH (payload [nvarchar](max) AS JSON)";
    let (script, diagnostics) = parse(sql, SqlServerVersion::SqlServer2025);
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(
        diagnostics[0].code,
        "PARSER_UNVERIFIED_OPENJSON_AS_JSON_TYPE"
    );
    assert!(diagnostics[0].message.contains("cannot verify"));
    let error = HandwrittenGenerator
        .generate(
            &script,
            &Dialect::sql_server(SqlServerVersion::SqlServer2025),
        )
        .expect_err("quoted type resolution is not established by the documented grammar");
    assert!(matches!(error, EngineError::Unsupported(_)));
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
    assert!(first_openjson(left).is_some());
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
    assert!(first_openjson(&query.from[0]).is_some());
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

    let sql = "SELECT * FROM OPENJSON(@doc, '$.items') \
        WITH (id int '$.id', payload nvarchar(max) '$.payload' AS JSON)";
    let (script, diagnostics) = parse(sql, SqlServerVersion::SqlServer2025);
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let mut visitor = OpenJsonVisitor::default();
    walk_script(&mut visitor, &script);
    assert_eq!(visitor.sources, 1);
    assert_eq!(visitor.columns, 2);
    assert_eq!(visitor.literals, ["'$.items'", "'$.id'", "'$.payload'"]);

    let fingerprint: tsql_differential::FromSourceFingerprint = first_source(&script).into();
    let tsql_differential::FromSourceFingerprint::OpenJson {
        path,
        columns,
        has_with_clause,
        valid,
        ..
    } = fingerprint
    else {
        panic!("normalized source retains the typed OPENJSON form");
    };
    assert!(has_with_clause);
    assert!(valid);
    assert!(matches!(
        path,
        Some(tsql_differential::ExpressionFingerprint::Literal { text, .. })
            if text == "'$.items'"
    ));
    assert_eq!(
        columns
            .iter()
            .map(|column| column.path.as_ref().map(|path| path.text.as_str()))
            .collect::<Vec<_>>(),
        [Some("'$.id'"), Some("'$.payload'")]
    );
}
