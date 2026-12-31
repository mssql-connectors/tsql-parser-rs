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
        "ALTER SCHEMA reporting TRANSFER OBJECT::dbo.legacy_report;",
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
fn permission_classes_column_scopes_and_option_combinations_are_faithful() {
    #[derive(Default)]
    struct PermissionVisitor {
        target_classes: Vec<String>,
        permissions: usize,
    }

    impl AstVisitor for PermissionVisitor {
        fn visit_permission_target(&mut self, target: &tsql_model::PermissionTarget) {
            if let Some(class) = &target.class {
                self.target_classes.push(class.text.clone());
            }
        }

        fn visit_permission(&mut self, _permission: &tsql_model::Permission) {
            self.permissions += 1;
        }
    }

    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        for (sql, expected_class) in [
            (
                "GRANT CONTROL ON FULLTEXT CATALOG::catalog1 TO app;",
                "FULLTEXT CATALOG",
            ),
            ("GRANT CONTROL ON SERVER ROLE::role1 TO app;", "SERVER ROLE"),
            (
                "GRANT CONTROL ON XML SCHEMA COLLECTION::schema1 TO app;",
                "XML SCHEMA COLLECTION",
            ),
            (
                "GRANT CONTROL ON SYMMETRIC KEY::key1 TO app;",
                "SYMMETRIC KEY",
            ),
        ] {
            let (script, diagnostics) = parse(sql, version).expect("permission parses");
            assert_eq!(diagnostics, [], "{sql}");
            let Statement::Permission(statement) = &script.batches[0].statements[0] else {
                panic!("expected permission");
            };
            let target = statement.target.as_ref().expect("securable target");
            let class = target.class.as_ref().expect("explicit securable class");
            assert_eq!(class.text, expected_class);
            assert_eq!(
                &sql[class.span.start..class.span.end],
                expected_class,
                "{sql}"
            );
            assert_round_trip(sql, version);
        }
    }

    let sql = "GRANT SELECT (id, name), UPDATE (status) ON OBJECT::dbo.t TO app WITH GRANT OPTION;";
    let (script, diagnostics) = parse(sql, SqlServerVersion::SqlServer2025).expect("permission");
    assert_eq!(diagnostics, []);
    let Statement::Permission(statement) = &script.batches[0].statements[0] else {
        panic!("expected permission");
    };
    assert_eq!(statement.permissions[0].name.text, "SELECT");
    assert_eq!(
        statement.permissions[0]
            .columns
            .iter()
            .map(|column| column.text.as_str())
            .collect::<Vec<_>>(),
        ["id", "name"]
    );
    assert_eq!(statement.permissions[1].name.text, "UPDATE");
    assert_eq!(statement.permissions[1].columns[0].text, "status");
    assert!(statement.grant_option);
    let fingerprint =
        serde_json::to_value(StatementFingerprint::from(&script.batches[0].statements[0]))
            .expect("fingerprint");
    assert_eq!(fingerprint["target"]["class"]["text"], "OBJECT");
    assert_eq!(fingerprint["permissions"][0]["columns"][1]["text"], "name");

    let mut visitor = PermissionVisitor::default();
    walk_script(&mut visitor, &script);
    assert_eq!(visitor.target_classes, ["OBJECT"]);
    assert_eq!(visitor.permissions, 2);

    for sql in [
        "GRANT SELECT ON dbo.t TO app WITH GRANT OPTION AS dbo;",
        "DENY SELECT ON dbo.t TO app CASCADE AS dbo;",
        "REVOKE GRANT OPTION FOR SELECT ON dbo.t TO app CASCADE AS dbo;",
    ] {
        assert_round_trip(sql, SqlServerVersion::SqlServer2025);
    }
}

const COMMON_SECURABLE_CLASSES: [&str; 25] = [
    "APPLICATION ROLE",
    "ASSEMBLY",
    "ASYMMETRIC KEY",
    "AVAILABILITY GROUP",
    "CERTIFICATE",
    "CONTRACT",
    "DATABASE",
    "ENDPOINT",
    "FULLTEXT CATALOG",
    "FULLTEXT STOPLIST",
    "LOGIN",
    "MESSAGE TYPE",
    "OBJECT",
    "REMOTE SERVICE BINDING",
    "ROLE",
    "ROUTE",
    "SCHEMA",
    "SEARCH PROPERTY LIST",
    "SERVER",
    "SERVER ROLE",
    "SERVICE",
    "SYMMETRIC KEY",
    "TYPE",
    "USER",
    "XML SCHEMA COLLECTION",
];

