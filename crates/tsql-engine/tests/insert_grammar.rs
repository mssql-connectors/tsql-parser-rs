use tsql_api::{walk_script, AstVisitor, EngineError, Generator, Lexer, Parser};
use tsql_differential::StatementFingerprint;
use tsql_engine::{HandwrittenGenerator, HandwrittenParser};
use tsql_lexer::TsqlLexer;
use tsql_model::{Dialect, InsertSource, Source, SqlServerVersion, Statement};

fn parse(
    sql: &str,
    version: SqlServerVersion,
) -> (tsql_model::Script, Vec<tsql_model::Diagnostic>) {
    let source = Source::new("insert-integration", "insert.sql", sql);
    let dialect = Dialect::sql_server(version);
    let lexed = TsqlLexer.lex(&source, &dialect).expect("source lexes");
    let parsed = HandwrittenParser
        .parse(&source, &dialect, lexed)
        .expect("supported INSERT framing parses");
    (parsed.script, parsed.diagnostics)
}

fn insert(sql: &str) -> tsql_model::InsertStatement {
    let (script, diagnostics) = parse(sql, SqlServerVersion::SqlServer2025);
    assert_eq!(diagnostics, []);
    let Some(Statement::Insert(insert)) = script
        .batches
        .into_iter()
        .flat_map(|batch| batch.statements)
        .find(|statement| matches!(statement, Statement::Insert(_)))
    else {
        panic!("expected INSERT");
    };
    insert
}

fn without_spans(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(object) => {
            object.remove("span");
            for value in object.values_mut() {
                without_spans(value);
            }
        }
        serde_json::Value::Array(values) => {
            for value in values {
                without_spans(value);
            }
        }
        _ => {}
    }
}

fn assert_round_trip(sql: &str) {
    let dialect = Dialect::sql_server(SqlServerVersion::SqlServer2025);
    let (script, diagnostics) = parse(sql, SqlServerVersion::SqlServer2025);
    assert_eq!(diagnostics, []);
    let original = serde_json::to_value(StatementFingerprint::from(
        script.batches[0].statements.first().expect("statement"),
    ))
    .expect("serialize original AST");
    let generated = HandwrittenGenerator
        .generate(&script, &dialect)
        .expect("INSERT generates");
    let (reparsed, reparsed_diagnostics) = parse(&generated, SqlServerVersion::SqlServer2025);
    assert_eq!(reparsed_diagnostics, []);
    let repeated = StatementFingerprint::from(
        reparsed.batches[0]
            .statements
            .first()
            .expect("reparsed statement"),
    );
    let mut original = original;
    let mut repeated = serde_json::to_value(repeated).expect("serialize reparsed AST");
    without_spans(&mut original);
    without_spans(&mut repeated);
    assert_eq!(original, repeated);
    assert_eq!(
        HandwrittenGenerator
            .generate(&reparsed, &dialect)
            .expect("reparsed INSERT generates"),
        generated
    );
}

#[test]
fn parses_values_default_select_and_execute_sources() {
    let values = insert("INSERT TOP (2) PERCENT INTO dbo.t (a, b) VALUES (1, 'x'), (2, 'y')");
    assert_eq!(values.columns.len(), 2);
    assert!(values.top.as_ref().is_some_and(|top| top.percent));
    assert!(matches!(
        values.source,
        InsertSource::Values { ref rows, .. } if rows.len() == 2
    ));

    assert!(matches!(
        insert("INSERT INTO @rows DEFAULT VALUES").source,
        InsertSource::DefaultValues { .. }
    ));
    assert!(matches!(
        insert("INSERT t (id) SELECT id FROM source WHERE active = 1 OPTION (RECOMPILE)").source,
        InsertSource::Select(_)
    ));
    let InsertSource::Execute(execute) =
        insert("INSERT t EXECUTE dbo.load_rows @id = 7, @out = @output OUTPUT").source
    else {
        panic!("expected EXEC source");
    };
    assert!(matches!(
        &execute.target,
        tsql_model::ExecuteTarget::Procedure(name) if name.parts.len() == 2
    ));
    assert_eq!(execute.arguments.len(), 2);
    assert!(execute.arguments[0].parameter.is_some());
    assert!(execute.arguments[1].output);
}

#[test]
fn parses_output_target_cte_and_outer_option() {
    let statement = insert(
        "WITH source AS (SELECT 1 AS id) \
         INSERT TOP (3) INTO dbo.target(id) \
         OUTPUT inserted.id AS source_id, inserted.id AS id \
         INTO dbo.audit(source_id) \
         SELECT id FROM source OPTION (MAXDOP 1)",
    );
    assert_eq!(
        statement
            .with_clause
            .as_ref()
            .expect("WITH clause")
            .ctes
            .len(),
        1
    );
    let output = statement.output.expect("OUTPUT clause");
    assert_eq!(output.items.len(), 2);
    assert_eq!(
        output
            .into
            .expect("OUTPUT target")
            .columns
            .first()
            .expect("column")
            .text,
        "source_id"
    );
    assert_eq!(statement.option.len(), 1);
    let InsertSource::Select(select) = statement.source else {
        panic!("expected SELECT source");
    };
    assert_eq!(select.option, []);
}

