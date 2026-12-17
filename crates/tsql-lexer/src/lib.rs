//! Original, UTF-8-safe T-SQL lexer with exact source reconstruction.
//!
//! [`TsqlLexer`] emits one token stream for all bytes in a [`Source`], attaching
//! whitespace, newlines, and comments as leading [`Trivia`]. Byte spans are
//! half-open offsets into `Source::text`, and malformed delimiters become
//! diagnostic-bearing unknown tokens where recovery is possible.
//!
//! The lexer currently classifies the keyword set required by the
//! `parser-specialized-v1` profile. The supplied [`Dialect`] is part of the
//! stable stage contract, but present lexical classification is shared by SQL
//! Server 2022 and 2025; profile-specific syntax is enforced by the parser and
//! generator.
//!
//! ```
//! use tsql_lexer::TsqlLexer;
//! use tsql_api::Lexer;
//! use tsql_model::{Dialect, Source, SqlServerVersion};
//!
//! let source = Source::new("example", "query.sql", "SELECT  1;");
//! let dialect = Dialect::sql_server(SqlServerVersion::SqlServer2025);
//! let output = TsqlLexer.lex(&source, &dialect)?;
//! let reconstructed: String = output.tokens.iter().map(|token| {
//!     let trivia: String = token.leading_trivia.iter().map(|item| item.text.as_str()).collect();
//!     format!("{trivia}{}", token.text)
//! }).collect();
//!
//! assert_eq!(reconstructed, source.text.as_ref());
//! assert!(output.diagnostics.is_empty());
//! # Ok::<(), tsql_api::EngineError>(())
//! ```

#![warn(missing_docs)]

use tsql_api::{EngineError, LexOutput, Lexer};
use tsql_model::{
    Diagnostic, DiagnosticSeverity, Dialect, Source, Span, Token, TokenKind, Trivia, TriviaKind,
};

const NAME: &str = "handwritten-lexer";
const KEYWORDS: &[&str] = &[
    "ABSOLUTE",
    "ADD",
    "ALL",
    "ALTER",
    "AND",
    "APPLY",
    "AS",
    "ASC",
    "AT",
    "AUTO",
    "AUTHORIZATION",
    "BEGIN",
    "BETWEEN",
    "BREAK",
    "BY",
    "CAST",
    "CASE",
    "CATCH",
    "CHECK",
    "CLOSE",
    "COLLATE",
    "COLUMN",
    "COMMIT",
    "CONSTRAINT",
    "CONTINUE",
    "CONVERT",
    "CREATE",
    "CROSS",
    "CURRENT",
    "CURSOR",
    "DATABASE",
    "DECLARE",
    "DEALLOCATE",
    "DELAY",
    "DEFAULT",
    "DELETE",
    "DESC",
    "DISTINCT",
    "DROP",
    "ELSE",
    "END",
    "ESCAPE",
    "EXCEPT",
    "EXEC",
    "EXECUTE",
    "EXPLICIT",
    "EXISTS",
    "FAST_FORWARD",
    "FETCH",
    "FIRST",
    "FOLLOWING",
    "FOR",
    "FOREIGN",
    "FROM",
    "FULL",
    "FUNCTION",
    "GLOBAL",
    "GO",
    "GOTO",
    "GRANT",
    "GROUP",
    "GROUPS",
    "HAVING",
    "IDENTITY",
    "IF",
    "IN",
    "INDEX",
    "INNER",
    "INSERT",
    "INTERSECT",
    "INTO",
    "IS",
    "JOIN",
    "JSON",
    "KEY",
    "KEYSET",
    "LEFT",
    "LIKE",
    "LOCAL",
    "MERGE",
    "NOT",
    "NEXT",
    "NULL",
    "OPTIMISTIC",
    "ON",
    "OFFSET",
    "ONLY",
    "OPEN",
    "OPTION",
    "OR",
    "ORDER",
    "OUTER",
    "OUTPUT",
    "OVER",
    "PARTITION",
    "PATH",
    "PERCENT",
    "PIVOT",
    "PRECEDING",
    "PRIMARY",
    "PRINT",
    "PROCEDURE",
    "PRIOR",
    "RAISERROR",
    "RANGE",
    "RAW",
    "RETURN",
    "READ_ONLY",
    "RELATIVE",
    "REVERT",
    "REVOKE",
    "RIGHT",
    "ROLLBACK",
    "ROW",
    "ROWS",
    "SAVE",
    "SCROLL",
    "SCROLL_LOCKS",
    "SCHEMA",
    "SELECT",
    "SET",
    "STATIC",
    "SOME",
    "TABLE",
    "THEN",
    "THROW",
    "TOP",
    "TIES",
    "TIME",
    "TRAN",
    "TRANSACTION",
    "TRIGGER",
    "TRUNCATE",
    "TRY",
    "TYPE_WARNING",
    "UNION",
    "UNIQUE",
    "UNPIVOT",
    "UPDATE",
    "USING",
    "VALUES",
    "VIEW",
    "WHEN",
    "WAITFOR",
    "WHERE",
    "WHILE",
    "WITH",
    "WORK",
    "XML",
    "ZONE",
    "TRY_CAST",
    "TRY_CONVERT",
    "DYNAMIC",
    "FORWARD_ONLY",
    "LAST",
    "APPLICATION",
    "ASYMMETRIC",
    "CACHE",
    "CASCADE",
    "CERTIFICATE",
    "CONTROL",
    "DEFAULT_DATABASE",
    "DEFAULT_LANGUAGE",
    "DEFAULT_SCHEMA",
    "DEFINITION",
    "ENCRYPTION",
    "INCREMENT",
    "LOGIN",
    "MAXVALUE",
    "MINVALUE",
    "NO",
    "NONCLUSTERED",
    "OUT",
    "OWNER",
    "OWNERSHIP",
    "PASSWORD",
    "PERIOD",
    "PERSISTED",
    "PUBLIC",
    "READONLY",
    "RECEIVE",
    "REFERENCES",
    "REPLICATION",
    "RETURNS",
    "ROLE",
    "ROWGUIDCOL",
    "SCHEMABINDING",
    "SEND",
    "SEQUENCE",
    "SID",
    "SPARSE",
    "START",
    "SYMMETRIC",
    "SYNONYM",
    "SYSTEM_TIME",
    "TAKE",
    "TYPE",
    "USER",
    "TO",
    "DENY",
    "AFTER",
    "INCLUDE",
    "INSTEAD",
    "SERVER",
    "CYCLE",
    "NOCHECK",
];

