use tsql_api::{walk_script, AstVisitor, Generator, Lexer, Parser};
use tsql_differential::StatementFingerprint;
use tsql_engine::{HandwrittenGenerator, HandwrittenParser};
use tsql_lexer::TsqlLexer;
use tsql_model::{
    AssignmentOperator, Dialect, MergeAction, MergeMatchType, Source, SqlServerVersion, Statement,
};

fn parse(
    sql: &str,
    version: SqlServerVersion,
) -> (tsql_model::Script, Vec<tsql_model::Diagnostic>) {
    let source = Source::new("dml-integration", "dml.sql", sql);
    let dialect = Dialect::sql_server(version);
    let lexed = TsqlLexer.lex(&source, &dialect).expect("source lexes");
    let parsed = HandwrittenParser
        .parse(&source, &dialect, lexed)
        .expect("supported DML framing parses");
    (parsed.script, parsed.diagnostics)
}

fn assert_round_trip(sql: &str) {
    let dialect = Dialect::sql_server(SqlServerVersion::SqlServer2025);
    let (script, diagnostics) = parse(sql, SqlServerVersion::SqlServer2025);
    assert_eq!(diagnostics, [], "{sql}");
    let original = without_spans(StatementFingerprint::from(
        script.batches[0].statements.first().expect("statement"),
    ));
    let generated = HandwrittenGenerator
        .generate(&script, &dialect)
        .expect("DML generates");
    let (reparsed, reparsed_diagnostics) = parse(&generated, SqlServerVersion::SqlServer2025);
    assert_eq!(reparsed_diagnostics, [], "{generated}");
    let repeated = without_spans(StatementFingerprint::from(
        reparsed.batches[0].statements.first().expect("statement"),
    ));
    assert_eq!(original, repeated, "{generated}");
    assert_eq!(
        HandwrittenGenerator
            .generate(&reparsed, &dialect)
            .expect("reparsed DML generates"),
        generated
    );
}

fn without_spans(fingerprint: StatementFingerprint) -> serde_json::Value {
    let mut value = serde_json::to_value(fingerprint).expect("fingerprint serializes");
    remove_spans(&mut value);
    value
}

fn remove_spans(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(object) => {
            object.remove("span");
            for child in object.values_mut() {
                remove_spans(child);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                remove_spans(item);
            }
        }
        _ => {}
    }
}

#[test]
fn parses_update_assignments_sources_output_and_hints() {
    let sql = "WITH q AS (SELECT id FROM dbo.source) \
               UPDATE TOP (2) PERCENT dbo.target WITH (ROWLOCK) \
               SET value += 1, flag = DEFAULT, note = (SELECT MAX(note) FROM q) \
               OUTPUT deleted.value, inserted.value AS current_value INTO @audit(old_value) \
               FROM dbo.target AS t JOIN q ON t.id = q.id \
               WHERE t.active = 1 OPTION (RECOMPILE)";
    let (script, diagnostics) = parse(sql, SqlServerVersion::SqlServer2025);
    assert_eq!(diagnostics, []);
    let Statement::Update(statement) = &script.batches[0].statements[0] else {
        panic!("expected UPDATE");
    };
    assert!(statement.with_clause.is_some());
    assert_eq!(statement.assignments.len(), 3);
    assert_eq!(statement.assignments[0].operator, AssignmentOperator::Add);
    assert!(matches!(
        statement.assignments[1].value,
        tsql_model::Expression::Literal(tsql_model::Literal {
            kind: tsql_model::LiteralKind::Default,
            ..
        })
    ));
    assert_eq!(statement.target.hints.len(), 1);
    assert_eq!(statement.from.len(), 1);
    assert_eq!(
        statement
            .output
            .as_ref()
            .expect("OUTPUT")
            .into
            .as_ref()
            .expect("OUTPUT INTO")
            .columns
            .len(),
        1
    );
    assert_eq!(statement.option.len(), 1);
    assert_eq!(&sql[statement.span.start..statement.span.end], sql);
}

