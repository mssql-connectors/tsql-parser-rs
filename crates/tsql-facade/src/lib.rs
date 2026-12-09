//! Stable, batteries-included facade for tokenizing, parsing, visiting, and
//! generating T-SQL.
//!
//! Most applications should depend on this crate (published as `tsql-parser`)
//! rather than on the individual workspace crates. [`TsqlParser::default`]
//! composes the source-preserving [`TsqlLexer`], [`HandwrittenParser`], and
//! [`HandwrittenGenerator`]. The concrete stages currently target the frozen
//! `parser-specialized-v1` SQL Server profile documented in the workspace
//! support matrix; syntax outside that profile is either recovered with
//! diagnostics or rejected with [`EngineError::Unsupported`], never accepted as
//! a fabricated `Unknown` AST.
//!
//! Parse a script and distinguish returned syntax diagnostics from pipeline
//! failures:
//!
//! ```
//! use tsql_parser::{Dialect, Source, SqlServerVersion, TsqlParser};
//!
//! let source = Source::new("example", "query.sql", "SELECT 1;");
//! let dialect = Dialect::sql_server(SqlServerVersion::SqlServer2025);
//! let output = TsqlParser::default().parse(&source, &dialect)?;
//!
//! assert!(output.diagnostics.is_empty());
//! assert_eq!(output.script.batches.len(), 1);
//! # Ok::<(), tsql_parser::EngineError>(())
//! ```
//!
//! Diagnostics are data rather than an implicit parse failure. A malformed but
//! recognized construct can produce a script containing recovery nodes plus
//! ordered diagnostics. An [`EngineError`] instead indicates invalid stage
//! input, a pipeline/infrastructure problem, or explicitly unsupported
//! behavior. Callers should inspect both values before trusting the AST.
//!
//! The default stages may be replaced without changing the facade contract:
//!
//! ```
//! use tsql_parser::{
//!     HandwrittenGenerator, HandwrittenParser, TsqlLexer, TsqlParser,
//! };
//!
//! let parser = TsqlParser::with_stages(
//!     Box::new(TsqlLexer),
//!     Box::new(HandwrittenParser),
//!     Box::new(HandwrittenGenerator),
//! );
//! assert_eq!(
//!     parser.stage_names(),
//!     ("handwritten-lexer", "handwritten-pratt")
//! );
//! assert_eq!(parser.generator_name(), "handwritten-generator");
//! ```
//!
//! See [`walk_script`] for read-only AST traversal and [`Generator`] for the
//! generator extension contract. Source coordinates throughout the public API
//! are UTF-8 byte offsets with half-open spans.

#![warn(missing_docs)]

pub use tsql_api::{
    walk_script, AstVisitor, EngineError, Generator, LexOutput, Lexer, ParseOutput, Parser,
};
pub use tsql_engine::{
    Engine, HandwrittenGenerator, HandwrittenParser, UnsupportedGenerator, UnsupportedLexer,
    UnsupportedParser,
};
pub use tsql_lexer::TsqlLexer;
pub use tsql_model::{
    Batch, BinaryOperator, ColumnDefinition, DdlAction, DdlObject, DdlOption, DdlStatement,
    Diagnostic, DiagnosticSeverity, Dialect, Expression, FullTextPredicate, FullTextPredicateKind,
    FullTextTarget, GoSeparator, Identifier, IndexDefinition, JsonConstructor,
    JsonConstructorValues, JsonNullClause, Literal, LiteralKind, Name, Nullability, OrderByItem,
    PermissionAction, PermissionStatement, PrincipalDefinition, PrincipalKind, ProgramDefinition,
    ProgramKind, SchemaDefinition, Script, SelectItem, SelectStatement, SequenceDefinition, Source,
    SourceId, Span, SqlServerVersion, Statement, TableConstraint, TableConstraintKind,
    TableDefinition, TableElement, TableOperation, Token, TokenKind, TriggerDefinition, Trivia,
    TriviaKind, TypeDefinition, UnaryOperator, ViewDefinition,
};

/// Configured composition of lexer, parser, and generator stages.
///
/// The parser stores owned trait objects, is independent of any global state,
/// and may be reused for multiple sources. Each call still receives the source
/// and dialect explicitly so plugins can validate that their contracts match
/// the input.
pub struct TsqlParser {
    engine: Engine,
    generator: Box<dyn Generator>,
}

impl TsqlParser {
    /// Creates a parser with the concrete lexer, parser, and generator.
    ///
    /// This is equivalent to [`Default::default`].
    #[must_use]
    pub fn with_default_lexer() -> Self {
        Self::with_lexer(Box::new(TsqlLexer))
    }

    /// Replaces the lexer and parser while retaining the handwritten generator.
    ///
    /// The plugins own no special privileges: the same [`Source`] and
    /// [`Dialect`] are forwarded to both stages, and the parser receives the
    /// lexer output by value.
    #[must_use]
    pub fn with_plugins(lexer: Box<dyn Lexer>, parser: Box<dyn Parser>) -> Self {
        Self {
            engine: Engine::new(lexer, parser),
            generator: Box::new(HandwrittenGenerator),
        }
    }