#[derive(Clone, Copy, Debug, Default)]
/// Stateless handwritten lexer for the workspace's supported T-SQL profile.
///
/// Each invocation allocates its output and does not retain source or dialect
/// state. Ordinary invalid SQL remains in [`LexOutput`] as unknown tokens and
/// diagnostics; an error is reserved for a stage-level contract failure.
pub struct TsqlLexer;

impl Lexer for TsqlLexer {
    fn name(&self) -> &'static str {
        NAME
    }

    fn lex(&self, source: &Source, _dialect: &Dialect) -> Result<LexOutput, EngineError> {
        let mut lexer = Scanner::new(&source.text);
        Ok(lexer.lex())
    }
}

struct Scanner<'a> {
    source: &'a str,
    offset: usize,
    diagnostics: Vec<Diagnostic>,
}

impl<'a> Scanner<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            source,
            offset: 0,
            diagnostics: Vec::new(),
        }
    }

    fn lex(&mut self) -> LexOutput {
        let mut tokens = Vec::new();

        loop {
            let leading_trivia = self.scan_trivia();
            if self.offset == self.source.len() {
                tokens.push(Token {
                    kind: TokenKind::Eof,
                    span: Span::empty(self.offset),
                    text: String::new(),
                    leading_trivia,
                });
                break;
            }

            let start = self.offset;
            let kind = self.scan_token();
            tokens.push(Token {
                kind,
                span: Span {
                    start,
                    end: self.offset,
                },
                text: self.source[start..self.offset].to_owned(),
                leading_trivia,
            });
        }

        LexOutput {
            tokens,
            diagnostics: std::mem::take(&mut self.diagnostics),
        }
    }

    fn scan_trivia(&mut self) -> Vec<Trivia> {
        let mut trivia = Vec::new();

        while self.offset < self.source.len() {
            let start = self.offset;
            let kind = if self.starts_with("\r\n") {
                self.offset += 2;
                TriviaKind::Newline
            } else if self.current() == Some('\r') || self.current() == Some('\n') {
                self.bump();
                TriviaKind::Newline
            } else if self.starts_with("--") {
                self.offset += 2;
                while self.offset < self.source.len()
                    && self.current() != Some('\r')
                    && self.current() != Some('\n')
                {
                    self.bump();
                }
                TriviaKind::LineComment
            } else if self.starts_with("/*") {
                self.scan_block_comment();
                TriviaKind::BlockComment
            } else if self.current().is_some_and(char::is_whitespace) {
                while self.current().is_some_and(char::is_whitespace)
                    && self.current() != Some('\r')
                    && self.current() != Some('\n')
                {
                    self.bump();
                }
                TriviaKind::Whitespace
            } else {
                break;
            };

            trivia.push(Trivia {
                kind,
                span: Span {
                    start,
                    end: self.offset,
                },
                text: self.source[start..self.offset].to_owned(),
            });
        }

        trivia
    }

    fn scan_block_comment(&mut self) {
        let start = self.offset;
        self.offset += 2;
        let mut depth = 1_u32;

        while self.offset < self.source.len() {
            if self.starts_with("/*") {
                depth = depth.saturating_add(1);
                self.offset += 2;
            } else if self.starts_with("*/") {
                self.offset += 2;
                depth -= 1;
                if depth == 0 {
                    return;
                }
            } else {
                self.bump();
            }
        }

        self.add_diagnostic(
            "TSQL_LEX_UNTERMINATED_BLOCK_COMMENT",
            "block comment is not terminated",
            start,
            self.offset,
        );
    }

    fn scan_token(&mut self) -> TokenKind {
        let start = self.offset;
        let Some(current) = self.current() else {
            return TokenKind::Eof;
        };

        if (current == 'N' || current == 'n')
            && self.source[self.offset + current.len_utf8()..].starts_with('\'')
        {
            self.bump();
            return if self.scan_quoted('\'', "STRING") {
                TokenKind::StringLiteral
            } else {
                TokenKind::Unknown
            };
        }

        if current == '\'' {
            return if self.scan_quoted('\'', "STRING") {
                TokenKind::StringLiteral
            } else {
                TokenKind::Unknown
            };
        }

        if current == '"' {
            self.scan_quoted('"', "QUOTED_IDENTIFIER");
            return TokenKind::Identifier;
        }

        if current == '[' {
            self.scan_bracketed_identifier();
            return TokenKind::Identifier;
        }

        if matches!(current, '@' | '$') {
            self.scan_variable();
            return TokenKind::Variable;
        }

        if is_identifier_start(current) {
            self.bump();
            while self.current().is_some_and(is_identifier_continue) {
                self.bump();
            }
            let text = &self.source[start..self.offset];
            return if is_keyword(text) {
                TokenKind::Keyword
            } else {
                TokenKind::Identifier
            };
        }

        if current.is_ascii_digit()
            || (current == '.' && self.next().is_some_and(|ch| ch.is_ascii_digit()))
        {
            let kind = if self.starts_with("0x") || self.starts_with("0X") {
                TokenKind::BinaryLiteral
            } else {
                TokenKind::Number
            };
            self.scan_number();
            return kind;
        }

        if let Some(kind) = self.scan_operator_or_punctuation() {
            return kind;
        }

        self.bump();
        self.add_diagnostic(
            "TSQL_LEX_UNEXPECTED_CHARACTER",
            "unexpected character",
            start,
            self.offset,
        );
        TokenKind::Unknown
    }

    fn scan_quoted(&mut self, delimiter: char, name: &str) -> bool {
        let start = self.offset;
        if self.current() != Some(delimiter) {
            self.bump();
        }
        self.bump();

        loop {
            match self.current() {
                None => {
                    let code = if name == "STRING" {
                        "TSQL_LEX_UNTERMINATED_STRING"
                    } else {
                        "TSQL_LEX_UNTERMINATED_QUOTED_IDENTIFIER"
                    };
                    let message = if name == "STRING" {
                        "string literal is not terminated"
                    } else {
                        "quoted identifier is not terminated"
                    };
                    self.add_diagnostic(code, message, start, self.offset);
                    return false;
                }
                Some(ch) if ch == delimiter => {
                    self.bump();
                    if self.current() == Some(delimiter) {
                        self.bump();
                    } else {
                        return true;
                    }
                }
                Some(_) => {
                    self.bump();
                }
            }
        }
    }

    fn scan_bracketed_identifier(&mut self) {
        let start = self.offset;
        self.bump();

        loop {
            match self.current() {
                None => {
                    self.add_diagnostic(
                        "TSQL_LEX_UNTERMINATED_BRACKETED_IDENTIFIER",
                        "bracketed identifier is not terminated",
                        start,
                        self.offset,
                    );
                    return;
                }
                Some(']') => {
                    self.bump();
                    if self.current() == Some(']') {
                        self.bump();
                    } else {
                        return;
                    }
                }
                Some(_) => {
                    self.bump();
                }
            }
        }
    }

    fn scan_variable(&mut self) {
        let start = self.offset;
        self.bump();
        if self.current() == Some('@') {
            self.bump();
        }
        if !self.current().is_some_and(is_identifier_start_for_variable) {
            self.add_diagnostic(
                "TSQL_LEX_INVALID_VARIABLE",
                "variable must have a name",
                start,
                self.offset,
            );
            return;
        }

        while self.current().is_some_and(is_identifier_continue) {
            self.bump();
        }
    }

    fn scan_number(&mut self) {
        let start = self.offset;

        if self.starts_with("0x") || self.starts_with("0X") {
            self.offset += 2;
            let digits_start = self.offset;
            while self.current().is_some_and(|ch| ch.is_ascii_hexdigit()) {
                self.bump();
            }
            if self.offset == digits_start {
                self.add_diagnostic(
                    "TSQL_LEX_INVALID_HEX_LITERAL",
                    "hex literal must contain at least one hexadecimal digit",
                    start,
                    self.offset,
                );
            }
            return;
        }

        while self.current().is_some_and(|ch| ch.is_ascii_digit()) {
            self.bump();
        }
        if self.current() == Some('.') {
            self.bump();
            while self.current().is_some_and(|ch| ch.is_ascii_digit()) {
                self.bump();
            }
        }
        if matches!(self.current(), Some('e' | 'E')) {
            self.bump();
            if matches!(self.current(), Some('+' | '-')) {
                self.bump();
            }
            let digits_start = self.offset;
            while self.current().is_some_and(|ch| ch.is_ascii_digit()) {
                self.bump();
            }
            if self.offset == digits_start {
                self.add_diagnostic(
                    "TSQL_LEX_INVALID_EXPONENT",
                    "exponent must contain at least one decimal digit",
                    start,
                    self.offset,
                );
            }
        }
    }

    fn scan_operator_or_punctuation(&mut self) -> Option<TokenKind> {
        const OPERATORS: [&str; 23] = [
            "::", "!=", "!<", "!>", "<=", ">=", "<>", "+=", "-=", "*=", "/=", "%=", "&=", "|=",
            "^=", "&&", "||", "->>", "->", "+", "-", "*", "/",
        ];
        const SHORT_OPERATORS: [&str; 10] = ["%", "=", "&", "|", "^", "~", "<", ">", "!", "?"];
        const PUNCTUATION: [&str; 8] = ["(", ")", ",", ";", ".", ":", "[", "]"];

        for operator in OPERATORS.into_iter().chain(SHORT_OPERATORS) {
            if self.starts_with(operator) {
                self.offset += operator.len();
                return Some(TokenKind::Operator);
            }
        }
        for punctuation in PUNCTUATION {
            if self.starts_with(punctuation) {
                self.offset += punctuation.len();
                return Some(TokenKind::Punctuation);
            }
        }
        None
    }

    fn add_diagnostic(&mut self, code: &str, message: &str, start: usize, end: usize) {
        self.diagnostics.push(Diagnostic {
            severity: DiagnosticSeverity::Error,
            code: code.to_owned(),
            message: message.to_owned(),
            span: Some(Span { start, end }),
        });
    }

    fn current(&self) -> Option<char> {
        self.source[self.offset..].chars().next()
    }

    fn next(&self) -> Option<char> {
        let mut chars = self.source[self.offset..].chars();
        chars.next()?;
        chars.next()
    }

    fn bump(&mut self) {
        if let Some(ch) = self.current() {
            self.offset += ch.len_utf8();
        }
    }

    fn starts_with(&self, value: &str) -> bool {
        self.source[self.offset..].starts_with(value)
    }
}

