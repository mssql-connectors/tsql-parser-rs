use tsql_api::EngineError;
use tsql_model::{
    Alias, ApplyType, CommonTableExpression, Expression, ForClause, ForMode, FromSource,
    Identifier, JoinCondition, JoinType, Literal, LiteralKind, Name, OffsetFetch, OpenJsonColumn,
    OpenJsonSource, OrderByItem, PivotOperator, QueryOption, SelectItem, SelectModifier,
    SelectStatement, SetOperand, SetOperator, SortDirection, Span, TokenKind, TopClause,
    WithClause,
};

use super::validation::FunctionContext;
use super::ParserState;

impl ParserState<'_> {
    pub(super) fn parse_select(&mut self) -> Result<SelectStatement, EngineError> {
        let with_clause = self.parse_with_clause()?;
        self.parse_select_with_clause(with_clause, true)
    }

    /// Parses a query nested inside parentheses. SQL Server and Microsoft
    /// `SqlScriptDOM` reject a WITH clause in every such position; the clause is
    /// still parsed so the statement recovers with a diagnostic. `SqlScriptDOM`
    /// reports CTE bodies and `EXISTS` at the WITH token and every other
    /// position at the opening parenthesis, so callers pass that span.
    pub(super) fn parse_subquery_select(
        &mut self,
        open_paren: Option<Span>,
    ) -> Result<SelectStatement, EngineError> {
        if self.at_keyword("WITH") {
            self.expected_token(
                "SELECT (a WITH clause is not allowed in a subquery in the SQL Server profile)",
                open_paren.unwrap_or(self.current().span),
            );
        }
        self.parse_select()
    }

    pub(super) fn parse_select_without_option(&mut self) -> Result<SelectStatement, EngineError> {
        let with_clause = self.parse_with_clause()?;
        self.parse_select_with_clause(with_clause, false)
    }

    pub(super) fn parse_select_with_clause(
        &mut self,
        with_clause: Option<WithClause>,
        include_option: bool,
    ) -> Result<SelectStatement, EngineError> {
        self.parse_select_internal(with_clause, true, include_option)
    }

    #[allow(clippy::too_many_lines)]
    fn parse_select_internal(
        &mut self,
        with_clause: Option<WithClause>,
        include_query_tail: bool,
        include_option: bool,
    ) -> Result<SelectStatement, EngineError> {
        let start = with_clause
            .as_ref()
            .map_or(self.current().span.start, |clause| clause.span.start);
        let select = self.take_keyword("SELECT").unwrap_or_else(|| {
            self.expected_token("SELECT", self.current().span);
            self.advance()
        });
        let modifier = if self.take_keyword("ALL").is_some() {
            Some(SelectModifier::All)
        } else if self.take_keyword("DISTINCT").is_some() {
            Some(SelectModifier::Distinct)
        } else {
            None
        };
        let top = self.parse_top_clause()?;
        let mut items = Vec::new();
        loop {
            let assignment =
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
            let leading_alias = if self.at_identifier() && self.peek_operator(1, "=") {
                let name = self
                    .take_identifier()
                    .expect("identifier was checked before consuming alias");
                let name_start = name.span.start;
                let equals = self.advance();
                Some(Alias {
                    name,
                    explicit: true,
                    span: Span::new(name_start, equals.span.end)
                        .expect("alias tokens preserve order"),
                })
            } else {
                None
            };
            let Some(expression) = self.parse_scalar_expression(0)? else {
                self.synchronize_after_expression();
                break;
            };
            let alias = if assignment.is_none() {
                leading_alias.or_else(|| self.parse_alias())
            } else {
                None
            };
            let start = assignment
                .as_ref()
                .map_or_else(
                    || {
                        alias
                            .as_ref()
                            .map_or(expression.span().start, |a| a.span.start)
                    },
                    |item| item.span.start,
                )
                .min(
                    alias
                        .as_ref()
                        .filter(|alias| alias.span.start < expression.span().start)
                        .map_or(expression.span().start, |alias| alias.span.start),
                );
            let end = alias.as_ref().map_or(expression.span().end, |alias| {
                alias.span.end.max(expression.span().end)
            });
            items.push(SelectItem {
                assignment,
                expression,
                alias,
                span: Span::new(start, end).expect("select item tokens preserve order"),
            });
            if self.take_punctuation(",").is_none() {
                break;
            }
        }

        let into = if self.take_keyword("INTO").is_some() {
            self.parse_name("INTO table name")
        } else {
            None
        };
        let from = if self.take_keyword("FROM").is_some() {
            self.parse_from_sources()?
        } else {
            Vec::new()
        };
        let where_clause = if self.take_keyword("WHERE").is_some() {
            self.parse_predicate_expression()?
        } else {
            None
        };
        let mut group_by = Vec::new();
        if self.take_keyword("GROUP").is_some() {
            let _ = self.expect_keyword("BY");
            self.parse_expression_list(&mut group_by)?;
        }
        let having = if self.take_keyword("HAVING").is_some() {
            self.parse_predicate_expression()?
        } else {
            None
        };

        let mut set_operands = Vec::new();
        while let Some(operator) = self.take_set_operator() {
            let operand_start = operator.0.span.start;
            let query = self.parse_set_operand()?;
            set_operands.push(SetOperand {
                operator: operator.1,
                span: Span::new(operand_start, query.span.end)
                    .expect("set operand tokens preserve order"),
                query: Box::new(query),
            });
        }

        let (order_by, offset_fetch, for_clause, option) = if include_query_tail {
            let mut order_by = Vec::new();
            if self.take_keyword("ORDER").is_some() {
                let _ = self.expect_keyword("BY");
                self.parse_order_by_list(&mut order_by)?;
            }
            (
                order_by,
                self.parse_offset_fetch()?,
                self.parse_for_clause()?,
                if include_option {
                    self.parse_option_clause()?
                } else {
                    Vec::new()
                },
            )
        } else {
            (Vec::new(), None, None, Vec::new())
        };
        let select_start = start.min(select.span.start);
        let end = self.query_end(select.span.end).max(select_start);
        Ok(SelectStatement {
            with_clause,
            modifier,
            top,
            items,
            into,
            from,
            where_clause,
            group_by,
            having,
            order_by,
            offset_fetch,
            for_clause,
            option,
            set_operands,
            span: Span::new(select_start, end).expect("SELECT tokens preserve order"),
        })
    }

    pub(super) fn parse_with_clause(&mut self) -> Result<Option<WithClause>, EngineError> {
        let Some(with) = self.take_keyword("WITH") else {
            return Ok(None);
        };
        let mut ctes = Vec::new();
        loop {
            let Some(name) = self.take_identifier() else {
                self.expected_token("CTE name", self.current().span);
                break;
            };
            let mut columns = Vec::new();
            if self.take_punctuation("(").is_some() {
                loop {
                    if let Some(column) = self.take_identifier() {
                        columns.push(column);
                    } else {
                        self.expected_token("CTE column name", self.current().span);
                        break;
                    }
                    if self.take_punctuation(",").is_none() {
                        break;
                    }
                }
                let _ = self.expect_punctuation(")");
            }
            let _ = self.expect_keyword("AS");
            let _ = self.expect_punctuation("(");
            let query = self.parse_subquery_select(None)?;
            let close = self.expect_punctuation(")");
            let end = close.map_or(query.span.end, |token| token.span.end);
            let start = name.span.start;
            ctes.push(CommonTableExpression {
                name,
                columns,
                query: Box::new(query),
                span: Span::new(start, end).expect("CTE tokens preserve order"),
            });
            if self.take_punctuation(",").is_none() {
                break;
            }
        }
        let end = ctes.last().map_or(with.span.end, |cte| cte.span.end);
        Ok(Some(WithClause {
            ctes,
            span: Span::new(with.span.start, end).expect("WITH tokens preserve order"),
        }))
    }

    fn parse_set_operand(&mut self) -> Result<SelectStatement, EngineError> {
        self.parse_select_internal(None, false, false)
    }

    fn take_set_operator(&mut self) -> Option<(tsql_model::Token, SetOperator)> {
        if let Some(token) = self.take_keyword("UNION") {
            let all = self.take_keyword("ALL").is_some();
            return Some((
                token,
                if all {
                    SetOperator::UnionAll
                } else {
                    SetOperator::Union
                },
            ));
        }
        self.take_keyword("INTERSECT")
            .map(|token| (token, SetOperator::Intersect))
            .or_else(|| {
                self.take_keyword("EXCEPT")
                    .map(|token| (token, SetOperator::Except))
            })
    }

    pub(super) fn parse_top_clause(&mut self) -> Result<Option<TopClause>, EngineError> {
        let Some(top) = self.take_keyword("TOP") else {
            return Ok(None);
        };
        let parenthesized = self.take_punctuation("(").is_some();
        let expression = self.parse_scalar_expression(0)?.unwrap_or_else(|| {
            Expression::Literal(Literal {
                kind: LiteralKind::Number,
                text: "0".to_owned(),
                span: self.current().span,
            })
        });
        if parenthesized {
            let _ = self.expect_punctuation(")");
        }
        let percent = self.take_keyword("PERCENT").is_some();
        let with_ties = if self.take_keyword("WITH").is_some() {
            let _ = self.expect_keyword("TIES");
            true
        } else {
            false
        };
        Ok(Some(TopClause {
            expression,
            percent,
            with_ties,
            span: Span::new(top.span.start, self.previous_span().end)
                .expect("TOP tokens preserve order"),
        }))
    }

    fn parse_alias(&mut self) -> Option<Alias> {
        if self.take_keyword("AS").is_some() {
            let as_span = self.previous_span();
            let Some(name) = self.take_select_alias_identifier() else {
                self.expected_token("alias", self.current().span);
                return None;
            };
            return Some(Alias {
                explicit: true,
                span: Span::new(as_span.start, name.span.end).expect("alias tokens preserve order"),
                name,
            });
        }
        let name = self.take_select_alias_identifier()?;
        Some(Alias {
            explicit: false,
            span: name.span,
            name,
        })
    }

    pub(super) fn parse_from_sources(&mut self) -> Result<Vec<FromSource>, EngineError> {
        let mut sources = Vec::new();
        loop {
            sources.push(self.parse_from_source()?);
            if self.take_punctuation(",").is_none() {
                break;
            }
        }
        Ok(sources)
    }

    pub(super) fn parse_from_source(&mut self) -> Result<FromSource, EngineError> {
        let mut source = self.parse_from_factor()?;
        source = self.parse_source_joins(source)?;
        source = self.parse_pivot(source)?;
        Ok(source)
    }

    #[allow(clippy::too_many_lines)]
    fn parse_from_factor(&mut self) -> Result<FromSource, EngineError> {
        let source = if self.take_punctuation("(").is_some() {
            if self.at_keyword("SELECT") || self.at_keyword("WITH") {
                let open = self.previous_span();
                let query = self.parse_subquery_select(Some(open))?;
                let _ = self.expect_punctuation(")");
                let alias = self.required_alias();
                let columns = self.parse_alias_columns();
                let end = columns
                    .last()
                    .map_or(alias.span.end, |column| column.span.end);
                FromSource::Derived {
                    query: Box::new(query),
                    alias,
                    columns,
                    span: Span::new(open.start, end).expect("derived source tokens preserve order"),
                }
            } else if self.at_keyword("VALUES") {
                let open = self.previous_span();
                let (rows, _) = self.parse_values_source()?;
                let _ = self.expect_punctuation(")");
                let alias = self.required_alias();
                let columns = self.parse_alias_columns();
                let end = columns
                    .last()
                    .map_or(alias.span.end, |column| column.span.end);
                FromSource::Values {
                    rows,
                    alias,
                    columns,
                    span: Span::new(open.start, end).expect("VALUES source tokens preserve order"),
                }
            } else {
                let _open = self.previous_span();
                let source = self.parse_from_source()?;
                let _ = self.expect_punctuation(")");
                source
            }
        } else {
            let name = self.parse_name("FROM source").unwrap_or_else(|| Name {
                parts: Vec::new(),
                span: self.current().span,
            });
            if self.at_punctuation("(") && is_openjson_builtin(&name) {
                self.parse_openjson_source(&name)?
            } else if self.at_punctuation("(") {
                let expression = self
                    .parse_function(name, FunctionContext::Table)?
                    .expect("function token has a parsed expression");
                let Expression::Function(function) = expression else {
                    unreachable!("parse_function returns a function")
                };
                let mut schema = Vec::new();
                if function
                    .name
                    .parts
                    .last()
                    .is_some_and(|part| part.text.eq_ignore_ascii_case("OPENXML"))
                    && self.take_keyword("WITH").is_some()
                {
                    let _ = self.expect_punctuation("(");
                    while !self.at_punctuation(")") && !self.at_end() {
                        if let Some(column) = self.parse_column_definition()? {
                            schema.push(column);
                        } else {
                            self.synchronize_parenthesized_item();
                        }
                        if self.take_punctuation(",").is_none() {
                            break;
                        }
                    }
                    let _ = self.expect_punctuation(")");
                }
                let alias = self.optional_from_alias();
                let end = alias.as_ref().map_or_else(
                    || {
                        schema
                            .last()
                            .map_or(function.span.end, |column| column.span.end)
                    },
                    |alias| alias.span.end,
                );
                let function_start = function.span.start;
                FromSource::Function {
                    function,
                    alias,
                    schema,
                    span: Span::new(function_start, end)
                        .expect("function source tokens preserve order"),
                }
            } else {
                let alias = self.optional_from_alias();
                let hints = self.parse_table_hints()?;
                let end = hints.last().map_or(
                    alias.as_ref().map_or(name.span.end, |alias| alias.span.end),
                    |hint| hint.span.end,
                );
                let parsed_start = source_start(&self.tokens, self.position);
                let span_start = if parsed_start > end {
                    name.span.start
                } else {
                    parsed_start
                };
                FromSource::Named {
                    name,
                    alias,
                    hints,
                    span: Span::new(span_start, end).expect("table source tokens preserve order"),
                }
            }
        };

        Ok(source)
    }

    fn parse_openjson_source(&mut self, name: &Name) -> Result<FromSource, EngineError> {
        let function_name = name.parts[0].clone();
        let start = function_name.span.start;
        let open = self
            .take_punctuation("(")
            .expect("OPENJSON source is followed by an opening parenthesis");
        let (json_expression, path, mut valid, mut end) =
            self.parse_openjson_arguments(open.span.end)?;
        let (has_with_clause, columns) = self.parse_openjson_with_clause(&mut valid, &mut end)?;
        let alias = self.optional_from_alias();
        if let Some(alias) = &alias {
            end = alias.span.end;
        }
        Ok(FromSource::OpenJson(OpenJsonSource {
            name: function_name,
            json_expression,
            path,
            has_with_clause,
            columns,
            alias,
            valid,
            span: Span::new(start, end.max(start)).expect("OPENJSON tokens preserve order"),
        }))
    }

    fn parse_openjson_arguments(
        &mut self,
        mut end: usize,
    ) -> Result<(Option<Expression>, Option<Expression>, bool, usize), EngineError> {
        let mut valid = true;
        let mut json_expression = None;
        let mut path = None;

        if self.at_punctuation(")")
            || self.at_punctuation(",")
            || self.at_end()
            || self.is_go_separator()
            || self.at_openjson_recovery_boundary()
        {
            self.expected_token("OPENJSON JSON expression", self.current().span);
            valid = false;
        } else {
            let diagnostics_before = self.diagnostics.len();
            json_expression = self.parse_scalar_expression(0)?;
            if self.diagnostics.len() != diagnostics_before || json_expression.is_none() {
                valid = false;
            }
        }

        if self.take_punctuation(",").is_some() {
            if self.at_punctuation(")")
                || self.at_end()
                || self.is_go_separator()
                || self.at_openjson_recovery_boundary()
            {
                self.expected_token("OPENJSON path string or variable", self.current().span);
                valid = false;
            } else {
                let diagnostics_before = self.diagnostics.len();
                path = self.parse_scalar_expression(0)?;
                if self.diagnostics.len() != diagnostics_before || path.is_none() {
                    valid = false;
                }
            }
        }

        if self.at_punctuation(",") {
            self.error(
                super::EXPECTED_TOKEN,
                "OPENJSON accepts at most one path argument".to_owned(),
                self.current().span,
            );
            valid = false;
            while self.take_punctuation(",").is_some() {
                self.synchronize_openjson_item();
            }
        } else if !self.at_punctuation(")")
            && !self.at_end()
            && !self.is_go_separator()
            && !self.at_openjson_recovery_boundary()
        {
            self.error(
                super::EXPECTED_TOKEN,
                "expected `,` or `)` after OPENJSON arguments".to_owned(),
                self.current().span,
            );
            valid = false;
            self.synchronize_openjson_item();
            while self.take_punctuation(",").is_some() {
                self.synchronize_openjson_item();
            }
        }
        if let Some(close) = self.take_punctuation(")") {
            end = close.span.end;
        } else {
            self.expected_token(")", self.current().span);
            valid = false;
            end = self.previous_span().end.max(end);
        }

        Ok((json_expression, path, valid, end))
    }

    fn parse_openjson_with_clause(
        &mut self,
        valid: &mut bool,
        end: &mut usize,
    ) -> Result<(bool, Vec<OpenJsonColumn>), EngineError> {
        if self.take_keyword("WITH").is_none() {
            return Ok((false, Vec::new()));
        }
        let mut columns = Vec::new();
        if self.take_punctuation("(").is_none() {
            self.expected_token("(", self.current().span);
            *valid = false;
        }
        while !self.at_punctuation(")")
            && !self.at_end()
            && !self.is_go_separator()
            && !self.at_openjson_recovery_boundary()
        {
            let before = self.position;
            if let Some(column) = self.parse_openjson_column(valid)? {
                columns.push(column);
            } else {
                *valid = false;
                self.synchronize_openjson_item();
            }
            if self.take_punctuation(",").is_some() {
                if self.at_punctuation(")") {
                    self.expected_token("OPENJSON column after `,`", self.current().span);
                    *valid = false;
                }
                continue;
            }
            if self.at_punctuation(")") || self.at_openjson_recovery_boundary() {
                break;
            }
            if self.position == before {
                self.advance();
            } else if !self.at_end() && !self.is_go_separator() {
                self.error(
                    super::EXPECTED_TOKEN,
                    "expected `,` or `)` after OPENJSON column".to_owned(),
                    self.current().span,
                );
                *valid = false;
                self.synchronize_openjson_item();
                if self.take_punctuation(",").is_some() {
                    continue;
                }
            }
            break;
        }
        if let Some(close) = self.take_punctuation(")") {
            *end = close.span.end;
        } else {
            self.expected_token(")", self.current().span);
            *valid = false;
            *end = self.previous_span().end.max(*end);
        }
        if columns.is_empty() {
            self.error(
                super::EXPECTED_TOKEN,
                "OPENJSON WITH clause requires at least one column".to_owned(),
                Span::empty(*end),
            );
            *valid = false;
        }
        Ok((true, columns))
    }

    fn parse_openjson_column(
        &mut self,
        valid: &mut bool,
    ) -> Result<Option<OpenJsonColumn>, EngineError> {
        let Some(name) = self.take_identifier() else {
            if !self.at_punctuation(")") {
                self.expected_token("OPENJSON column name", self.current().span);
            }
            *valid = false;
            return Ok(None);
        };
        let diagnostics_before_type = self.diagnostics.len();
        let data_type = self.parse_data_type()?;
        if data_type.name.parts.is_empty() || self.diagnostics.len() != diagnostics_before_type {
            *valid = false;
            return Ok(None);
        }

        let mut end = data_type.span.end;
        let path = if self.current().kind == TokenKind::StringLiteral {
            let token = self.advance();
            end = token.span.end;
            Some(Literal {
                kind: LiteralKind::String,
                text: token.text,
                span: token.span,
            })
        } else {
            None
        };
        let as_json = self.peek_openjson_as_json();
        if as_json {
            let as_token = self.advance();
            let json_token = self.advance();
            end = json_token.span.end;
            if !is_nvarchar_max(&data_type) && is_known_builtin_type(&data_type) {
                self.error(
                    super::EXPECTED_TOKEN,
                    "OPENJSON AS JSON columns must have type nvarchar(max)".to_owned(),
                    Span::new(as_token.span.start, json_token.span.end)
                        .expect("AS JSON tokens preserve order"),
                );
                *valid = false;
            } else if !is_nvarchar_max(&data_type) {
                self.error(
                    "PARSER_UNVERIFIED_OPENJSON_AS_JSON_TYPE",
                    "cannot verify whether this alias type resolves to nvarchar(max); generation is unsupported without type metadata"
                        .to_owned(),
                    data_type.span,
                );
            }
        } else if !self.at_punctuation(",")
            && !self.at_punctuation(")")
            && !self.at_openjson_recovery_boundary()
            && !self.at_end()
            && !self.is_go_separator()
        {
            self.error(
                super::EXPECTED_TOKEN,
                "OPENJSON column paths must be string literals".to_owned(),
                self.current().span,
            );
            *valid = false;
            return Ok(None);
        }

        Ok(Some(OpenJsonColumn {
            span: Span::new(name.span.start, end).expect("OPENJSON column tokens preserve order"),
            name,
            data_type,
            path,
            as_json,
        }))
    }

    fn peek_openjson_as_json(&self) -> bool {
        self.at_keyword("AS")
            && self.tokens.get(self.position + 1).is_some_and(|token| {
                (token.kind == TokenKind::Keyword || token.kind == TokenKind::Identifier)
                    && token.text.eq_ignore_ascii_case("JSON")
            })
    }

    fn at_openjson_recovery_boundary(&self) -> bool {
        self.at_punctuation(";")
            || [
                "END",
                "ELSE",
                "WHERE",
                "JOIN",
                "INNER",
                "LEFT",
                "RIGHT",
                "FULL",
                "CROSS",
                "OUTER",
                "APPLY",
                "ON",
                "GROUP",
                "ORDER",
                "HAVING",
                "OPTION",
                "UNION",
                "EXCEPT",
                "INTERSECT",
                "FOR",
                "OFFSET",
                "FETCH",
                "PIVOT",
                "UNPIVOT",
                "SELECT",
                "FROM",
                "WITH",
            ]
            .iter()
            .any(|keyword| self.at_keyword(keyword))
    }

    fn synchronize_openjson_item(&mut self) {
        while !self.at_end()
            && !self.at_punctuation(",")
            && !self.at_punctuation(")")
            && !self.at_punctuation(";")
            && !self.is_go_separator()
            && !self.at_openjson_recovery_boundary()
        {
            self.advance();
        }
    }

    fn parse_source_joins(&mut self, mut left: FromSource) -> Result<FromSource, EngineError> {
        loop {
            let apply_type = if self.at_keyword("CROSS") && self.peek_keyword(1, "APPLY") {
                self.advance();
                self.advance();
                Some(ApplyType::Cross)
            } else if self.at_keyword("OUTER") && self.peek_keyword(1, "APPLY") {
                self.advance();
                self.advance();
                Some(ApplyType::Outer)
            } else {
                None
            };
            if let Some(apply_type) = apply_type {
                let right = Box::new(self.parse_from_factor()?);
                let span = Span::new(left.span().start, right.span().end)
                    .expect("APPLY tokens preserve order");
                left = FromSource::Apply {
                    left: Box::new(left),
                    apply_type,
                    right,
                    span,
                };
                continue;
            }

            let join_type = if self.take_keyword("CROSS").is_some() {
                let _ = self.expect_keyword("JOIN");
                Some(JoinType::Cross)
            } else if self.take_keyword("INNER").is_some() {
                let _ = self.expect_keyword("JOIN");
                Some(JoinType::Inner)
            } else if self.take_keyword("LEFT").is_some() {
                let _ = self.take_keyword("OUTER");
                let _ = self.expect_keyword("JOIN");
                Some(JoinType::Left)
            } else if self.take_keyword("RIGHT").is_some() {
                let _ = self.take_keyword("OUTER");
                let _ = self.expect_keyword("JOIN");
                Some(JoinType::Right)
            } else if self.take_keyword("FULL").is_some() {
                let _ = self.take_keyword("OUTER");
                let _ = self.expect_keyword("JOIN");
                Some(JoinType::Full)
            } else if self.take_keyword("JOIN").is_some() {
                Some(JoinType::Inner)
            } else {
                None
            };
            let Some(join_type) = join_type else {
                break;
            };
            let right = Box::new(self.parse_from_factor()?);
            let condition = if self.take_keyword("ON").is_some() {
                self.parse_predicate_expression()?.map(JoinCondition::On)
            } else if self.take_keyword("USING").is_some() {
                let _ = self.expect_punctuation("(");
                let mut names = Vec::new();
                while let Some(name) = self.parse_name("USING name") {
                    names.push(name);
                    if self.take_punctuation(",").is_none() {
                        break;
                    }
                }

                let _ = self.expect_punctuation(")");
                Some(JoinCondition::Using(names))
            } else if !matches!(join_type, JoinType::Cross) {
                self.expected_token("ON", self.current().span);
                None
            } else {
                None
            };
            let span_end =
                condition
                    .as_ref()
                    .map_or(right.span().end, |condition| match condition {
                        JoinCondition::On(expression) => expression.span().end,
                        JoinCondition::Using(names) => {
                            names.last().map_or(right.span().end, |name| name.span.end)
                        }
                    });
            left = FromSource::Join {
                span: Span::new(left.span().start, span_end).expect("JOIN tokens preserve order"),
                left: Box::new(left),
                join_type,
                right,
                condition,
            };
        }
        Ok(left)
    }

    fn parse_pivot(&mut self, mut source: FromSource) -> Result<FromSource, EngineError> {
        let operator = if self.take_keyword("PIVOT").is_some() {
            PivotOperator::Pivot
        } else if self.take_keyword("UNPIVOT").is_some() {
            PivotOperator::Unpivot
        } else {
            return Ok(source);
        };
        let _ = self.expect_punctuation("(");
        let Some(aggregate) = self.parse_scalar_expression(31)? else {
            return Ok(source);
        };
        let _ = self.expect_keyword("FOR");
        let Some(value) = self.parse_scalar_expression(31)? else {
            return Ok(source);
        };
        let _ = self.expect_keyword("IN");
        let _ = self.expect_punctuation("(");
        let mut columns = Vec::new();
        self.parse_expression_list(&mut columns)?;
        let _ = self.expect_punctuation(")");
        let close = self.expect_punctuation(")");
        let alias = self.optional_from_alias();
        let end = alias.as_ref().map_or(
            close.map_or(source.span().end, |token| token.span.end),
            |alias| alias.span.end,
        );
        source = FromSource::Pivot {
            span: Span::new(source.span().start, end).expect("PIVOT tokens preserve order"),
            source: Box::new(source),
            operator,
            aggregate,
            value,
            columns,
            alias,
        };
        Ok(source)
    }

    pub(super) fn parse_table_hints(&mut self) -> Result<Vec<QueryOption>, EngineError> {
        let mut hints = Vec::new();
        if self.at_keyword("WITH") && self.peek_punctuation(1, "(") {
            self.advance();
            self.advance();
            while !self.at_punctuation(")") {
                hints.push(self.parse_query_option()?);
                if self.take_punctuation(",").is_none() {
                    break;
                }
            }
            let _ = self.expect_punctuation(")");
        }
        Ok(hints)
    }

    pub(super) fn optional_from_alias(&mut self) -> Option<Alias> {
        let explicit = self.take_keyword("AS").is_some();
        if !explicit && !self.at_identifier() {
            return None;
        }
        let start = if explicit {
            self.previous_span().start
        } else {
            self.current().span.start
        };
        let name = self.take_identifier()?;
        let end = name.span.end;
        Some(Alias {
            name,
            explicit,
            span: Span::new(start, end).expect("alias tokens preserve order"),
        })
    }

    fn required_alias(&mut self) -> Alias {
        if let Some(alias) = self.optional_from_alias() {
            alias
        } else {
            self.expected_token("derived table alias", self.current().span);
            Alias {
                explicit: false,
                name: Identifier {
                    text: String::new(),
                    span: self.current().span,
                },
                span: self.current().span,
            }
        }
    }

    fn parse_alias_columns(&mut self) -> Vec<Identifier> {
        let mut columns = Vec::new();
        if self.take_punctuation("(").is_some() {
            while let Some(column) = self.take_identifier() {
                columns.push(column);
                if self.take_punctuation(",").is_none() {
                    break;
                }
            }
            let _ = self.expect_punctuation(")");
        }
        columns
    }

    pub(super) fn parse_order_by_list(
        &mut self,
        destination: &mut Vec<OrderByItem>,
    ) -> Result<(), EngineError> {
        self.parse_order_by_list_with_root_validation(destination, true)
    }

    pub(super) fn parse_child_order_by_list(
        &mut self,
        destination: &mut Vec<OrderByItem>,
    ) -> Result<(), EngineError> {
        self.parse_order_by_list_with_root_validation(destination, false)
    }

    fn parse_order_by_list_with_root_validation(
        &mut self,
        destination: &mut Vec<OrderByItem>,
        validate_root: bool,
    ) -> Result<(), EngineError> {
        loop {
            let expression = if validate_root {
                self.parse_scalar_expression(0)?
            } else {
                self.parse_expression(0)?
            };
            let Some(expression) = expression else {
                self.synchronize_after_expression();
                break;
            };
            let direction = if self.take_keyword("ASC").is_some() {
                Some(SortDirection::Ascending)
            } else if self.take_keyword("DESC").is_some() {
                Some(SortDirection::Descending)
            } else {
                None
            };
            destination.push(OrderByItem {
                span: Span::new(expression.span().start, self.previous_span().end)
                    .expect("ORDER BY tokens preserve order"),
                expression,
                direction,
            });
            if self.take_punctuation(",").is_none() {
                break;
            }
        }
        Ok(())
    }

    fn parse_offset_fetch(&mut self) -> Result<Option<OffsetFetch>, EngineError> {
        let Some(offset_token) = self.take_keyword("OFFSET") else {
            return Ok(None);
        };
        let offset = self.parse_scalar_expression(0)?.unwrap_or_else(|| {
            Expression::Literal(Literal {
                kind: LiteralKind::Number,
                text: "0".to_owned(),
                span: self.current().span,
            })
        });
        if self.take_keyword("ROWS").is_none() {
            let _ = self.expect_keyword("ROW");
        }
        let mut fetch_rows = false;
        let fetch = if self.take_keyword("FETCH").is_some() {
            let first = if self.take_keyword("FIRST").is_some() {
                true
            } else {
                let _ = self.expect_keyword("NEXT");
                false
            };
            let expression = self.parse_scalar_expression(0)?;
            if self.take_keyword("ROWS").is_some() {
                fetch_rows = true;
            } else {
                let _ = self.expect_keyword("ROW");
            }
            if self.take_keyword("ONLY").is_some() {
                // `ONLY` is currently the only supported fetch terminator.
            } else {
                let _ = self.expect_keyword("ONLY");
            }
            Some((expression, first))
        } else {
            None
        };
        let end = self.previous_span().end;
        let first = fetch.as_ref().is_some_and(|value| value.1);
        let fetch = fetch.and_then(|value| value.0);
        Ok(Some(OffsetFetch {
            offset,
            fetch,
            first,
            fetch_rows,
            span: Span::new(offset_token.span.start, end)
                .expect("OFFSET/FETCH tokens preserve order"),
        }))
    }

    fn parse_for_clause(&mut self) -> Result<Option<ForClause>, EngineError> {
        let Some(for_token) = self.take_keyword("FOR") else {
            return Ok(None);
        };
        let (mode, mut options) = if self.take_keyword("JSON").is_some() {
            if self.take_keyword("PATH").is_some() {
                (ForMode::JsonPath, Vec::new())
            } else {
                let _ = self.expect_keyword("AUTO");
                (ForMode::JsonAuto, Vec::new())
            }
        } else {
            let _ = self.expect_keyword("XML");
            if self.take_keyword("AUTO").is_some() {
                (ForMode::XmlAuto, Vec::new())
            } else if let Some(path) = self.take_keyword("PATH") {
                let options = if self.take_punctuation("(").is_some() {
                    let mut arguments = Vec::new();
                    self.parse_expression_list(&mut arguments)?;
                    let close = self.expect_punctuation(")");
                    vec![QueryOption {
                        words: Vec::new(),
                        arguments,
                        parenthesized: true,
                        span: Span::new(
                            path.span.start,
                            close.map_or(path.span.end, |t| t.span.end),
                        )
                        .expect("XML PATH tokens preserve order"),
                    }]
                } else {
                    Vec::new()
                };
                (ForMode::XmlPath, options)
            } else if self.take_keyword("EXPLICIT").is_some() {
                (ForMode::XmlExplicit, Vec::new())
            } else {
                let raw = self.expect_keyword("RAW");
                let options = if self.take_punctuation("(").is_some() {
                    let mut arguments = Vec::new();
                    self.parse_expression_list(&mut arguments)?;
                    let close = self.expect_punctuation(")");
                    raw.map_or(Vec::new(), |raw| {
                        vec![QueryOption {
                            words: Vec::new(),
                            arguments,
                            parenthesized: true,
                            span: Span::new(
                                raw.span.start,
                                close.map_or(raw.span.end, |token| token.span.end),
                            )
                            .expect("XML RAW tokens preserve order"),
                        }]
                    })
                } else {
                    Vec::new()
                };
                (ForMode::XmlRaw, options)
            }
        };
        while !self.at_end()
            && !self.at_punctuation(";")
            && !self.at_punctuation(")")
            && !self.at_keyword("OPTION")
        {
            if self.take_punctuation(",").is_some()
                && matches!(mode, ForMode::JsonAuto | ForMode::JsonPath)
            {
                self.expected_token("JSON output option", self.current().span);
            }
            options.push(self.parse_query_option()?);
        }
        let end = options
            .last()
            .map_or(self.previous_span().end, |option| option.span.end);
        Ok(Some(ForClause {
            mode,
            options,
            span: Span::new(for_token.span.start, end).expect("FOR tokens preserve order"),
        }))
    }

    pub(super) fn parse_option_clause(&mut self) -> Result<Vec<QueryOption>, EngineError> {
        if self.take_keyword("OPTION").is_none() {
            return Ok(Vec::new());
        }
        let _ = self.expect_punctuation("(");
        let mut options = Vec::new();
        if self.at_punctuation(")") {
            self.expected_token("query option", self.current().span);
        }
        while !self.at_punctuation(")") {
            options.push(self.parse_query_option()?);
            if self.take_punctuation(",").is_none() {
                break;
            }
        }
        let _ = self.expect_punctuation(")");
        Ok(options)
    }

    fn parse_query_option(&mut self) -> Result<QueryOption, EngineError> {
        let start = self.current().span.start;
        let mut words = Vec::new();
        while matches!(
            self.current().kind,
            TokenKind::Identifier | TokenKind::Keyword
        ) && !self.at_keyword("OPTION")
        {
            let token = self.advance();
            words.push(Identifier {
                text: token.text,
                span: token.span,
            });
            if self.at_punctuation("(")
                || matches!(
                    self.current().kind,
                    TokenKind::Number
                        | TokenKind::StringLiteral
                        | TokenKind::Variable
                        | TokenKind::Punctuation
                )
            {
                break;
            }
        }
        if words.is_empty() {
            self.expected_token("query hint or output option", self.current().span);
        }
        let parenthesized = self.take_punctuation("(").is_some();
        let mut arguments = Vec::new();
        if parenthesized {
            self.parse_expression_list(&mut arguments)?;
            let _ = self.expect_punctuation(")");
        } else if matches!(
            self.current().kind,
            TokenKind::Number
                | TokenKind::StringLiteral
                | TokenKind::Variable
                | TokenKind::BinaryLiteral
        ) {
            if let Some(argument) = self.parse_scalar_expression(0)? {
                arguments.push(argument);
            }
        }
        if arguments.is_empty()
            && words.first().is_some_and(|word| {
                ["MAXDOP", "MAXRECURSION", "QUERYTRACEON"]
                    .iter()
                    .any(|name| word.text.eq_ignore_ascii_case(name))
            })
        {
            self.expected_expression(self.current().span);
        }
        let end = self.previous_span().end.max(start);
        if arguments.is_empty() && words.is_empty() && self.position < self.tokens.len() {
            self.advance();
        }
        Ok(QueryOption {
            words,
            arguments,
            parenthesized,
            span: Span::new(start, end).expect("query option tokens preserve order"),
        })
    }

    pub(super) fn parse_name(&mut self, description: &str) -> Option<Name> {
        let first = self.current();
        if first.kind != TokenKind::Identifier {
            self.expected_token(description, first.span);
            return None;
        }
        let mut parts = Vec::new();
        loop {
            parts.push(self.take_identifier()?);
            if self.take_punctuation(".").is_none() {
                break;
            }
            if self.current().kind == TokenKind::Operator && self.current().text == "*" {
                self.position = self.position.saturating_sub(1);
                break;
            }
            if self.current().kind == TokenKind::Variable && self.current().text.starts_with('$') {
                let token = self.advance();
                parts.push(tsql_model::Identifier {
                    text: token.text,
                    span: token.span,
                });
                if self.take_punctuation(".").is_none() {
                    break;
                }
                if self.current().kind != TokenKind::Identifier {
                    self.expected_token("identifier after `.`", self.current().span);
                    break;
                }
                continue;
            }
            if self.current().kind != TokenKind::Identifier {
                self.expected_token("identifier after `.`", self.current().span);
                break;
            }
        }
        let start = parts[0].span.start;
        let end = parts.last().map_or(start, |part| part.span.end);
        Some(Name {
            parts,
            span: Span::new(start, end).expect("name tokens preserve order"),
        })
    }

    pub(super) fn synchronize_after_expression(&mut self) {
        while !self.at_end()
            && !self.at_punctuation(",")
            && !self.at_punctuation(";")
            && !self.at_keyword("FROM")
            && !self.at_keyword("WHERE")
            && !self.at_keyword("GROUP")
            && !self.at_keyword("HAVING")
            && !self.at_keyword("ORDER")
            && !self.at_keyword("OFFSET")
            && !self.at_keyword("FOR")
            && !self.at_keyword("OPTION")
            && !self.at_keyword("UNION")
            && !self.at_keyword("INTERSECT")
            && !self.at_keyword("EXCEPT")
            && !self.at_punctuation(")")
            && !self.is_go_separator()
        {
            self.advance();
        }
    }

    pub(super) fn expected_token(&mut self, expected: &str, span: Span) {
        self.error(super::EXPECTED_TOKEN, format!("expected {expected}"), span);
    }

    pub(super) fn take_identifier(&mut self) -> Option<Identifier> {
        if !self.at_identifier() {
            return None;
        }
        let token = self.advance();
        Some(Identifier {
            text: token.text,
            span: token.span,
        })
    }

    pub(super) fn at_identifier(&self) -> bool {
        self.current().kind == TokenKind::Identifier
    }

    fn take_select_alias_identifier(&mut self) -> Option<Identifier> {
        if matches!(
            self.current().kind,
            TokenKind::Identifier | TokenKind::StringLiteral
        ) {
            let token = self.advance();
            Some(Identifier {
                text: token.text,
                span: token.span,
            })
        } else {
            None
        }
    }

    fn query_end(&self, fallback: usize) -> usize {
        self.tokens
            .get(self.position.saturating_sub(1))
            .filter(|token| token.kind != TokenKind::Eof)
            .map_or(fallback, |token| token.span.end)
    }
}

