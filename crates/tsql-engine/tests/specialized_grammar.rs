use std::time::{Duration, Instant};
use tsql_api::{walk_script, AstVisitor, EngineError, Generator, Lexer, Parser};
use tsql_differential::{SpecializedCommandFingerprint, StatementFingerprint};
use tsql_engine::{HandwrittenGenerator, HandwrittenParser};
use tsql_lexer::TsqlLexer;
use tsql_model::{
    Dialect, Source, SpecializedBody, SpecializedKind, SqlServerVersion, Statement,
    TableConstraintKind, TableElement,
};

fn parse(
    sql: &str,
    version: SqlServerVersion,
) -> Result<(tsql_model::Script, Vec<tsql_model::Diagnostic>), EngineError> {
    let source = Source::new("specialized-integration", "specialized.sql", sql);
    let dialect = Dialect::sql_server(version);
    let lexed = TsqlLexer.lex(&source, &dialect).expect("source lexes");
    HandwrittenParser
        .parse(&source, &dialect, lexed)
        .map(|output| (output.script, output.diagnostics))
}

fn without_spans(fingerprint: StatementFingerprint) -> serde_json::Value {
    fn remove(value: &mut serde_json::Value) {
        match value {
            serde_json::Value::Object(object) => {
                object.remove("span");
                object.remove("object_span");
                for child in object.values_mut() {
                    remove(child);
                }
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    remove(item);
                }
            }
            _ => {}
        }
    }

    let mut value = serde_json::to_value(fingerprint).expect("fingerprint serializes");
    remove(&mut value);
    value
}

fn assert_round_trip(sql: &str, version: SqlServerVersion) {
    let dialect = Dialect::sql_server(version);
    let (script, diagnostics) = parse(sql, version).expect("statement parses");
    assert_eq!(diagnostics, [], "{sql}");
    let original = without_spans(StatementFingerprint::from(
        script.batches[0].statements.first().expect("statement"),
    ));
    let generated = HandwrittenGenerator
        .generate(&script, &dialect)
        .expect("statement generates");
    let (reparsed, reparsed_diagnostics) =
        parse(&generated, version).expect("generated statement parses");
    assert_eq!(reparsed_diagnostics, [], "{generated}");
    assert_eq!(
        original,
        without_spans(StatementFingerprint::from(
            reparsed.batches[0]
                .statements
                .first()
                .expect("reparsed statement"),
        )),
        "{generated}"
    );
    assert_eq!(
        HandwrittenGenerator
            .generate(&reparsed, &dialect)
            .expect("reparsed statement generates"),
        generated
    );
}