fn is_identifier_start(ch: char) -> bool {
    ch.is_alphabetic() || matches!(ch, '_' | '#')
}

fn is_identifier_start_for_variable(ch: char) -> bool {
    is_identifier_start(ch) && ch != '#'
}

fn is_identifier_continue(ch: char) -> bool {
    is_identifier_start(ch)
        || ch.is_ascii_digit()
        || matches!(ch, '@' | '$')
        || (!ch.is_ascii() && !ch.is_whitespace())
}

fn is_keyword(text: &str) -> bool {
    KEYWORDS
        .iter()
        .any(|keyword| text.eq_ignore_ascii_case(keyword))
}

#[cfg(test)]
mod tests {
    use std::fmt::Write;

    use tsql_api::Lexer;
    use tsql_model::{Dialect, Source, SqlServerVersion, TokenKind, TriviaKind};

    use super::TsqlLexer;

    fn lex(text: &str) -> tsql_api::LexOutput {
        let source = Source::new("test", "test.sql", text);
        let dialect = Dialect::sql_server(SqlServerVersion::SqlServer2025);
        TsqlLexer
            .lex(&source, &dialect)
            .expect("in-memory UTF-8 must lex")
    }

    #[test]
    fn go_and_trivia_have_exact_utf8_byte_spans() {
        let output = lex("SELECT 'éGO';\r\nGO 2 -- 注\r\nSELECT 2");
        assert_eq!(output.diagnostics, []);
        let tokens: Vec<_> = output
            .tokens
            .iter()
            .map(|token| {
                (
                    token.kind,
                    token.text.as_str(),
                    token.span.start,
                    token.span.end,
                )
            })
            .collect();
        assert_eq!(
            tokens,
            [
                (TokenKind::Keyword, "SELECT", 0, 6),
                (TokenKind::StringLiteral, "'éGO'", 7, 13),
                (TokenKind::Punctuation, ";", 13, 14),
                (TokenKind::Keyword, "GO", 16, 18),
                (TokenKind::Number, "2", 19, 20),
                (TokenKind::Keyword, "SELECT", 29, 35),
                (TokenKind::Number, "2", 36, 37),
                (TokenKind::Eof, "", 37, 37),
            ]
        );
        let trivia: Vec<_> = output.tokens[5]
            .leading_trivia
            .iter()
            .map(|item| {
                (
                    item.kind,
                    item.text.as_str(),
                    item.span.start,
                    item.span.end,
                )
            })
            .collect();
        assert_eq!(
            trivia,
            [
                (TriviaKind::Whitespace, " ", 20, 21),
                (TriviaKind::LineComment, "-- 注", 21, 27),
                (TriviaKind::Newline, "\r\n", 27, 29),
            ]
        );
    }

