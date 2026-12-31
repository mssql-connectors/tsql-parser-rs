use tsql_api::{EngineError, LexOutput, ParseOutput, Parser};
use tsql_model::{Diagnostic, Dialect, Source, Span, SqlServerVersion, Token, TokenKind};

mod ddl;
mod dml;
mod expression;
mod framing;
mod insert;
mod merge;
mod openjson;
mod procedural;
mod select;
mod specialized;
pub(crate) mod validation;

pub(super) const EXPECTED_EXPRESSION: &str = "PARSER_EXPECTED_EXPRESSION";
pub(super) const EXPECTED_TOKEN: &str = "PARSER_EXPECTED_TOKEN";
pub(super) const RECOVERED_ERROR: &str = "PARSER_RECOVERED_ERROR";
pub(super) const INVALID_SECURABLE_CLASS: &str = "PARSER_INVALID_SECURABLE_CLASS";
pub(super) const DUPLICATE_PERMISSION_COLUMNS: &str = "PARSER_DUPLICATE_PERMISSION_COLUMNS";
pub(super) const INVALID_GO_REPEAT: &str = "PARSER_INVALID_GO_REPEAT";
pub(super) const UNCONSUMED_INPUT: &str = "PARSER_UNCONSUMED_INPUT";
pub(super) const INVALID_EXPRESSION_CONTEXT: &str = "PARSER_INVALID_EXPRESSION_CONTEXT";
pub(super) const INVALID_FULL_TEXT_OPERAND: &str = "PARSER_INVALID_FULL_TEXT_OPERAND";
pub(super) const INVALID_VECTOR_SEARCH_OPERAND: &str = "PARSER_INVALID_VECTOR_SEARCH_OPERAND";

/// Maximum recursive expression parses beyond the initial expression.
///
/// Live SQL Server 2022 and 2025 reject nesting between roughly 83 (`EXISTS`)
/// and 1015 (parentheses) levels, and `ScriptDom` has no semantic limit. This is
/// a resource ceiling several times above both, not a language rule.
pub(super) const MAX_EXPRESSION_NESTING: usize = 4096;
/// Maximum nested subqueries (scalar, `EXISTS`, `IN`).
///
/// SQL Server accepts at most 168 nested scalar subqueries and `ScriptDom`
/// overflows its own 8 MiB stack near 1884. Subquery trees are traversed by
/// visitors that cannot move across threads, so this ceiling keeps those
/// traversals within a 2 MiB stack.
pub(super) const MAX_SUBQUERY_NESTING: usize = 1024;
#[derive(Clone, Copy, Debug, Default)]
/// Handwritten Pratt-style parser for the workspace's declared T-SQL profile.
///
/// The parser validates that token spans cover the source exactly, applies the
/// supplied dialect/profile, and produces recovery nodes with ordered
/// diagnostics for malformed recognized framing. Unsupported statement
/// families and incompatible dialect names return [`EngineError`] rather than
/// an `Unknown` syntax tree.
///
/// [`ParseOutput::diagnostics`](tsql_api::ParseOutput::diagnostics) is the
/// authority on recovered syntax. A returned script alone is not proof that
/// the input was valid.
pub struct HandwrittenParser;

impl Parser for HandwrittenParser {
    fn name(&self) -> &'static str {
        "handwritten-pratt"
    }

    fn parse(
        &self,
        source: &Source,
        dialect: &Dialect,
        lexed: LexOutput,
    ) -> Result<ParseOutput, EngineError> {
        validate_dialect(dialect)?;
        validation::validate_tokens(source, &lexed.tokens)?;
        let mut state = ParserState::new(
            source,
            dialect.sql_server_version,
            lexed.tokens,
            lexed.diagnostics,
        );
        let script = state.parse_script()?;
        state.sort_diagnostics();

        Ok(ParseOutput {
            script,
            diagnostics: state.diagnostics,
        })
    }
}

pub(crate) fn validate_dialect(dialect: &Dialect) -> Result<(), EngineError> {
    let expected_name = Dialect::sql_server(dialect.sql_server_version).name;
    if dialect.name != expected_name {
        return Err(EngineError::InvalidInput(format!(
            "dialect name `{}` does not match SQL Server profile {expected_name:?}",
            dialect.name
        )));
    }
    Ok(())
}

pub(super) struct ParserState<'a> {
    pub(super) source: &'a Source,
    pub(super) sql_server_version: SqlServerVersion,
    pub(super) tokens: Vec<Token>,
    pub(super) position: usize,
    pub(super) diagnostics: Vec<Diagnostic>,
    pub(super) invalid_vector_search: bool,
    expression_depth: usize,
    subquery_depth: usize,
}