fn source_start(tokens: &[tsql_model::Token], position: usize) -> usize {
    tokens
        .get(position.saturating_sub(1))
        .map_or(0, |token| token.span.start)
}

fn is_openjson_builtin(name: &Name) -> bool {
    name.parts.len() == 1
        && name.parts[0].text.eq_ignore_ascii_case("OPENJSON")
        && !name.parts[0].text.starts_with(['[', '"'])
}

fn is_nvarchar_max(data_type: &tsql_model::DataType) -> bool {
    data_type.name.parts.len() == 1
        && data_type.name.parts[0]
            .text
            .eq_ignore_ascii_case("nvarchar")
        && data_type.modifiers.is_empty()
        && matches!(
            data_type.arguments.as_slice(),
            [Expression::Name(name)]
                if name.parts.len() == 1 && name.parts[0].text.eq_ignore_ascii_case("max")
        )
}

fn is_known_builtin_type(data_type: &tsql_model::DataType) -> bool {
    let Some(name) = data_type.name.parts.first() else {
        return false;
    };
    data_type.name.parts.len() == 1
        && [
            "bigint",
            "binary",
            "bit",
            "char",
            "date",
            "datetime",
            "datetime2",
            "datetimeoffset",
            "decimal",
            "float",
            "geography",
            "geometry",
            "hierarchyid",
            "int",
            "json",
            "money",
            "nchar",
            "ntext",
            "numeric",
            "nvarchar",
            "real",
            "smalldatetime",
            "smallint",
            "smallmoney",
            "sql_variant",
            "sysname",
            "text",
            "time",
            "tinyint",
            "uniqueidentifier",
            "varbinary",
            "varchar",
            "vector",
            "xml",
        ]
        .iter()
        .any(|builtin| name.text.eq_ignore_ascii_case(builtin))
}
