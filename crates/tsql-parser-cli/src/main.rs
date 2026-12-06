use std::{env, process::ExitCode};

use tsql_parser::{Dialect, Source, SqlServerVersion, TsqlParser};

fn main() -> ExitCode {
    let Some(sql) = env::args().nth(1) else {
        eprintln!("usage: tsql-parser-cli <T-SQL>");
        return ExitCode::from(2);
    };

    let parser = TsqlParser::unsupported();
    let source = Source::new("cli", "stdin", sql);
    let dialect = Dialect::sql_server(SqlServerVersion::SqlServer2025);

    match parser.parse(&source, &dialect) {
        Ok(output) => {
            eprintln!(
                "unexpected success with {} statements",
                output.script.statements.len()
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
