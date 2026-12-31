//! Typed `OPENJSON` rowset parsing.
//!
//! The grammar follows `ScriptDom`'s `OpenJsonTableReference`: it is purely
//! syntactic, so `AS JSON` and `COLLATE` are accepted on any declared type.
//! Malformed sources report diagnostics and are retained as a generic
//! `OPENJSON` function source, which generation refuses.

use tsql_api::EngineError;
use tsql_model::{
    Expression, FromSource, FunctionCall, Literal, LiteralKind, Name, OpenJsonColumn,
    OpenJsonSource, Span, TokenKind,
};

use super::ParserState;

/// Whether a FROM-source name is the unquoted, single-part `OPENJSON` builtin.
pub(super) fn is_openjson_builtin(name: &Name) -> bool {
    name.parts.len() == 1
        && name.parts[0].text.eq_ignore_ascii_case("OPENJSON")
        && !name.parts[0].text.starts_with(['[', '"'])
}

impl ParserState<'_> {
    pub(super) fn parse_openjson_source(&mut self, name: &Name) -> Result<FromSource, EngineError> {
        let function_name = name.parts[0].clone();
        let start = function_name.span.start;
        let open = self
            .take_punctuation("(")
            .expect("OPENJSON source is followed by an opening parenthesis");
        let mut valid = true;
        let (json, path, mut end) = self.parse_openjson_arguments(open.span.end, &mut valid)?;
        let columns = self.parse_openjson_with_clause(&mut valid, &mut end)?;
        let alias = self.optional_from_alias();
        if let Some(alias) = &alias {
            end = alias.span.end;
        }
        self.reject_openjson_trailing_list(&mut valid);
        let span = Span::new(start, end.max(start)).expect("OPENJSON tokens preserve order");

        match json {
            Some(json) if valid => Ok(FromSource::OpenJson(OpenJsonSource {
                name: function_name,
                json,
                path,
                columns,
                alias,
                span,
            })),
            json => Ok(FromSource::Function {
                function: FunctionCall {
                    name: name.clone(),
                    arguments: json.into_iter().chain(path).collect(),
                    all: false,
                    distinct: false,
                    over: None,
                    specialized_tokens: Box::new(Vec::new()),
                    span,
                },
                alias,
                schema: Vec::new(),
                span,
            }),
        }
    }

    fn parse_openjson_arguments(
        &mut self,
        mut end: usize,
        valid: &mut bool,
    ) -> Result<(Option<Expression>, Option<Expression>, usize), EngineError> {
        let mut json = None;
        let mut path = None;

        if self.at_punctuation(")") || self.at_punctuation(",") || self.at_openjson_boundary() {
            self.expected_token("OPENJSON JSON expression", self.current().span);
            *valid = false;
        } else {
            let diagnostics_before = self.diagnostics.len();
            json = self.parse_scalar_expression(0)?;
            if self.diagnostics.len() != diagnostics_before || json.is_none() {
                *valid = false;
            }
        }

        if self.take_punctuation(",").is_some() {
            if self.at_punctuation(")") || self.at_openjson_boundary() {
                self.expected_token("OPENJSON path expression", self.current().span);
                *valid = false;
            } else {
                let diagnostics_before = self.diagnostics.len();
                path = self.parse_scalar_expression(0)?;
                if self.diagnostics.len() != diagnostics_before || path.is_none() {
                    *valid = false;
                }
            }
        }

        if self.at_punctuation(",") {
            self.error(
                super::EXPECTED_TOKEN,
                "OPENJSON accepts at most one path argument".to_owned(),
                self.current().span,
            );
            *valid = false;
            while self.take_punctuation(",").is_some() {
                self.synchronize_openjson_item();
            }
        } else if !self.at_punctuation(")") && !self.at_openjson_boundary() {
            self.error(
                super::EXPECTED_TOKEN,
                "expected `,` or `)` after OPENJSON arguments".to_owned(),
                self.current().span,
            );
            *valid = false;
            self.synchronize_openjson_item();
            while self.take_punctuation(",").is_some() {
                self.synchronize_openjson_item();
            }
        }
        if let Some(close) = self.take_punctuation(")") {
            end = close.span.end;
        } else {
            self.expected_token(")", self.current().span);
            *valid = false;
            end = self.previous_span().end.max(end);
        }

        Ok((json, path, end))
    }

    fn parse_openjson_with_clause(
        &mut self,
        valid: &mut bool,
        end: &mut usize,
    ) -> Result<Vec<OpenJsonColumn>, EngineError> {
        if !(self.at_keyword("WITH") && self.peek_punctuation(1, "(")) {
            return Ok(Vec::new());
        }
        self.advance();
        self.advance();
        let mut columns = Vec::new();
        while !self.at_punctuation(")") && !self.at_openjson_boundary() {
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
            if self.at_punctuation(")") || self.at_openjson_boundary() {
                break;
            }
            if self.position == before {
                self.advance();
            } else {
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
        let mut empty_at = self.current().span;
        if let Some(close) = self.take_punctuation(")") {
            *end = close.span.end;
            empty_at = close.span;
        } else {
            self.expected_token(")", self.current().span);
            *valid = false;
            *end = self.previous_span().end.max(*end);
        }
        if columns.is_empty() {
            self.error(
                super::EXPECTED_TOKEN,
                "OPENJSON WITH clause requires at least one column".to_owned(),
                empty_at,
            );
            *valid = false;
        }
        Ok(columns)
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
        let collation = if self.take_keyword("COLLATE").is_some() {
            let Some(collation) = self.parse_ddl_name("OPENJSON column collation") else {
                *valid = false;
                return Ok(None);
            };
            end = collation.span.end;
            Some(collation)
        } else {
            None
        };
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
        let as_json = self.at_openjson_as_json();
        if as_json {
            self.advance();
            end = self.advance().span.end;
        }
        if !self.at_punctuation(",") && !self.at_punctuation(")") && !self.at_openjson_boundary() {
            self.error(
                super::EXPECTED_TOKEN,
                "expected `,` or `)` after OPENJSON column".to_owned(),
                self.current().span,
            );
            *valid = false;
            return Ok(None);
        }

        Ok(Some(OpenJsonColumn {
            span: Span::new(name.span.start, end).expect("OPENJSON column tokens preserve order"),
            name,
            data_type,
            collation,
            path,
            as_json,
        }))
    }

    /// `OPENJSON` takes no alias column list. `ScriptDom` reports the token that
    /// follows the opening parenthesis, so the parser does the same and then
    /// skips the balanced list to keep the statement.
    fn reject_openjson_trailing_list(&mut self, valid: &mut bool) {
        if !self.at_punctuation("(") {
            return;
        }
        let open = self.advance();
        let at = if self.at_punctuation(")") || self.at_end() {
            open.span
        } else {
            self.current().span
        };
        self.error(
            super::EXPECTED_TOKEN,
            "OPENJSON accepts no column list after the source".to_owned(),
            at,
        );
        *valid = false;
        let mut depth = 1usize;
        while depth > 0 && !self.at_end() && !self.is_go_separator() && !self.at_punctuation(";") {
            if self.at_punctuation("(") {
                depth += 1;
            } else if self.at_punctuation(")") {
                depth -= 1;
            }
            self.advance();
        }
    }

    fn at_openjson_as_json(&self) -> bool {
        self.at_keyword("AS")
            && self.tokens.get(self.position + 1).is_some_and(|token| {
                matches!(token.kind, TokenKind::Keyword | TokenKind::Identifier)
                    && token.text.eq_ignore_ascii_case("JSON")
            })
    }

    fn at_openjson_boundary(&self) -> bool {
        self.at_end() || self.is_go_separator() || self.at_openjson_recovery_boundary()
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
        while !self.at_punctuation(",") && !self.at_punctuation(")") && !self.at_openjson_boundary()
        {
            self.advance();
        }
    }
}