#[test]
fn typed_commands_preserve_enclosing_end_and_else() {
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        for (command, malformed) in [
            ("TRUNCATE TABLE dbo.t", false),
            ("USE db", false),
            ("TRUNCATE TABLE", true),
            ("TRUNCATE TABLE dbo.t rubbish", true),
            ("USE", true),
            ("USE 123", true),
        ] {
            for (prefix, suffix) in [("BEGIN ", " END"), ("IF 1 = 1 ", " ELSE SELECT 2")] {
                let enclosing = format!("{prefix}{command}{suffix}");
                let sql = format!("{enclosing}; SELECT 3;");
                let (script, diagnostics) = parse(&sql, version).expect("command parses");
                let statements: Vec<_> = script.batches[0]
                    .statements
                    .iter()
                    .filter(|statement| !matches!(statement, Statement::Empty { .. }))
                    .collect();
                assert_eq!(statements.len(), 2, "{sql}: {statements:?}");
                assert_eq!(
                    statements[0].span(),
                    tsql_model::Span::new(0, enclosing.len()).unwrap()
                );
                let nested = match statements[0] {
                    Statement::Block(block) => {
                        assert_eq!(block.statements.len(), 1);
                        &block.statements[0]
                    }
                    Statement::If(branch) => {
                        let otherwise = branch.else_branch.as_ref().expect("ELSE retained");
                        assert!(matches!(otherwise.as_ref(), Statement::Select(_)));
                        let span = otherwise.span();
                        assert_eq!(&sql[span.start..span.end], "SELECT 2");
                        branch.then_branch.as_ref()
                    }
                    other => panic!("expected enclosing statement, got {other:?}"),
                };
                let command_span =
                    tsql_model::Span::new(prefix.len(), prefix.len() + command.len()).unwrap();
                assert_eq!(nested.span(), command_span, "{sql}");
                if malformed {
                    assert!(matches!(nested, Statement::Error { .. }));
                    assert_eq!(diagnostics.len(), 1, "{sql}: {diagnostics:?}");
                    assert_eq!(diagnostics[0].code, "PARSER_RECOVERED_ERROR");
                    assert_eq!(diagnostics[0].span, Some(command_span));
                } else {
                    assert_eq!(diagnostics, [], "{sql}");
                    let Statement::Specialized(statement) = nested else {
                        panic!("expected typed command");
                    };
                    match &statement.body {
                        SpecializedBody::Use { database } => assert_eq!(database.text, "db"),
                        SpecializedBody::TruncateTable { table, partitions } => {
                            assert_eq!(*partitions, []);
                            assert_eq!(
                                table
                                    .parts
                                    .iter()
                                    .map(|part| part.text.as_str())
                                    .collect::<Vec<_>>(),
                                ["dbo", "t"]
                            );
                        }
                        SpecializedBody::Tokens { .. } => panic!("expected typed body"),
                    }
                    assert_round_trip(&sql, version);
                }
                let Statement::Select(select) = statements[1] else {
                    panic!("expected following SELECT");
                };
                assert_eq!(&sql[select.span.start..select.span.end], "SELECT 3");
            }
        }
    }
}

#[test]
fn bulk_import_and_backup_restore_round_trip() {
    for sql in [
        "BULK INSERT dbo.t FROM 'data.csv' WITH (FORMAT = 'CSV', FIRSTROW = 2, FIELDTERMINATOR = ',');",
        "BULK INSERT dbo.t FROM 'data.dat' WITH (DATAFILETYPE = 'native', TABLOCK, CHECK_CONSTRAINTS);",
        "BACKUP DATABASE sales TO DISK = 'sales.bak' WITH COMPRESSION, CHECKSUM;",
        "BACKUP LOG sales TO URL = 'https://example.test/log.bak' WITH STATS = 10;",
        "RESTORE DATABASE sales FROM DISK = 'sales.bak' WITH RECOVERY, REPLACE;",
        "RESTORE LOG sales FROM URL = 'https://example.test/log.bak' WITH NORECOVERY;",
        "RESTORE FILELISTONLY FROM DISK = 'sales.bak';",
    ] {
        assert_round_trip(sql, SqlServerVersion::SqlServer2022);
    }
}

#[test]
fn database_external_session_and_system_statements_round_trip() {
    for sql in [
        "USE sales;",
        "CREATE DATABASE sales;",
        "ALTER DATABASE sales SET RECOVERY SIMPLE;",
        "DROP DATABASE IF EXISTS old_sales;",
        "CREATE EXTERNAL DATA SOURCE s WITH (TYPE = RDBMS, LOCATION = 'server');",
        "ALTER EXTERNAL DATA SOURCE s SET LOCATION = 'server2';",
        "DROP EXTERNAL DATA SOURCE s;",
        "CREATE EXTERNAL FILE FORMAT csv_file WITH (FORMAT_TYPE = DELIMITEDTEXT, FORMAT_OPTIONS (FIELD_TERMINATOR = ','));",
        "CREATE DATABASE SCOPED CREDENTIAL service_credential WITH IDENTITY = 'identity', SECRET = 'secret';",
        "CREATE EXTERNAL TABLE dbo.remote_t (id int) WITH (DATA_SOURCE = s, LOCATION = 'schema.t');",
        "CREATE MASTER KEY ENCRYPTION BY PASSWORD = 'secret';",
        "CREATE PARTITION FUNCTION pf(int) AS RANGE LEFT FOR VALUES (1, 10);",
        "SET ANSI_NULLS ON;",
        "SET QUOTED_IDENTIFIER OFF;",
        "SET IDENTITY_INSERT dbo.t ON;",
        "DBCC CHECKDB (sales) WITH NO_INFOMSGS;",
        "KILL 52;",
        "CHECKPOINT 5;",
        "RECONFIGURE WITH OVERRIDE;",
        "SHUTDOWN WITH NOWAIT;",
        "TRUNCATE TABLE dbo.t;",
        "ENABLE TRIGGER dbo.trg ON dbo.t;",
        "DISABLE TRIGGER ALL ON DATABASE;",
    ] {
        assert_round_trip(sql, SqlServerVersion::SqlServer2025);
    }
}

