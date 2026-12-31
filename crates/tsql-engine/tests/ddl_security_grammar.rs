use tsql_api::{walk_script, AstVisitor, EngineError, Generator, Lexer, Parser};
use tsql_differential::StatementFingerprint;
use tsql_engine::{HandwrittenGenerator, HandwrittenParser};
use tsql_lexer::TsqlLexer;
use tsql_model::{
    DdlAction, DdlObject, Dialect, Expression, IndexOperation, LiteralKind, PermissionAction,
    ProgramKind, Source, Span, SqlServerVersion, Statement, TableConstraintKind, TableElement,
};

fn parse(
    sql: &str,
    version: SqlServerVersion,
) -> Result<(tsql_model::Script, Vec<tsql_model::Diagnostic>), EngineError> {
    let source = Source::new("ddl-security-integration", "ddl.sql", sql);
    let dialect = Dialect::sql_server(version);
    let lexed = TsqlLexer.lex(&source, &dialect).expect("source lexes");
    HandwrittenParser
        .parse(&source, &dialect, lexed)
        .map(|output| (output.script, output.diagnostics))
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
            object.remove("object_span");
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

fn assert_round_trip(sql: &str, version: SqlServerVersion) {
    let dialect = Dialect::sql_server(version);
    let (script, diagnostics) = parse(sql, version).expect("DDL parses");
    assert_eq!(diagnostics, [], "{sql}");
    let original = without_spans(StatementFingerprint::from(
        script.batches[0].statements.first().expect("statement"),
    ));
    let generated = HandwrittenGenerator
        .generate(&script, &dialect)
        .expect("DDL generates");
    let (reparsed, reparsed_diagnostics) =
        parse(&generated, version).expect("generated DDL parses");
    assert_eq!(reparsed_diagnostics, [], "{generated}");
    let repeated = without_spans(StatementFingerprint::from(
        reparsed.batches[0].statements.first().expect("statement"),
    ));
    assert_eq!(original, repeated, "{generated}");
    assert_eq!(
        HandwrittenGenerator
            .generate(&reparsed, &dialect)
            .expect("reparsed DDL generates"),
        generated
    );
}

#[test]
fn alter_index_set_and_required_operation() {
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        let sql = "ALTER INDEX ix ON dbo.t SET (ALLOW_ROW_LOCKS = ON);";
        let (script, diagnostics) = parse(sql, version).expect("SET parses");
        assert_eq!(diagnostics, [], "{sql}");
        let Statement::Ddl(ddl) = &script.batches[0].statements[0] else {
            panic!("expected DDL");
        };
        assert_eq!(ddl.action, DdlAction::Alter);
        let DdlObject::Index(index) = &ddl.object else {
            panic!("expected index");
        };
        assert_eq!(index.operation, Some(IndexOperation::Set));
        assert_eq!(index.options.len(), 1);
        assert_eq!(
            HandwrittenGenerator
                .generate(&script, &Dialect::sql_server(version))
                .unwrap(),
            sql
        );
        let (_, diagnostics) = parse("ALTER INDEX ix ON dbo.t;", version).unwrap();
        assert!(!diagnostics.is_empty(), "operation is required");
    }
}