#[test]
fn parses_delete_alias_joins_subquery_output_and_option() {
    let sql = "DELETE TOP (5) target_alias OUTPUT deleted.id \
               FROM dbo.target AS target_alias \
               JOIN (SELECT id FROM dbo.source WHERE enabled = 1) AS allowed ON target_alias.id = allowed.id \
               WHERE target_alias.retired = 1 OPTION (MAXDOP 1);";
    let (script, diagnostics) = parse(sql, SqlServerVersion::SqlServer2025);
    assert_eq!(diagnostics, []);
    let Statement::Delete(statement) = &script.batches[0].statements[0] else {
        panic!("expected DELETE");
    };
    assert_eq!(statement.target.name.parts[0].text, "target_alias");
    assert_eq!(statement.from.len(), 1);
    assert_eq!(statement.output.as_ref().expect("OUTPUT").items.len(), 1);
    assert!(statement.where_clause.is_some());
    assert_eq!(statement.option.len(), 1);
    assert_eq!(
        &sql[statement.span.start..statement.span.end],
        sql.trim_end_matches(';')
    );
}

#[test]
fn update_and_delete_round_trip_in_both_profiles() {
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        for sql in [
            "UPDATE TOP (10) t SET a = 1, b += 2 WHERE id = 4",
            "UPDATE @rows SET flag = 1 OUTPUT inserted.id",
            "UPDATE a SET a.value = b.value FROM dbo.a a JOIN dbo.b b ON a.id = b.id",
            "DELETE FROM dbo.t WHERE id = 2",
            "DELETE t OUTPUT deleted.id FROM dbo.t AS t WHERE enabled = 0",
            "WITH q AS (SELECT 1 id) DELETE q WHERE id IN (SELECT id FROM dbo.t)",
        ] {
            let (_, diagnostics) = parse(sql, version);
            assert_eq!(diagnostics, [], "{version:?}: {sql}");
        }
    }

    for sql in [
        "UPDATE dbo.t SET a = 1, b = DEFAULT",
        "UPDATE TOP (3) PERCENT t SET a *= 2 OUTPUT deleted.a, inserted.a OPTION (RECOMPILE)",
        "UPDATE a SET a.value = b.value FROM dbo.a AS a JOIN dbo.b AS b ON a.id = b.id WHERE b.ready = 1",
        "DELETE FROM dbo.t WITH (READPAST) OUTPUT deleted.id INTO audit(id) WHERE stale = 1",
        "WITH q AS (SELECT id FROM dbo.t) DELETE d FROM dbo.t AS d JOIN q ON d.id = q.id;",
    ] {
        assert_round_trip(sql);
    }
}

#[derive(Default)]
struct DmlVisitor {
    updates: usize,
    deletes: usize,
    targets: usize,
    assignments: usize,
    outputs: usize,
    from_sources: usize,
}

impl AstVisitor for DmlVisitor {
    fn visit_update_statement(&mut self, _statement: &tsql_model::UpdateStatement) {
        self.updates += 1;
    }

    fn visit_delete_statement(&mut self, _statement: &tsql_model::DeleteStatement) {
        self.deletes += 1;
    }

    fn visit_dml_target(&mut self, _target: &tsql_model::DmlTarget) {
        self.targets += 1;
    }

    fn visit_assignment(&mut self, _assignment: &tsql_model::Assignment) {
        self.assignments += 1;
    }

    fn visit_output_clause(&mut self, _clause: &tsql_model::OutputClause) {
        self.outputs += 1;
    }

    fn visit_from_source(&mut self, _source: &tsql_model::FromSource) {
        self.from_sources += 1;
    }
}

#[test]
fn visitor_reaches_dml_surfaces_once() {
    let (script, diagnostics) = parse(
        "UPDATE t SET a = 1, b += 2 OUTPUT inserted.a FROM t; \
         DELETE d FROM t AS d JOIN s ON d.id = s.id;",
        SqlServerVersion::SqlServer2025,
    );
    assert_eq!(diagnostics, []);
    let mut visitor = DmlVisitor::default();
    walk_script(&mut visitor, &script);
    assert_eq!(visitor.updates, 1);
    assert_eq!(visitor.deletes, 1);
    assert_eq!(visitor.targets, 2);
    assert_eq!(visitor.assignments, 2);
    assert_eq!(visitor.outputs, 1);
    assert!(visitor.from_sources >= 3);
}

