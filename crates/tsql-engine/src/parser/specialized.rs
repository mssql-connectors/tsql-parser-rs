use tsql_api::EngineError;
use tsql_model::{
    Name, PartitionRange, Span, SpecializedBody, SpecializedKind, SpecializedStatement,
    SpecializedToken, SpecializedTokenKind, Statement, TokenKind,
};

use super::ParserState;

impl ParserState<'_> {
    pub(super) fn parse_specialized_statement(&mut self) -> Result<Statement, EngineError> {
        if self.at_word("USE") {
            return Ok(self.parse_use_statement());
        }
        if self.at_word("TRUNCATE") {
            return self.parse_truncate_statement();
        }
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
            tokens.push(specialized_token(token)?);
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
            body: SpecializedBody::Tokens { kind, tokens },
            span: Span::new(start, end).expect("specialized statement offsets preserve order"),
        }))
    }

    fn parse_use_statement(&mut self) -> Statement {
        let start = self.current().span.start;
        self.advance();
        let database = self.take_specialized_identifier();
        let Some(database) = database else {
            return self.recover_typed_specialized(
                start,
                super::RECOVERED_ERROR,
                "USE requires one database identifier",
            );
        };
        if !self.at_end()
            && !self.is_go_separator()
            && !self.at_punctuation(";")
            && !self.is_typed_specialized_boundary()
        {
            return self.recover_typed_specialized(
                start,
                super::RECOVERED_ERROR,
                "USE accepts only one database identifier",
            );
        }
        if self.at_punctuation(";") {
            self.advance();
        }
        self.finish_typed_specialized(start, SpecializedBody::Use { database })
    }

    fn parse_truncate_statement(&mut self) -> Result<Statement, EngineError> {
        let start = self.current().span.start;
        self.advance();
        if self.take_word("TABLE").is_none() {
            return Ok(self.recover_typed_specialized(
                start,
                super::RECOVERED_ERROR,
                "TRUNCATE requires TABLE followed by a table name",
            ));
        }
        let Some(table) = self.parse_qualified_table_name() else {
            return Ok(self.recover_typed_specialized(
                start,
                super::RECOVERED_ERROR,
                "TRUNCATE TABLE requires a table name",
            ));
        };
        if table.parts.len() > 3 {
            return Ok(self.recover_typed_specialized(
                start,
                super::RECOVERED_ERROR,
                "TRUNCATE TABLE accepts at most three identifier parts",
            ));
        }
        let mut partitions = Vec::new();
        if self.take_keyword("WITH").is_some() {
            let Some(ranges) = self.parse_truncate_partitions()? else {
                return Ok(self.recover_typed_specialized(
                    start,
                    super::RECOVERED_ERROR,
                    "TRUNCATE TABLE WITH requires (PARTITIONS (number [TO number], ...))",
                ));
            };
            partitions = ranges;
        }
        if !self.at_end()
            && !self.is_go_separator()
            && !self.at_punctuation(";")
            && !self.is_typed_specialized_boundary()
        {
            return Ok(self.recover_typed_specialized(
                start,
                super::RECOVERED_ERROR,
                "TRUNCATE TABLE accepts only a qualified table name and an optional PARTITIONS clause",
            ));
        }
        if self.at_punctuation(";") {
            self.advance();
        }
        Ok(self
            .finish_typed_specialized(start, SpecializedBody::TruncateTable { table, partitions }))
    }

    /// Parses `( PARTITIONS ( range [, range]... ) )`; `None` means malformed.
    fn parse_truncate_partitions(&mut self) -> Result<Option<Vec<PartitionRange>>, EngineError> {
        if self.take_punctuation("(").is_none()
            || self.take_word("PARTITIONS").is_none()
            || self.take_punctuation("(").is_none()
        {
            return Ok(None);
        }
        let mut ranges = Vec::new();
        loop {
            let Some(from) = self.parse_scalar_expression(0)? else {
                return Ok(None);
            };
            let to = if self.take_keyword("TO").is_some() {
                let Some(to) = self.parse_scalar_expression(0)? else {
                    return Ok(None);
                };
                Some(to)
            } else {
                None
            };
            let end = to.as_ref().map_or(from.span().end, |to| to.span().end);
            let span = Span::new(from.span().start, end).expect("range expressions preserve order");
            ranges.push(PartitionRange { from, to, span });
            if self.take_punctuation(",").is_none() {
                break;
            }
        }
        if self.take_punctuation(")").is_none() || self.take_punctuation(")").is_none() {
            return Ok(None);
        }
        Ok(Some(ranges))
    }

    fn parse_qualified_table_name(&mut self) -> Option<Name> {
        let first = self.take_specialized_identifier()?;
        let start = first.span.start;
        let mut parts = vec![first];
        while self.take_punctuation(".").is_some() {
            let part = self.take_specialized_identifier()?;
            parts.push(part);
        }
        let end = parts.last().expect("table name has one part").span.end;
        Some(Name {
            parts,
            span: Span::new(start, end).expect("table name parts preserve source order"),
        })
    }

    fn take_specialized_identifier(&mut self) -> Option<tsql_model::Identifier> {
        let token = self.current();
        if self.is_go_separator()
            || self.is_enable_disable_trigger_start()
            || !matches!(token.kind, TokenKind::Keyword | TokenKind::Identifier)
            || is_reserved_identifier_word(&token.text)
        {
            return None;
        }
        let token = self.advance();
        Some(tsql_model::Identifier {
            text: token.text,
            span: token.span,
        })
    }

    fn is_typed_specialized_boundary(&self) -> bool {
        [
            "END",
            "ELSE",
            "SELECT",
            "WITH",
            "INSERT",
            "UPDATE",
            "DELETE",
            "MERGE",
            "DECLARE",
            "SET",
            "PRINT",
            "RETURN",
            "BEGIN",
            "IF",
            "WHILE",
            "BREAK",
            "CONTINUE",
            "THROW",
            "RAISERROR",
            "COMMIT",
            "ROLLBACK",
            "SAVE",
            "WAITFOR",
            "GOTO",
            "EXEC",
            "EXECUTE",
            "OPEN",
            "CLOSE",
            "DEALLOCATE",
            "FETCH",
            "CREATE",
            "ALTER",
            "DROP",
            "GRANT",
            "DENY",
            "REVOKE",
        ]
        .iter()
        .any(|keyword| self.at_keyword(keyword))
            || self.starts_transaction()
            || [
                "USE",
                "BULK",
                "BACKUP",
                "RESTORE",
                "DBCC",
                "KILL",
                "CHECKPOINT",
                "RECONFIGURE",
                "SHUTDOWN",
                "TRUNCATE",
            ]
            .iter()
            .any(|word| self.at_word(word))
            || self.is_enable_disable_trigger_start()
            || (self.at_identifier() && self.peek_punctuation(1, ":"))
    }

    fn is_enable_disable_trigger_start(&self) -> bool {
        ["ENABLE", "DISABLE"].iter().any(|word| {
            self.at_word(word)
                && self
                    .tokens
                    .get(self.position + 1)
                    .is_some_and(|token| Self::is_word(token, "TRIGGER"))
        })
    }

    fn finish_typed_specialized(&self, start: usize, body: SpecializedBody) -> Statement {
        let end = self.previous_span().end.max(start);
        Statement::Specialized(SpecializedStatement {
            body,
            span: Span::new(start, end).expect("specialized statement offsets preserve order"),
        })
    }

    fn recover_typed_specialized(&mut self, start: usize, code: &str, message: &str) -> Statement {
        while !self.at_end()
            && !self.is_go_separator()
            && !self.at_punctuation(";")
            && !self.is_typed_specialized_boundary()
        {
            self.advance();
        }
        if self.at_punctuation(";") {
            self.advance();
        }
        let end = self.previous_span().end.max(start);
        let span = Span::new(start, end).expect("specialized recovery preserves source order");
        self.error(code, message.to_owned(), span);
        Statement::Error {
            code: code.to_owned(),
            message: message.to_owned(),
            span,
        }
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
                tokens.len() >= 2
                    && tokens[1].text != "("
                    && words("SET")
                    && (words("ON") || words("OFF") || words("="))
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

#[allow(clippy::too_many_lines)]
fn is_reserved_identifier_word(word: &str) -> bool {
    // Based on Microsoft's SQL Server list; the lexer also marks nonreserved
    // contextual words as keywords:
    // https://learn.microsoft.com/en-us/sql/t-sql/language-elements/reserved-keywords-transact-sql
    const RESERVED: &[&str] = &[
        "ADD",
        "ALL",
        "ALTER",
        "AND",
        "ANY",
        "AS",
        "ASC",
        "AUTHORIZATION",
        "BACKUP",
        "BEGIN",
        "BETWEEN",
        "BREAK",
        "BROWSE",
        "BULK",
        "BY",
        "CASCADE",
        "CASE",
        "CHECK",
        "CHECKPOINT",
        "CLOSE",
        "CLUSTERED",
        "COALESCE",
        "COLLATE",
        "COLUMN",
        "COMMIT",
        "COMPUTE",
        "CONSTRAINT",
        "CONTAINS",
        "CONTAINSTABLE",
        "CONTINUE",
        "CONVERT",
        "CREATE",
        "CROSS",
        "CURRENT",
        "CURRENT_DATE",
        "CURRENT_TIME",
        "CURRENT_TIMESTAMP",
        "CURRENT_USER",
        "CURSOR",
        "DATABASE",
        "DBCC",
        "DEALLOCATE",
        "DECLARE",
        "DEFAULT",
        "DELETE",
        "DENY",
        "DESC",
        "DISK",
        "DISTINCT",
        "DISTRIBUTED",
        "DOUBLE",
        "DROP",
        "DUMP",
        "ELSE",
        "END",
        "ERRLVL",
        "ESCAPE",
        "EXCEPT",
        "EXEC",
        "EXECUTE",
        "EXISTS",
        "EXIT",
        "EXTERNAL",
        "FETCH",
        "FILE",
        "FILLFACTOR",
        "FOR",
        "FOREIGN",
        "FREETEXT",
        "FREETEXTTABLE",
        "FROM",
        "FULL",
        "FUNCTION",
        "GOTO",
        "GRANT",
        "GROUP",
        "HAVING",
        "HOLDLOCK",
        "IDENTITY",
        "IDENTITY_INSERT",
        "IDENTITYCOL",
        "IF",
        "IN",
        "INDEX",
        "INNER",
        "INSERT",
        "INTERSECT",
        "INTO",
        "IS",
        "JOIN",
        "KEY",
        "KILL",
        "LEFT",
        "LIKE",
        "LINENO",
        "LOAD",
        "MERGE",
        "NATIONAL",
        "NOCHECK",
        "NONCLUSTERED",
        "NOT",
        "NULL",
        "NULLIF",
        "OF",
        "OFF",
        "OFFSETS",
        "ON",
        "OPEN",
        "OPENDATASOURCE",
        "OPENQUERY",
        "OPENROWSET",
        "OPENXML",
        "OPTION",
        "OR",
        "ORDER",
        "OUTER",
        "OVER",
        "PERCENT",
        "PIVOT",
        "PLAN",
        "PRECISION",
        "PRIMARY",
        "PRINT",
        "PROC",
        "PROCEDURE",
        "PUBLIC",
        "RAISERROR",
        "READ",
        "READTEXT",
        "RECONFIGURE",
        "REFERENCES",
        "REPLICATION",
        "RESTORE",
        "RESTRICT",
        "RETURN",
        "REVERT",
        "REVOKE",
        "RIGHT",
        "ROLLBACK",
        "ROWCOUNT",
        "ROWGUIDCOL",
        "RULE",
        "SAVE",
        "SCHEMA",
        "SECURITYAUDIT",
        "SELECT",
        "SEMANTICKEYPHRASETABLE",
        "SEMANTICSIMILARITYDETAILSTABLE",
        "SEMANTICSIMILARITYTABLE",
        "SESSION_USER",
        "SET",
        "SETUSER",
        "SHUTDOWN",
        "SOME",
        "STATISTICS",
        "SYSTEM_USER",
        "TABLE",
        "TABLESAMPLE",
        "TEXTSIZE",
        "THEN",
        "TO",
        "TOP",
        "TRAN",
        "TRANSACTION",
        "TRIGGER",
        "TRUNCATE",
        "TRY_CONVERT",
        "TSEQUAL",
        "UNION",
        "UNIQUE",
        "UNPIVOT",
        "UPDATE",
        "UPDATETEXT",
        "USE",
        "USER",
        "VALUES",
        "VARYING",
        "VIEW",
        "WAITFOR",
        "WHEN",
        "WHERE",
        "WHILE",
        "WITH",
        "WRITETEXT",
    ];
    RESERVED
        .iter()
        .any(|reserved| word.eq_ignore_ascii_case(reserved))
}

fn specialized_token(token: tsql_model::Token) -> Result<SpecializedToken, EngineError> {
    let kind = match token.kind {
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
    };
    Ok(SpecializedToken {
        kind,
        text: token.text,
        span: token.span,
    })
}