#[test]
fn alter_index_set_options_have_typed_values_and_source_spans() {
    let sql = "ALTER INDEX [ALL] ON [dbo].[t] SET (allow_row_locks = on, ALLOW_PAGE_LOCKS = OFF, OPTIMIZE_FOR_SEQUENTIAL_KEY = ON, IGNORE_DUP_KEY = OFF, STATISTICS_NORECOMPUTE = ON, COMPRESSION_DELAY = 0, COMPRESSION_DELAY = 17 minutes);";
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        let (script, diagnostics) = parse(sql, version).unwrap();
        assert_eq!(diagnostics, []);
        let Statement::Ddl(ddl) = &script.batches[0].statements[0] else {
            panic!("DDL")
        };
        assert_eq!(ddl.action, DdlAction::Alter);
        assert_eq!(ddl.span, Span::new(0, sql.len()).unwrap());
        let DdlObject::Index(index) = &ddl.object else {
            panic!("index")
        };
        assert_eq!(index.name.text, "[ALL]");
        assert_eq!(index.name.span, Span::new(12, 17).unwrap());
        assert_eq!(index.operation, Some(IndexOperation::Set));
        assert_eq!(index.options.len(), 7);
        for (option, (text, value)) in index.options.iter().zip([
            ("allow_row_locks = on", "on"),
            ("ALLOW_PAGE_LOCKS = OFF", "OFF"),
            ("OPTIMIZE_FOR_SEQUENTIAL_KEY = ON", "ON"),
            ("IGNORE_DUP_KEY = OFF", "OFF"),
            ("STATISTICS_NORECOMPUTE = ON", "ON"),
            ("COMPRESSION_DELAY = 0", "0"),
            ("COMPRESSION_DELAY = 17 minutes", "17"),
        ]) {
            let start = sql.find(text).unwrap();
            assert_eq!(option.span, Span::new(start, start + text.len()).unwrap());
            assert_eq!(option.words[0].span.start, start);
            let value_start = start + text.find(value).unwrap();
            let expr = option.value.as_ref().unwrap();
            assert_eq!(
                expr.span(),
                Span::new(value_start, value_start + value.len()).unwrap()
            );
            match expr {
                Expression::Name(name) => assert_eq!(name.parts[0].text, value),
                Expression::Literal(literal) => {
                    assert_eq!(literal.kind, LiteralKind::Number);
                    assert_eq!(literal.text, value);
                }
                _ => panic!("unexpected value"),
            }
        }
        assert_eq!(index.options[6].words[1].text, "minutes");
        assert_eq!(
            HandwrittenGenerator
                .generate(&script, &Dialect::sql_server(version))
                .unwrap(),
            sql
        );
    }
}

#[test]
fn alter_index_set_accepts_singular_minute_unit() {
    let sql = "ALTER INDEX ix ON dbo.t SET (COMPRESSION_DELAY = 1 minute);";
    let version = SqlServerVersion::SqlServer2022;
    let (script, diagnostics) = parse(sql, version).unwrap();
    assert_eq!(diagnostics, []);
    assert_eq!(
        HandwrittenGenerator
            .generate(&script, &Dialect::sql_server(version))
            .unwrap(),
        sql
    );
}

