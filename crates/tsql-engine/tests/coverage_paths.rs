use tsql_api::{Generator, Lexer, Parser};
use tsql_engine::{HandwrittenGenerator, HandwrittenParser};
use tsql_lexer::TsqlLexer;
use tsql_model::{Dialect, Source, SqlServerVersion};

fn parse(sql: &str) -> Result<tsql_api::ParseOutput, tsql_api::EngineError> {
    let source = Source::new("coverage", "coverage.sql", sql);
    let dialect = Dialect::sql_server(SqlServerVersion::SqlServer2025);
    let lexed = TsqlLexer.lex(&source, &dialect)?;
    HandwrittenParser.parse(&source, &dialect, lexed)
}

#[test]
fn alternate_ddl_forms_cover_reachable_action_and_option_variants() {
    for sql in [
        "CREATE SCHEMA report AUTHORIZATION dbo",
        "DROP SCHEMA report",
        "DROP TABLE IF EXISTS dbo.t, dbo.u",
        "ALTER SCHEMA report TRANSFER OBJECT::dbo.old_view",
        "ALTER SCHEMA report TRANSFER TYPE::dbo.old_type",
        "CREATE TABLE dbo.t(id int IDENTITY(1, 2) NOT NULL COLLATE Latin1_General_CI_AS CONSTRAINT pk PRIMARY KEY, code varchar(MAX) NULL, CONSTRAINT uq UNIQUE NONCLUSTERED (code DESC), CONSTRAINT fk FOREIGN KEY(id) REFERENCES dbo.parent(id) ON DELETE CASCADE, CONSTRAINT ck CHECK(id > 0), PERIOD FOR SYSTEM_TIME(start_time, end_time))",
        "ALTER TABLE dbo.t ADD extra int, CONSTRAINT ck_extra CHECK(extra > 0)",
        "ALTER TABLE dbo.t ALTER COLUMN extra bigint NOT NULL",
        "ALTER TABLE dbo.t DROP COLUMN extra, removed",
        "ALTER TABLE dbo.t DROP CONSTRAINT ck_extra, pk",
        "ALTER TABLE dbo.t ADD CONSTRAINT ck_extra CHECK(extra > 0)",
        "ALTER TABLE dbo.t WITH NOCHECK CHECK CONSTRAINT ck_extra",
        "ALTER TABLE dbo.t WITH CHECK CHECK CONSTRAINT ck_extra",
        "CREATE TABLE dbo.row_options(id uniqueidentifier ROWGUIDCOL NOT NULL, note varchar(MAX) SPARSE NULL)",
        "CREATE TABLE dbo.foreign_rows(id int, parent_id int, CONSTRAINT fk FOREIGN KEY(parent_id) REFERENCES dbo.parent(id) ON DELETE SET NULL)",
        "CREATE TABLE dbo.no_action_rows(id int, CONSTRAINT fk FOREIGN KEY(id) REFERENCES dbo.parent(id) ON UPDATE NO ACTION)",
        "CREATE TABLE dbo.storage_rows(id int) ON [PRIMARY] TEXTIMAGE_ON [PRIMARY] FILESTREAM_ON [STREAM]",
        "CREATE UNIQUE CLUSTERED INDEX ix_t_id ON dbo.t(id DESC, code ASC) INCLUDE(active) WHERE id > 0 WITH (PAD_INDEX = OFF, ONLINE = ON)",
        "ALTER INDEX ix_t_id ON dbo.t REORGANIZE WITH (LOB_COMPACTION = ON)",
        "ALTER INDEX ix_t_id ON dbo.t DISABLE",
        "ALTER INDEX ix_t_id ON dbo.t RESUME",
        "ALTER INDEX ix_t_id ON dbo.t PAUSE",
        "ALTER INDEX ix_t_id ON dbo.t ABORT",
        "DROP INDEX IF EXISTS ix_t_id ON dbo.t, ix_t_code",
        "DROP INDEX ix_t_id",
        "DROP INDEX ix_t_id ON dbo.t(id, code)",
        "CREATE VIEW dbo.v(x) WITH SCHEMABINDING AS SELECT id FROM dbo.t",
        "CREATE VIEW dbo.v_cte AS WITH q AS (SELECT id FROM dbo.t) SELECT id FROM q",
        "ALTER VIEW dbo.v AS SELECT id FROM dbo.t",
        "DROP VIEW IF EXISTS dbo.v",
        "CREATE SYNONYM dbo.s FOR dbo.t",
        "DROP SYNONYM IF EXISTS dbo.s",
        "DROP VIEW IF EXISTS dbo.v",
        "CREATE SEQUENCE dbo.seq AS decimal(10, 0) START WITH 2 INCREMENT BY 3 MINVALUE 1 MAXVALUE 10 CYCLE CACHE 4",
        "ALTER SEQUENCE dbo.seq RESTART WITH 8 INCREMENT BY 1 NO CYCLE NO CACHE",
        "DROP SEQUENCE IF EXISTS dbo.seq",
        "CREATE FUNCTION dbo.f(@x int = 1) RETURNS int AS BEGIN RETURN @x + 1; END",
        "CREATE FUNCTION dbo.f_table() RETURNS TABLE(id int, value varchar(10)) AS BEGIN RETURN; END",
        "CREATE FUNCTION dbo.f_cte(@x int) RETURNS int WITH SCHEMABINDING AS RETURN SELECT @x",
        "CREATE PROCEDURE dbo.p(@rows dbo.table_type READONLY) AS RETURN",
        "DROP PROCEDURE IF EXISTS dbo.p, dbo.q",
        "DROP FUNCTION IF EXISTS dbo.f",
        "DROP TRIGGER IF EXISTS dbo.tr",
        "DROP TRIGGER dbo.server_trigger ON ALL SERVER",
        "DROP TRIGGER dbo.database_trigger ON DATABASE",
        "CREATE OR ALTER PROCEDURE dbo.p AS RETURN",
        "CREATE TRIGGER dbo.db_trigger ON DATABASE FOR CREATE_TABLE AS RETURN",
        "CREATE TRIGGER dbo.server_trigger ON ALL SERVER FOR CREATE_TABLE AS RETURN",
        "CREATE TRIGGER dbo.instead_trigger ON dbo.t INSTEAD OF INSERT AS RETURN",
        "CREATE TRIGGER dbo.encrypted_trigger ON dbo.t WITH ENCRYPTION FOR INSERT AS RETURN",
        "CREATE TRIGGER dbo.qualified_trigger ON dbo.t FOR INSERT, UPDATE, DELETE AS RETURN",
        "CREATE TYPE dbo.alias_type FROM varchar(20)",
        "CREATE TYPE dbo.null_alias FROM int NULL",
        "CREATE TYPE dbo.not_null_alias FROM int NOT NULL",
        "CREATE TYPE dbo.table_type AS TABLE(id int NOT NULL, CONSTRAINT pk PRIMARY KEY(id))",
        "DROP TYPE IF EXISTS dbo.table_type",
        "CREATE USER report_user FROM LOGIN report_login WITH DEFAULT_SCHEMA = dbo",
        "ALTER LOGIN report_login WITH PASSWORD = 'new-secret', DEFAULT_DATABASE = master, CHECK_POLICY = OFF",
        "CREATE LOGIN report_login FOR report_user",
        "CREATE CERTIFICATE sales_certificate FROM FILE = 'certificate.cer'",
        "DROP USER IF EXISTS report_user",
        "DROP ROLE IF EXISTS dbo.reader",
        "DROP APPLICATION ROLE IF EXISTS dbo.app_role",
        "DROP LOGIN IF EXISTS report_login",
        "DROP CERTIFICATE IF EXISTS sales_certificate",
        "DROP SYMMETRIC KEY IF EXISTS sales_key",
        "DROP ASYMMETRIC KEY IF EXISTS sales_asymmetric_key",
    ] {
        let parsed = parse(sql).unwrap_or_else(|error| panic!("{sql}: {error}"));
        assert_eq!(parsed.diagnostics, [], "{sql}: {:?}", parsed.diagnostics);
        HandwrittenGenerator
            .generate(
                &parsed.script,
                &Dialect::sql_server(SqlServerVersion::SqlServer2025),
            )
            .expect("supported alternate DDL generates");
    }
}

