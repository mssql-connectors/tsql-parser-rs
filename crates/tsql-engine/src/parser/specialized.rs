use tsql_api::EngineError;
use tsql_model::{
    Span, SpecializedKind, SpecializedStatement, SpecializedToken, SpecializedTokenKind, Statement,
    TokenKind,
};

use super::ParserState;

impl ParserState<'_> {
    pub(super) fn parse_specialized_statement(&mut self) -> Result<Statement, EngineError> {
        let start = self.current().span.start;
        let kind = self.specialized_kind()?;
        let mut tokens = Vec::new();
        let mut depth = 0_u32;

        while !self.at_end() && !self.is_go_separator() {
            if depth == 0 && self.at_punctuation(";") {
                break;
            }
            let token = self.advance();
            depth = update_depth(depth, token.text.as_str());
            tokens.push(SpecializedToken {
                kind: match token.kind {
                    TokenKind::Keyword | TokenKind::Identifier => SpecializedTokenKind::Word,
                    TokenKind::Number | TokenKind::BinaryLiteral | TokenKind::StringLiteral => {
                        SpecializedTokenKind::Literal
                    }
                    TokenKind::Variable => SpecializedTokenKind::Variable,
                    TokenKind::Operator => SpecializedTokenKind::Operator,
                    TokenKind::Punctuation => SpecializedTokenKind::Punctuation,
                    TokenKind::Eof | TokenKind::Unknown => {
                        return Err(EngineError::Unsupported("specialized token syntax"));
                    }
                },
                text: token.text,
                span: token.span,
            });
        }
        if depth != 0 {
            self.error(
                super::EXPECTED_TOKEN,
                "unbalanced delimiter in specialized statement".to_owned(),
                Span::new(start, self.previous_span().end)
                    .expect("specialized statement offsets preserve order"),
            );
        }
        if self.at_punctuation(";") {
            self.advance();
        }
        let end = self.previous_span().end.max(start);
        if !Self::is_valid_specialized_statement(kind, &tokens) {
            let span = Span::new(start, end).expect("specialized statement offsets preserve order");
            let message = "specialized statement syntax is malformed".to_owned();
            self.error(super::RECOVERED_ERROR, message.clone(), span);
            return Ok(Statement::Error {
                code: super::RECOVERED_ERROR.to_owned(),
                message,
                span,
            });
        }
        Ok(Statement::Specialized(SpecializedStatement {
            kind,
            tokens,
            span: Span::new(start, end).expect("specialized statement offsets preserve order"),
        }))
    }

    pub(super) fn starts_specialized_ddl(&self) -> bool {
        self.tokens.get(self.position + 1).is_some_and(|token| {
            ParserState::is_word(token, "DATABASE")
                || ParserState::is_word(token, "EXTERNAL")
                || ParserState::is_word(token, "MASTER")
                || ParserState::is_word(token, "FULLTEXT")
                || ParserState::is_word(token, "CREDENTIAL")
                || ParserState::is_word(token, "AVAILABILITY")
                || ParserState::is_word(token, "PARTITION")
                || ParserState::is_word(token, "RESOURCE")
                || ParserState::is_word(token, "SERVER")
        })
    }

    fn specialized_kind(&self) -> Result<SpecializedKind, EngineError> {
        let first = self.current();
        if ParserState::is_word(first, "BULK") {
            Ok(SpecializedKind::Bulk)
        } else if ParserState::is_word(first, "BACKUP") || ParserState::is_word(first, "RESTORE") {
            Ok(SpecializedKind::BackupRestore)
        } else if ParserState::is_word(first, "USE") {
            Ok(SpecializedKind::Database)
        } else if ParserState::is_word(first, "SET") {
            Ok(SpecializedKind::Session)
        } else if ParserState::is_word(first, "DBCC")
            || ParserState::is_word(first, "KILL")
            || ParserState::is_word(first, "CHECKPOINT")
            || ParserState::is_word(first, "RECONFIGURE")
            || ParserState::is_word(first, "SHUTDOWN")
        {
            Ok(SpecializedKind::System)
        } else if ParserState::is_word(first, "CREATE")
            || ParserState::is_word(first, "ALTER")
            || ParserState::is_word(first, "DROP")
        {
            if self
                .tokens
                .get(self.position + 1)
                .is_some_and(|token| ParserState::is_word(token, "DATABASE"))
            {
                Ok(SpecializedKind::Database)
            } else {
                Ok(SpecializedKind::ExternalObject)
            }
        } else if ParserState::is_word(first, "TRUNCATE")
            || ParserState::is_word(first, "ENABLE")
            || ParserState::is_word(first, "DISABLE")
        {
            Ok(SpecializedKind::Utility)
        } else {
            Err(EngineError::Unsupported("specialized statement family"))
        }
    }

    fn is_valid_specialized_statement(kind: SpecializedKind, tokens: &[SpecializedToken]) -> bool {
        let words = |word: &str| {
            tokens
                .iter()
                .any(|token| token.text.eq_ignore_ascii_case(word))
        };
        match kind {
            SpecializedKind::Bulk => {
                words("BULK") && words("INSERT") && words("FROM") && tokens.len() >= 4
            }
            SpecializedKind::BackupRestore => {
                (words("BACKUP") || words("RESTORE"))
                    && (words("DATABASE")
                        || words("LOG")
                        || words("FILELISTONLY")
                        || words("HEADERONLY")
                        || words("VERIFYONLY"))
                    && (words("TO") || words("FROM"))
                    && tokens.len() >= 5
            }
            SpecializedKind::Database => {
                (words("USE") && tokens.len() >= 2)
                    || (words("DATABASE")
                        && (words("CREATE") || words("ALTER") || words("DROP"))
                        && tokens.len() >= 3)
            }
            SpecializedKind::ExternalObject => {
                tokens.len() >= 3 && (words("CREATE") || words("ALTER") || words("DROP"))
            }
            SpecializedKind::Session => {
                tokens.len() >= 2 && words("SET") && (words("ON") || words("OFF") || words("="))
            }
            SpecializedKind::System => {
                tokens.len() >= 2
                    || tokens.first().is_some_and(|token| {
                        ["CHECKPOINT", "RECONFIGURE", "SHUTDOWN"]
                            .iter()
                            .any(|word| token.text.eq_ignore_ascii_case(word))
                    })
            }
            SpecializedKind::Utility => {
                (words("TRUNCATE") && words("TABLE")) || words("ENABLE") || words("DISABLE")
            }
        }
    }

    fn is_word(token: &tsql_model::Token, word: &str) -> bool {
        matches!(token.kind, TokenKind::Keyword | TokenKind::Identifier)
            && token.text.eq_ignore_ascii_case(word)
    }
}

fn update_depth(depth: u32, text: &str) -> u32 {
    match text {
        "(" => depth.saturating_add(1),
        ")" => depth.saturating_sub(1),
        _ => depth,
    }
}