#[test]
fn securable_classes_match_sql_server_2022_and_2025_parsers() {
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        for class in COMMON_SECURABLE_CLASSES {
            for sql in [
                format!("GRANT CONTROL ON {class}::target TO app;"),
                format!("DENY CONTROL ON {}::target TO app;", class.to_lowercase()),
                format!("REVOKE CONTROL ON {class} :: target FROM app;"),
            ] {
                let (_, diagnostics) = parse(&sql, version).expect("permission parses");
                assert_eq!(diagnostics, [], "{version:?}: {sql}");
            }
        }
    }

    let external_model = "GRANT CONTROL ON EXTERNAL MODEL::m TO app;";
    let (_, diagnostics) =
        parse(external_model, SqlServerVersion::SqlServer2025).expect("2025 class parses");
    assert_eq!(diagnostics, []);
    let (_, diagnostics) =
        parse(external_model, SqlServerVersion::SqlServer2022).expect("2022 class recovers");
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
}

#[test]
fn unknown_securable_classes_diagnose_and_recover() {
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        for (statement, class) in [
            ("GRANT CONTROL ON TABLE::dbo.t TO app", "TABLE"),
            ("DENY CONTROL ON OBJEKT::dbo.t TO app", "OBJEKT"),
            ("REVOKE CONTROL ON SCHEMAS::dbo FROM app", "SCHEMAS"),
            ("GRANT CONTROL ON DATABASE ROLE::r TO app", "DATABASE ROLE"),
            (
                "GRANT CONTROL ON DATABASE SCOPED CREDENTIAL::c TO app",
                "DATABASE SCOPED CREDENTIAL",
            ),
            (
                "GRANT CONTROL ON EXTERNAL LANGUAGE::l TO app",
                "EXTERNAL LANGUAGE",
            ),
            ("GRANT CONTROL ON FOO BAR BAZ::x TO app", "FOO BAR BAZ"),
            (
                "DENY CONTROL ON FOO BAR BAZ QUX::x TO app",
                "FOO BAR BAZ QUX",
            ),
            (
                "GRANT CONTROL ON EXTERNAL DATA SOURCE::x TO app",
                "EXTERNAL DATA SOURCE",
            ),
            ("GRANT CONTROL ON [SCHEMA]::dbo TO app", "[SCHEMA]"),
        ] {
            let sql = format!("{statement}; SELECT 1;");
            let (script, diagnostics) = parse(&sql, version).expect("recoverable permission");
            assert_eq!(diagnostics.len(), 1, "{sql}: {diagnostics:?}");
            assert_eq!(diagnostics[0].code, "PARSER_INVALID_SECURABLE_CLASS");
            let span = diagnostics[0].span.expect("class diagnostic has a span");
            assert_eq!(&sql[span.start..span.end], class, "{sql}");
            let Statement::Permission(permission) = &script.batches[0].statements[0] else {
                panic!("expected permission");
            };
            let target = permission
                .target
                .as_ref()
                .expect("target survives recovery");
            assert_eq!(target.class.as_ref().expect("class").text, class);
            assert!(script.batches[0]
                .statements
                .iter()
                .any(|statement| matches!(statement, Statement::Select(_))));
        }
    }
}

#[test]
fn multi_word_permissions_and_malformed_grant_option_match_sql_server() {
    for sql in [
        "GRANT VIEW SERVER STATE TO app;",
        "GRANT ALTER ANY DATABASE TO app;",
        "REVOKE VIEW ANY DEFINITION FROM app;",
    ] {
        let (_, diagnostics) = parse(sql, SqlServerVersion::SqlServer2025).expect("parses");
        assert_eq!(diagnostics, [], "{sql}");
    }

    let sql = "REVOKE GRANT OPTION CONTROL ON dbo.t FROM app; SELECT 1;";
    let (script, diagnostics) = parse(sql, SqlServerVersion::SqlServer2025).expect("recovers");
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    let span = diagnostics[0].span.expect("span");
    assert_eq!(&sql[span.start..span.end], "GRANT OPTION");
    assert!(script.batches[0]
        .statements
        .iter()
        .any(|statement| matches!(statement, Statement::Select(_))));
}

#[test]
fn revoke_cascade_without_grant_option_preserves_statement_boundaries() {
    let sql = "REVOKE SELECT ON dbo.t FROM app CASCADE; SELECT 1;";
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        let (script, diagnostics) = parse(sql, version).expect("permission parses");
        assert_eq!(diagnostics, []);
        let statements: Vec<_> = script.batches[0]
            .statements
            .iter()
            .filter(|statement| !matches!(statement, Statement::Empty { .. }))
            .collect();
        assert_eq!(statements.len(), 2);
        let Statement::Permission(permission) = &statements[0] else {
            panic!("expected permission");
        };
        assert_eq!(permission.action, PermissionAction::Revoke);
        assert!(!permission.grant_option);
        assert!(permission.cascade);
        assert_eq!(
            &sql[permission.span.start..permission.span.end],
            "REVOKE SELECT ON dbo.t FROM app CASCADE"
        );
        let Statement::Select(select) = &statements[1] else {
            panic!("expected following SELECT");
        };
        assert_eq!(&sql[select.span.start..select.span.end], "SELECT 1");
        assert_round_trip(sql, version);
    }
}

