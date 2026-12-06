pub use tsql_api::{
    walk_script, AstVisitor, EngineError, Generator, LexOutput, Lexer, ParseOutput, Parser,
};
pub use tsql_engine::{Engine, UnsupportedGenerator, UnsupportedLexer, UnsupportedParser};
pub use tsql_model::{
    Diagnostic, DiagnosticSeverity, Dialect, Script, Source, SourceId, Span, SqlServerVersion,
    Statement, Token, TokenKind, Trivia, TriviaKind,
};

pub struct TsqlParser {
    engine: Engine,
}

impl TsqlParser {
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

#[cfg(test)]
mod tests {
    use super::{Dialect, Source, SqlServerVersion, TsqlParser};
    use crate::EngineError;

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
}
