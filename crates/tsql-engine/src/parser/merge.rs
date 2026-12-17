use tsql_api::EngineError;
use tsql_model::{
    MergeAction, MergeMatchType, MergeStatement, MergeWhenClause, Span, Statement, WithClause,
};

use super::ParserState;

impl ParserState<'_> {
    pub(super) fn parse_merge_statement(
        &mut self,
        with_clause: Option<WithClause>,
    ) -> Result<Statement, EngineError> {
        let start = with_clause
            .as_ref()
            .map_or(self.current().span.start, |clause| clause.span.start);
        let merge = self
            .take_keyword("MERGE")
            .expect("MERGE dispatch guarantees a MERGE token");
        let top = self.parse_top_clause()?;
        if top.as_ref().is_some_and(|clause| clause.with_ties) {
            self.error(
                super::EXPECTED_TOKEN,
                "MERGE TOP does not support WITH TIES".to_owned(),
                top.as_ref().expect("TOP was checked").span,
            );
        }
        let _ = self.take_keyword("INTO");
        let Some(target) = self.parse_dml_target("MERGE target")? else {
            return Ok(self.recover_statement(start));
        };
        if self.expect_keyword("USING").is_none() {
            return Ok(self.recover_statement(start));
        }
        let source = self.parse_from_source()?;
        if self.expect_keyword("ON").is_none() {
            return Ok(self.recover_statement(start));
        }
        let Some(on) = self.parse_predicate_expression()? else {
            return Ok(self.recover_statement(start));
        };

        let mut when_clauses = Vec::new();
        while self.at_keyword("WHEN") {
            let Some(clause) = self.parse_merge_when()? else {
                return Ok(self.recover_statement(start));
            };
            when_clauses.push(clause);
        }
        if when_clauses.is_empty() {
            self.expected_token("WHEN clause", self.current().span);
            return Ok(self.recover_statement(start));
        }
        crate::merge_validation::validate_merge_whens(&when_clauses, |code, message, span| {
            self.error(code, message.to_owned(), span);
        });

        let output = self.parse_output_clause()?;
        let option = self.parse_option_clause()?;
        let end = self.previous_span().end;
        if !self.at_punctuation(";") {
            self.error(
                "PARSER_MERGE_SEMICOLON_REQUIRED",
                "MERGE statements must be terminated by a semicolon".to_owned(),
                self.current().span,
            );
        }

        Ok(Statement::Merge(MergeStatement {
            with_clause,
            top,
            target,
            source,
            on,
            when_clauses,
            output,
            option,
            span: Span::new(start.min(merge.span.start), end)
                .expect("MERGE tokens preserve source order"),
        }))
    }

    fn parse_merge_when(&mut self) -> Result<Option<MergeWhenClause>, EngineError> {
        let when = self.advance();
        let match_type = if self.take_word("MATCHED").is_some() {
            MergeMatchType::Matched
        } else if self.take_keyword("NOT").is_some() {
            if self.take_word("MATCHED").is_none() {
                self.expected_token("MATCHED", self.current().span);
                return Ok(None);
            }
            if self.take_keyword("BY").is_some() {
                if self.take_word("SOURCE").is_some() {
                    MergeMatchType::NotMatchedBySource
                } else if self.take_word("TARGET").is_some() {
                    MergeMatchType::NotMatchedByTarget
                } else {
                    self.expected_token("TARGET or SOURCE", self.current().span);
                    return Ok(None);
                }
            } else {
                MergeMatchType::NotMatchedByTarget
            }
        } else {
            self.expected_token("MATCHED or NOT MATCHED", self.current().span);
            return Ok(None);
        };
        let condition = if self.take_keyword("AND").is_some() {
            let expression = self.parse_predicate_expression()?;
            if expression.is_none() {
                return Ok(None);
            }
            expression
        } else {
            None
        };
        if self.expect_keyword("THEN").is_none() {
            return Ok(None);
        }
        let Some(action) = self.parse_merge_action()? else {
            return Ok(None);
        };
        self.validate_merge_action(match_type, &action);
        Ok(Some(MergeWhenClause {
            span: Span::new(when.span.start, action.span().end)
                .expect("MERGE WHEN tokens preserve order"),
            match_type,
            condition,
            action,
        }))
    }

    fn parse_merge_action(&mut self) -> Result<Option<MergeAction>, EngineError> {
        let token = self.current().clone();
        if self.take_keyword("UPDATE").is_some() {
            if self.expect_keyword("SET").is_none() {
                return Ok(None);
            }
            let assignments = self.parse_assignments()?;
            if assignments.is_empty() {
                self.expected_token("MERGE UPDATE assignment", self.current().span);
                return Ok(None);
            }
            let end = assignments
                .last()
                .map_or(token.span.end, |assignment| assignment.span.end);
            return Ok(Some(MergeAction::Update {
                assignments,
                span: Span::new(token.span.start, end)
                    .expect("MERGE UPDATE action tokens preserve order"),
            }));
        }
        if self.take_keyword("DELETE").is_some() {
            return Ok(Some(MergeAction::Delete { span: token.span }));
        }
        if self.take_keyword("INSERT").is_some() {
            let columns = self.parse_column_list();
            if self.expect_keyword("VALUES").is_none() {
                return Ok(None);
            }
            let open = self.expect_punctuation("(");
            let mut values = Vec::new();
            while let Some(value) = self.parse_dml_value_expression()? {
                values.push(value);
                if self.take_punctuation(",").is_none() {
                    break;
                }
            }
            let close = self.expect_punctuation(")");
            let end = close.as_ref().map_or(
                open.as_ref().map_or(token.span.end, |open| open.span.end),
                |close| close.span.end,
            );
            if values.is_empty() {
                self.expected_expression(close.map_or(self.current().span, |close| close.span));
            }
            return Ok(Some(MergeAction::Insert {
                columns,
                values,
                span: Span::new(token.span.start, end)
                    .expect("MERGE INSERT action tokens preserve order"),
            }));
        }
        self.expected_token(
            "MERGE action (UPDATE, INSERT, or DELETE)",
            self.current().span,
        );
        Ok(None)
    }

    fn validate_merge_action(&mut self, match_type: MergeMatchType, action: &MergeAction) {
        let valid = match match_type {
            MergeMatchType::Matched | MergeMatchType::NotMatchedBySource => {
                matches!(
                    action,
                    MergeAction::Update { .. } | MergeAction::Delete { .. }
                )
            }
            MergeMatchType::NotMatchedByTarget => matches!(action, MergeAction::Insert { .. }),
        };
        if !valid {
            self.error(
                "PARSER_INVALID_MERGE_ACTION",
                format!(
                    "action is not valid for MERGE {}",
                    match match_type {
                        MergeMatchType::Matched => "WHEN MATCHED",
                        MergeMatchType::NotMatchedByTarget => "WHEN NOT MATCHED BY TARGET",
                        MergeMatchType::NotMatchedBySource => "WHEN NOT MATCHED BY SOURCE",
                    }
                ),
                action.span(),
            );
        }
    }
}
