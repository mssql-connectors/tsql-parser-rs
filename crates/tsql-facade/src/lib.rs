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
    Diagnostic, DiagnosticSeverity, Dialect, Expression, GoSeparator, Identifier, IndexDefinition,
    Literal, LiteralKind, Name, Nullability, OrderByItem, PermissionAction, PermissionStatement,
    PrincipalDefinition, PrincipalKind, ProgramDefinition, ProgramKind, SchemaDefinition, Script,
    SelectItem, SelectStatement, SequenceDefinition, Source, SourceId, Span, SqlServerVersion,
    Statement, TableConstraint, TableConstraintKind, TableDefinition, TableElement, TableOperation,
    Token, TokenKind, TriggerDefinition, Trivia, TriviaKind, TypeDefinition, UnaryOperator,
    ViewDefinition,
};

pub struct TsqlParser {
    engine: Engine,
    generator: Box<dyn Generator>,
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
            generator: Box::new(HandwrittenGenerator),
        }
    }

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

    #[must_use]
    pub fn unsupported() -> Self {
        Self {
            engine: Engine::unsupported(),
            generator: Box::new(UnsupportedGenerator),
        }
    }

    #[must_use]
    pub fn with_lexer(lexer: Box<dyn Lexer>) -> Self {
        Self {
            engine: Engine::new(lexer, Box::new(HandwrittenParser)),
            generator: Box::new(HandwrittenGenerator),
        }
    }

    /// Parses source text with the configured plugins.
    ///
    /// # Errors
    ///
    /// Returns the first lexer or parser error. Unsupported syntax remains an
    /// explicit error rather than a fabricated syntax tree.
    pub fn parse(&self, source: &Source, dialect: &Dialect) -> Result<ParseOutput, EngineError> {
        self.engine.parse(source, dialect)
    }

    /// Generates deterministic SQL for the public AST subset supported by the
    /// default handwritten implementation.
    ///
    /// # Errors
    ///
    /// Returns an error when the AST contains unsupported or invalid syntax.
    pub fn generate(&self, script: &Script, dialect: &Dialect) -> Result<String, EngineError> {
        self.generator.generate(script, dialect)
    }

    #[must_use]
    pub fn stage_names(&self) -> (&str, &str) {
        self.engine.stage_names()
    }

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