    #[test]
    fn lexes_representative_tsql_without_losing_text() {
        let source = " SELECT /* outer /* inner */ end */\r\nN'it''s', @local, @@GLOBAL, 1.5e+2, 0xCAFE, [a]]b], \"quo\"\"te\";";
        let output = lex(source);
        let rendered: String = output
            .tokens
            .iter()
            .flat_map(|token| {
                token
                    .leading_trivia
                    .iter()
                    .map(|trivia| trivia.text.as_str())
            })
            .chain(output.tokens.iter().map(|token| token.text.as_str()))
            .collect();

        let expected_kinds = [
            TokenKind::Keyword,
            TokenKind::StringLiteral,
            TokenKind::Punctuation,
            TokenKind::Variable,
            TokenKind::Punctuation,
            TokenKind::Variable,
            TokenKind::Punctuation,
            TokenKind::Number,
            TokenKind::Punctuation,
            TokenKind::BinaryLiteral,
            TokenKind::Punctuation,
            TokenKind::Identifier,
            TokenKind::Punctuation,
            TokenKind::Identifier,
            TokenKind::Punctuation,
            TokenKind::Eof,
        ];
        assert_eq!(
            output
                .tokens
                .iter()
                .map(|token| token.kind)
                .collect::<Vec<_>>(),
            expected_kinds
        );
        assert_eq!(output.diagnostics.len(), 0);
        assert_eq!(
            rendered.len(),
            source.len(),
            "token and trivia projections must retain all source bytes"
        );
    }