#[test]
fn alter_index_set_rejects_malformed_and_preserves_boundaries() {
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        for prefix in [
            "ALTER INDEX ix ON dbo.t",
            "ALTER INDEX ix ON dbo.t WITH (ALLOW_ROW_LOCKS = ON) SET (ALLOW_ROW_LOCKS = ON)",
            "ALTER INDEX ix ON dbo.t SET ()",
            "ALTER INDEX ix ON dbo.t SET (ALLOW_ROW_LOCKS = MAYBE)",
            "ALTER INDEX ix ON dbo.t SET (NOT_AN_OPTION = ON)",
            "ALTER INDEX ix ON dbo.t SET (ALLOW_ROW_LOCKS ON)",
            "ALTER INDEX ix ON dbo.t SET (ALLOW_ROW_LOCKS = ON,)",
            "ALTER INDEX ix ON dbo.t SET (ALLOW_ROW_LOCKS = ON,, ALLOW_PAGE_LOCKS = OFF)",
            "ALTER INDEX ix ON dbo.t SET (COMPRESSION_DELAY = -1)",
            "ALTER INDEX ix ON dbo.t SET (COMPRESSION_DELAY = 1.5)",
            "ALTER INDEX ix ON dbo.t SET (COMPRESSION_DELAY = 15 HOURS)",
            "ALTER INDEX ix ON dbo.t REBUILD SET (ALLOW_ROW_LOCKS = ON)",
            "CREATE INDEX ix ON dbo.t (c) SET (ALLOW_ROW_LOCKS = ON)",
            "ALTER INDEX ix ON dbo.t SET (ALLOW_ROW_LOCKS = ON) SET (ALLOW_PAGE_LOCKS = ON)",
            "ALTER INDEX ix ON dbo.t SET WITH (ALLOW_ROW_LOCKS = ON)",
            "ALTER INDEX ix ON dbo.t SET INCLUDE (c) (ALLOW_ROW_LOCKS = ON)",
            "ALTER INDEX ix ON dbo.t SET (ALLOW_ROW_LOCKS = ON",
        ] {
            let sql = format!("{prefix}; SELECT 1;\nGO\nSELECT 2;");
            let (script, diagnostics) = parse(&sql, version).unwrap();
            assert_eq!(diagnostics, parse(&sql, version).unwrap().1);
            assert!(!diagnostics.is_empty(), "{sql}");
            assert!(
                script.batches[0]
                    .statements
                    .iter()
                    .any(|s| matches!(s, Statement::Select(_))),
                "{sql}"
            );
            assert!(script.batches[0].separator.is_some(), "{sql}");
            assert!(
                script.batches[1]
                    .statements
                    .iter()
                    .any(|s| matches!(s, Statement::Select(_))),
                "{sql}"
            );
        }
        let sql =
            "IF 1 = 1 BEGIN ALTER INDEX ix ON dbo.t SET (ALLOW_ROW_LOCKS = ON END ELSE SELECT 2;";
        let (script, diagnostics) = parse(sql, version).unwrap();
        assert_ne!(diagnostics, []);
        let Statement::If(statement) = &script.batches[0].statements[0] else {
            panic!("IF")
        };
        assert!(matches!(&*statement.then_branch, Statement::Block(_)));
        assert!(matches!(
            statement.else_branch.as_deref(),
            Some(Statement::Select(_))
        ));
        let sql = "ALTER INDEX ix ON dbo.t SET (ALLOW_ROW_LOCKS = ON\nSELECT 1\nGO\nSELECT 2";
        let (script, diagnostics) = parse(sql, version).unwrap();
        assert_ne!(diagnostics, []);
        assert!(script.batches[0]
            .statements
            .iter()
            .any(|s| matches!(s, Statement::Select(_))));
        assert!(script.batches[0].separator.is_some());
        assert!(matches!(
            script.batches[1].statements[0],
            Statement::Select(_)
        ));
        let sql = "ALTER INDEX ix ON dbo.t SET (NOT_AN_OPTION = ON);";
        let (_, diagnostics) = parse(sql, version).unwrap();
        let start = sql.find("NOT_AN_OPTION").unwrap();
        assert!(diagnostics
            .iter()
            .any(|d| d.span == Some(Span::new(start, start + "NOT_AN_OPTION".len()).unwrap())));
    }
}

#[test]
fn alter_index_set_generator_rejects_invalid_shapes() {
    let (script, _) = parse(
        "ALTER INDEX ix ON dbo.t SET (ALLOW_ROW_LOCKS = ON);",
        SqlServerVersion::SqlServer2025,
    )
    .unwrap();
    let dialect = Dialect::sql_server(SqlServerVersion::SqlServer2025);
    for mutation in 0..9 {
        let mut invalid = script.clone();
        let Statement::Ddl(ddl) = &mut invalid.batches[0].statements[0] else {
            panic!()
        };
        let DdlObject::Index(index) = &mut ddl.object else {
            panic!()
        };
        match mutation {
            0 => index.options.clear(),
            1 => index.options[0].words[0].text = "UNKNOWN".into(),
            2 => index.options[0].value = None,
            3 => index.options[0].preceded_by_comma = true,
            4 => index.table = None,
            5 => index.operation = None,
            6 => ddl.action = DdlAction::Create,
            7 => index.name.text.clear(),
            8 => index.table.as_mut().unwrap().parts.clear(),
            _ => unreachable!(),
        }
        assert!(
            HandwrittenGenerator.generate(&invalid, &dialect).is_err(),
            "mutation {mutation}"
        );
    }
}

