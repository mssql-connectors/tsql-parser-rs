use std::time::{Duration, Instant};
use tsql_api::{walk_script, AstVisitor, EngineError, Generator, Lexer, Parser};
use tsql_differential::StatementFingerprint;
use tsql_engine::{HandwrittenGenerator, HandwrittenParser};
use tsql_lexer::TsqlLexer;
use tsql_model::{
    Dialect, Source, SpecializedKind, SqlServerVersion, Statement, TableConstraintKind,
    TableElement,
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
    }

    impl AstVisitor for Counter {
        fn visit_specialized_statement(&mut self, _statement: &tsql_model::SpecializedStatement) {
            self.specialized += 1;
        }

        fn visit_specialized_token(&mut self, _token: &tsql_model::SpecializedToken) {
            self.tokens += 1;
        }

        fn visit_table_constraint(&mut self, constraint: &tsql_model::TableConstraint) {
            if matches!(constraint.kind, TableConstraintKind::Connection { .. }) {
                self.connections += 1;
            }
        }
    }

    let (script, diagnostics) = parse(
        "USE db; CREATE TABLE e (id int, CONSTRAINT ec CONNECTION (n TO n)) AS EDGE; SELECT 1 WHERE MATCH (n-(e)->n);",
        SqlServerVersion::SqlServer2025,
    )
    .expect("combined script parses");
    assert_eq!(diagnostics, []);
    let mut visitor = Counter::default();
    walk_script(&mut visitor, &script);
    assert_eq!(visitor.specialized, 1);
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
        Statement::Specialized(ref statement) if statement.kind == SpecializedKind::Database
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
