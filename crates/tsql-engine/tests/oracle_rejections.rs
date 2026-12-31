//! Forms rejected by `ScriptDom` 180.154.0 and `SQL Server`; the first parser
//! diagnostic must sit at the `ScriptDom` error offset.

use tsql_api::{Lexer, Parser};
use tsql_engine::HandwrittenParser;
use tsql_lexer::TsqlLexer;
use tsql_model::{Dialect, Source, SqlServerVersion};

// A recovered statement at offset 0 only marks the statement; the specific
// diagnostic carries the offset ScriptDom reports.
fn first_error_offset(sql: &str) -> Option<usize> {
    let source = Source::new("oracle-rejections", "case.sql", sql);
    let dialect = Dialect::sql_server(SqlServerVersion::SqlServer2025);
    let lexed = TsqlLexer.lex(&source, &dialect).expect("source lexes");
    let output = HandwrittenParser
        .parse(&source, &dialect, lexed)
        .expect("parser recovers");
    output
        .diagnostics
        .iter()
        .filter_map(|diagnostic| {
            diagnostic
                .span
                .map(|span| (diagnostic.code.as_str(), span.start))
        })
        .filter(|(code, start)| *code != "PARSER_RECOVERED_ERROR" || *start != 0)
        .map(|(_, start)| start)
        .min()
}

#[test]
fn invalid_forms_are_rejected_at_the_scriptdom_offset() {
    for (sql, offset) in [
        (
            "CREATE SCHEMA reporting AUTHORIZATION dbo;\nALTER SCHEMA reporting TRANSFER OBJECT::dbo.t;",
            43,
        ),
        ("SELECT 1;\nCREATE SCHEMA reporting;", 10),
        ("CREATE SCHEMA a CREATE INDEX i ON a.t (id);", 16),
        ("ALTER SCHEMA r TRANSFER TABLE dbo.t;", 24),
        ("ALTER SCHEMA r TRANSFER VIEW dbo.v;", 24),
        ("ALTER SCHEMA r TRANSFER TYPE dbo.t;", 29),
        ("ALTER SCHEMA r TRANSFER OBJECT dbo.t;", 31),
        (
            "INSERT dbo.events(name)\nOUTPUT event_id = inserted.id\nINTO dbo.event_log(event_id)\nVALUES ('started');",
            31,
        ),
        ("UPDATE dbo.t SET a = 1 OUTPUT a = inserted.id;", 30),
        (
            "MERGE INTO dbo.target AS target WITH (HOLDLOCK)\nUSING dbo.s ON target.id = s.id\nWHEN MATCHED THEN DELETE;",
            32,
        ),
        ("UPDATE dbo.balance AS b SET x = 1;", 19),
        ("UPDATE dbo.t x SET a = 1;", 13),
        ("UPDATE dbo.t WITH (ROWLOCK) x SET a = 1;", 28),
        ("DELETE FROM dbo.t AS x WHERE x.id = 1;", 18),
        ("EXECUTE dbo.p @id = 7, 5;", 23),
        ("INSERT t EXEC p @a = 1, 2;", 24),
        ("EXEC p @a = 1, @b OUTPUT;", 15),
        ("EXECUTE dbo.remote_job @id = 7 AT Linked01;", 31),
        ("EXECUTE dbo.p 5 AT L;", 16),
    ] {
        assert_eq!(first_error_offset(sql), Some(offset), "{sql}");
    }
}

#[test]
fn valid_neighbours_are_accepted() {
    for sql in [
        "ALTER SCHEMA r TRANSFER OBJECT::dbo.t;",
        "ALTER SCHEMA r TRANSFER object :: dbo.t;",
        "ALTER SCHEMA r TRANSFER TYPE::dbo.t;",
        "ALTER SCHEMA r TRANSFER XML SCHEMA COLLECTION::dbo.t;",
        "ALTER SCHEMA r TRANSFER dbo.t;",
        "SELECT 1;\nGO\nCREATE SCHEMA a;\nGO",
        "CREATE SCHEMA a AUTHORIZATION b CREATE TABLE a.t (id int) GRANT SELECT ON a.t TO u;",
        "SET NOCOUNT ON; ALTER SCHEMA a TRANSFER b.c;",
        "INSERT t OUTPUT inserted.id AS event_id INTO x(event_id) VALUES (1);",
        "MERGE dbo.t WITH (HOLDLOCK) AS x USING s ON 1=1 WHEN MATCHED THEN DELETE;",
        "MERGE dbo.t WITH (HOLDLOCK) x USING s ON 1=1 WHEN MATCHED THEN DELETE;",
        "MERGE dbo.t x USING s ON 1=1 WHEN MATCHED THEN DELETE;",
        "UPDATE TOP (4) PERCENT b WITH (ROWLOCK) SET x = 1 FROM dbo.balance AS b;",
        "DELETE x FROM dbo.t AS x WHERE x.id = 1;",
        "EXEC p 5, @id = 7;",
        "EXEC p @a OUTPUT, @b = 1;",
        "EXEC ('x') AT L;",
        "EXEC (@v) AT L;",
        "INSERT t EXEC ('x') AT L;",
    ] {
        assert_eq!(first_error_offset(sql), None, "{sql}");
    }
}