#[test]
fn malformed_and_unsupported_dml_forms_diagnose_and_recover() {
    for sql in [
        "UPDATE",
        "UPDATE t SET",
        "UPDATE t SET a",
        "UPDATE TOP (1) WITH TIES t SET a = 1",
        "DELETE",
        "DELETE TOP (1) WITH TIES t",
        "UPDATE t SET a = 1 WHERE CURRENT OF cursor_1",
        "DELETE FROM t WHERE CURRENT OF cursor_1",
    ] {
        let (script, diagnostics) = parse(sql, SqlServerVersion::SqlServer2025);
        assert!(!diagnostics.is_empty(), "{sql}");
        assert!(!script.batches.is_empty(), "{sql}");
    }
}

#[test]
fn parses_all_merge_match_types_actions_output_and_options() {
    let sql = "WITH source AS (SELECT id, value FROM dbo.staging) \
               MERGE TOP (25) PERCENT INTO dbo.target AS t WITH (HOLDLOCK) \
               USING (VALUES (1, 'one'), (2, 'two')) AS s(id, value) \
               ON t.id = s.id \
               WHEN MATCHED AND s.value <> t.value THEN \
                   UPDATE SET t.value = s.value, t.revision += 1 \
               WHEN NOT MATCHED BY TARGET THEN \
                   INSERT(id, value) VALUES(s.id, s.value) \
               WHEN NOT MATCHED BY SOURCE AND t.retired = 1 THEN DELETE \
               OUTPUT $action, deleted.id, inserted.id INTO audit(action, old_id, new_id) \
               OPTION (MAXDOP 1);";
    let (script, diagnostics) = parse(sql, SqlServerVersion::SqlServer2025);
    assert_eq!(diagnostics, []);
    let Statement::Merge(statement) = &script.batches[0].statements[0] else {
        panic!("expected MERGE");
    };
    assert_eq!(statement.when_clauses.len(), 3);
    assert_eq!(
        statement.when_clauses[0].match_type,
        MergeMatchType::Matched
    );
    assert!(matches!(
        statement.when_clauses[0].action,
        MergeAction::Update { ref assignments, .. } if assignments.len() == 2
    ));
    assert_eq!(
        statement.when_clauses[1].match_type,
        MergeMatchType::NotMatchedByTarget
    );
    assert!(matches!(
        statement.when_clauses[1].action,
        MergeAction::Insert { ref columns, ref values, .. } if columns.len() == 2 && values.len() == 2
    ));
    assert_eq!(
        statement.when_clauses[2].match_type,
        MergeMatchType::NotMatchedBySource
    );
    assert!(matches!(
        statement.when_clauses[2].action,
        MergeAction::Delete { .. }
    ));
    assert_eq!(statement.output.as_ref().expect("OUTPUT").items.len(), 3);
    assert_eq!(statement.option.len(), 1);
    assert_eq!(
        &sql[statement.span.start..statement.span.end],
        sql.trim_end_matches(';')
    );
}

#[test]
fn merge_supports_named_query_and_join_sources_in_both_profiles() {
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        for sql in [
            "MERGE t USING s ON t.id = s.id WHEN MATCHED THEN UPDATE SET t.a = s.a;",
            "MERGE INTO t USING (SELECT id, a FROM s WHERE ready = 1) AS q ON t.id = q.id WHEN NOT MATCHED THEN INSERT(id, a) VALUES(q.id, q.a);",
            "MERGE t USING dbo.s AS s JOIN dbo.lookup AS l ON s.kind = l.kind ON t.id = s.id WHEN MATCHED THEN DELETE;",
            "MERGE t USING (VALUES (1, 2), (3, 4)) AS s(a, b) ON t.id = s.a WHEN NOT MATCHED BY TARGET THEN INSERT(a, b) VALUES(s.a, DEFAULT);",
        ] {
            let (_, diagnostics) = parse(sql, version);
            assert_eq!(diagnostics, [], "{version:?}: {sql}");
        }
    }

    for sql in [
        "MERGE INTO dbo.t AS t USING dbo.s AS s ON t.id = s.id WHEN MATCHED THEN UPDATE SET t.a = s.a;",
        "WITH q AS (SELECT id, a FROM dbo.s) MERGE t USING q ON t.id = q.id WHEN NOT MATCHED THEN INSERT(id, a) VALUES(q.id, q.a);",
        "MERGE t USING (VALUES (1, 'x')) AS s(id, name) ON t.id = s.id WHEN MATCHED THEN DELETE WHEN NOT MATCHED BY TARGET THEN INSERT(id, name) VALUES(s.id, s.name) OUTPUT $action, inserted.id;",
        "MERGE t USING (SELECT id FROM dbo.s) AS s ON t.id = s.id WHEN NOT MATCHED BY SOURCE THEN UPDATE SET t.active = 0 OPTION (RECOMPILE);",
    ] {
        assert_round_trip(sql);
    }
}

