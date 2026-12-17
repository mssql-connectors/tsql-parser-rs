use tsql_parser::{
    walk_script, AstVisitor, Dialect, HandwrittenGenerator, HandwrittenParser, Identifier, Lexer,
    Source, SqlServerVersion, TsqlLexer, TsqlParser,
};

#[derive(Default)]
struct IdentifierCounter(usize);

impl AstVisitor for IdentifierCounter {
    fn visit_identifier(&mut self, _identifier: &Identifier) {
        self.0 += 1;
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let sql = "SELECT id, 'quoted' AS note FROM dbo.items;";
    let source = Source::new("example", "query.sql", sql);
    let dialect = Dialect::sql_server(SqlServerVersion::SqlServer2025);

    let lexed = TsqlLexer.lex(&source, &dialect)?;
    let reconstructed: String = lexed
        .tokens
        .iter()
        .flat_map(|token| {
            token
                .leading_trivia
                .iter()
                .map(|trivia| trivia.text.as_str())
                .chain(std::iter::once(token.text.as_str()))
        })
        .collect();
    assert_eq!(reconstructed, sql);

    let parser = TsqlParser::default();
    let parsed = parser.parse(&source, &dialect)?;
    assert_eq!(parsed.diagnostics.len(), 0);

    let mut visitor = IdentifierCounter::default();
    walk_script(&mut visitor, &parsed.script);
    assert!(visitor.0 >= 3);

    let recovered = parser.parse(
        &Source::new("recovery", "malformed.sql", "SELECT ;"),
        &dialect,
    )?;
    assert!(recovered
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.code == "PARSER_EXPECTED_EXPRESSION"));

    let generated = parser.generate(&parsed.script, &dialect)?;
    let reparsed = parser.parse(
        &Source::new("round-trip", "generated.sql", generated.clone()),
        &dialect,
    )?;
    assert_eq!(reparsed.diagnostics.len(), 0);
    assert_eq!(parser.generate(&reparsed.script, &dialect)?, generated);

    let injected = TsqlParser::with_stages(
        Box::new(TsqlLexer),
        Box::new(HandwrittenParser),
        Box::new(HandwrittenGenerator),
    );
    assert_eq!(injected.stage_names(), parser.stage_names());

    println!("{generated}");
    Ok(())
}