#[test]
fn alter_index_set_visitor_and_fingerprint_preserve_options() {
    #[derive(Default)]
    struct Counter(usize, usize);
    impl AstVisitor for Counter {
        fn visit_ddl_option(&mut self, _: &tsql_model::DdlOption) {
            self.0 += 1;
        }
        fn visit_expression(&mut self, _: &Expression) {
            self.1 += 1;
        }
    }
    let (script, diagnostics) = parse(
        "ALTER INDEX ALL ON dbo.t SET (ALLOW_PAGE_LOCKS = OFF, COMPRESSION_DELAY = 5 MINUTES);",
        SqlServerVersion::SqlServer2022,
    )
    .unwrap();
    assert_eq!(diagnostics, []);
    let mut counter = Counter::default();
    walk_script(&mut counter, &script);
    assert_eq!((counter.0, counter.1), (2, 2));
    let fingerprint = format!(
        "{:?}",
        StatementFingerprint::from(&script.batches[0].statements[0])
    );
    for text in [
        "operation: Some(Set)",
        "ALLOW_PAGE_LOCKS",
        "OFF",
        "COMPRESSION_DELAY",
        "MINUTES",
    ] {
        assert!(fingerprint.contains(text), "{text}: {fingerprint}");
    }
}

#[test]
fn alter_index_maintenance_options_follow_the_operation_whitelist() {
    let accepted = [
        "ALTER INDEX ix ON dbo.t REBUILD WITH (PAD_INDEX = ON, FILLFACTOR = 80, MAXDOP = 4, IGNORE_DUP_KEY = ON (SUPPRESS_MESSAGES = OFF));",
        "ALTER INDEX ix ON dbo.t REBUILD WITH (ONLINE = ON (WAIT_AT_LOW_PRIORITY (MAX_DURATION = 5 MINUTES, ABORT_AFTER_WAIT = BLOCKERS)), RESUMABLE = ON, MAX_DURATION = 30 MINUTES);",
        "ALTER INDEX ix ON dbo.t REBUILD PARTITION = ALL WITH (DATA_COMPRESSION = PAGE ON PARTITIONS (1, 3 TO 5), XML_COMPRESSION = OFF);",
        "ALTER INDEX ix ON dbo.t REBUILD PARTITION = 2 WITH (SORT_IN_TEMPDB = ON, DATA_COMPRESSION = ROW);",
        "ALTER INDEX ix ON dbo.t REORGANIZE PARTITION = 3 WITH (LOB_COMPACTION = ON, COMPRESS_ALL_ROW_GROUPS = OFF);",
        "ALTER INDEX ix ON dbo.t RESUME WITH (MAXDOP = 2, MAX_DURATION = 10 MINUTES, WAIT_AT_LOW_PRIORITY (MAX_DURATION = 1, ABORT_AFTER_WAIT = SELF));",
        "ALTER INDEX ix ON dbo.t SET (IGNORE_DUP_KEY = ON (SUPPRESS_MESSAGES = ON));",
        "ALTER INDEX ix ON dbo.t DISABLE;",
    ];
    let rejected = [
        (
            "ALTER INDEX ix ON dbo.t REBUILD WITH (COMPRESSION_DELAY = 10)",
            "COMPRESSION_DELAY",
        ),
        (
            "ALTER INDEX ix ON dbo.t REBUILD WITH (OPTIMIZE_FOR_SEQUENTIAL_KEY = ON)",
            "OPTIMIZE_FOR_SEQUENTIAL_KEY",
        ),
        (
            "ALTER INDEX ix ON dbo.t REBUILD WITH (LOB_COMPACTION = ON)",
            "LOB_COMPACTION",
        ),
        (
            "ALTER INDEX ix ON dbo.t REBUILD WITH (FILLFACTOR = 101)",
            "101",
        ),
        (
            "ALTER INDEX ix ON dbo.t REBUILD WITH (MAX_DURATION = 5 SECONDS)",
            "SECONDS",
        ),
        (
            "ALTER INDEX ix ON dbo.t REBUILD PARTITION = 2 WITH (FILLFACTOR = 80)",
            "FILLFACTOR",
        ),
        (
            "ALTER INDEX ix ON dbo.t REORGANIZE WITH (ONLINE = ON)",
            "ONLINE",
        ),
        (
            "ALTER INDEX ix ON dbo.t RESUME WITH (FILLFACTOR = 80)",
            "FILLFACTOR",
        ),
        ("ALTER INDEX ix ON dbo.t PAUSE WITH (MAXDOP = 2)", "WITH"),
    ];
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        let dialect = Dialect::sql_server(version);
        for sql in accepted {
            let (script, diagnostics) = parse(sql, version).unwrap();
            assert_eq!(diagnostics, [], "{sql}");
            assert_eq!(
                HandwrittenGenerator.generate(&script, &dialect).unwrap(),
                sql
            );
        }
        for (prefix, at) in rejected {
            let sql = format!("{prefix}; SELECT 1;");
            let (script, diagnostics) = parse(&sql, version).unwrap();
            let start = prefix.rfind(at).unwrap();
            assert!(
                diagnostics
                    .iter()
                    .any(|d| d.span.is_some_and(|s| s.start == start)),
                "{sql}: {diagnostics:?}"
            );
            assert!(script.batches[0]
                .statements
                .iter()
                .any(|s| matches!(s, Statement::Select(_))));
        }
    }
}

