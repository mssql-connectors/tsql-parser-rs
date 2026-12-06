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
        "ALTER SCHEMA report TRANSFER VIEW dbo.old_view",
        "ALTER SCHEMA report TRANSFER TYPE dbo.old_type",
        "CREATE TABLE dbo.t(id int IDENTITY(1, 2) NOT NULL COLLATE Latin1_General_CI_AS CONSTRAINT pk PRIMARY KEY, code varchar(MAX) NULL, CONSTRAINT uq UNIQUE NONCLUSTERED (code DESC), CONSTRAINT fk FOREIGN KEY(id) REFERENCES dbo.parent(id) ON DELETE CASCADE, CONSTRAINT ck CHECK(id > 0), PERIOD FOR SYSTEM_TIME(start_time, end_time))",
        "ALTER TABLE dbo.t ADD extra int, CONSTRAINT ck_extra CHECK(extra > 0)",
        "ALTER TABLE dbo.t ALTER COLUMN extra bigint NOT NULL",
        "ALTER TABLE dbo.t DROP COLUMN extra, removed",
        "ALTER TABLE dbo.t DROP CONSTRAINT ck_extra, pk",
        "ALTER TABLE dbo.t ADD CONSTRAINT ck_extra CHECK(extra > 0)",
        "ALTER TABLE dbo.t WITH NOCHECK CHECK CONSTRAINT ck_extra",
        "CREATE UNIQUE CLUSTERED INDEX ix_t_id ON dbo.t(id DESC, code ASC) INCLUDE(active) WHERE id > 0 WITH (PAD_INDEX = OFF, ONLINE = ON)",
        "ALTER INDEX ix_t_id ON dbo.t REORGANIZE WITH (LOB_COMPACTION = ON)",
        "ALTER INDEX ix_t_id ON dbo.t DISABLE",
        "ALTER INDEX ix_t_id ON dbo.t RESUME",
        "ALTER INDEX ix_t_id ON dbo.t PAUSE",
        "ALTER INDEX ix_t_id ON dbo.t ABORT",
        "DROP INDEX IF EXISTS ix_t_id ON dbo.t, ix_t_code",
        "CREATE VIEW dbo.v(x) WITH SCHEMABINDING AS SELECT id FROM dbo.t",
        "ALTER VIEW dbo.v AS SELECT id FROM dbo.t",
        "DROP VIEW IF EXISTS dbo.v",
        "CREATE SYNONYM dbo.s FOR dbo.t",
        "DROP SYNONYM IF EXISTS dbo.s",
        "CREATE SEQUENCE dbo.seq AS decimal(10, 0) START WITH 2 INCREMENT BY 3 MINVALUE 1 MAXVALUE 10 CYCLE CACHE 4",
        "ALTER SEQUENCE dbo.seq RESTART WITH 8 INCREMENT BY 1 NO CYCLE NO CACHE",
        "DROP SEQUENCE IF EXISTS dbo.seq",
        "CREATE FUNCTION dbo.f(@x int = 1) RETURNS int AS BEGIN RETURN @x + 1; END",
        "CREATE FUNCTION dbo.f_table() RETURNS TABLE(id int, value varchar(10)) AS BEGIN RETURN; END",
        "DROP PROCEDURE IF EXISTS dbo.p, dbo.q",
        "DROP FUNCTION IF EXISTS dbo.f",
        "CREATE TYPE dbo.alias_type FROM varchar(20)",
        "CREATE TYPE dbo.table_type AS TABLE(id int NOT NULL, CONSTRAINT pk PRIMARY KEY(id))",
        "DROP TYPE IF EXISTS dbo.table_type",
        "CREATE USER report_user FROM LOGIN report_login WITH DEFAULT_SCHEMA = dbo",
        "ALTER LOGIN report_login WITH PASSWORD = 'new-secret', DEFAULT_DATABASE = master, CHECK_POLICY = OFF",
        "DROP USER IF EXISTS report_user",
    ] {
        let parsed = parse(sql).expect("supported alternate DDL parses");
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