impl<'a> ParserState<'a> {
    pub(super) fn new(
        source: &'a Source,
        sql_server_version: SqlServerVersion,
        tokens: Vec<Token>,
        diagnostics: Vec<Diagnostic>,
    ) -> Self {
        let tokens = if tokens.is_empty() {
            vec![Token {
                kind: TokenKind::Eof,
                span: Span::empty(source.text.len()),
                text: String::new(),
                leading_trivia: Vec::new(),
            }]
        } else {
            tokens
        };
        Self {
            source,
            sql_server_version,
            tokens,
            position: 0,
            diagnostics,
            invalid_vector_search: false,
            expression_depth: 0,
            subquery_depth: 0,
        }
    }

    pub(super) fn sort_diagnostics(&mut self) {
        self.diagnostics.sort_by_key(|diagnostic| {
            (
                diagnostic.span.map_or(usize::MAX, |span| span.start),
                diagnostic.code.clone(),
            )
        });
    }

    pub(super) fn at_keyword(&self, keyword: &str) -> bool {
        Self::is_keyword(self.current(), keyword)
    }

    pub(super) fn is_keyword(token: &Token, keyword: &str) -> bool {
        token.kind == TokenKind::Keyword && token.text.eq_ignore_ascii_case(keyword)
    }

    pub(super) fn at_punctuation(&self, text: &str) -> bool {
        let token = self.current();
        token.kind == TokenKind::Punctuation && token.text == text
    }

    pub(super) fn at_end(&self) -> bool {
        self.current().kind == TokenKind::Eof
    }

    pub(super) fn current(&self) -> &Token {
        self.tokens
            .get(self.position)
            .expect("validated token stream contains EOF")
    }

    pub(super) fn previous_span(&self) -> Span {
        self.tokens
            .get(self.position.saturating_sub(1))
            .expect("validated token stream is nonempty")
            .span
    }

    pub(super) fn advance(&mut self) -> Token {
        let token = self.current().clone();
        if token.kind != TokenKind::Eof {
            self.position += 1;
        }
        token
    }

    pub(super) fn take_keyword(&mut self, keyword: &str) -> Option<Token> {
        self.at_keyword(keyword).then(|| self.advance())
    }

    pub(super) fn take_word(&mut self, word: &str) -> Option<Token> {
        ((self.current().kind == TokenKind::Keyword
            || self.current().kind == TokenKind::Identifier)
            && self.current().text.eq_ignore_ascii_case(word))
        .then(|| self.advance())
    }

    pub(super) fn expect_keyword(&mut self, keyword: &str) -> Option<Token> {
        if let Some(token) = self.take_keyword(keyword) {
            Some(token)
        } else {
            self.expected_token(keyword, self.current().span);
            None
        }
    }

    pub(super) fn take_punctuation(&mut self, text: &str) -> Option<Token> {
        self.at_punctuation(text).then(|| self.advance())
    }

    pub(super) fn expect_punctuation(&mut self, text: &str) -> Option<Token> {
        if let Some(token) = self.take_punctuation(text) {
            Some(token)
        } else {
            self.expected_token(text, self.current().span);
            None
        }
    }

    pub(super) fn peek_keyword(&self, offset: usize, keyword: &str) -> bool {
        self.tokens
            .get(self.position.saturating_add(offset))
            .is_some_and(|token| Self::is_keyword(token, keyword))
    }

    pub(super) fn peek_word_any(&self, offset: usize, word: &str) -> bool {
        self.tokens
            .get(self.position.saturating_add(offset))
            .is_some_and(|token| {
                matches!(token.kind, TokenKind::Identifier | TokenKind::Keyword)
                    && token.text.eq_ignore_ascii_case(word)
            })
    }

    pub(super) fn peek_punctuation(&self, offset: usize, text: &str) -> bool {
        self.tokens
            .get(self.position.saturating_add(offset))
            .is_some_and(|token| token.kind == TokenKind::Punctuation && token.text == text)
    }

    pub(super) fn peek_operator(&self, offset: usize, text: &str) -> bool {
        self.tokens
            .get(self.position.saturating_add(offset))
            .is_some_and(|token| token.kind == TokenKind::Operator && token.text == text)
    }

    pub(super) fn is_go_separator(&self) -> bool {
        if !Self::is_keyword(self.current(), "GO") {
            return false;
        }
        let token = self.current();
        let prefix = &self.source.text[..token.span.start];
        let line_start = prefix.rfind(['\r', '\n']).map_or(0, |index| index + 1);
        self.source.text[line_start..token.span.start]
            .chars()
            .all(|character| character.is_ascii_whitespace() && character != '\n')
    }
}

#[cfg(test)]
#[path = "parser_tests.rs"]
mod tests;
