use tsql_api::{walk_script, AstVisitor, Generator, Lexer, Parser};
use tsql_differential::StatementFingerprint;
use tsql_engine::{HandwrittenGenerator, HandwrittenParser};
use tsql_lexer::TsqlLexer;
use tsql_model::{AssignmentOperator, Dialect, Source, SqlServerVersion, Statement};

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