#[test]
fn table_definition_round_trips_constraints_and_temporal_options() {
    let sql = r"CREATE TABLE [sales].[Order] (
        id int IDENTITY(1,1) NOT NULL PRIMARY KEY,
        amount decimal(10,2) DEFAULT 0,
        parent_id int CONSTRAINT fk_parent REFERENCES sales.Parent(id) ON DELETE CASCADE,
        total AS amount + 1 PERSISTED,
        valid_from datetime2 GENERATED ALWAYS AS ROW START,
        valid_to datetime2 GENERATED ALWAYS AS ROW END,
        PERIOD FOR SYSTEM_TIME (valid_from, valid_to),
        CONSTRAINT uq_amount UNIQUE NONCLUSTERED (amount),
        CONSTRAINT ck_amount CHECK NOT FOR REPLICATION (amount >= 0)
    ) WITH (SYSTEM_VERSIONING = ON (HISTORY_TABLE = sales.OrderHistory));";

    assert_round_trip(sql, SqlServerVersion::SqlServer2022);
    let (script, diagnostics) = parse(sql, SqlServerVersion::SqlServer2025).expect("table parses");
    assert_eq!(diagnostics, []);
    let Statement::Ddl(statement) = &script.batches[0].statements[0] else {
        panic!("expected DDL statement");
    };
    assert_eq!(statement.action, DdlAction::Create);
    let DdlObject::Table(table) = &statement.object else {
        panic!("expected table definition");
    };
    assert_eq!(table.elements.len(), 9);
    assert!(matches!(
        &table.elements[8],
        TableElement::Constraint(constraint)
            if matches!(
                constraint.kind,
                TableConstraintKind::Check {
                    not_for_replication: true,
                    ..
                }
            )
    ));
}

#[test]
fn alter_table_indexes_and_option_order_round_trip() {
    for sql in [
        "ALTER TABLE dbo.t ADD note varchar(100) NULL, CONSTRAINT uq_note UNIQUE (note);",
        "ALTER TABLE dbo.t ALTER COLUMN note nvarchar(200) NOT NULL;",
        "ALTER TABLE dbo.t DROP COLUMN old_note;",
        "ALTER TABLE dbo.t ADD CONSTRAINT df_note DEFAULT ('n/a') FOR note;",
        "ALTER TABLE dbo.t WITH NOCHECK CHECK CONSTRAINT ck_note;",
        "CREATE UNIQUE NONCLUSTERED INDEX ix_t_note ON dbo.t(note DESC) INCLUDE (id) WHERE note IS NOT NULL WITH (PAD_INDEX = ON, FILLFACTOR = 80);",
        "ALTER INDEX ix_t_note ON dbo.t REBUILD WITH (ONLINE = ON, MAXDOP = 2);",
        "DROP INDEX IF EXISTS ix_t_note ON dbo.t;",
    ] {
        assert_round_trip(sql, SqlServerVersion::SqlServer2025);
    }
}