#[derive(Default)]
struct MergeVisitor {
    merges: usize,
    whens: usize,
    actions: usize,
    assignments: usize,
    rows: usize,
}

impl AstVisitor for MergeVisitor {
    fn visit_merge_statement(&mut self, _statement: &tsql_model::MergeStatement) {
        self.merges += 1;
    }

    fn visit_merge_when_clause(&mut self, _clause: &tsql_model::MergeWhenClause) {
        self.whens += 1;
    }

    fn visit_merge_action(&mut self, _action: &MergeAction) {
        self.actions += 1;
    }

    fn visit_assignment(&mut self, _assignment: &tsql_model::Assignment) {
        self.assignments += 1;
    }

    fn visit_insert_value_row(&mut self, _row: &tsql_model::InsertValueRow) {
        self.rows += 1;
    }
}

#[test]
fn visitor_reaches_merge_clauses_actions_and_values_once() {
    let (script, diagnostics) = parse(
        "MERGE t USING (VALUES (1), (2)) AS s(id) ON t.id = s.id \
         WHEN MATCHED THEN UPDATE SET t.a = 1 \
         WHEN NOT MATCHED THEN INSERT(id) VALUES(s.id);",
        SqlServerVersion::SqlServer2025,
    );
    assert_eq!(diagnostics, []);
    let mut visitor = MergeVisitor::default();
    walk_script(&mut visitor, &script);
    assert_eq!(visitor.merges, 1);
    assert_eq!(visitor.whens, 2);
    assert_eq!(visitor.actions, 2);
    assert_eq!(visitor.assignments, 1);
    assert_eq!(visitor.rows, 2);
}

#[test]
fn malformed_merge_input_has_deterministic_diagnostics() {
    for sql in [
        "MERGE",
        "MERGE t USING s ON 1 = 1;",
        "MERGE t USING s ON 1 = 1 WHEN MATCHED THEN SELECT;",
        "MERGE t USING s ON 1 = 1 WHEN MATCHED THEN INSERT(a) VALUES(1);",
        "MERGE t USING s ON 1 = 1 WHEN NOT MATCHED THEN DELETE;",
        "MERGE TOP (1) WITH TIES t USING s ON 1 = 1 WHEN MATCHED THEN DELETE;",
        "MERGE t USING s ON 1 = 1 WHEN MATCHED THEN DELETE",
    ] {
        let (script, diagnostics) = parse(sql, SqlServerVersion::SqlServer2025);
        assert!(!diagnostics.is_empty(), "{sql}");
        assert!(!script.batches.is_empty(), "{sql}");
    }

    let (_, diagnostics) = parse(
        "MERGE t USING s ON 1 = 1 WHEN NOT MATCHED BY TARGET THEN DELETE;",
        SqlServerVersion::SqlServer2025,
    );
    assert!(diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code == "PARSER_INVALID_MERGE_ACTION"));
    let (_, diagnostics) = parse(
        "MERGE t USING s ON 1 = 1 WHEN MATCHED THEN DELETE",
        SqlServerVersion::SqlServer2025,
    );
    assert!(diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code == "PARSER_MERGE_SEMICOLON_REQUIRED"));
}