#[test]
fn compound_xml_graph_json_and_platform_types_round_trip() {
    for sql in [
        "DECLARE @value double precision, @text varchar(max), @national national character varying(20);",
        "CREATE TABLE t (amount decimal(19, 4), payload xml(CONTENT dbo.Payload));",
        "CREATE TABLE t (point geometry, region geography, [path] hierarchyid);",
        "CREATE TABLE graph_node (id int, name varchar(40)) AS NODE;",
        "CREATE TABLE graph_edge (id int, CONSTRAINT ec CONNECTION (dbo.graph_node TO dbo.graph_node)) AS EDGE;",
        "CREATE TABLE json_t (document json, embedding vector(3, float32));",
        "SELECT JSON_VALUE(document, '$.name'), ISJSON(document) FROM json_t;",
        "SELECT payload.value('(/root/id)[1]', 'int') FROM dbo.xml_t;",
        "SELECT person.$node_id FROM dbo.person AS person;",
        "SELECT p.$node_id, f.$edge_id FROM dbo.Person AS p, dbo.FriendOf AS f, dbo.Person AS q WHERE MATCH (p-(f)->q);",
        "SELECT * FROM OPENJSON(@doc) WITH (id int '$.id', [owner] nvarchar(50) '$.owner.name', tags nvarchar(max) AS JSON) AS j;",
        "SELECT * FROM OPENXML(@handle, '/rows/row') WITH (id int '@id', name varchar(20));",
        "SELECT * FROM OPENROWSET(BULK 'data.csv', SINGLE_BLOB) AS f;",
    ] {
        assert_round_trip(sql, SqlServerVersion::SqlServer2025);
    }
}

#[test]
fn visitors_reach_specialized_and_graph_children() {
    #[derive(Default)]
    struct Counter {
        specialized: usize,
        tokens: usize,
        connections: usize,
        partition_ranges: usize,
    }

    impl AstVisitor for Counter {
        fn visit_specialized_statement(&mut self, _statement: &tsql_model::SpecializedStatement) {
            self.specialized += 1;
        }

        fn visit_specialized_token(&mut self, _token: &tsql_model::SpecializedToken) {
            self.tokens += 1;
        }

        fn visit_partition_range(&mut self, _range: &tsql_model::PartitionRange) {
            self.partition_ranges += 1;
        }

        fn visit_table_constraint(&mut self, constraint: &tsql_model::TableConstraint) {
            if matches!(constraint.kind, TableConstraintKind::Connection { .. }) {
                self.connections += 1;
            }
        }
    }

    let (script, diagnostics) = parse(
        "USE db; TRUNCATE TABLE t WITH (PARTITIONS (1, 2 TO 3)); CREATE TABLE e (id int, CONSTRAINT ec CONNECTION (n TO n)) AS EDGE; SELECT 1 WHERE MATCH (n-(e)->n);",
        SqlServerVersion::SqlServer2025,
    )
    .expect("combined script parses");
    assert_eq!(diagnostics, []);
    let mut visitor = Counter::default();
    walk_script(&mut visitor, &script);
    assert_eq!(visitor.specialized, 2);
    assert_eq!(visitor.partition_ranges, 2);
    assert_eq!(visitor.connections, 1);
    assert!(visitor.tokens > 4);
}