#[test]
fn malformed_ddl_variants_recover_or_fail_explicitly() {
    for sql in [
        "CREATE OR VIEW dbo.v AS SELECT 1",
        "CREATE UNIQUE VIEW dbo.v AS SELECT 1",
        "CREATE CLUSTERED TABLE dbo.t(id int)",
        "DROP TABLE",
        "DROP TABLE dbo.a,",
        "CREATE SCHEMA",
        "ALTER SCHEMA dbo",
        "CREATE TABLE",
        "CREATE TABLE dbo.t()",
        "ALTER TABLE dbo.t",
        "CREATE INDEX",
        "ALTER INDEX",
        "DROP INDEX",
        "CREATE VIEW dbo.v SELECT 1",
        "CREATE SYNONYM dbo.s",
        "CREATE SEQUENCE dbo.s AS",
        "CREATE PROCEDURE dbo.p AS",
        "CREATE FUNCTION dbo.f()",
        "CREATE FUNCTION dbo.f() RETURNS TABLE AS RETURN",
        "CREATE TRIGGER dbo.tr ON dbo.t FOR INSERT AS",
        "CREATE TYPE dbo.t AS TABLE()",
        "GRANT SELECT",
        "DROP APPLICATION ROLE",
        "CREATE LOGIN AS report_login",
        "CREATE CERTIFICATE sales_certificate WITH PRIVATE KEY (FILE = 'private.key', DECRYPTION BY PASSWORD = 'secret')",
        "ALTER TABLE dbo.t ADD (first int, second int) ALTER COLUMN second bigint",
        "ALTER ROLE",
    ] {
        let outcome = parse(sql);
        assert!(
            outcome.is_err()
                || outcome
                    .as_ref()
                    .is_ok_and(|parsed| !parsed.diagnostics.is_empty()),
            "{sql} unexpectedly parsed without recovery diagnostics"
        );
    }
}

