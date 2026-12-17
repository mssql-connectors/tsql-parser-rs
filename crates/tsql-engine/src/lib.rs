//! Concrete parser/generator stages and explicit plugin-composition engine.
//!
//! [`Engine`] runs an injected lexer followed by an injected parser. It does
//! not catch stage panics, reinterpret diagnostics, or substitute fallback
//! output. The handwritten parser implements the declared
//! `parser-specialized-v1` SQL Server profile; the generator emits a
//! deterministic canonical representation for the supported AST.
//!
//! The unsupported types are sentinels for wiring capability boundaries. They
//! intentionally return [`EngineError::Unsupported`] instead of fabricating a
//! successful empty tree or SQL string.

#![warn(missing_docs)]

use tsql_api::{EngineError, Generator, LexOutput, Lexer, ParseOutput, Parser};
use tsql_model::{Dialect, Script, Source};

mod generator;
mod merge_validation;
mod parser;

pub use generator::HandwrittenGenerator;
pub use parser::HandwrittenParser;

/// Owned lexer/parser composition.
pub struct Engine {
    lexer: Box<dyn Lexer>,
    parser: Box<dyn Parser>,
}

impl Engine {
    /// Stores the two stages and runs them in order on later calls to
    /// [`Engine::parse`].
    #[must_use]
    pub fn new(lexer: Box<dyn Lexer>, parser: Box<dyn Parser>) -> Self {
        Self { lexer, parser }
    }

    /// Creates an engine with stages that always report unsupported operation.
    #[must_use]
    pub fn unsupported() -> Self {
        Self::new(Box::new(UnsupportedLexer), Box::new(UnsupportedParser))
    }

    /// Runs the configured lexer and then parser in order.
    ///
    /// The lexer's output is moved unchanged into the parser. Parse diagnostics
    /// are not converted to an error.
    ///
    /// # Errors
    ///
    /// Returns the first infrastructure or unsupported error from either stage.
    pub fn parse(&self, source: &Source, dialect: &Dialect) -> Result<ParseOutput, EngineError> {
        let lexed = self.lexer.lex(source, dialect)?;
        self.parser.parse(source, dialect, lexed)
    }

    /// Returns the lexer and parser names supplied by the configured stages.
    #[must_use]
    pub fn stage_names(&self) -> (&str, &str) {
        (self.lexer.name(), self.parser.name())
    }
}

/// Lexer sentinel that always returns [`EngineError::Unsupported`].
pub struct UnsupportedLexer;

impl Lexer for UnsupportedLexer {
    fn name(&self) -> &'static str {
        "lexer"
    }

    fn lex(&self, _source: &Source, _dialect: &Dialect) -> Result<LexOutput, EngineError> {
        Err(EngineError::Unsupported("lexer"))
    }
}

/// Parser sentinel that always returns [`EngineError::Unsupported`].
pub struct UnsupportedParser;

impl Parser for UnsupportedParser {
    fn name(&self) -> &'static str {
        "parser"
    }

    fn parse(
        &self,
        _source: &Source,
        _dialect: &Dialect,
        _lexed: LexOutput,
    ) -> Result<ParseOutput, EngineError> {
        Err(EngineError::Unsupported("parser"))
    }
}

/// Generator sentinel that always returns [`EngineError::Unsupported`].
pub struct UnsupportedGenerator;

impl Generator for UnsupportedGenerator {
    fn name(&self) -> &'static str {
        "generator"
    }

    fn generate(&self, _script: &Script, _dialect: &Dialect) -> Result<String, EngineError> {
        Err(EngineError::Unsupported("generator"))
    }
}

#[cfg(test)]
mod tests {
    use tsql_api::{EngineError, Generator, LexOutput, Lexer, ParseOutput, Parser};
    use tsql_model::{Dialect, Script, Source, SqlServerVersion};

    use super::{Engine, UnsupportedGenerator, UnsupportedParser};

    struct SmokeLexer;

    impl Lexer for SmokeLexer {
        fn name(&self) -> &'static str {
            "smoke-lexer"
        }

        fn lex(&self, _source: &Source, _dialect: &Dialect) -> Result<LexOutput, EngineError> {
            Ok(LexOutput {
                tokens: Vec::new(),
                diagnostics: Vec::new(),
            })
        }
    }

    struct SmokeParser;

    impl Parser for SmokeParser {
        fn name(&self) -> &'static str {
            "smoke-parser"
        }

        fn parse(
            &self,
            _source: &Source,
            _dialect: &Dialect,
            lexed: LexOutput,
        ) -> Result<ParseOutput, EngineError> {
            Ok(ParseOutput {
                script: Script::empty(),
                diagnostics: lexed.diagnostics,
            })
        }
    }

    fn source() -> Source {
        Source::new("smoke", "smoke.sql", "")
    }

    #[test]
    fn injected_plugins_drive_the_engine() {
        let engine = Engine::new(Box::new(SmokeLexer), Box::new(SmokeParser));
        let dialect = Dialect::sql_server(SqlServerVersion::SqlServer2025);

        let output = engine
            .parse(&source(), &dialect)
            .expect("injected smoke plugins should parse");

        assert_eq!(output.script, Script::empty());
        assert_eq!(engine.stage_names(), ("smoke-lexer", "smoke-parser"));
    }

    #[test]
    fn unsupported_engine_does_not_fake_a_parse() {
        let error = Engine::unsupported()
            .parse(
                &source(),
                &Dialect::sql_server(SqlServerVersion::SqlServer2025),
            )
            .expect_err("unsupported flow must return an error");

        assert_eq!(error, EngineError::Unsupported("lexer"));
    }

    #[test]
    fn unsupported_parser_is_replaceable_and_explicit() {
        let engine = Engine::new(Box::new(SmokeLexer), Box::new(UnsupportedParser));
        let error = engine
            .parse(
                &source(),
                &Dialect::sql_server(SqlServerVersion::SqlServer2022),
            )
            .expect_err("unsupported parser must remain explicit");

        assert_eq!(error, EngineError::Unsupported("parser"));
        assert_eq!(engine.stage_names(), ("smoke-lexer", "parser"));
    }

    #[test]
    fn unsupported_generator_reports_its_stage() {
        let generator = UnsupportedGenerator;
        assert_eq!(generator.name(), "generator");
        let error = generator
            .generate(
                &Script::empty(),
                &Dialect::sql_server(SqlServerVersion::SqlServer2025),
            )
            .expect_err("generation is intentionally unsupported");
        assert_eq!(error, EngineError::Unsupported("generator"));
    }
}
