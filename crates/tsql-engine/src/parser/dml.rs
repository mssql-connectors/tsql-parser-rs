use tsql_api::EngineError;
use tsql_model::{
    Assignment, AssignmentOperator, DeleteStatement, DmlTarget, Expression, Identifier, Literal,
    LiteralKind, Name, Span, Statement, TokenKind, UpdateStatement, WithClause,
};

use super::ParserState;

impl ParserState<'_> {
    pub(super) fn parse_update_statement(
        &mut self,
        with_clause: Option<WithClause>,
    ) -> Result<Statement, EngineError> {
        let start = with_clause
            .as_ref()
            .map_or(self.current().span.start, |clause| clause.span.start);
        let update = self
            .take_keyword("UPDATE")
            .expect("UPDATE dispatch guarantees an UPDATE token");
        let top = self.parse_top_clause()?;
        if top.as_ref().is_some_and(|clause| clause.with_ties) {
            self.error(
                super::EXPECTED_TOKEN,
                "UPDATE TOP does not support WITH TIES".to_owned(),
                top.as_ref().expect("TOP was checked").span,
            );
        }
        let Some(target) = self.parse_dml_target("UPDATE target", false)? else {
            return Ok(self.recover_statement(start));
        };
        if self.expect_keyword("SET").is_none() {
            return Ok(self.recover_statement(start));
        }
        let assignments = self.parse_assignments()?;
        if assignments.is_empty() {
            self.expected_token("UPDATE assignment", self.current().span);
            return Ok(self.recover_statement(start));
        }
        let output = self.parse_output_clause()?;
        let from = if self.take_keyword("FROM").is_some() {
            self.parse_from_sources()?
        } else {
            Vec::new()
        };
        if self.at_keyword("CURRENT") && self.peek_keyword(1, "OF") {
            self.error(
                "PARSER_UNSUPPORTED_CURRENT_OF",
                "CURRENT OF is unsupported outside the cursor profile".to_owned(),
                self.current().span,
            );
            return Ok(self.recover_statement(start));
        }
        let where_clause = if self.take_keyword("WHERE").is_some() {
            if self.at_keyword("CURRENT") && self.peek_keyword(1, "OF") {
                self.error(
                    "PARSER_UNSUPPORTED_CURRENT_OF",
                    "CURRENT OF is unsupported outside the cursor profile".to_owned(),
                    self.current().span,
                );
                return Ok(self.recover_statement(start));
            }
            self.parse_predicate_expression()?
        } else {
            None
        };
        let option = self.parse_option_clause()?;
        let end = self.previous_span().end;
        Ok(Statement::Update(UpdateStatement {
            with_clause,
            top,
            target,
            assignments,
            output,
            from,
            where_clause,
            option,
            span: Span::new(start.min(update.span.start), end)
                .expect("UPDATE tokens preserve source order"),
        }))
    }

    pub(super) fn parse_delete_statement(
        &mut self,
        with_clause: Option<WithClause>,
    ) -> Result<Statement, EngineError> {
        let start = with_clause
            .as_ref()
            .map_or(self.current().span.start, |clause| clause.span.start);
        let delete = self
            .take_keyword("DELETE")
            .expect("DELETE dispatch guarantees a DELETE token");
        let top = self.parse_top_clause()?;
        if top.as_ref().is_some_and(|clause| clause.with_ties) {
            self.error(
                super::EXPECTED_TOKEN,
                "DELETE TOP does not support WITH TIES".to_owned(),
                top.as_ref().expect("TOP was checked").span,
            );
        }
        let _ = self.take_keyword("FROM");
        let Some(target) = self.parse_dml_target("DELETE target", false)? else {
            return Ok(self.recover_statement(start));
        };
        let output = self.parse_output_clause()?;
        let from = if self.take_keyword("FROM").is_some() {
            self.parse_from_sources()?
        } else {
            Vec::new()
        };
        if self.at_keyword("CURRENT") && self.peek_keyword(1, "OF") {
            self.error(
                "PARSER_UNSUPPORTED_CURRENT_OF",
                "CURRENT OF is unsupported outside the cursor profile".to_owned(),
                self.current().span,
            );
            return Ok(self.recover_statement(start));
        }
        let where_clause = if self.take_keyword("WHERE").is_some() {
            if self.at_keyword("CURRENT") && self.peek_keyword(1, "OF") {
                self.error(
                    "PARSER_UNSUPPORTED_CURRENT_OF",
                    "CURRENT OF is unsupported outside the cursor profile".to_owned(),
                    self.current().span,
                );
                return Ok(self.recover_statement(start));
            }
            self.parse_predicate_expression()?
        } else {
            None
        };
        let option = self.parse_option_clause()?;
        let end = self.previous_span().end;
        Ok(Statement::Delete(DeleteStatement {
            with_clause,
            top,
            target,
            output,
            from,
            where_clause,
            option,
            span: Span::new(start.min(delete.span.start), end)
                .expect("DELETE tokens preserve source order"),
        }))
    }

    /// Parses a DML target. Only MERGE takes an alias, and it follows the
    /// table hints (`target WITH (hint) AS alias`); UPDATE and DELETE alias
    /// the table in FROM instead.
    pub(super) fn parse_dml_target(
        &mut self,
        description: &str,
        allow_alias: bool,
    ) -> Result<Option<DmlTarget>, EngineError> {
        let name = if self.current().kind == TokenKind::Variable {
            let token = self.advance();
            Name {
                parts: vec![Identifier {
                    text: token.text,
                    span: token.span,
                }],
                span: token.span,
            }
        } else {
            let Some(name) = self.parse_name(description) else {
                return Ok(None);
            };
            name
        };
        let hints = self.parse_table_hints()?;
        let alias = if allow_alias {
            self.optional_from_alias()
        } else {
            None
        };
        let end = alias.as_ref().map_or(
            hints.last().map_or(name.span.end, |hint| hint.span.end),
            |alias| alias.span.end,
        );
        Ok(Some(DmlTarget {
            span: Span::new(name.span.start, end).expect("DML target tokens preserve source order"),
            name,
            alias,
            hints,
        }))
    }

    pub(super) fn parse_assignments(&mut self) -> Result<Vec<Assignment>, EngineError> {
        let mut assignments = Vec::new();
        while let Some(target) = self.parse_assignment_target() {
            let Some(operator) = self.parse_assignment_operator() else {
                break;
            };
            let Some(value) = self.parse_dml_value_expression()? else {
                self.synchronize_after_dml_expression();
                break;
            };
            assignments.push(Assignment {
                span: Span::new(target.span.start, value.span().end)
                    .expect("assignment tokens preserve source order"),
                target,
                operator,
                value,
            });
            if self.take_punctuation(",").is_none() {
                break;
            }
        }
        Ok(assignments)
    }

    fn parse_assignment_target(&mut self) -> Option<Name> {
        if self.current().kind == TokenKind::Variable {
            let token = self.advance();
            return Some(Name {
                parts: vec![Identifier {
                    text: token.text,
                    span: token.span,
                }],
                span: token.span,
            });
        }
        self.parse_name("assignment target")
    }

    pub(super) fn parse_dml_value_expression(&mut self) -> Result<Option<Expression>, EngineError> {
        if self.at_keyword("DEFAULT") {
            let token = self.advance();
            return Ok(Some(Expression::Literal(Literal {
                kind: LiteralKind::Default,
                text: token.text,
                span: token.span,
            })));
        }
        self.parse_scalar_expression(0)
    }

    pub(super) fn parse_assignment_operator(&mut self) -> Option<AssignmentOperator> {
        let token = self.current();
        let operator = match token.text.as_str() {
            "=" => Some(AssignmentOperator::Set),
            "+=" => Some(AssignmentOperator::Add),
            "-=" => Some(AssignmentOperator::Subtract),
            "*=" => Some(AssignmentOperator::Multiply),
            "/=" => Some(AssignmentOperator::Divide),
            "%=" => Some(AssignmentOperator::Modulo),
            "&=" => Some(AssignmentOperator::BitwiseAnd),
            "|=" => Some(AssignmentOperator::BitwiseOr),
            "^=" => Some(AssignmentOperator::BitwiseXor),
            _ => None,
        };
        if operator.is_some() {
            self.advance();
        } else {
            self.expected_token("assignment operator", token.span);
        }
        operator
    }

    fn synchronize_after_dml_expression(&mut self) {
        while !self.at_end()
            && !self.at_punctuation(",")
            && !self.at_punctuation(";")
            && !self.at_keyword("OUTPUT")
            && !self.at_keyword("FROM")
            && !self.at_keyword("WHERE")
            && !self.at_keyword("OPTION")
            && !self.is_go_separator()
        {
            self.advance();
        }
    }
}