#[test]
fn generator_rejects_invalid_merge_shapes_explicitly() {
    let dialect = Dialect::sql_server(SqlServerVersion::SqlServer2025);
    let (mut empty, diagnostics) = parse(
        "MERGE t USING s ON t.id = s.id WHEN MATCHED THEN DELETE;",
        SqlServerVersion::SqlServer2025,
    );
    assert_eq!(diagnostics, []);
    let Statement::Merge(statement) = &mut empty.batches[0].statements[0] else {
        panic!("expected MERGE");
    };
    statement.when_clauses.clear();
    assert!(HandwrittenGenerator.generate(&empty, &dialect).is_err());

    let (mut invalid_action, diagnostics) = parse(
        "MERGE t USING s ON t.id = s.id WHEN NOT MATCHED THEN INSERT(id) VALUES(s.id);",
        SqlServerVersion::SqlServer2025,
    );
    assert_eq!(diagnostics, []);
    let Statement::Merge(statement) = &mut invalid_action.batches[0].statements[0] else {
        panic!("expected MERGE");
    };
    statement.when_clauses[0].match_type = MergeMatchType::Matched;
    assert!(HandwrittenGenerator
        .generate(&invalid_action, &dialect)
        .is_err());
}

#[test]
fn merge_when_combinations_have_independent_diagnostics_and_spans() {
    let prefix = "MERGE t USING s ON t.id = s.id ";
    let cases = [
        ("WHEN MATCHED THEN DELETE WHEN MATCHED THEN UPDATE SET a = 1", "PARSER_MERGE_FIRST_CONDITION_REQUIRED", "WHEN MATCHED THEN DELETE"),
        ("WHEN NOT MATCHED BY SOURCE THEN DELETE WHEN NOT MATCHED BY SOURCE THEN UPDATE SET a = 1", "PARSER_MERGE_FIRST_CONDITION_REQUIRED", "WHEN NOT MATCHED BY SOURCE THEN DELETE"),
        ("WHEN MATCHED AND t.a = 1 THEN DELETE WHEN MATCHED THEN DELETE", "PARSER_MERGE_DUPLICATE_ACTION", "DELETE"),
        ("WHEN MATCHED AND t.a = 1 THEN UPDATE SET a = 1 WHEN MATCHED THEN UPDATE SET a = 2", "PARSER_MERGE_DUPLICATE_ACTION", "UPDATE SET a = 2"),
        ("WHEN NOT MATCHED BY SOURCE AND t.a = 1 THEN DELETE WHEN NOT MATCHED BY SOURCE THEN DELETE", "PARSER_MERGE_DUPLICATE_ACTION", "DELETE"),
        ("WHEN NOT MATCHED BY SOURCE AND t.a = 1 THEN UPDATE SET a = 1 WHEN NOT MATCHED BY SOURCE THEN UPDATE SET a = 2", "PARSER_MERGE_DUPLICATE_ACTION", "UPDATE SET a = 2"),
        ("WHEN MATCHED AND t.a = 1 THEN DELETE WHEN MATCHED THEN UPDATE SET a = 1 WHEN MATCHED THEN DELETE", "PARSER_MERGE_TOO_MANY_WHEN", "WHEN MATCHED THEN DELETE"),
        ("WHEN NOT MATCHED BY SOURCE AND t.a = 1 THEN DELETE WHEN NOT MATCHED BY SOURCE THEN UPDATE SET a = 1 WHEN NOT MATCHED BY SOURCE THEN DELETE", "PARSER_MERGE_TOO_MANY_WHEN", "WHEN NOT MATCHED BY SOURCE THEN DELETE"),
        ("WHEN NOT MATCHED THEN INSERT(a) VALUES(1) WHEN NOT MATCHED BY TARGET THEN INSERT(a) VALUES(2)", "PARSER_MERGE_TOO_MANY_WHEN", "WHEN NOT MATCHED BY TARGET THEN INSERT(a) VALUES(2)"),
        ("WHEN NOT MATCHED BY TARGET THEN INSERT(a) VALUES(1) WHEN NOT MATCHED THEN INSERT(a) VALUES(2)", "PARSER_MERGE_TOO_MANY_WHEN", "WHEN NOT MATCHED THEN INSERT(a) VALUES(2)"),
    ];
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        for (clauses, code, offending) in cases {
            let sql = format!("{prefix}{clauses};");
            let (script, diagnostics) = parse(&sql, version);
            let Statement::Merge(statement) = &script.batches[0].statements[0] else {
                panic!("{sql}")
            };
            assert!(statement.when_clauses.len() >= 2, "{sql}");
            assert_eq!(diagnostics.len(), 1, "{version:?} {sql}: {diagnostics:?}");
            assert_eq!(diagnostics[0].code, code, "{sql}");
            let start = sql.rfind(offending).expect("offending source");
            let span = diagnostics[0].span.expect("diagnostic span");
            assert_eq!(
                (span.start, span.end),
                (start, start + offending.len()),
                "{sql}"
            );
        }
    }
}