#[test]
fn malformed_specialized_forms_are_explicitly_unsupported() {
    for sql in [
        "BULK INSERT dbo.t;",
        "BACKUP DATABASE sales;",
        "RESTORE DATABASE sales;",
        "DBCC;",
        "USE;",
        "CREATE DATABASE;",
        "CREATE EXTERNAL;",
        "SET ANSI_NULLS SOMETIMES;",
        "TRUNCATE dbo.t;",
    ] {
        let (script, diagnostics) =
            parse(sql, SqlServerVersion::SqlServer2025).expect("malformed syntax recovers");
        assert!(matches!(
            script.batches[0].statements[0],
            Statement::Error { .. }
        ));
        assert!(diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "PARSER_RECOVERED_ERROR"));
    }
}

#[test]
fn graph_and_2025_type_gates_are_structured_and_versioned() {
    let (script, diagnostics) = parse(
        "CREATE TABLE n(id int) AS NODE; CREATE TABLE e(CONSTRAINT ec CONNECTION (n TO n)) AS EDGE;",
        SqlServerVersion::SqlServer2022,
    )
    .expect("graph DDL parses in 2022");
    assert_eq!(diagnostics, []);
    for statement in &script.batches[0].statements {
        let Statement::Ddl(ddl) = statement else {
            panic!("expected DDL");
        };
        let tsql_model::DdlObject::Table(table) = &ddl.object else {
            panic!("expected table");
        };
        assert!(
            table.elements.iter().any(
                |element| matches!(element, TableElement::Constraint(constraint)
                if matches!(constraint.kind, TableConstraintKind::Connection { .. }))
            ) || table.options.iter().any(|option| {
                option
                    .words
                    .iter()
                    .any(|word| word.text.eq_ignore_ascii_case("NODE"))
            })
        );
    }

    for sql in [
        "CREATE TABLE t(value json);",
        "CREATE TABLE t(value vector(4, float32));",
    ] {
        assert!(matches!(
            parse(sql, SqlServerVersion::SqlServer2022),
            Err(EngineError::Unsupported(_))
        ));
        assert_round_trip(sql, SqlServerVersion::SqlServer2025);
    }

    let (script, diagnostics) =
        parse("USE db;", SqlServerVersion::SqlServer2025).expect("specialized statement parses");
    assert_eq!(diagnostics, []);
    assert!(matches!(
        script.batches[0].statements[0],
        Statement::Specialized(ref statement) if statement.kind() == SpecializedKind::Database
    ));
}

#[test]
fn specialized_recovery_smoke_is_bounded_and_ordered() {
    let started = Instant::now();
    let cases = [
        "BULK INSERT dbo.t;",
        "BACKUP DATABASE db;",
        "RESTORE LOG db;",
        "CREATE EXTERNAL;",
        "SET ANSI_NULLS SOMETIMES;",
    ];
    for iteration in 0..500 {
        let sql = format!(
            "{} SELECT {};",
            cases[iteration % cases.len()],
            iteration + 1
        );
        let (script, diagnostics) =
            parse(&sql, SqlServerVersion::SqlServer2025).expect("recovery remains available");
        assert!(script.batches[0].statements.len() >= 2);
        assert!(matches!(
            script.batches[0].statements[0],
            Statement::Error { .. }
        ));
        assert!(matches!(
            script.batches[0].statements[1],
            Statement::Select(_)
        ));
        assert!(diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "PARSER_RECOVERED_ERROR"));
    }
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "specialized recovery exceeded the fixed smoke budget"
    );
}