#[test]
fn invalid_permission_option_combinations_diagnose_and_recover() {
    for (sql, invalid_option) in [
        ("GRANT SELECT ON dbo.t TO app CASCADE;", "CASCADE"),
        (
            "DENY SELECT ON dbo.t TO app WITH GRANT OPTION;",
            "WITH GRANT OPTION",
        ),
        (
            "REVOKE SELECT ON dbo.t FROM app WITH GRANT OPTION;",
            "WITH GRANT OPTION",
        ),
        (
            "GRANT GRANT OPTION FOR SELECT ON dbo.t TO app;",
            "GRANT OPTION FOR",
        ),
    ] {
        let full_sql = format!("{sql} SELECT 1;");
        let (script, diagnostics) =
            parse(&full_sql, SqlServerVersion::SqlServer2025).expect("recoverable permission");
        let diagnostic = diagnostics
            .iter()
            .find(|diagnostic| diagnostic.message.contains(invalid_option))
            .unwrap_or_else(|| panic!("missing diagnostic for {sql}: {diagnostics:?}"));
        let span = diagnostic.span.expect("invalid option has a source span");
        assert_eq!(&full_sql[span.start..span.end], invalid_option, "{sql}");
        let Statement::Permission(permission) = &script.batches[0].statements[0] else {
            panic!("expected permission");
        };
        assert!(!permission.grant_option, "{sql}");
        assert!(script.batches[0]
            .statements
            .iter()
            .any(|statement| matches!(statement, Statement::Select(_))));
    }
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

// Column lists on permission targets. SQL Server 2022 (16.0.4335.5) and 2025 (17.0.5075.4)
// and ScriptDom 180.154.0 (TSql160Parser and TSql170Parser) all accept a column list on
// SELECT, UPDATE and REFERENCES, both as `SELECT (c1) ON t` and as `SELECT ON OBJECT::t(c1)`,
// and all reject an empty list (Msg 102) and a list on both the permission and the target
// (Msg 1019).
#[test]
fn column_lists_on_permissions_and_object_targets_match_references() {
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        for sql in [
            "GRANT SELECT (c1, c2) ON dbo.t TO app",
            "GRANT UPDATE (c1, c2) ON dbo.t TO app",
            "GRANT REFERENCES (c1) ON dbo.t TO app",
            "GRANT SELECT ON OBJECT::dbo.t(c1, c2) TO app",
            "GRANT UPDATE ON OBJECT::dbo.t(c1) TO app",
            "GRANT REFERENCES ON OBJECT::dbo.t(c1) TO app",
            "GRANT SELECT ON dbo.t(c1) TO app",
            "DENY SELECT ON OBJECT::dbo.t(c1) TO app",
            "REVOKE SELECT ON OBJECT::dbo.t(c1) FROM app",
            "REVOKE GRANT OPTION FOR SELECT ON OBJECT::dbo.t(c1) FROM app CASCADE",
            "GRANT SELECT ON OBJECT::dbo.t(c1) TO app WITH GRANT OPTION",
            "GRANT SELECT, UPDATE ON OBJECT::dbo.t(c1, c2) TO app",
        ] {
            let (script, diagnostics) = parse(sql, version).expect("parses");
            assert_eq!(diagnostics, [], "{sql}");
            assert_round_trip(sql, version);
            let Statement::Permission(statement) = &script.batches[0].statements[0] else {
                panic!("{sql} is a permission statement");
            };
            let target = statement.target.as_ref().expect("target");
            let target_columns = target.columns.len();
            let permission_columns: usize = statement
                .permissions
                .iter()
                .map(|permission| permission.columns.len())
                .sum();
            assert!(target_columns + permission_columns > 0, "{sql}");
            let on_position = sql.find(" ON ").expect("ON");
            let list_on_target = sql.rfind("(c").expect("column list") > on_position;
            assert_eq!(target_columns > 0, list_on_target, "{sql}");
        }

        for sql in [
            "GRANT SELECT ON OBJECT::dbo.t() TO app; SELECT 1;",
            "GRANT SELECT (c1) ON OBJECT::dbo.t(c2) TO app; SELECT 1;",
        ] {
            let (script, diagnostics) = parse(sql, version).expect("recovers");
            assert!(!diagnostics.is_empty(), "{sql}");
            assert!(script.batches[0]
                .statements
                .iter()
                .any(|statement| matches!(statement, Statement::Select(_))));
        }
    }
}