#[test]
fn schema_view_synonym_sequence_and_type_families_round_trip() {
    for sql in [
        "CREATE SCHEMA reporting AUTHORIZATION dbo;",
        "ALTER SCHEMA reporting TRANSFER TABLE dbo.legacy_report;",
        "CREATE OR ALTER VIEW dbo.v (id) WITH SCHEMABINDING AS SELECT id FROM dbo.t;",
        "CREATE SYNONYM dbo.remote_t FOR [server].[db].[dbo].[t];",
        "CREATE SEQUENCE dbo.s AS bigint START WITH 10 INCREMENT BY 2 MINVALUE 0 MAXVALUE 100 CYCLE CACHE 20;",
        "ALTER SEQUENCE dbo.s RESTART WITH 1 INCREMENT BY 3;",
        "CREATE TYPE dbo.money_type FROM decimal(19, 4);",
        "CREATE TYPE dbo.tt AS TABLE (id int NOT NULL PRIMARY KEY, note varchar(50) DEFAULT ('x'));",
    ] {
        assert_round_trip(sql, SqlServerVersion::SqlServer2025);
    }
}

#[test]
fn programmable_objects_reuse_query_and_procedural_ast() {
    for (sql, kind) in [
        (
            "CREATE PROCEDURE dbo.p @id int = 0, @text varchar(20) OUTPUT WITH ENCRYPTION AS BEGIN SELECT @id; IF @id = 1 RETURN; END;",
            ProgramKind::Procedure,
        ),
        (
            "ALTER FUNCTION dbo.f(@id int) RETURNS int WITH SCHEMABINDING AS BEGIN RETURN @id + 1; END;",
            ProgramKind::Function,
        ),
        (
            "CREATE FUNCTION dbo.ft() RETURNS TABLE AS RETURN SELECT 1 AS id;",
            ProgramKind::Function,
        ),
        (
            "CREATE TRIGGER dbo.trg ON dbo.t AFTER INSERT, UPDATE AS BEGIN INSERT INTO dbo.audit(value) VALUES (1); END;",
            ProgramKind::Procedure,
        ),
    ] {
        assert_round_trip(sql, SqlServerVersion::SqlServer2025);
        let (script, _) = parse(sql, SqlServerVersion::SqlServer2025).expect("program parses");
        if let Statement::Ddl(statement) = &script.batches[0].statements[0] {
            if let DdlObject::Program(program) = &statement.object {
                assert_eq!(program.kind, kind);
                assert_ne!(program.body.len(), 0);
            } else {
                assert!(matches!(statement.object, DdlObject::Trigger(_)));
            }
        }
    }
}

#[test]
fn principal_role_and_permission_families_round_trip() {
    for sql in [
        "CREATE ROLE auditor AUTHORIZATION dbo;",
        "ALTER ROLE auditor ADD MEMBER app;",
        "ALTER ROLE auditor DROP MEMBER app;",
        "CREATE APPLICATION ROLE app_role WITH PASSWORD = 'secret', DEFAULT_SCHEMA = dbo;",
        "CREATE USER app FROM LOGIN app_login WITH DEFAULT_SCHEMA = dbo;",
        "CREATE USER orphan WITHOUT LOGIN;",
        "ALTER LOGIN svc WITH PASSWORD = 'new', CHECK_POLICY = OFF;",
        "CREATE CERTIFICATE cert WITH SUBJECT = 'subject';",
        "CREATE SYMMETRIC KEY sk WITH ALGORITHM = AES_256 ENCRYPTION BY PASSWORD = 'secret';",
        "CREATE ASYMMETRIC KEY ak WITH ALGORITHM = RSA_2048;",
        "GRANT SELECT, REFERENCES (id) ON dbo.t TO app WITH GRANT OPTION;",
        "DENY VIEW DEFINITION ON SCHEMA::dbo TO app CASCADE;",
        "REVOKE GRANT OPTION FOR SELECT ON dbo.t FROM app CASCADE AS dbo;",
    ] {
        assert_round_trip(sql, SqlServerVersion::SqlServer2025);
    }

    let (script, diagnostics) = parse(
        "GRANT CONNECT ON DATABASE::[db] TO app;",
        SqlServerVersion::SqlServer2022,
    )
    .expect("permission parses");
    assert_eq!(diagnostics, []);
    let Statement::Permission(statement) = &script.batches[0].statements[0] else {
        panic!("expected permission");
    };
    assert_eq!(statement.action, PermissionAction::Grant);
}