#[test]
#[allow(clippy::too_many_lines)]
fn use_and_truncate_have_typed_ast_with_exact_spans_in_both_profiles() {
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        let use_sql = "USE analytics_db;";
        let (script, diagnostics) = parse(use_sql, version).expect("USE parses");
        assert_eq!(diagnostics, []);
        let Statement::Specialized(statement) = &script.batches[0].statements[0] else {
            panic!("expected typed specialized USE");
        };
        assert_eq!(statement.kind(), SpecializedKind::Database);
        assert_eq!(
            statement.body,
            SpecializedBody::Use {
                database: tsql_model::Identifier {
                    text: "analytics_db".to_owned(),
                    span: tsql_model::Span::new(4, 16).unwrap(),
                },
            }
        );
        assert!(matches!(
            StatementFingerprint::from(&script.batches[0].statements[0]),
            StatementFingerprint::Specialized {
                tokens,
                command: Some(SpecializedCommandFingerprint::Use { database }),
                ..
            } if tokens.is_empty() && database.text == "analytics_db"
        ));
        assert_eq!(
            statement.span,
            tsql_model::Span::new(0, use_sql.len()).unwrap()
        );
        assert_round_trip(use_sql, version);
        assert_round_trip("use db;", version);

        for name in ["enable", "disable", "time", "offset"] {
            let use_sql = format!("USE {name};");
            let (script, diagnostics) =
                parse(&use_sql, version).expect("nonreserved keyword name parses");
            assert_eq!(diagnostics, [], "{use_sql}");
            assert!(
                matches!(
                    &script.batches[0].statements[0],
                    Statement::Specialized(statement)
                        if matches!(
                            &statement.body,
                            SpecializedBody::Use { database }
                                if database.text.eq_ignore_ascii_case(name)
                        )
                ),
                "{use_sql}"
            );
            assert_round_trip(&use_sql, version);

            let truncate_sql = format!("TRUNCATE TABLE dbo.{name};");
            let (script, diagnostics) =
                parse(&truncate_sql, version).expect("nonreserved keyword table name parses");
            assert_eq!(diagnostics, [], "{truncate_sql}");
            assert!(
                matches!(
                    &script.batches[0].statements[0],
                    Statement::Specialized(statement)
                        if matches!(
                            &statement.body,
                            SpecializedBody::TruncateTable { table, .. }
                                if table.parts.last().is_some_and(|part|
                                    part.text.eq_ignore_ascii_case(name))
                        )
                ),
                "{truncate_sql}"
            );
            assert_round_trip(&truncate_sql, version);
        }

        let unicode_sql = "USE [Δatabase];";
        let (script, diagnostics) = parse(unicode_sql, version).expect("quoted USE parses");
        assert_eq!(diagnostics, []);
        let Statement::Specialized(statement) = &script.batches[0].statements[0] else {
            panic!("expected typed specialized USE");
        };
        assert_eq!(
            statement.body,
            SpecializedBody::Use {
                database: tsql_model::Identifier {
                    text: "[Δatabase]".to_owned(),
                    span: tsql_model::Span::new(4, 15).unwrap(),
                },
            }
        );
        assert_eq!(
            statement.span,
            tsql_model::Span::new(0, unicode_sql.len()).unwrap()
        );
        assert_round_trip(unicode_sql, version);

        let delimited_reserved = "USE [BACKUP];";
        let (script, diagnostics) =
            parse(delimited_reserved, version).expect("delimited reserved name parses");
        assert_eq!(diagnostics, []);
        assert!(matches!(
            &script.batches[0].statements[0],
            Statement::Specialized(statement)
                if matches!(
                    &statement.body,
                    SpecializedBody::Use { database }
                        if database.text == "[BACKUP]"
                )
        ));
        assert_round_trip(delimited_reserved, version);

        let truncate_sql = "TRUNCATE TABLE [db].[schéma].[t]]x];";
        let (script, diagnostics) = parse(truncate_sql, version).expect("TRUNCATE parses");
        assert_eq!(diagnostics, []);
        let Statement::Specialized(statement) = &script.batches[0].statements[0] else {
            panic!("expected typed specialized TRUNCATE");
        };
        assert_eq!(statement.kind(), SpecializedKind::Utility);
        let SpecializedBody::TruncateTable { table, partitions } = &statement.body else {
            panic!("expected a typed table name");
        };
        assert_eq!(*partitions, []);
        assert_eq!(
            table
                .parts
                .iter()
                .map(|part| part.text.as_str())
                .collect::<Vec<_>>(),
            ["[db]", "[schéma]", "[t]]x]"]
        );
        assert!(matches!(
            StatementFingerprint::from(&script.batches[0].statements[0]),
            StatementFingerprint::Specialized {
                tokens,
                command: Some(SpecializedCommandFingerprint::TruncateTable { table, .. }),
                ..
            } if tokens.is_empty()
                && table.parts.iter().map(|part| part.text.as_str()).collect::<Vec<_>>()
                    == ["[db]", "[schéma]", "[t]]x]"]
        ));
        assert_eq!(table.span, tsql_model::Span::new(15, 36).unwrap());
        assert_eq!(
            statement.span,
            tsql_model::Span::new(0, truncate_sql.len()).unwrap()
        );
        assert_eq!(
            HandwrittenGenerator
                .generate(&script, &Dialect::sql_server(version))
                .expect("typed statement generates"),
            truncate_sql
        );
        assert_round_trip(truncate_sql, version);
        assert_round_trip("truncate table dbo.t;", version);

        let mut untyped = script.clone();
        let Statement::Specialized(statement) = &mut untyped.batches[0].statements[0] else {
            panic!("expected specialized statement");
        };
        statement.body = SpecializedBody::Tokens {
            kind: SpecializedKind::Utility,
            tokens: ["TRUNCATE", "TABLE", "dbo", ".", "t", "RUBBISH"]
                .iter()
                .map(|text| tsql_model::SpecializedToken {
                    kind: if *text == "." {
                        tsql_model::SpecializedTokenKind::Punctuation
                    } else {
                        tsql_model::SpecializedTokenKind::Word
                    },
                    text: (*text).to_owned(),
                    span: tsql_model::Span::new(0, 1).unwrap(),
                })
                .collect(),
        };
        assert!(matches!(
            HandwrittenGenerator.generate(&untyped, &Dialect::sql_server(version)),
            Err(EngineError::InvalidInput(_))
        ));
    }
}