#[test]
fn invalid_merge_combinations_preserve_tails_and_boundaries() {
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        let sql = "MERGE t USING s ON t.id = s.id WHEN MATCHED THEN DELETE WHEN MATCHED THEN UPDATE SET a = 1 OUTPUT $action OPTION (RECOMPILE); SELECT 1;\nGO\nSELECT 2;";
        let (script, diagnostics) = parse(sql, version);
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        assert_eq!(diagnostics[0].code, "PARSER_MERGE_FIRST_CONDITION_REQUIRED");
        let Statement::Merge(merge) = &script.batches[0].statements[0] else {
            panic!("MERGE");
        };
        assert_eq!(merge.when_clauses.len(), 2);
        assert_eq!(merge.when_clauses[0].match_type, MergeMatchType::Matched);
        assert!(matches!(
            merge.when_clauses[0].action,
            MergeAction::Delete { .. }
        ));
        assert!(matches!(
            merge.when_clauses[1].action,
            MergeAction::Update { .. }
        ));
        assert!(merge.output.is_some());
        assert_eq!(merge.option.len(), 1);
        assert!(script.batches[0]
            .statements
            .iter()
            .any(|s| matches!(s, Statement::Select(_))));
        assert!(script.batches[0].separator.is_some());
        assert!(matches!(
            script.batches[1].statements[0],
            Statement::Select(_)
        ));

        let sql = "IF 1 = 1 BEGIN MERGE t USING s ON t.id = s.id WHEN NOT MATCHED THEN INSERT(a) VALUES(1) WHEN NOT MATCHED BY TARGET THEN INSERT(a) VALUES(2); SELECT 1; END ELSE SELECT 2;";
        let (script, diagnostics) = parse(sql, version);
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        assert_eq!(diagnostics[0].code, "PARSER_MERGE_TOO_MANY_WHEN");
        let Statement::If(branch) = &script.batches[0].statements[0] else {
            panic!("IF")
        };
        let Statement::Block(block) = &*branch.then_branch else {
            panic!("block")
        };
        assert!(matches!(block.statements[0], Statement::Merge(_)));
        assert!(block
            .statements
            .iter()
            .any(|s| matches!(s, Statement::Select(_))));
        assert!(matches!(
            branch.else_branch.as_deref(),
            Some(Statement::Select(_))
        ));

        let sql = "MERGE t USING s ON t.id = s.id WHEN MATCHED THEN DELETE WHEN MATCHED THEN UPDATE SET a = 1 SELECT 1;\nGO\nSELECT 2;";
        let (script, diagnostics) = parse(sql, version);
        assert_eq!(
            diagnostics
                .iter()
                .map(|d| d.code.as_str())
                .collect::<Vec<_>>(),
            [
                "PARSER_MERGE_FIRST_CONDITION_REQUIRED",
                "PARSER_MERGE_SEMICOLON_REQUIRED"
            ]
        );
        let semicolon_span = diagnostics[1].span.expect("semicolon diagnostic span");
        assert_eq!(&sql[semicolon_span.start..semicolon_span.end], "SELECT");
        assert!(script.batches[0]
            .statements
            .iter()
            .any(|s| matches!(s, Statement::Select(_))));
        assert!(script.batches[0].separator.is_some());
        assert!(matches!(
            script.batches[1].statements[0],
            Statement::Select(_)
        ));

        for suffix in [
            "WHEN",
            "WHEN NOT MATCHED BY",
            "WHEN MATCHED AND",
            "WHEN MATCHED THEN",
        ] {
            let sql = format!("MERGE t USING s ON t.id = s.id WHEN MATCHED THEN DELETE {suffix}; SELECT 1;\nGO\nSELECT 2;");
            let (script, diagnostics) = parse(&sql, version);
            assert!(!diagnostics.is_empty(), "{sql}");
            assert!(
                script.batches[0]
                    .statements
                    .iter()
                    .any(|s| matches!(s, Statement::Select(_))),
                "{sql}: {script:?}"
            );
            assert!(script.batches[0].separator.is_some(), "{sql}");
            assert!(matches!(
                script.batches[1].statements[0],
                Statement::Select(_)
            ));
        }
    }
}

