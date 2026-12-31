use tsql_api::EngineError;
use tsql_model::{
    BeginConversationTimerStatement, BlockStatement, CursorAction, CursorOption, CursorStatement,
    CursorType, Declaration, DeclareStatement, DelayedDurability, ExecuteArgument, ExecuteSource,
    ExecuteStatement, ExecuteTarget, Expression, FetchDirection, GotoStatement, Identifier,
    IfStatement, LabelStatement, Literal, LiteralKind, Name, PrintStatement, RaiserrorStatement,
    ReturnStatement, SetStatement, Span, Statement, ThrowStatement, TokenKind, TransactionAction,
    TransactionMark, TransactionStatement, TryCatchStatement, WaitForKind, WaitForStatement,
    WhileStatement,
};

use super::{ParserState, RECOVERED_ERROR};

impl ParserState<'_> {
    pub(super) fn parse_begin_conversation_timer_statement(
        &mut self,
    ) -> Result<Statement, EngineError> {
        let start = self.advance().span.start;
        self.advance(); // CONVERSATION was checked by dispatch.
        if self.take_word("TIMER").is_none() {
            self.expected_token("TIMER", self.current().span);
            return Ok(self.recover_conversation_timer(start));
        }
        if self.expect_punctuation("(").is_none() {
            return Ok(self.recover_conversation_timer(start));
        }
        let Some(handle) =
            self.parse_conversation_timer_operand("conversation handle expression")?
        else {
            return Ok(self.recover_conversation_timer(start));
        };
        if self.expect_punctuation(")").is_none() {
            return Ok(self.recover_conversation_timer(start));
        }
        if self.take_word("TIMEOUT").is_none() {
            self.expected_token("TIMEOUT", self.current().span);
            return Ok(self.recover_conversation_timer(start));
        }
        if self.take_operator("=").is_none() {
            self.expected_token("=", self.current().span);
            return Ok(self.recover_conversation_timer(start));
        }
        let Some(timeout) = self.parse_conversation_timer_operand("timeout expression")? else {
            return Ok(self.recover_conversation_timer(start));
        };
        if !self.is_conversation_timer_boundary() {
            self.expected_token("end of conversation timer statement", self.current().span);
            return Ok(self.recover_conversation_timer(start));
        }
        Ok(Statement::BeginConversationTimer(
            BeginConversationTimerStatement {
                span: Span::new(start, timeout.span().end).expect("timer tokens preserve order"),
                handle,
                timeout,
            },
        ))
    }

    fn parse_conversation_timer_operand(
        &mut self,
        what: &str,
    ) -> Result<Option<Expression>, EngineError> {
        // The expression parser would swallow a following statement keyword, so
        // a malformed operand is rescanned by timer recovery instead.
        let start = self.position;
        let diagnostics = self.diagnostics.len();
        if self.is_conversation_timer_boundary() {
            self.expected_token(what, self.current().span);
            return Ok(None);
        }
        let operand = self.parse_scalar_expression(0)?;
        if operand.is_none() {
            self.expected_token(what, self.current().span);
        }
        if operand.is_none() || self.diagnostics.len() > diagnostics {
            self.position = start;
            return Ok(None);
        }
        Ok(operand)
    }

    fn is_conversation_timer_boundary(&self) -> bool {
        self.is_statement_boundary()
            || [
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
            || (self.at_identifier() && self.peek_punctuation(1, ":"))
    }

    fn recover_conversation_timer(&mut self, start: usize) -> Statement {
        let mut case_depth = 0usize;
        let mut parentheses = 0usize;
        let mut tentative_select = None;
        loop {
            // CASE delimiters in unsupported operands do not close an outer IF/block.
            if self.at_keyword("CASE") {
                case_depth += 1;
            } else if case_depth > 0 && self.at_keyword("END") {
                case_depth -= 1;
            } else if case_depth > 0 && self.at_keyword("ELSE") {
                self.advance();
                if self.is_conversation_timer_boundary() {
                    self.position -= 1;
                    break;
                }
                continue;
            } else if self.is_conversation_timer_boundary() {
                if parentheses > 0
                    && (self.at_keyword("SELECT")
                        || (tentative_select.is_some() && self.at_keyword("WITH")))
                {
                    tentative_select.get_or_insert((self.position, parentheses));
                } else {
                    // An unclosed parenthesis must not swallow a following SELECT.
                    if let Some((position, _)) = tentative_select {
                        self.position = position;
                    }
                    break;
                }
            }
            if self.at_punctuation("(") {
                parentheses += 1;
            } else if self.at_punctuation(")") {
                parentheses = parentheses.saturating_sub(1);
                if tentative_select.is_some_and(|(_, depth)| parentheses < depth) {
                    tentative_select = None;
                }
            }
            self.advance();
        }
        let span = Span::new(start, self.previous_span().end)
            .expect("timer recovery follows consumed BEGIN tokens");
        let message = "malformed or unsupported BEGIN CONVERSATION TIMER syntax";
        self.error(RECOVERED_ERROR, message.to_owned(), span);
        Statement::Error {
            code: RECOVERED_ERROR.to_owned(),
            message: message.to_owned(),
            span,
        }
    }

    pub(super) fn parse_declare_statement(&mut self) -> Result<Statement, EngineError> {
        let start = self
            .expect_keyword("DECLARE")
            .expect("DECLARE dispatch guarantees token")
            .span
            .start;
        let mut declarations = Vec::new();
        while let Some(declaration) = self.parse_declaration()? {
            declarations.push(declaration);
            if self.take_punctuation(",").is_none() {
                break;
            }
        }
        if declarations.is_empty() {
            self.expected_token("variable or cursor declaration", self.current().span);
        }
        let end = declarations
            .last()
            .map_or(self.previous_span().end, |declaration| {
                declaration.span().end
            });
        Ok(Statement::Declare(DeclareStatement {
            declarations,
            span: Span::new(start, end).expect("DECLARE tokens preserve order"),
        }))
    }

    fn parse_declaration(&mut self) -> Result<Option<Declaration>, EngineError> {
        let start = self.current().span.start;
        if self.current().kind == TokenKind::Variable {
            let name = self
                .take_variable()
                .expect("variable declaration was checked");
            let _ = self.take_keyword("AS");
            if self.take_keyword("CURSOR").is_some() {
                let end = self.previous_span().end;
                return Ok(Some(Declaration::Variable {
                    name,
                    data_type: None,
                    value: None,
                    cursor: true,
                    span: Span::new(start, end).expect("cursor variable tokens preserve order"),
                }));
            }
            let data_type = self.parse_data_type()?;
            let value = if self.take_operator("=").is_some() {
                self.parse_scalar_expression(0)?.map(Box::new)
            } else {
                None
            };
            let end = value
                .as_ref()
                .map_or(data_type.span.end, |expression| expression.span().end);
            return Ok(Some(Declaration::Variable {
                name,
                data_type: Some(data_type),
                value,
                cursor: false,
                span: Span::new(start, end).expect("variable declaration tokens preserve order"),
            }));
        }

        let Some(name) = self.take_identifier() else {
            return Ok(None);
        };
        let _ = self.expect_keyword("CURSOR");
        let cursor_type = if self.take_keyword("LOCAL").is_some() {
            Some(CursorType::Local)
        } else if self.take_keyword("GLOBAL").is_some() {
            Some(CursorType::Global)
        } else {
            None
        };
        let mut options = Vec::new();
        loop {
            let option = [
                ("FORWARD_ONLY", CursorOption::ForwardOnly),
                ("SCROLL", CursorOption::Scroll),
                ("STATIC", CursorOption::Static),
                ("KEYSET", CursorOption::Keyset),
                ("DYNAMIC", CursorOption::Dynamic),
                ("FAST_FORWARD", CursorOption::FastForward),
                ("READ_ONLY", CursorOption::ReadOnly),
                ("SCROLL_LOCKS", CursorOption::ScrollLocks),
                ("OPTIMISTIC", CursorOption::Optimistic),
                ("TYPE_WARNING", CursorOption::TypeWarning),
            ]
            .iter()
            .find_map(|(word, option)| self.at_keyword(word).then_some(*option));
            let Some(option) = option else {
                break;
            };
            self.advance();
            options.push(option);
        }
        let _ = self.expect_keyword("FOR");
        let query = if self.at_keyword("SELECT") || self.at_keyword("WITH") {
            Some(Box::new(self.parse_select()?))
        } else {
            self.expected_token("cursor SELECT query", self.current().span);
            None
        };
        let end = query
            .as_deref()
            .map_or(self.previous_span().end, |query| query.span.end);
        Ok(Some(Declaration::Cursor {
            name,
            cursor_type,
            options,
            query,
            span: Span::new(start, end).expect("cursor declaration tokens preserve order"),
        }))
    }

    pub(super) fn parse_set_statement(&mut self) -> Result<Statement, EngineError> {
        let keyword = self.advance();
        if self.current().kind != TokenKind::Variable {
            return Err(EngineError::Unsupported("SET option syntax"));
        }
        let target = self
            .take_variable()
            .expect("SET variable target was checked");
        let Some(operator) = self.parse_assignment_operator() else {
            return Ok(self.recover_statement(keyword.span.start));
        };
        let Some(value) = self.parse_scalar_expression(0)? else {
            return Ok(self.recover_statement(keyword.span.start));
        };
        Ok(Statement::Set(SetStatement {
            span: Span::new(keyword.span.start, value.span().end)
                .expect("SET tokens preserve order"),
            target,
            operator,
            value,
        }))
    }

    pub(super) fn parse_print_statement(&mut self) -> Result<Statement, EngineError> {
        let start = self.advance().span.start;
        let Some(value) = self.parse_scalar_expression(0)? else {
            return Ok(self.recover_statement(start));
        };
        Ok(Statement::Print(PrintStatement {
            span: Span::new(start, value.span().end).expect("PRINT tokens preserve order"),
            value,
        }))
    }

    pub(super) fn parse_return_statement(&mut self) -> Result<Statement, EngineError> {
        let token = self.advance();
        let value = if self.is_statement_boundary()
            || self.at_keyword("SELECT")
            || self.at_keyword("WITH")
            || self.at_keyword("INSERT")
            || self.at_keyword("UPDATE")
            || self.at_keyword("DELETE")
            || self.at_keyword("MERGE")
            || self.at_keyword("DECLARE")
            || self.at_keyword("SET")
            || self.at_keyword("PRINT")
            || self.at_keyword("IF")
            || self.at_keyword("WHILE")
        {
            None
        } else {
            self.parse_scalar_expression(0)?
        };
        let end = value
            .as_ref()
            .map_or(token.span.end, |expression| expression.span().end);
        Ok(Statement::Return(ReturnStatement {
            value,
            span: Span::new(token.span.start, end).expect("RETURN tokens preserve order"),
        }))
    }

    pub(super) fn parse_block_statement(&mut self) -> Result<Statement, EngineError> {
        let block = self.parse_block()?;
        Ok(Statement::Block(block))
    }

    fn parse_block(&mut self) -> Result<BlockStatement, EngineError> {
        let begin = self.advance();
        let statements = self.parse_block_statements()?;
        let end = self
            .expect_keyword("END")
            .map_or_else(|| self.previous_span().end, |token| token.span.end);
        Ok(BlockStatement {
            statements,
            span: Span::new(begin.span.start, end).expect("block tokens preserve order"),
        })
    }

    fn parse_block_statements(&mut self) -> Result<Vec<Statement>, EngineError> {
        let mut statements = Vec::new();
        while !self.at_end() && !self.at_keyword("END") && !self.is_go_separator() {
            if self.at_punctuation(";") {
                statements.push(Statement::Empty {
                    span: self.advance().span,
                });
                continue;
            }
            statements.push(self.parse_statement()?);
        }
        Ok(statements)
    }

    pub(super) fn parse_if_statement(&mut self) -> Result<Statement, EngineError> {
        let start = self.advance().span.start;
        let Some(condition) = self.parse_predicate_expression()? else {
            return Ok(self.recover_statement(start));
        };
        let then_branch = Box::new(self.parse_statement()?);
        let _ = self.take_punctuation(";");
        let else_branch = if self.take_keyword("ELSE").is_some() {
            Some(Box::new(self.parse_statement()?))
        } else {
            None
        };
        let end = else_branch
            .as_deref()
            .map_or(then_branch.span().end, |statement| statement.span().end);
        Ok(Statement::If(IfStatement {
            condition,
            then_branch,
            else_branch,
            span: Span::new(start, end).expect("IF tokens preserve order"),
        }))
    }

    pub(super) fn parse_while_statement(&mut self) -> Result<Statement, EngineError> {
        let start = self.advance().span.start;
        let Some(condition) = self.parse_predicate_expression()? else {
            return Ok(self.recover_statement(start));
        };
        let body = Box::new(self.parse_statement()?);
        Ok(Statement::While(WhileStatement {
            condition,
            span: Span::new(start, body.span().end).expect("WHILE tokens preserve order"),
            body,
        }))
    }

    pub(super) fn parse_try_statement(&mut self) -> Result<Statement, EngineError> {
        let start = self.advance().span.start;
        let _ = self.expect_keyword("TRY");
        let try_statements = self.parse_block_statements()?;
        let try_end = self
            .expect_keyword("END")
            .map_or_else(|| self.previous_span().end, |token| token.span.end)
            .max(start);
        let _ = self.expect_keyword("TRY");
        let catch_start = self
            .expect_keyword("BEGIN")
            .map_or_else(|| self.current().span.start, |token| token.span.start);
        let _ = self.expect_keyword("CATCH");
        let catch_statements = self.parse_block_statements()?;
        let catch_end = self
            .expect_keyword("END")
            .map_or_else(|| self.previous_span().end, |token| token.span.end)
            .max(catch_start);
        let _ = self.expect_keyword("CATCH");
        Ok(Statement::TryCatch(TryCatchStatement {
            try_block: BlockStatement {
                statements: try_statements,
                span: Span::new(start, try_end).expect("TRY block tokens preserve order"),
            },
            catch_block: BlockStatement {
                statements: catch_statements,
                span: Span::new(catch_start, catch_end).expect("CATCH block tokens preserve order"),
            },
            span: Span::new(start, catch_end.max(try_end))
                .expect("TRY/CATCH tokens preserve order"),
        }))
    }

    pub(super) fn parse_throw_statement(&mut self) -> Result<Statement, EngineError> {
        let start = self.advance().span.start;
        if self.is_statement_boundary() {
            return Ok(Statement::Throw(ThrowStatement {
                error_number: None,
                message: None,
                state: None,
                span: Span::new(start, self.previous_span().end)
                    .expect("THROW token preserves its span"),
            }));
        }
        let error_number = self.parse_scalar_expression(0)?;
        let message = if self.take_punctuation(",").is_some() {
            self.parse_scalar_expression(0)?
        } else {
            None
        };
        let state = if self.take_punctuation(",").is_some() {
            self.parse_scalar_expression(0)?
        } else {
            None
        };
        if error_number.is_none() || message.is_none() || state.is_none() {
            self.expected_token(
                "THROW error number, message, and state",
                self.current().span,
            );
        }
        let end = state
            .as_ref()
            .or(message.as_ref())
            .or(error_number.as_ref())
            .map_or(self.previous_span().end, |expression| expression.span().end);
        Ok(Statement::Throw(ThrowStatement {
            error_number,
            message,
            state,
            span: Span::new(start, end).expect("THROW tokens preserve order"),
        }))
    }

    pub(super) fn parse_raiserror_statement(&mut self) -> Result<Statement, EngineError> {
        let start = self.advance().span.start;
        let _ = self.expect_punctuation("(");
        let Some(message) = self.parse_scalar_expression(0)? else {
            return Ok(self.recover_statement(start));
        };
        let _ = self.expect_punctuation(",");
        let Some(severity) = self.parse_scalar_expression(0)? else {
            return Ok(self.recover_statement(start));
        };
        let _ = self.expect_punctuation(",");
        let Some(state) = self.parse_scalar_expression(0)? else {
            return Ok(self.recover_statement(start));
        };
        let mut arguments = Vec::new();
        while self.take_punctuation(",").is_some() {
            if let Some(argument) = self.parse_scalar_expression(0)? {
                arguments.push(argument);
            }
        }
        let close = self.expect_punctuation(")");
        let mut options = Vec::new();
        if self.take_keyword("WITH").is_some() {
            loop {
                let Some(option) = self.take_identifier_or_keyword() else {
                    self.expected_token("RAISERROR option", self.current().span);
                    break;
                };
                options.push(option);
                if self.take_punctuation(",").is_none() {
                    break;
                }
            }
        }
        let end = options.last().map_or_else(
            || close.map_or(state.span().end, |token| token.span.end),
            |option| option.span.end,
        );
        Ok(Statement::Raiserror(RaiserrorStatement {
            message,
            severity,
            state,
            arguments,
            options,
            span: Span::new(start, end).expect("RAISERROR tokens preserve order"),
        }))
    }

    pub(super) fn parse_transaction_statement(&mut self) -> Statement {
        let start = self.current().span.start;
        let position = self.position;
        let action = if self.take_keyword("BEGIN").is_some() {
            TransactionAction::Begin
        } else if self.take_keyword("COMMIT").is_some() {
            TransactionAction::Commit
        } else if self.take_keyword("ROLLBACK").is_some() {
            TransactionAction::Rollback
        } else if self.take_keyword("SAVE").is_some() {
            TransactionAction::Save
        } else {
            unreachable!("transaction dispatch guarantees an action")
        };
        let distributed =
            action == TransactionAction::Begin && self.take_word("DISTRIBUTED").is_some();
        let transaction_keyword = self
            .take_keyword("TRAN")
            .or_else(|| self.take_keyword("TRANSACTION"));
        if (distributed || action == TransactionAction::Save) && transaction_keyword.is_none() {
            return self.recover_transaction(start, position);
        }
        if matches!(
            action,
            TransactionAction::Commit | TransactionAction::Rollback
        ) && self.take_keyword("WORK").is_some()
        {
            let Ok(delayed_durability) = self.take_delayed_durability(action) else {
                return self.recover_transaction(start, position);
            };
            return Statement::Transaction(TransactionStatement {
                action,
                name: None,
                distributed: false,
                mark: None,
                delayed_durability,
                span: Span::new(start, self.previous_span().end)
                    .expect("ROLLBACK WORK tokens preserve order"),
            });
        }
        let name = if transaction_keyword.is_some() {
            self.take_variable().or_else(|| {
                if self.at_transaction_name() {
                    self.take_identifier_or_keyword()
                } else {
                    None
                }
            })
        } else {
            None
        };
        if action == TransactionAction::Save && name.is_none() {
            return self.recover_transaction(start, position);
        }
        let Ok(delayed_durability) = self.take_delayed_durability(action) else {
            return self.recover_transaction(start, position);
        };
        let mark = if self.take_keyword("WITH").is_some() {
            if action != TransactionAction::Begin || self.take_word("MARK").is_none() {
                return self.recover_transaction(start, position);
            }
            let mark_start = self.tokens[self.position - 2].span.start;
            let description = self.take_mark_description();
            if matches!(
                self.current().kind,
                TokenKind::Number | TokenKind::Variable | TokenKind::Identifier
            ) && !self.at_statement_starter()
                && !self.is_go_separator()
                && !self.peek_punctuation(1, ":")
            {
                return self.recover_transaction(start, position);
            }
            Some(TransactionMark {
                description,
                span: Span::new(mark_start, self.previous_span().end)
                    .expect("mark tokens preserve order"),
            })
        } else {
            None
        };
        Statement::Transaction(TransactionStatement {
            action,
            span: Span::new(start, self.previous_span().end)
                .expect("transaction tokens preserve order"),
            name,
            distributed,
            mark,
            delayed_durability,
        })
    }

    fn take_mark_description(&mut self) -> Option<Expression> {
        match self.current().kind {
            TokenKind::StringLiteral => {
                let token = self.advance();
                Some(Expression::Literal(Literal {
                    kind: LiteralKind::String,
                    text: token.text,
                    span: token.span,
                }))
            }
            TokenKind::Variable => {
                let token = self.advance();
                Some(Expression::Variable {
                    text: token.text,
                    span: token.span,
                })
            }
            _ => None,
        }
    }

    // `Err` means a malformed `WITH (...)`; `Ok(None)` means no such clause.
    fn take_delayed_durability(
        &mut self,
        action: TransactionAction,
    ) -> Result<Option<DelayedDurability>, ()> {
        if action != TransactionAction::Commit
            || !self.at_keyword("WITH")
            || !self.peek_punctuation(1, "(")
        {
            return Ok(None);
        }
        self.advance();
        self.parse_delayed_durability().map(Some).ok_or(())
    }

    fn parse_delayed_durability(&mut self) -> Option<DelayedDurability> {
        self.take_punctuation("(")?;
        self.take_word("DELAYED_DURABILITY")?;
        self.take_operator("=")?;
        let value = if self.take_word("ON").is_some() {
            DelayedDurability::On
        } else {
            self.take_word("OFF")?;
            DelayedDurability::Off
        };
        self.take_punctuation(")")?;
        Some(value)
    }

    pub(super) fn parse_waitfor_statement(&mut self) -> Result<Statement, EngineError> {
        let start = self.advance().span.start;
        let kind = if self.take_keyword("DELAY").is_some() {
            WaitForKind::Delay
        } else if self.take_keyword("TIME").is_some() {
            WaitForKind::Time
        } else {
            return Err(EngineError::Unsupported(
                "WAITFOR statement syntax other than DELAY or TIME",
            ));
        };
        let Some(value) = self.parse_scalar_expression(0)? else {
            return Ok(self.recover_statement(start));
        };
        Ok(Statement::WaitFor(WaitForStatement {
            kind,
            span: Span::new(start, value.span().end).expect("WAITFOR tokens preserve order"),
            value,
        }))
    }

    pub(super) fn parse_goto_statement(&mut self) -> Statement {
        let start = self.advance().span.start;
        let Some(label) = self.take_identifier() else {
            return self.recover_statement(start);
        };
        Statement::Goto(GotoStatement {
            span: Span::new(start, label.span.end).expect("GOTO tokens preserve order"),
            label,
        })
    }

    pub(super) fn parse_label_statement(&mut self) -> Statement {
        let label = self
            .take_identifier()
            .expect("label dispatch guarantees identifier");
        let colon = self
            .expect_punctuation(":")
            .expect("label dispatch guarantees colon");
        Statement::Label(LabelStatement {
            span: Span::new(label.span.start, colon.span.end).expect("label tokens preserve order"),
            label,
        })
    }

    pub(super) fn parse_execute_statement(&mut self) -> Result<Statement, EngineError> {
        let execute_start = self.advance().span.start;
        let return_status =
            if self.current().kind == TokenKind::Variable && self.peek_operator(1, "=") {
                let variable = self.take_variable();
                let _ = self.advance();
                variable
            } else {
                None
            };
        let (target, arguments, at_server, end) = self.parse_execute_body()?;
        let span = Span::new(
            return_status
                .as_ref()
                .map_or(execute_start, |status| status.span.start),
            end,
        )
        .expect("EXECUTE tokens preserve order");
        Ok(Statement::Execute(ExecuteStatement {
            source: ExecuteSource {
                target,
                arguments,
                at_server: at_server.clone(),
                span: Span::new(execute_start, end).expect("EXECUTE source tokens preserve order"),
            },
            return_status,
            span,
        }))
    }

    /// Parses the procedure or dynamic-string call after EXEC. Only a
    /// parenthesized dynamic string takes `AT linked_server`, and positional
    /// arguments may not follow a named one (DEFAULT excepted). Returns the
    /// end offset of the consumed tokens.
    #[allow(clippy::type_complexity)]
    pub(super) fn parse_execute_body(
        &mut self,
    ) -> Result<(ExecuteTarget, Vec<ExecuteArgument>, Option<Name>, usize), EngineError> {
        let linked_server_form = self.at_punctuation("(");
        let target = if self.current().kind == TokenKind::Variable {
            let token = self.advance();
            ExecuteTarget::Dynamic(Expression::Variable {
                text: token.text,
                span: token.span,
            })
        } else if self.at_punctuation("(") {
            let Some(expression) = self.parse_scalar_expression(0)? else {
                return Ok((
                    ExecuteTarget::Procedure(tsql_model::Name {
                        parts: Vec::new(),
                        span: self.current().span,
                    }),
                    Vec::new(),
                    None,
                    self.current().span.start,
                ));
            };
            ExecuteTarget::Dynamic(expression)
        } else {
            let Some(procedure) = self.parse_name("EXECUTE procedure name") else {
                return Ok((
                    ExecuteTarget::Procedure(tsql_model::Name {
                        parts: Vec::new(),
                        span: self.current().span,
                    }),
                    Vec::new(),
                    None,
                    self.current().span.start,
                ));
            };
            ExecuteTarget::Procedure(procedure)
        };
        let mut arguments = Vec::new();
        let mut named = false;
        while !self.is_statement_boundary()
            && !self.at_keyword("OPTION")
            && (!linked_server_form || !self.at_keyword("AT"))
        {
            let parameter =
                if self.current().kind == TokenKind::Variable && self.peek_operator(1, "=") {
                    let identifier = self.take_variable();
                    let _ = self.advance();
                    identifier
                } else {
                    None
                };
            let value_start = self.current().span.start;
            let Some(value) = self.parse_dml_value_expression()? else {
                break;
            };
            if parameter.is_some() {
                named = true;
            } else if named
                && !matches!(&value, Expression::Literal(literal) if literal.kind == LiteralKind::Default)
            {
                self.error(
                    super::EXPECTED_TOKEN,
                    "parameters after a named parameter must also be named (@name = value)"
                        .to_owned(),
                    Span::new(value_start, value.span().end)
                        .expect("EXECUTE argument tokens preserve order"),
                );
            }
            let output = self.take_keyword("OUTPUT").is_some();
            let start = parameter
                .as_ref()
                .map_or(value.span().start, |identifier| identifier.span.start);
            let end = if output {
                self.previous_span().end
            } else {
                value.span().end
            };
            arguments.push(ExecuteArgument {
                parameter,
                value,
                output,
                span: Span::new(start, end).expect("EXECUTE argument tokens preserve order"),
            });
            if self.take_punctuation(",").is_none() {
                break;
            }
        }
        let end = arguments
            .last()
            .map_or(target.span().end, |argument| argument.span.end);
        let at_server = if linked_server_form && self.take_keyword("AT").is_some() {
            self.parse_name("EXECUTE AT linked server")
        } else {
            None
        };
        let end = at_server.as_ref().map_or(end, |server| server.span.end);
        Ok((target, arguments, at_server, end))
    }

    pub(super) fn parse_cursor_statement(&mut self) -> Result<Statement, EngineError> {
        let start = self.current().span.start;
        if self.take_keyword("OPEN").is_some() {
            return Ok(self.finish_cursor_action(start, CursorAction::Open));
        }
        if self.take_keyword("CLOSE").is_some() {
            return Ok(self.finish_cursor_action(start, CursorAction::Close));
        }
        if self.take_keyword("DEALLOCATE").is_some() {
            return Ok(self.finish_cursor_action(start, CursorAction::Deallocate));
        }
        self.advance();
        let direction = if self.take_keyword("NEXT").is_some() {
            FetchDirection::Next
        } else if self.take_keyword("PRIOR").is_some() {
            FetchDirection::Prior
        } else if self.take_keyword("FIRST").is_some() {
            FetchDirection::First
        } else if self.take_keyword("LAST").is_some() {
            FetchDirection::Last
        } else if self.take_keyword("ABSOLUTE").is_some() {
            FetchDirection::Absolute
        } else if self.take_keyword("RELATIVE").is_some() {
            FetchDirection::Relative
        } else {
            FetchDirection::Next
        };
        let offset = if matches!(
            direction,
            FetchDirection::Absolute | FetchDirection::Relative
        ) {
            self.parse_scalar_expression(0)?.map(Box::new)
        } else {
            None
        };
        let _ = self.take_keyword("FROM");
        let global = self.take_keyword("GLOBAL").is_some();
        let Some(name) = self.take_identifier().or_else(|| self.take_variable()) else {
            return Ok(self.recover_statement(start));
        };
        let mut into = Vec::new();
        if self.take_keyword("INTO").is_some() {
            loop {
                let Some(variable) = self.take_variable() else {
                    self.expected_token("variable after FETCH INTO", self.current().span);
                    break;
                };
                into.push(variable);
                if self.take_punctuation(",").is_none() {
                    break;
                }
            }
        }
        let end = into
            .last()
            .map_or(name.span.end, |variable| variable.span.end);
        Ok(Statement::Cursor(CursorStatement::Fetch {
            direction,
            offset,
            global,
            name,
            into,
            span: Span::new(start, end).expect("FETCH tokens preserve order"),
        }))
    }

    fn finish_cursor_action(&mut self, start: usize, action: CursorAction) -> Statement {
        let global = self.take_keyword("GLOBAL").is_some();
        let Some(name) = self.take_identifier().or_else(|| self.take_variable()) else {
            return self.recover_statement(start);
        };
        Statement::Cursor(CursorStatement::Action {
            action,
            global,
            span: Span::new(start, name.span.end).expect("cursor action tokens preserve order"),
            name,
        })
    }

    pub(super) fn starts_transaction(&self) -> bool {
        if self.at_keyword("BEGIN") {
            return self.peek_keyword(1, "TRAN")
                || self.peek_keyword(1, "TRANSACTION")
                || self.tokens.get(self.position + 1).is_some_and(|token| {
                    matches!(token.kind, TokenKind::Identifier | TokenKind::Keyword)
                        && token.text.eq_ignore_ascii_case("DISTRIBUTED")
                });
        }
        self.at_keyword("COMMIT") || self.at_keyword("ROLLBACK") || self.at_keyword("SAVE")
    }

    fn is_statement_boundary(&self) -> bool {
        self.at_end()
            || self.at_punctuation(";")
            || self.at_keyword("END")
            || self.at_keyword("ELSE")
            || self.at_keyword("CATCH")
            || self.is_go_separator()
    }

    fn take_variable(&mut self) -> Option<Identifier> {
        (self.current().kind == TokenKind::Variable).then(|| {
            let token = self.advance();
            Identifier {
                text: token.text,
                span: token.span,
            }
        })
    }

    fn take_identifier_or_keyword(&mut self) -> Option<Identifier> {
        if !matches!(
            self.current().kind,
            TokenKind::Identifier | TokenKind::Keyword
        ) {
            return None;
        }
        let token = self.advance();
        Some(Identifier {
            text: token.text,
            span: token.span,
        })
    }

    pub(super) fn take_operator(&mut self, operator: &str) -> Option<tsql_model::Token> {
        (self.current().kind == TokenKind::Operator && self.current().text == operator)
            .then(|| self.advance())
    }
}