#[test]
fn use_and_truncate_reject_malformed_and_unsupported_forms() {
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        for sql in [
            "USE;",
            "USE 123;",
            "USE analytics_db extra;",
            "TRUNCATE rubbish TABLE dbo.t;",
            "TRUNCATE TABLE;",
            "TRUNCATE TABLE dbo.;",
            "TRUNCATE TABLE dbo.t.extra.part;",
            "TRUNCATE TABLE dbo.t rubbish;",
        ] {
            let (script, diagnostics) = parse(sql, version).expect("malformed syntax recovers");
            assert!(
                matches!(script.batches[0].statements[0], Statement::Error { .. }),
                "{sql}"
            );
            assert_eq!(diagnostics.len(), 1, "{sql}");
            assert_eq!(diagnostics[0].code, "PARSER_RECOVERED_ERROR", "{sql}");
            assert_eq!(
                diagnostics[0].span,
                Some(tsql_model::Span::new(0, sql.len()).unwrap()),
                "{sql}"
            );
        }

        let (script, diagnostics) =
            parse("USE BACKUP;", version).expect("reserved word does not become a name");
        assert!(matches!(
            script.batches[0].statements[0],
            Statement::Error { .. }
        ));
        assert_ne!(diagnostics, Vec::new());

        for sql in [
            "TRUNCATE TABLE dbo.t WITH (PARTITIONS);",
            "TRUNCATE TABLE dbo.t WITH (PARTITIONS ());",
            "TRUNCATE TABLE dbo.t WITH (PARTITIONS (1 TO));",
            "TRUNCATE TABLE dbo.t WITH (PARTITIONS (1 TO 2 TO 3));",
            "TRUNCATE TABLE dbo.t WITH (PARTITIONS (1,));",
            "TRUNCATE TABLE dbo.t WITH (PARTITIONS 1);",
            "TRUNCATE TABLE dbo.t WITH (PARTITIONS (1);",
            "TRUNCATE TABLE dbo.t WITH PARTITIONS (1);",
            "TRUNCATE TABLE dbo.t WITH (OTHER);",
            "TRUNCATE TABLE dbo.t WITH ();",
        ] {
            let (script, diagnostics) = parse(sql, version).expect("malformed WITH recovers");
            assert!(
                matches!(script.batches[0].statements[0], Statement::Error { .. }),
                "{sql}"
            );
            assert_eq!(script.batches[0].statements.len(), 1, "{sql}");
            assert!(
                diagnostics
                    .iter()
                    .any(|diagnostic| diagnostic.code == "PARSER_RECOVERED_ERROR"),
                "{sql}: {diagnostics:?}"
            );
        }

        let sql = "TRUNCATE TABLE dbo.t WITH (PARTITIONS (1 TO) SELECT 2;";
        let (script, diagnostics) =
            parse(sql, version).expect("malformed WITH recovery preserves next statement");
        assert!(matches!(
            script.batches[0].statements[0],
            Statement::Error { .. }
        ));
        assert!(matches!(
            script.batches[0].statements[1],
            Statement::Select(_)
        ));
        assert_ne!(diagnostics.len(), 0);
    }
}