    #[test]
    fn lexes_merge_action_pseudocolumns_as_variables() {
        let output = lex("$action, $PARTITION.t");
        assert_eq!(output.tokens[0].kind, TokenKind::Variable);
        assert_eq!(output.tokens[0].text, "$action");
        assert_eq!(output.tokens[2].kind, TokenKind::Variable);
        assert_eq!(output.tokens[2].text, "$PARTITION");
        assert_eq!(output.diagnostics, []);
    }

    #[test]
    fn reconstructs_the_source_in_exact_token_order() {
        for source in [
            "",
            " \tSELECT\r\n  value -- note\rFROM t",
            "/*a /* nested */ b*/\n[数据库]]名] = N'こんにちは''世界';",
            "αβ$1 + .5e-2 <= @@版本",
        ] {
            let output = lex(source);
            let mut reconstructed = String::new();
            for token in output.tokens {
                for trivia in token.leading_trivia {
                    reconstructed.push_str(&trivia.text);
                }
                reconstructed.push_str(&token.text);
            }
            assert_eq!(reconstructed, source);
        }
    }

    #[test]
    fn distinguishes_trivia_kinds_and_attaches_them_to_the_next_token() {
        let output = lex(" \r\n\t-- line\r/* block */SELECT");
        assert_eq!(
            output.tokens[0]
                .leading_trivia
                .iter()
                .map(|trivia| trivia.kind)
                .collect::<Vec<_>>(),
            vec![
                TriviaKind::Whitespace,
                TriviaKind::Newline,
                TriviaKind::Whitespace,
                TriviaKind::LineComment,
                TriviaKind::Newline,
                TriviaKind::BlockComment,
            ]
        );
    }

