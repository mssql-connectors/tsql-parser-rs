pub use tsql_api::{
    walk_script, AstVisitor, EngineError, Generator, LexOutput, Lexer, ParseOutput, Parser,
};
pub use tsql_engine::{
    Engine, HandwrittenParser, UnsupportedGenerator, UnsupportedLexer, UnsupportedParser,
};
pub use tsql_lexer::TsqlLexer;
pub use tsql_model::{
    BinaryOperator, Diagnostic, DiagnosticSeverity, Dialect, Expression, Identifier, Literal,
    LiteralKind, Name, OrderByItem, Script, SelectItem, SelectStatement, Source, SourceId, Span,
    SqlServerVersion, Statement, Token, TokenKind, Trivia, TriviaKind, UnaryOperator,
};

pub struct TsqlParser {
    engine: Engine,
}

impl TsqlParser {
    #[must_use]
    pub fn with_default_lexer() -> Self {
        Self::with_lexer(Box::new(TsqlLexer))
    }

    #[must_use]
    pub fn with_plugins(lexer: Box<dyn Lexer>, parser: Box<dyn Parser>) -> Self {
        Self {
            engine: Engine::new(lexer, parser),
        }
    }

    #[must_use]
    pub fn unsupported() -> Self {
        Self {
            engine: Engine::unsupported(),
        }
    }

    #[must_use]
    pub fn with_lexer(lexer: Box<dyn Lexer>) -> Self {
        Self {
            engine: Engine::new(lexer, Box::new(HandwrittenParser)),
        }
    }

    /// Parses source text with the configured plugins.
    ///
    /// # Errors
    ///
    /// Returns the first lexer or parser error. The default plugins deliberately
    /// return an unsupported error.
    pub fn parse(&self, source: &Source, dialect: &Dialect) -> Result<ParseOutput, EngineError> {
        self.engine.parse(source, dialect)
    }

    #[must_use]
    pub fn stage_names(&self) -> (&str, &str) {
        self.engine.stage_names()
    }
}

impl Default for TsqlParser {
    fn default() -> Self {
        Self::with_default_lexer()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Dialect, HandwrittenParser, LexOutput, Lexer, Source, Span, SqlServerVersion, Token,
        TokenKind, TsqlParser,
    };
    use crate::{EngineError, Statement};

    struct SelectOneLexer;

    impl Lexer for SelectOneLexer {
        fn name(&self) -> &'static str {
            "select-one"
        }

        fn lex(&self, source: &Source, _dialect: &Dialect) -> Result<LexOutput, EngineError> {
            Ok(LexOutput {
                tokens: vec![
                    Token {
                        kind: TokenKind::Keyword,
                        span: Span::new(0, 6).expect("SELECT span is valid"),
                        text: "SELECT".to_owned(),
                        leading_trivia: Vec::new(),
                    },
                    Token {
                        kind: TokenKind::Number,
                        span: Span::new(7, 8).expect("number span is valid"),
                        text: "1".to_owned(),
                        leading_trivia: Vec::new(),
                    },
                    Token {
                        kind: TokenKind::Eof,
                        span: Span::empty(source.text.len()),
                        text: String::new(),
                        leading_trivia: Vec::new(),
                    },
                ],
                diagnostics: Vec::new(),
            })
        }
    }

    #[test]
    fn facade_preserves_the_explicit_unsupported_contract() {
        let parser = TsqlParser::unsupported();
        let error = parser
            .parse(
                &Source::new("facade", "query.sql", "SELECT 1;"),
                &Dialect::sql_server(SqlServerVersion::SqlServer2025),
            )
            .expect_err("the bootstrap must not fabricate a parse");

        assert_eq!(error, EngineError::Unsupported("lexer"));
        assert_eq!(parser.stage_names(), ("lexer", "parser"));
    }

    #[test]
    fn default_facade_uses_the_concrete_lexer() {
        let parser = TsqlParser::default();
        let output = parser
            .parse(
                &Source::new("facade", "query.sql", "SELECT 1;"),
                &Dialect::sql_server(SqlServerVersion::SqlServer2025),
            )
            .expect("the default facade composes concrete plugins");

        assert!(matches!(
            output.script.statements.as_slice(),
            [Statement::Select(_)]
        ));
        assert_eq!(
            parser.stage_names(),
            ("handwritten-lexer", "handwritten-pratt")
        );
    }

    #[test]
    fn facade_composes_a_custom_lexer_with_the_handwritten_parser() {
        let parser = TsqlParser::with_lexer(Box::new(SelectOneLexer));
        let output = parser
            .parse(
                &Source::new("facade", "query.sql", "SELECT 1"),
                &Dialect::sql_server(SqlServerVersion::SqlServer2025),
            )
            .expect("the supplied lexer should drive the concrete parser");

        assert_eq!(output.diagnostics, []);
        assert!(matches!(
            output.script.statements.as_slice(),
            [Statement::Select(_)]
        ));
        assert_eq!(parser.stage_names(), ("select-one", "handwritten-pratt"));
    }

    #[test]
    fn facade_replaces_both_public_plugins() {
        let parser =
            TsqlParser::with_plugins(Box::new(SelectOneLexer), Box::new(HandwrittenParser));
        let output = parser
            .parse(
                &Source::new("facade", "query.sql", "SELECT 1"),
                &Dialect::sql_server(SqlServerVersion::SqlServer2025),
            )
            .expect("both public plugin implementations should compose");

        assert!(matches!(
            output.script.statements.as_slice(),
            [Statement::Select(_)]
        ));
        assert_eq!(parser.stage_names(), ("select-one", "handwritten-pratt"));
    }
}