#[test]
fn merge_when_valid_pairs_and_interleaving_in_both_profiles() {
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        for (category, kind) in [
            ("MATCHED", MergeMatchType::Matched),
            ("NOT MATCHED BY SOURCE", MergeMatchType::NotMatchedBySource),
        ] {
            for (first, second) in [
                ("DELETE", "UPDATE SET a = 2"),
                ("UPDATE SET a = 1", "DELETE"),
            ] {
                for second_condition in ["", " AND t.a = 3"] {
                    let sql = format!("MERGE t USING s ON t.id = s.id WHEN {category} AND t.a = 1 THEN {first} WHEN NOT MATCHED THEN INSERT(a) VALUES(1) WHEN {category}{second_condition} THEN {second};");
                    let (script, diagnostics) = parse(&sql, version);
                    assert_eq!(diagnostics, [], "{sql}");
                    let Statement::Merge(statement) = &script.batches[0].statements[0] else {
                        panic!("{sql}")
                    };
                    assert_eq!(statement.when_clauses.len(), 3);
                    assert_eq!(statement.when_clauses[0].match_type, kind);
                    assert_eq!(
                        statement.when_clauses[1].match_type,
                        MergeMatchType::NotMatchedByTarget
                    );
                    assert_eq!(statement.when_clauses[2].match_type, kind);
                    assert!(statement.when_clauses[0].condition.is_some());
                    assert_eq!(
                        statement.when_clauses[2].condition.is_some(),
                        !second_condition.is_empty()
                    );
                    assert_eq!(
                        &sql[statement.when_clauses[0].action.span().start
                            ..statement.when_clauses[0].action.span().end],
                        first
                    );
                    assert_eq!(
                        &sql[statement.when_clauses[2].action.span().start
                            ..statement.when_clauses[2].action.span().end],
                        second
                    );
                    HandwrittenGenerator
                        .generate(&script, &Dialect::sql_server(version))
                        .expect("valid combination generates");
                }
            }
        }
        for clause in [
            "WHEN MATCHED THEN DELETE",
            "WHEN NOT MATCHED BY SOURCE THEN UPDATE SET a = 1",
            "WHEN NOT MATCHED BY TARGET THEN INSERT(a) VALUES(1)",
        ] {
            let sql = format!("MERGE t USING s ON t.id = s.id {clause};");
            let (script, diagnostics) = parse(&sql, version);
            assert_eq!(diagnostics, [], "{sql}");
            let Statement::Merge(statement) = &script.batches[0].statements[0] else {
                panic!("{sql}")
            };
            assert_eq!(statement.when_clauses.len(), 1);
        }
    }
}

#[test]
fn generator_rejects_manually_constructed_invalid_merge_combinations() {
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        let dialect = Dialect::sql_server(version);
        let (script, diagnostics) = parse("MERGE t USING s ON t.id = s.id WHEN MATCHED AND t.a = 1 THEN DELETE WHEN MATCHED THEN UPDATE SET a = 1 WHEN NOT MATCHED THEN INSERT(a) VALUES(1) WHEN NOT MATCHED BY SOURCE AND t.a = 1 THEN DELETE WHEN NOT MATCHED BY SOURCE THEN UPDATE SET a = 1;", version);
        assert_eq!(diagnostics, []);
        for mutation in 0..5 {
            let mut invalid = script.clone();
            let Statement::Merge(statement) = &mut invalid.batches[0].statements[0] else {
                panic!("MERGE")
            };
            match mutation {
                0 => statement.when_clauses[0].condition = None,
                1 => statement.when_clauses[1].action = statement.when_clauses[0].action.clone(),
                2 => statement
                    .when_clauses
                    .push(statement.when_clauses[0].clone()),
                3 => statement
                    .when_clauses
                    .push(statement.when_clauses[2].clone()),
                4 => statement.when_clauses[3].condition = None,
                _ => unreachable!(),
            }
            assert!(
                HandwrittenGenerator.generate(&invalid, &dialect).is_err(),
                "mutation {mutation}, {version:?}"
            );
        }
    }
}