    #[test]
    fn recognizes_operators_and_punctuation_with_longest_match() {
        let output = lex(":: != !< !> <= >= <> += -= *= /= %= &= |= ^= && || ->> -> + - * / % = & | ^ ~ < > ! ? () , ; . :");
        let texts: Vec<_> = output.tokens[..output.tokens.len() - 1]
            .iter()
            .map(|token| token.text.as_str())
            .collect();
        assert_eq!(
            texts,
            vec![
                "::", "!=", "!<", "!>", "<=", ">=", "<>", "+=", "-=", "*=", "/=", "%=", "&=", "|=",
                "^=", "&&", "||", "->>", "->", "+", "-", "*", "/", "%", "=", "&", "|", "^", "~",
                "<", ">", "!", "?", "(", ")", ",", ";", ".", ":",
            ]
        );
    }

    #[test]
    fn reports_stable_unterminated_diagnostics() {
        let cases = [
            (
                "'value",
                "TSQL_LEX_UNTERMINATED_STRING",
                "string literal is not terminated",
            ),
            (
                "[identifier",
                "TSQL_LEX_UNTERMINATED_BRACKETED_IDENTIFIER",
                "bracketed identifier is not terminated",
            ),
            (
                "\"identifier",
                "TSQL_LEX_UNTERMINATED_QUOTED_IDENTIFIER",
                "quoted identifier is not terminated",
            ),
            (
                "/* outer /* inner */",
                "TSQL_LEX_UNTERMINATED_BLOCK_COMMENT",
                "block comment is not terminated",
            ),
        ];

        for (source, code, message) in cases {
            let output = lex(source);
            assert_eq!(output.diagnostics.len(), 1, "{source}");
            assert_eq!(output.diagnostics[0].code, code, "{source}");
            assert_eq!(output.diagnostics[0].message, message, "{source}");
            assert_eq!(
                output.diagnostics[0]
                    .span
                    .map(|span| (span.start, span.end)),
                Some((0, source.len())),
                "{source}"
            );
        }
    }

    #[test]
    fn diagnoses_malformed_numbers_variables_and_unknown_characters() {
        let cases = [
            ("0x", "TSQL_LEX_INVALID_HEX_LITERAL"),
            ("1e+", "TSQL_LEX_INVALID_EXPONENT"),
            ("@", "TSQL_LEX_INVALID_VARIABLE"),
            ("💥", "TSQL_LEX_UNEXPECTED_CHARACTER"),
        ];

        for (source, expected_code) in cases {
            let output = lex(source);
            assert_eq!(
                output
                    .diagnostics
                    .first()
                    .map(|diagnostic| diagnostic.code.as_str()),
                Some(expected_code),
                "{source}"
            );
            assert!(output
                .tokens
                .last()
                .is_some_and(|token| token.kind == TokenKind::Eof));
        }
    }

