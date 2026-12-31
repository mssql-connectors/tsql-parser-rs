use tsql_api::EngineError;
use tsql_model::{
    Batch, DdlAction, DdlObject, Diagnostic, DiagnosticSeverity, GoSeparator, Script, Span,
    Statement,
};

use super::{ParserState, EXPECTED_TOKEN, INVALID_GO_REPEAT, RECOVERED_ERROR, UNCONSUMED_INPUT};

impl ParserState<'_> {
    pub(super) fn parse_script(&mut self) -> Result<Script, EngineError> {
        let source_len = self.source.text.len();
        let mut batches = Vec::new();
        let mut batch_start = 0;
        let mut statements = Vec::new();

        loop {
            if self.at_end() {
                if !statements.is_empty() || batch_start < source_len {
                    self.check_create_schema_batch(&statements);
                    batches.push(Batch {
                        statements,
                        separator: None,
                        span: Span::new(batch_start, source_len)
                            .expect("batch source offsets preserve order"),
                    });
                }
                break;
            }

            if self.is_go_separator() {
                let separator = self.parse_go_separator();
                self.check_create_schema_batch(&statements);
                batches.push(Batch {
                    statements,
                    separator: Some(separator.clone()),
                    span: Span::new(batch_start, separator.span.end)
                        .expect("GO follows the batch start"),
                });
                batch_start = separator.span.end;
                statements = Vec::new();
                continue;
            }

            if self.at_punctuation(";") {
                let semicolon = self.advance();
                statements.push(Statement::Empty {
                    span: semicolon.span,
                });
                continue;
            }

            statements.push(self.parse_statement()?);
        }

        Ok(Script {
            batches,
            span: Span::new(0, source_len).expect("source length forms a valid span"),
        })
    }

    /// CREATE SCHEMA must be alone in its batch. Only CREATE TABLE, CREATE VIEW,
    /// GRANT, DENY, and REVOKE may follow it as schema elements, and a
    /// semicolon right after the schema header ends the statement.
    fn check_create_schema_batch(&mut self, statements: &[Statement]) {
        let Some(schema) = statements.iter().position(|statement| {
            matches!(
                statement,
                Statement::Ddl(ddl)
                    if ddl.action == DdlAction::Create && matches!(ddl.object, DdlObject::Schema(_))
            )
        }) else {
            return;
        };
        let message = "CREATE SCHEMA must be the only statement in its batch";
        let mut offending = Vec::new();
        if statements[..schema].iter().any(|statement| {
            !matches!(statement, Statement::Empty { .. } | Statement::Error { .. })
        }) {
            offending.push(statements[schema].span());
        }
        let open = !self.ends_with_semicolon(statements[schema].span());
        for statement in &statements[schema + 1..] {
            match statement {
                Statement::Empty { .. } | Statement::Error { .. } => {}
                Statement::Permission(_) if open => {}
                Statement::Ddl(ddl)
                    if open
                        && ddl.action == DdlAction::Create
                        && matches!(ddl.object, DdlObject::Table(_) | DdlObject::View(_)) => {}
                other => offending.push(other.span()),
            }
        }
        for span in offending {
            self.error(EXPECTED_TOKEN, message.to_owned(), span);
        }
    }

    fn ends_with_semicolon(&self, span: Span) -> bool {
        span.end > 0 && self.source.text.as_bytes().get(span.end - 1) == Some(&b';')
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn parse_statement(&mut self) -> Result<Statement, EngineError> {
        if self.at_keyword("SELECT") {
            return self.parse_select().map(Statement::Select);
        }
        if self.at_keyword("INSERT") {
            return self.parse_insert_statement(None);
        }
        if self.at_keyword("UPDATE") {
            return self.parse_update_statement(None);
        }
        if self.at_keyword("DELETE") {
            return self.parse_delete_statement(None);
        }
        if self.at_keyword("MERGE") {
            return self.parse_merge_statement(None);
        }
        if self.at_keyword("DECLARE") {
            return self.parse_declare_statement();
        }
        if self.at_keyword("SET") {
            if self
                .tokens
                .get(self.position + 1)
                .is_some_and(|token| token.kind != tsql_model::TokenKind::Variable)
            {
                return self.parse_specialized_statement();
            }
            return self.parse_set_statement();
        }
        if self.at_keyword("PRINT") {
            return self.parse_print_statement();
        }
        if self.at_keyword("RETURN") {
            return self.parse_return_statement();
        }
        if self.starts_transaction() {
            return Ok(self.parse_transaction_statement());
        }
        if self.at_keyword("BEGIN") && self.peek_keyword(1, "TRY") {
            return self.parse_try_statement();
        }
        if self.at_keyword("BEGIN")
            && !self.peek_punctuation(2, ":")
            && self.tokens.get(self.position + 1).is_some_and(|token| {
                matches!(
                    token.kind,
                    tsql_model::TokenKind::Identifier | tsql_model::TokenKind::Keyword
                ) && token.text.eq_ignore_ascii_case("CONVERSATION")
            })
        {
            return self.parse_begin_conversation_timer_statement();
        }
        if self.at_keyword("BEGIN") {
            return self.parse_block_statement();
        }
        if self.at_keyword("IF") {
            return self.parse_if_statement();
        }
        if self.at_keyword("WHILE") {
            return self.parse_while_statement();
        }
        if self.at_keyword("BREAK") {
            return Ok(Statement::Break {
                span: self.advance().span,
            });
        }
        if self.at_keyword("CONTINUE") {
            return Ok(Statement::Continue {
                span: self.advance().span,
            });
        }
        if self.at_keyword("THROW") {
            return self.parse_throw_statement();
        }
        if self.at_keyword("RAISERROR") {
            return self.parse_raiserror_statement();
        }
        if self.at_keyword("WAITFOR") {
            return self.parse_waitfor_statement();
        }
        if self.at_keyword("GOTO") {
            return Ok(self.parse_goto_statement());
        }
        if self.at_keyword("EXEC") || self.at_keyword("EXECUTE") {
            return self.parse_execute_statement();
        }
        if ["OPEN", "CLOSE", "DEALLOCATE", "FETCH"]
            .iter()
            .any(|keyword| self.at_keyword(keyword))
        {
            return self.parse_cursor_statement();
        }
        if [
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
            "ENABLE",
            "DISABLE",
        ]
        .iter()
        .any(|word| self.at_word(word))
        {
            return self.parse_specialized_statement();
        }
        if self.at_identifier() && self.peek_punctuation(1, ":") {
            return Ok(self.parse_label_statement());
        }
        if self.at_keyword("WITH") {
            let with_clause = self.parse_with_clause()?;
            if self.at_keyword("SELECT") {
                return self
                    .parse_select_with_clause(with_clause, true)
                    .map(Statement::Select);
            }
            if self.at_keyword("INSERT") {
                return self.parse_insert_statement(with_clause);
            }
            if self.at_keyword("UPDATE") {
                return self.parse_update_statement(with_clause);
            }
            if self.at_keyword("DELETE") {
                return self.parse_delete_statement(with_clause);
            }
            if self.at_keyword("MERGE") {
                return self.parse_merge_statement(with_clause);
            }
            self.expected_token(
                "SELECT, INSERT, UPDATE, DELETE, or MERGE after WITH clause",
                self.current().span,
            );
            return Ok(self.recover_statement(self.current().span.start));
        }
        if ["CREATE", "ALTER", "DROP"]
            .iter()
            .any(|keyword| self.at_keyword(keyword))
        {
            if self.starts_specialized_ddl() {
                return self.parse_specialized_statement();
            }
            return self.parse_ddl_statement();
        }
        if ["GRANT", "DENY", "REVOKE"]
            .iter()
            .any(|keyword| self.at_keyword(keyword))
        {
            return self.parse_permission_statement();
        }

        Ok(self.recover_statement(self.current().span.start))
    }

    pub(super) fn recover_statement(&mut self, start: usize) -> Statement {
        self.synchronize_statement();
        let end = if self.position > 0 {
            self.previous_span().end.max(start)
        } else {
            start
        };
        let span = Span::new(start, end).expect("recovery consumes tokens in source order");
        let message = "statement syntax is malformed or outside the current support profile";
        self.error(RECOVERED_ERROR, message.to_owned(), span);
        Statement::Error {
            code: RECOVERED_ERROR.to_owned(),
            message: message.to_owned(),
            span,
        }
    }

    pub(super) fn synchronize_statement(&mut self) {
        let start = self.position;
        while !self.at_end()
            && !self.at_punctuation(";")
            && !self.is_go_separator()
            && !self.at_keyword("SELECT")
            && !self.at_keyword("INSERT")
            && !self.at_keyword("UPDATE")
            && !self.at_keyword("DELETE")
            && !self.at_keyword("MERGE")
            && !self.at_keyword("DECLARE")
            && !self.at_keyword("SET")
            && !self.at_keyword("PRINT")
            && !self.at_keyword("RETURN")
            && !self.at_keyword("BEGIN")
            && !self.at_keyword("IF")
            && !self.at_keyword("WHILE")
            && !self.at_keyword("BREAK")
            && !self.at_keyword("CONTINUE")
            && !self.at_keyword("THROW")
            && !self.at_keyword("RAISERROR")
            && !self.at_keyword("COMMIT")
            && !self.at_keyword("ROLLBACK")
            && !self.at_keyword("SAVE")
            && !self.at_keyword("WAITFOR")
            && !self.at_keyword("GOTO")
            && !self.at_keyword("EXEC")
            && !self.at_keyword("EXECUTE")
            && !self.at_keyword("OPEN")
            && !self.at_keyword("CLOSE")
            && !self.at_keyword("DEALLOCATE")
            && !self.at_keyword("FETCH")
            && !self.at_keyword("CREATE")
            && !self.at_keyword("ALTER")
            && !self.at_keyword("DROP")
            && !self.at_keyword("GRANT")
            && !self.at_keyword("DENY")
            && !self.at_keyword("REVOKE")
            && !self.at_keyword("USE")
            && !self.at_keyword("BULK")
            && !self.at_keyword("BACKUP")
            && !self.at_keyword("RESTORE")
            && !self.at_keyword("DBCC")
            && !self.at_keyword("KILL")
            && !self.at_keyword("CHECKPOINT")
            && !self.at_keyword("RECONFIGURE")
            && !self.at_keyword("SHUTDOWN")
            && !self.at_keyword("TRUNCATE")
            && !self.at_keyword("ENABLE")
            && !self.at_keyword("DISABLE")
        {
            self.advance();
        }
        if self.position == start {
            self.error(
                UNCONSUMED_INPUT,
                format!("unconsumed input `{}`", self.current().text),
                self.current().span,
            );
            self.advance();
        }
    }

    pub(super) fn parse_go_separator(&mut self) -> GoSeparator {
        let go = self.advance();
        let line_end = self.source.text[go.span.end..]
            .find(['\r', '\n'])
            .map_or(self.source.text.len(), |offset| go.span.end + offset);
        let tail = &self.source.text[go.span.end..line_end];
        let (repeat_count, separator_end, valid) = parse_repeat_tail(tail, go.span.end);

        while !self.at_end() && self.current().span.start < line_end {
            let token = self.advance();
            let _ = token;
        }

        if !valid {
            self.error(
                INVALID_GO_REPEAT,
                "GO repeat count must be one positive decimal integer followed only by comments"
                    .to_owned(),
                Span::new(go.span.end, line_end).expect("GO tail follows GO"),
            );
        }

        GoSeparator {
            repeat_count,
            span: Span::new(go.span.start, separator_end)
                .expect("GO separator spans preserve source order"),
        }
    }

    pub(super) fn error(&mut self, code: &str, message: String, span: Span) {
        self.diagnostics.push(Diagnostic {
            severity: DiagnosticSeverity::Error,
            code: code.to_owned(),
            message,
            span: Some(span),
        });
    }
}