#[test]
fn expression_dml_and_cursor_variants_cover_remaining_dispatch_branches() {
    for sql in [
        "SELECT CAST(1 AS DOUBLE PRECISION), CAST('x' AS CHARACTER VARYING(10)), CAST('x' AS NATIONAL CHAR(4)), CAST('<x/>' AS XML(CONTENT dbo.typed_xml))",
        "SELECT CAST(1 AS JSON), CAST(1 AS vector(3, float32))",
        "SELECT f(ALL 1), f(DISTINCT 2), f(), t.* FROM dbo.t AS t",
        "SELECT OPENROWSET(BULK 'file.dat', SINGLE_CLOB) bulk_value",
        "SELECT 1 WHERE 1 NOT IN (2) AND 1 NOT BETWEEN 2 AND 3 AND 1 NOT LIKE 'x' AND NOT EXISTS(SELECT 1) AND 1 IS NULL",
        "SELECT SUM(value) OVER (PARTITION BY kind ORDER BY id ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) FROM dbo.t",
        "UPDATE @target SET a /= 2, b %= 3, c &= 4, d |= 5, e ^= 6",
        "UPDATE dbo.t SET a = DEFAULT WHERE id = 1",
        "DECLARE c CURSOR GLOBAL SCROLL READ_ONLY FOR SELECT id FROM dbo.t; FETCH PRIOR FROM c; FETCH FIRST FROM c; FETCH LAST FROM c; FETCH RELATIVE 2 FROM c INTO @id;",
        "SAVE TRANSACTION checkpoint_name; SAVE TRAN checkpoint_short;",
        "EXECUTE (@statement) AT linked_server; EXECUTE @status = dbo.p @input OUTPUT, DEFAULT;",
        "WITH q(x, y) AS (SELECT a, b FROM dbo.source) SELECT a, b, c = a + b FROM q a, dbo.other b, dbo.third c GROUP BY a, b, c HAVING COUNT(*) > 1 UNION ALL SELECT 1, 2, 3 ORDER BY 1, 2, 3 OFFSET 1 ROWS FETCH NEXT 2 ROWS ONLY OPTION (HASH JOIN, MAXDOP 2, RECOMPILE)",
        "INSERT dbo.target(a, b, c) OUTPUT inserted.a, inserted.b, inserted.c INTO dbo.audit(a, b, c) VALUES (1, 2, 3), (4, 5, 6) OPTION (HASH JOIN, RECOMPILE)",
        "UPDATE TOP (2) PERCENT dbo.target WITH (UPDLOCK) SET a = 1, b += 2, c -= 3 OUTPUT inserted.a, deleted.b INTO dbo.audit(a, b) FROM dbo.a, dbo.b WHERE dbo.a.id = dbo.b.id OPTION (HASH JOIN, RECOMPILE)",
        "DELETE TOP (2) PERCENT FROM dbo.target WITH (ROWLOCK) OUTPUT deleted.a, deleted.b, deleted.c INTO dbo.audit(a, b, c) FROM dbo.a, dbo.b WHERE dbo.a.id = dbo.b.id OPTION (HASH JOIN, RECOMPILE)",
    ] {
        let parsed = parse(sql).unwrap_or_else(|error| panic!("{sql}: {error}"));
        assert_eq!(parsed.diagnostics, [], "{sql}: {:?}", parsed.diagnostics);
        HandwrittenGenerator
            .generate(
                &parsed.script,
                &Dialect::sql_server(SqlServerVersion::SqlServer2025),
            )
            .unwrap_or_else(|error| panic!("{sql}: {error}"));
    }

    for sql in [
        "SELECT CAST(1 AS XML(CONTENT)",
        "SELECT f(ALL)",
        "SELECT f(DISTINCT)",
        "SELECT SUM(value) OVER (ROWS UNBOUNDED NOPE)",
        "UPDATE @target SET",
        "FETCH RELATIVE FROM c",
        "EXECUTE @status =",
        "SELECT",
        "SELECT TOP () 1",
        "SELECT TOP (1 1",
        "SELECT 1 AS",
        "SELECT alias =",
        "WITH q AS () SELECT 1",
        "WITH q(1) AS (SELECT 1) SELECT 1",
        "SELECT * FROM",
        "SELECT * FROM (a",
        "SELECT * FROM a JOIN b",
        "SELECT 1 GROUP a",
        "SELECT 1 OFFSET ROWS",
        "SELECT 1 FOR XML RAW(",
        "SELECT 1 OPTION (MAXDOP)",
        "INSERT dbo.t",
        "INSERT dbo.t VALUES ()",
        "INSERT dbo.t OUTPUT",
        "INSERT dbo.t EXECUTE",
        "DECLARE",
        "DECLARE @value",
        "DECLARE c CURSOR",
        "SET",
        "PRINT",
        "IF",
        "WHILE",
        "BEGIN TRY END TRY",
        "THROW 50000",
        "RAISERROR",
        "EXECUTE",
        "WAITFOR",
        "GOTO",
        "UPDATE TOP (1) WITH TIES dbo.t SET a = 1",
        "UPDATE",
        "UPDATE dbo.t",
        "UPDATE dbo.t SET",
        "UPDATE dbo.t SET a",
        "UPDATE dbo.t SET a =",
        "UPDATE dbo.t SET a = 1 CURRENT OF c",
        "UPDATE dbo.t SET a = 1 WHERE CURRENT OF c",
        "DELETE",
        "DELETE FROM",
        "DELETE FROM dbo.t CURRENT OF c",
        "DELETE FROM dbo.t WHERE CURRENT OF c",
    ] {
        let outcome = parse(sql);
        assert!(
            outcome.is_err()
                || outcome
                    .as_ref()
                    .is_ok_and(|parsed| !parsed.diagnostics.is_empty()),
            "{sql} unexpectedly parsed without recovery diagnostics"
        );
    }
}