    #[test]
    fn accepts_unicode_delimiters_and_identifiers_at_utf8_boundaries() {
        let source = "SELECT naïve, 数据, Привет, [空 格], '🙂' N'문자열'";
        let output = lex(source);
        assert_eq!(output.diagnostics.len(), 0);

        for token in &output.tokens {
            assert!(source.is_char_boundary(token.span.start));
            assert!(source.is_char_boundary(token.span.end));
            assert_eq!(&source[token.span.start..token.span.end], token.text);
            for trivia in &token.leading_trivia {
                assert!(source.is_char_boundary(trivia.span.start));
                assert!(source.is_char_boundary(trivia.span.end));
                assert_eq!(&source[trivia.span.start..trivia.span.end], trivia.text);
            }
        }
    }

    #[test]
    fn distinguishes_complete_and_unterminated_prefixed_delimiters() {
        let complete = lex("n'ok''ay' \"quoted\" [bracketed]]name]");
        assert_eq!(
            complete
                .tokens
                .iter()
                .map(|token| token.kind)
                .collect::<Vec<_>>(),
            [
                TokenKind::StringLiteral,
                TokenKind::Identifier,
                TokenKind::Identifier,
                TokenKind::Eof
            ]
        );

        for (source, expected_kind, expected_code) in [
            ("N'open", TokenKind::Unknown, "TSQL_LEX_UNTERMINATED_STRING"),
            (
                "\"open",
                TokenKind::Identifier,
                "TSQL_LEX_UNTERMINATED_QUOTED_IDENTIFIER",
            ),
            (
                "[open",
                TokenKind::Identifier,
                "TSQL_LEX_UNTERMINATED_BRACKETED_IDENTIFIER",
            ),
        ] {
            let output = lex(source);
            assert_eq!(output.tokens[0].kind, expected_kind);
            assert_eq!(output.diagnostics[0].code, expected_code);
        }
    }

    #[test]
    fn covers_numeric_and_operator_boundaries() {
        let output = lex(".5 1. 1e2 1e-2 0XFACE :: && || ->> -> !< !> ? @@name");
        assert_eq!(output.diagnostics, []);
        assert!(output
            .tokens
            .iter()
            .any(|token| token.kind == TokenKind::BinaryLiteral && token.text == "0XFACE"));
        assert!(output
            .tokens
            .iter()
            .filter(|token| token.kind == TokenKind::Operator)
            .any(|token| token.text == "->>"));

        let invalid = lex("0X 1e-");
        assert_eq!(
            invalid
                .diagnostics
                .iter()
                .map(|diagnostic| diagnostic.code.as_str())
                .collect::<Vec<_>>(),
            ["TSQL_LEX_INVALID_HEX_LITERAL", "TSQL_LEX_INVALID_EXPONENT"]
        );
    }

    #[test]
    fn arbitrary_utf8_smoke_never_panics_or_loses_boundaries() {
        let alphabet = [
            'a', 'Z', '0', '\'', '[', ']', '/', '*', '\n', '🙂', '中', '@',
        ];
        let mut state = 0x00C0_FFEE_u32;
        let mut input = String::new();

        for _ in 0..1_024 {
            for _ in 0..64 {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                input.push(alphabet[(state as usize) % alphabet.len()]);
            }
            let output = lex(&input);
            let mut seen_end = 0;
            for token in &output.tokens {
                for trivia in &token.leading_trivia {
                    assert_eq!(trivia.span.start, seen_end);
                    seen_end = trivia.span.end;
                }
                assert_eq!(token.span.start, seen_end);
                seen_end = token.span.end;
            }
            assert_eq!(seen_end, input.len());
            input.clear();
        }
    }

    #[test]
    fn diagnostic_order_is_deterministic() {
        let output = lex("@ 'x [y /* z 0x");
        let rendered = output
            .diagnostics
            .iter()
            .fold(String::new(), |mut text, item| {
                writeln!(
                    text,
                    "{} {}: {}",
                    item.span.expect("lexer diagnostics have spans").start,
                    item.code,
                    item.message
                )
                .expect("writing to a string cannot fail");
                text
            });
        assert_eq!(
            rendered,
            "0 TSQL_LEX_INVALID_VARIABLE: variable must have a name\n\
             2 TSQL_LEX_UNTERMINATED_STRING: string literal is not terminated\n"
        );
    }
}
