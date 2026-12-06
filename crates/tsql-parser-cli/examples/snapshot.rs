use std::{env, fs};

use tsql_differential::{NormalizedObservation, TokenFingerprint};
use tsql_parser::{Dialect, HandwrittenParser, Lexer, Parser, Source, SqlServerVersion, TsqlLexer};

fn main() {
    let path = env::args().nth(1).expect("snapshot SQL path");
    let sql = fs::read_to_string(&path).expect("read SQL");
    let source = Source::new(path.clone(), path, sql);
    let dialect = Dialect::sql_server(SqlServerVersion::SqlServer2025);
    let lexed = TsqlLexer.lex(&source, &dialect).expect("lex");
    let tokens = lexed.tokens.iter().map(TokenFingerprint::from).collect();
    let observation = if lexed
        .tokens
        .iter()
        .all(|token| token.kind != tsql_parser::TokenKind::Unknown)
    {
        let parsed = HandwrittenParser
            .parse(&source, &dialect, lexed)
            .expect("parse");
        NormalizedObservation::from_parse(&parsed, tokens)
    } else {
        NormalizedObservation::from_lexical_failure(&lexed)
    };
    println!(
        "{{\"sha256\":\"{}\",\"observation\":{}}}",
        observation.sha256().expect("hash"),
        serde_json::to_string_pretty(&observation).expect("serialize")
    );
}