fn parse_repeat_tail(tail: &str, base: usize) -> (Option<u32>, usize, bool) {
    let leading = tail.len() - tail.trim_start_matches(is_horizontal_space).len();
    let content = &tail[leading..];
    if content.is_empty() || comment_tail_only(content) {
        return (None, base + leading, true);
    }

    let digits = content.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return (None, base + tail.len(), false);
    }
    let count = content[..digits]
        .parse::<u32>()
        .ok()
        .filter(|count| *count > 0);
    let suffix = &content[digits..];
    let suffix_trimmed = suffix.trim_start_matches(is_horizontal_space);
    let valid_suffix = comment_tail_only(suffix_trimmed);
    let valid = count.is_some() && valid_suffix;
    (
        if valid { count } else { None },
        base + leading + digits,
        valid,
    )
}

fn comment_tail_only(mut tail: &str) -> bool {
    loop {
        tail = tail.trim_start_matches(is_horizontal_space);
        if tail.is_empty() || tail.starts_with("--") {
            return true;
        }
        if !tail.starts_with("/*") {
            return false;
        }

        let mut depth = 1_u32;
        let mut offset = 2;
        loop {
            if offset >= tail.len() {
                return false;
            }
            if tail[offset..].starts_with("/*") {
                depth = depth.saturating_add(1);
                offset += 2;
            } else if tail[offset..].starts_with("*/") {
                offset += 2;
                depth -= 1;
                if depth == 0 {
                    tail = &tail[offset..];
                    break;
                }
            } else {
                offset += tail[offset..]
                    .chars()
                    .next()
                    .expect("offset is in bounds")
                    .len_utf8();
            }
        }
    }
}

fn is_horizontal_space(character: char) -> bool {
    character.is_ascii_whitespace() && !matches!(character, '\r' | '\n')
}