#[test]
fn truncate_partitions_are_typed_and_round_trip() {
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        let sql = "TRUNCATE TABLE t WITH (PARTITIONS (1, 2 TO 4));";
        let (script, diagnostics) = parse(sql, version).expect("PARTITIONS parses");
        assert_eq!(diagnostics, []);
        let Statement::Specialized(statement) = &script.batches[0].statements[0] else {
            panic!("expected typed TRUNCATE");
        };
        assert_eq!(statement.kind(), SpecializedKind::Utility);
        assert_eq!(statement.span, tsql_model::Span::new(0, sql.len()).unwrap());
        let SpecializedBody::TruncateTable { partitions, .. } = &statement.body else {
            panic!("expected TRUNCATE TABLE body");
        };
        assert_eq!(partitions.len(), 2);
        assert!(partitions[0].to.is_none());
        assert_eq!(partitions[0].span, tsql_model::Span::new(35, 36).unwrap());
        assert!(partitions[1].to.is_some());
        assert_eq!(partitions[1].span, tsql_model::Span::new(38, 44).unwrap());
        assert_round_trip(sql, version);
        for sql in [
            "truncate table dbo.t with (partitions (@p, 1 + 1 to @q * 2, -3));",
            "TRUNCATE TABLE t WITH (PARTITIONS ((1)));",
            "BEGIN TRUNCATE TABLE t WITH (PARTITIONS (1 TO 2)) END",
            "IF 1 = 1 TRUNCATE TABLE t WITH (PARTITIONS (1)) ELSE USE db",
        ] {
            assert_round_trip(sql, version);
        }
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn specialized_recovery_preserves_following_starters_and_go_batches() {
    for version in [
        SqlServerVersion::SqlServer2022,
        SqlServerVersion::SqlServer2025,
    ] {
        for (next, expected_kind) in [
            (
                "BACKUP DATABASE db TO DISK = 'db.bak';",
                SpecializedKind::BackupRestore,
            ),
            ("DBCC CHECKDB(db);", SpecializedKind::System),
            ("CHECKPOINT 5;", SpecializedKind::System),
            ("SHUTDOWN WITH NOWAIT;", SpecializedKind::System),
            ("ENABLE TRIGGER tr ON TABLE x;", SpecializedKind::Utility),
            ("DISABLE TRIGGER tr ON TABLE x;", SpecializedKind::Utility),
        ] {
            let sql = format!("USE 123\n{next}");
            let (script, diagnostics) = parse(&sql, version).expect("recovery preserves starter");
            assert_eq!(script.batches[0].statements.len(), 2, "{sql}");
            assert!(
                matches!(script.batches[0].statements[0], Statement::Error { .. }),
                "{sql}"
            );
            assert!(
                matches!(
                    &script.batches[0].statements[1],
                    Statement::Specialized(statement)
                        if statement.kind() == expected_kind
                ),
                "{sql}"
            );
            assert_eq!(diagnostics.len(), 1, "{sql}");
        }

        for sql in ["USE USE db;", "TRUNCATE TABLE USE db;"] {
            let (script, diagnostics) =
                parse(sql, version).expect("identifier-classified starter is preserved");
            assert_eq!(script.batches[0].statements.len(), 2, "{sql}");
            assert!(
                matches!(script.batches[0].statements[0], Statement::Error { .. }),
                "{sql}"
            );
            assert!(
                matches!(
                    &script.batches[0].statements[1],
                    Statement::Specialized(statement)
                        if matches!(statement.body, SpecializedBody::Use { .. })
                ),
                "{sql}"
            );
            assert_eq!(diagnostics.len(), 1, "{sql}");
        }

        for next in [
            "ENABLE TRIGGER trg ON dbo.t;",
            "DISABLE TRIGGER trg ON dbo.t;",
        ] {
            let sql = format!("TRUNCATE TABLE {next}");
            let (script, diagnostics) =
                parse(&sql, version).expect("utility starter is not consumed as a table name");
            assert_eq!(script.batches[0].statements.len(), 2, "{sql}");
            assert!(
                matches!(script.batches[0].statements[0], Statement::Error { .. }),
                "{sql}"
            );
            assert!(
                matches!(
                    &script.batches[0].statements[1],
                    Statement::Specialized(statement)
                        if statement.kind() == SpecializedKind::Utility
                ),
                "{sql}"
            );
            assert_eq!(diagnostics.len(), 1, "{sql}");

            let sql = format!("USE enable\n{next}");
            let (script, diagnostics) =
                parse(&sql, version).expect("nonreserved database name precedes utility starter");
            assert_eq!(script.batches[0].statements.len(), 2, "{sql}");
            assert!(
                matches!(
                    &script.batches[0].statements[0],
                    Statement::Specialized(statement)
                        if matches!(
                            &statement.body,
                            SpecializedBody::Use { database }
                                if database.text.eq_ignore_ascii_case("enable")
                        )
                ),
                "{sql}"
            );
            assert!(
                matches!(
                    &script.batches[0].statements[1],
                    Statement::Specialized(statement)
                        if statement.kind() == SpecializedKind::Utility
                ),
                "{sql}"
            );
            assert_eq!(diagnostics, [], "{sql}");
        }

        let sql = "USE 123\nWITH c AS (SELECT 1 AS x) SELECT x FROM c;";
        let (script, diagnostics) =
            parse(sql, version).expect("recovery preserves a following CTE");
        assert!(script.batches[0].statements.len() >= 2);
        assert!(matches!(
            script.batches[0].statements[0],
            Statement::Error { .. }
        ));
        assert!(matches!(
            script.batches[0].statements[1],
            Statement::Select(_)
        ));
        assert_eq!(diagnostics.len(), 1);

        for sql in ["USE\nGO\nSELECT 1;", "TRUNCATE TABLE\nGO\nSELECT 1;"] {
            let (script, diagnostics) = parse(sql, version).expect("line-leading GO is preserved");
            assert_eq!(script.batches.len(), 2, "{sql}");
            assert!(
                matches!(script.batches[0].statements[0], Statement::Error { .. }),
                "{sql}"
            );
            assert!(
                script.batches[1]
                    .statements
                    .iter()
                    .any(|statement| matches!(statement, Statement::Select(_))),
                "{sql}"
            );
            assert_eq!(diagnostics.len(), 1, "{sql}");
        }

        let sql = "TRUNCATE rubbish TABLE dbo.t\nGO\nSELECT 2;";
        let (script, diagnostics) = parse(sql, version).expect("GO recovery is preserved");
        assert_eq!(script.batches.len(), 2);
        assert!(matches!(
            script.batches[0].statements[0],
            Statement::Error { .. }
        ));
        assert!(matches!(
            script.batches[1].statements[0],
            Statement::Select(_)
        ));
        assert_eq!(diagnostics.len(), 1);

        let sql = "TRUNCATE TABLE USE db\nGO\nSELECT 2;";
        let (script, diagnostics) =
            parse(sql, version).expect("required-name recovery preserves GO");
        assert_eq!(script.batches.len(), 2);
        assert_eq!(script.batches[0].statements.len(), 2);
        assert!(matches!(
            script.batches[0].statements[0],
            Statement::Error { .. }
        ));
        assert!(matches!(
            script.batches[0].statements[1],
            Statement::Specialized(_)
        ));
        assert!(matches!(
            script.batches[1].statements[0],
            Statement::Select(_)
        ));
        assert_eq!(diagnostics.len(), 1);
    }
}