#[test]
fn insert_nodes_keep_exact_source_spans() {
    let sql = "INSERT dbo.t(a) OUTPUT inserted.a INTO @audit(a) VALUES (1)";
    let statement = insert(sql);
    assert_eq!(&sql[statement.span.start..statement.span.end], sql);
    assert_eq!(
        &sql[statement.target.span.start..statement.target.span.end],
        "dbo.t"
    );
    let output = statement.output.expect("OUTPUT");
    assert_eq!(
        &sql[output.span.start..output.span.end],
        "OUTPUT inserted.a INTO @audit(a)"
    );
    assert_eq!(
        &sql[output.items[0].span.start..output.items[0].span.end],
        "inserted.a"
    );
    let InsertSource::Values { rows, .. } = statement.source else {
        panic!("expected VALUES");
    };
    assert_eq!(&sql[rows[0].span.start..rows[0].span.end], "(1)");
}

#[test]
fn all_insert_sources_round_trip_in_both_dialects() {
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        for sql in [
            "INSERT INTO t VALUES (1), (2)",
            "INSERT t(a) DEFAULT VALUES",
            "INSERT t(a) SELECT a FROM src",
            "INSERT t(a) EXEC dbo.load_rows @id = 1, @n = 2",
            "INSERT t OUTPUT inserted.a INTO log(a) VALUES (1) OPTION (RECOMPILE)",
        ] {
            let (_, diagnostics) = parse(sql, version);
            assert_eq!(diagnostics, [], "{version:?}: {sql}");
        }
    }

    for sql in [
        "INSERT INTO dbo.t(a, b) VALUES (1, 'x'), (2, 'y')",
        "INSERT t DEFAULT VALUES",
        "WITH q AS (SELECT 1 AS a) INSERT t(a) SELECT a FROM q OPTION (MAXDOP 2)",
        "INSERT t(a) EXECUTE dbo.load_rows @id = 1, @n = 2 OUTPUT",
        "INSERT t OUTPUT inserted.a AS a INTO @audit(a) VALUES (1) OPTION (RECOMPILE)",
    ] {
        assert_round_trip(sql);
    }
}

#[derive(Default)]
struct InsertVisitor {
    inserts: usize,
    outputs: usize,
    rows: usize,
    executes: usize,
    options: usize,
}

impl AstVisitor for InsertVisitor {
    fn visit_insert_statement(&mut self, _statement: &tsql_model::InsertStatement) {
        self.inserts += 1;
    }

    fn visit_output_clause(&mut self, _clause: &tsql_model::OutputClause) {
        self.outputs += 1;
    }

    fn visit_insert_value_row(&mut self, _row: &tsql_model::InsertValueRow) {
        self.rows += 1;
    }

    fn visit_execute_source(&mut self, _source: &tsql_model::ExecuteSource) {
        self.executes += 1;
    }

    fn visit_query_option(&mut self, _option: &tsql_model::QueryOption) {
        self.options += 1;
    }
}

#[test]
fn visitor_reaches_every_insert_surface_once() {
    let (script, diagnostics) = parse(
        "INSERT t OUTPUT inserted.a VALUES (1), (2) OPTION (MAXDOP 1);\
         INSERT t EXEC p 1;",
        SqlServerVersion::SqlServer2025,
    );
    assert_eq!(diagnostics, []);
    let mut visitor = InsertVisitor::default();
    walk_script(&mut visitor, &script);
    assert_eq!(visitor.inserts, 2);
    assert_eq!(visitor.outputs, 1);
    assert_eq!(visitor.rows, 2);
    assert_eq!(visitor.executes, 1);
    assert_eq!(visitor.options, 1);
}

#[test]
fn malformed_insert_input_diagnoses_and_recovers() {
    for sql in [
        "INSERT",
        "INSERT t(a VALUES (1)",
        "INSERT t VALUES (1,,2); INSERT t VALUES (3)",
        "INSERT t OUTPUT VALUES (1)",
        "INSERT TOP (1) WITH TIES INTO t VALUES (1)",
    ] {
        let (script, diagnostics) = parse(sql, SqlServerVersion::SqlServer2025);
        assert!(!diagnostics.is_empty(), "{sql}");
        assert_ne!(script.batches, []);
    }
}

#[test]
fn unrelated_and_dynamic_statements_remain_explicitly_unsupported() {
    let source = Source::new(
        "insert-unsupported",
        "insert.sql",
        "CREATE ASSEMBLY app FROM 'app.dll';",
    );
    let dialect = Dialect::sql_server(SqlServerVersion::SqlServer2025);
    let lexed = TsqlLexer.lex(&source, &dialect).expect("source lexes");
    assert_eq!(
        HandwrittenParser.parse(&source, &dialect, lexed),
        Err(EngineError::Unsupported("DDL object syntax"))
    );
}