#[test]
fn visitor_reaches_ddl_and_permission_children_once() {
    #[derive(Default)]
    struct Counter {
        statements: usize,
        objects: usize,
        columns: usize,
        permissions: usize,
    }

    impl AstVisitor for Counter {
        fn visit_ddl_statement(&mut self, _statement: &tsql_model::DdlStatement) {
            self.statements += 1;
        }

        fn visit_ddl_object(&mut self, _object: &DdlObject) {
            self.objects += 1;
        }

        fn visit_column_definition(&mut self, _definition: &tsql_model::ColumnDefinition) {
            self.columns += 1;
        }

        fn visit_permission_statement(&mut self, _statement: &tsql_model::PermissionStatement) {
            self.permissions += 1;
        }
    }

    let (script, diagnostics) = parse(
        "CREATE TABLE dbo.t(id int); GRANT SELECT ON dbo.t TO app;",
        SqlServerVersion::SqlServer2025,
    )
    .expect("script parses");
    assert_eq!(diagnostics, []);
    let mut visitor = Counter::default();
    walk_script(&mut visitor, &script);
    assert_eq!(visitor.statements, 1);
    assert_eq!(visitor.objects, 1);
    assert_eq!(visitor.columns, 1);
    assert_eq!(visitor.permissions, 1);
}

#[test]
fn malformed_and_unsupported_ddl_are_explicit() {
    let (script, diagnostics) = parse(
        "CREATE TABLE t (id int,, note int); SELECT 1;",
        SqlServerVersion::SqlServer2025,
    )
    .expect("recoverable table parses");
    assert!(diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code.starts_with("PARSER_")));
    assert!(script.batches[0]
        .statements
        .iter()
        .any(|statement| matches!(statement, Statement::Select(_))));

    for sql in [
        "CREATE ASSEMBLY app FROM 'app.dll';",
        "ALTER TYPE dbo.t ADD id int;",
        "ALTER SYNONYM dbo.s FOR dbo.t;",
        "CREATE FUNCTION dbo.f(@x int) RETURNS int AS EXTERNAL NAME assembly.type.method;",
    ] {
        let error = parse(sql, SqlServerVersion::SqlServer2025)
            .expect_err("unsupported construct must fail explicitly");
        assert!(
            matches!(error, EngineError::Unsupported(_)),
            "{sql}: {error}"
        );
    }
}

#[test]
fn version_gates_native_json_and_vector_data_types() {
    for sql in [
        "CREATE TABLE t(doc json);",
        "CREATE TABLE t(vector_column vector(3, float32));",
    ] {
        let error = parse(sql, SqlServerVersion::SqlServer2022)
            .expect_err("2025 data type is gated from 2022");
        assert!(matches!(error, EngineError::Unsupported(_)));
        let (_, diagnostics) =
            parse(sql, SqlServerVersion::SqlServer2025).expect("2025 data type parses");
        assert_eq!(diagnostics, []);
    }
}

#[test]
fn comments_and_quoted_multipart_names_preserve_semantics() {
    let sql = "/* leading */ CREATE TABLE [dbo].[odd table] ([quoted column] int /* trailing */);";
    assert_round_trip(sql, SqlServerVersion::SqlServer2025);
}