    /// Replaces all three processing stages.
    ///
    /// This is the appropriate constructor for an entirely custom pipeline or
    /// for supplying a generator with different formatting semantics.
    #[must_use]
    pub fn with_stages(
        lexer: Box<dyn Lexer>,
        parser: Box<dyn Parser>,
        generator: Box<dyn Generator>,
    ) -> Self {
        Self {
            engine: Engine::new(lexer, parser),
            generator,
        }
    }

    /// Creates a composition whose parse and generation calls always fail with
    /// [`EngineError::Unsupported`].
    ///
    /// This sentinel is useful for wiring and capability tests; it never
    /// produces a placeholder AST or successful SQL.
    #[must_use]
    pub fn unsupported() -> Self {
        Self {
            engine: Engine::unsupported(),
            generator: Box::new(UnsupportedGenerator),
        }
    }

    /// Replaces only the lexer while retaining the handwritten parser and
    /// generator.
    #[must_use]
    pub fn with_lexer(lexer: Box<dyn Lexer>) -> Self {
        Self {
            engine: Engine::new(lexer, Box::new(HandwrittenParser)),
            generator: Box::new(HandwrittenGenerator),
        }
    }

    /// Parses one source with the configured lexer and parser.
    ///
    /// Recovery diagnostics belong to [`ParseOutput::diagnostics`]. They do
    /// not imply that the resulting recovery AST is valid SQL.
    ///
    /// # Errors
    ///
    /// Returns the first lexer or parser error. The stages must not manufacture
    /// successful output for unsupported input.
    pub fn parse(&self, source: &Source, dialect: &Dialect) -> Result<ParseOutput, EngineError> {
        self.engine.parse(source, dialect)
    }

    /// Generates SQL from a public AST with the configured generator.
    ///
    /// The default generator is deterministic and formatting is canonical,
    /// rather than an attempt to reproduce the original source layout.
    ///
    /// # Errors
    ///
    /// Returns an error when the AST contains unsupported or invalid syntax.
    /// A custom generator may define a different supported dialect/profile, but
    /// still returns that boundary through [`EngineError`].
    pub fn generate(&self, script: &Script, dialect: &Dialect) -> Result<String, EngineError> {
        self.generator.generate(script, dialect)
    }

    /// Returns the stable names of the configured lexer and parser.
    ///
    /// Names are intended for diagnostics and telemetry, not authorization or
    /// semantic version comparison.
    #[must_use]
    pub fn stage_names(&self) -> (&str, &str) {
        self.engine.stage_names()
    }

    /// Returns the stable name of the configured generator.
    ///
    /// The name is supplied by the plugin and does not imply that it supports
    /// the same syntax profile as the handwritten stages.
    #[must_use]
    pub fn generator_name(&self) -> &str {
        self.generator.name()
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
        TokenKind, Trivia, TriviaKind, TsqlParser,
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
                        leading_trivia: vec![Trivia {
                            kind: TriviaKind::Whitespace,
                            span: Span::new(6, 7).expect("whitespace span is valid"),
                            text: " ".to_owned(),
                        }],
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
            output.script.batches.as_slice(),
            [crate::Batch {
                statements,
                separator: None,
                ..
            }] if matches!(statements.as_slice(), [Statement::Select(_), Statement::Empty { .. }])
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
            output.script.batches[0].statements.as_slice(),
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
            output.script.batches[0].statements.as_slice(),
            [Statement::Select(_)]
        ));
        assert_eq!(parser.stage_names(), ("select-one", "handwritten-pratt"));
    }

    #[test]
    fn default_facade_generates_parseable_idempotent_sql() {
        let parser = TsqlParser::default();
        let dialect = Dialect::sql_server(SqlServerVersion::SqlServer2025);
        let first = parser
            .parse(
                &Source::new("facade", "query.sql", "SELECT (1 + 2) * 3;"),
                &dialect,
            )
            .expect("parse");
        let generated = parser.generate(&first.script, &dialect).expect("generate");
        let second = parser
            .parse(
                &Source::new("facade", "generated.sql", generated.clone()),
                &dialect,
            )
            .expect("reparse");

        assert_eq!(
            parser
                .generate(&second.script, &dialect)
                .expect("regenerate"),
            generated
        );
        assert_eq!(parser.generator_name(), "handwritten-generator");
    }

    #[test]
    fn unsupported_facade_does_not_claim_generation_support() {
        let parser = TsqlParser::unsupported();
        let error = parser
            .generate(
                &tsql_model::Script::empty(),
                &Dialect::sql_server(SqlServerVersion::SqlServer2025),
            )
            .expect_err("unsupported facade must reject generation");

        assert_eq!(error, EngineError::Unsupported("generator"));
        assert_eq!(parser.generator_name(), "generator");
    }

    #[test]
    fn facade_wires_an_explicit_generator_stage() {
        let parser = TsqlParser::with_stages(
            Box::new(SelectOneLexer),
            Box::new(HandwrittenParser),
            Box::new(crate::UnsupportedGenerator),
        );
        let dialect = Dialect::sql_server(SqlServerVersion::SqlServer2025);
        let output = parser
            .parse(&Source::new("facade", "query.sql", "SELECT 1"), &dialect)
            .expect("custom lexer and parser should parse");

        assert_eq!(
            parser
                .generate(&output.script, &dialect)
                .expect_err("custom generator should remain replaceable"),
            EngineError::Unsupported("generator")
        );
    }
}
