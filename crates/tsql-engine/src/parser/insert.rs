use tsql_api::EngineError;
use tsql_model::{
    Alias, ExecuteArgument, ExecuteSource, Identifier, InsertSource, InsertStatement,
    InsertValueRow, Name, OutputClause, OutputTarget, SelectItem, Span, Statement, TokenKind,
    WithClause,
};

use super::ParserState;

impl ParserState<'_> {
    pub(super) fn parse_insert_statement(
        &mut self,
        with_clause: Option<WithClause>,
    ) -> Result<Statement, EngineError> {
        let start = with_clause
            .as_ref()
            .map_or(self.current().span.start, |clause| clause.span.start);
        let insert = self
            .take_keyword("INSERT")
            .expect("INSERT dispatch guarantees an INSERT token");
        let top = self.parse_top_clause()?;
        if top.as_ref().is_some_and(|clause| clause.with_ties) {
            self.error(
                super::EXPECTED_TOKEN,
                "INSERT TOP does not support WITH TIES".to_owned(),
                top.as_ref().expect("TOP was checked").span,
            );
        }
        let _ = self.take_keyword("INTO");
        let Some(target) = self.parse_insert_target("INSERT target") else {
            return Ok(self.recover_statement(start));
        };
        let columns = self.parse_column_list();
        let output = self.parse_output_clause()?;
        let Some(source) = self.parse_insert_source()? else {
            self.expected_token("INSERT source", self.current().span);
            return Ok(self.recover_statement(start));
        };
        let option = self.parse_option_clause()?;
        let end = if option.is_empty() {
            source.span().end.max(self.previous_span().end)
        } else {
            self.previous_span().end
        };
        Ok(Statement::Insert(InsertStatement {
            with_clause,
            top,
            target,
            columns,
            output,
            source,
            option,
            span: Span::new(start.min(insert.span.start), end)
                .expect("INSERT tokens preserve source order"),
        }))
    }

    fn parse_insert_target(&mut self, description: &str) -> Option<Name> {
        if self.current().kind == TokenKind::Variable {
            let token = self.advance();
            return Some(Name {
                span: token.span,
                parts: vec![Identifier {
                    text: token.text,
                    span: token.span,
                }],
            });
        }
        self.parse_name(description)
    }

    pub(super) fn parse_column_list(&mut self) -> Vec<Identifier> {
        let mut columns = Vec::new();
        if self.take_punctuation("(").is_none() {
            return columns;
        }
        loop {
            let Some(column) = self.take_identifier() else {
                if !self.at_punctuation(")") {
                    self.expected_token("column name", self.current().span);
                    break;
                }
                break;
            };
            columns.push(column);
            if self.take_punctuation(",").is_none() {
                break;
            }
        }
        let _ = self.expect_punctuation(")");
        columns
    }

    pub(super) fn parse_output_clause(&mut self) -> Result<Option<OutputClause>, EngineError> {
        let Some(output) = self.take_keyword("OUTPUT") else {
            return Ok(None);
        };
        let mut items = Vec::new();
        while !self.at_end()
            && !self.at_keyword("INTO")
            && !self.starts_insert_source()
            && !self.at_keyword("FROM")
            && !self.at_keyword("WHERE")
            && !self.at_keyword("WHEN")
            && !self.at_punctuation(";")
            && !self.is_go_separator()
        {
            let item_start = self.current().span.start;
            let leading_alias = if self.at_identifier() && self.peek_operator(1, "=") {
                let name = self
                    .take_identifier()
                    .expect("identifier was checked before consuming OUTPUT alias");
                let equals = self.advance();
                Some(Alias {
                    name,
                    explicit: true,
                    span: Span::new(item_start, equals.span.end)
                        .expect("OUTPUT alias tokens preserve order"),
                })
            } else {
                None
            };
            let Some(expression) = self.parse_expression(0)? else {
                break;
            };
            let alias = leading_alias.or_else(|| self.parse_output_alias());
            let item_span_start = alias
                .as_ref()
                .filter(|alias| alias.span.start < expression.span().start)
                .map_or(expression.span().start, |alias| alias.span.start);
            let item_span_end = alias.as_ref().map_or(expression.span().end, |alias| {
                alias.span.end.max(expression.span().end)
            });
            items.push(SelectItem {
                expression,
                alias,
                span: Span::new(item_span_start, item_span_end)
                    .expect("OUTPUT item tokens preserve order"),
            });
            if self.take_punctuation(",").is_none() {
                break;
            }
        }
        if items.is_empty() {
            self.expected_token("OUTPUT expression", self.current().span);
        }
        let into = if self.take_keyword("INTO").is_some() {
            self.parse_insert_target("OUTPUT target").map(|name| {
                let has_columns = self.at_punctuation("(");
                let columns = self.parse_column_list();
                let end = if has_columns {
                    self.previous_span().end
                } else {
                    name.span.end
                };
                OutputTarget {
                    span: Span::new(name.span.start, end)
                        .expect("OUTPUT target tokens preserve order"),
                    name,
                    columns,
                }
            })
        } else {
            None
        };
        let end = into.as_ref().map_or_else(
            || items.last().map_or(output.span.end, |item| item.span.end),
            |target| target.span.end,
        );
        Ok(Some(OutputClause {
            items,
            into,
            span: Span::new(output.span.start, end).expect("OUTPUT tokens preserve order"),
        }))
    }

    fn parse_output_alias(&mut self) -> Option<Alias> {
        if self.take_keyword("AS").is_some() {
            let start = self.previous_span().start;
            let name = self.take_identifier();
            let Some(name) = name else {
                self.expected_token("OUTPUT alias", self.current().span);
                return None;
            };
            return Some(Alias {
                span: Span::new(start, name.span.end).expect("OUTPUT alias tokens preserve order"),
                name,
                explicit: true,
            });
        }
        let start = self.current().span.start;
        self.take_identifier().map(|name| Alias {
            span: Span::new(start, name.span.end).expect("OUTPUT alias tokens preserve order"),
            name,
            explicit: false,
        })
    }

    fn parse_insert_source(&mut self) -> Result<Option<InsertSource>, EngineError> {
        if self.at_keyword("DEFAULT") && self.peek_keyword(1, "VALUES") {
            let start = self.advance().span.start;
            let values = self.advance();
            return Ok(Some(InsertSource::DefaultValues {
                span: Span::new(start, values.span.end).expect("DEFAULT VALUES is ordered"),
            }));
        }
        if self.at_keyword("VALUES") {
            let (rows, span) = self.parse_values_source()?;
            return Ok(Some(InsertSource::Values { rows, span }));
        }
        if self.at_keyword("SELECT") {
            return self
                .parse_select_without_option()
                .map(|select| Some(InsertSource::Select(Box::new(select))));
        }
        if self.at_keyword("EXEC") || self.at_keyword("EXECUTE") {
            return self
                .parse_execute_source()
                .map(|execute| Some(InsertSource::Execute(execute)));
        }
        Ok(None)
    }

    pub(super) fn parse_values_source(
        &mut self,
    ) -> Result<(Vec<InsertValueRow>, Span), EngineError> {
        let values = self
            .expect_keyword("VALUES")
            .expect("VALUES source is checked before parsing");
        let mut rows = Vec::new();
        loop {
            let open = self.expect_punctuation("(");
            let mut row_values = Vec::new();
            while let Some(value) = self.parse_dml_value_expression()? {
                row_values.push(value);
                if self.take_punctuation(",").is_none() {
                    break;
                }
            }
            let close = self.expect_punctuation(")");
            let Some(open) = open else {
                break;
            };
            let end = close
                .as_ref()
                .map_or(self.previous_span().end, |token| token.span.end);
            if row_values.is_empty() {
                self.expected_expression(close.map_or(self.current().span, |token| token.span));
            }
            rows.push(InsertValueRow {
                values: row_values,
                span: Span::new(open.span.start, end)
                    .expect("INSERT value row tokens preserve order"),
            });
            if self.take_punctuation(",").is_none() {
                break;
            }
        }
        let end = rows.last().map_or(values.span.end, |row| row.span.end);
        Ok((
            rows,
            Span::new(values.span.start, end).expect("VALUES tokens preserve source order"),
        ))
    }

    fn parse_execute_source(&mut self) -> Result<ExecuteSource, EngineError> {
        let execute = self.advance();
        let Some(procedure) = self.parse_name("EXEC procedure name") else {
            return Ok(ExecuteSource {
                procedure: Name {
                    parts: Vec::new(),
                    span: self.current().span,
                },
                arguments: Vec::new(),
                span: Span::new(execute.span.start, self.previous_span().end)
                    .expect("EXEC tokens preserve order"),
            });
        };
        let mut arguments = Vec::new();
        loop {
            if self.at_end()
                || self.at_punctuation(";")
                || self.is_go_separator()
                || self.at_keyword("OPTION")
            {
                break;
            }
            let parameter =
                if self.current().kind == TokenKind::Variable && self.peek_operator(1, "=") {
                    let token = self.advance();
                    let _ = self.advance();
                    Some(Identifier {
                        text: token.text,
                        span: token.span,
                    })
                } else {
                    None
                };
            let Some(value) = self.parse_expression(0)? else {
                break;
            };
            let output = self.take_keyword("OUTPUT").is_some();
            let argument_start = parameter
                .as_ref()
                .map_or(value.span().start, |parameter| parameter.span.start);
            arguments.push(ExecuteArgument {
                parameter,
                span: Span::new(
                    argument_start,
                    if output {
                        self.previous_span().end
                    } else {
                        value.span().end
                    },
                )
                .expect("EXEC argument tokens preserve order"),
                value,
                output,
            });
            if self.take_punctuation(",").is_none() {
                break;
            }
        }
        let end = arguments
            .last()
            .map_or(procedure.span.end, |argument| argument.span.end);
        Ok(ExecuteSource {
            procedure,
            arguments,
            span: Span::new(execute.span.start, end).expect("EXEC tokens preserve order"),
        })
    }

    fn starts_insert_source(&self) -> bool {
        self.at_keyword("VALUES")
            || self.at_keyword("DEFAULT")
            || self.at_keyword("SELECT")
            || self.at_keyword("WITH")
            || self.at_keyword("EXEC")
            || self.at_keyword("EXECUTE")
            || self.at_keyword("OPTION")
    }
}
