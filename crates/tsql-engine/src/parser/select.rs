use tsql_api::EngineError;
use tsql_model::{Identifier, Name, OrderByItem, SelectItem, SelectStatement, Span};

use super::{ParserState, EXPECTED_TOKEN};

impl ParserState<'_> {
    pub(super) fn parse_select(&mut self) -> Result<SelectStatement, EngineError> {
        let select = self
            .take_keyword("SELECT")
            .expect("parse_select requires SELECT at the current token");

        if self.at_keyword("ALL")
            || self.at_keyword("DISTINCT")
            || self.at_keyword("TOP")
            || self.at_keyword("PERCENT")
        {
            return Err(EngineError::Unsupported("select modifiers"));
        }

        let mut items = Vec::new();
        loop {
            let Some(expression) = self.parse_expression(0)? else {
                self.synchronize_after_expression();
                break;
            };
            let span = expression.span();
            items.push(SelectItem { expression, span });
            if self.take_punctuation(",").is_none() {
                break;
            }
        }

        let from = if self.take_keyword("FROM").is_some() {
            self.parse_name("table name")
        } else {
            None
        };

        let where_clause = if self.take_keyword("WHERE").is_some() {
            self.parse_expression(0)?
        } else {
            None
        };

        let mut order_by = Vec::new();
        if self.take_keyword("ORDER").is_some() {
            if self.take_keyword("BY").is_none() {
                self.expected_token("BY", self.current().span);
            }
            loop {
                let Some(expression) = self.parse_expression(0)? else {
                    self.synchronize_after_expression();
                    break;
                };
                let span = expression.span();
                order_by.push(OrderByItem { expression, span });
                if self.take_punctuation(",").is_none() {
                    break;
                }
            }
        }

        let end = self
            .tokens
            .get(self.position.saturating_sub(1))
            .filter(|token| token.kind != tsql_model::TokenKind::Eof)
            .map_or(select.span.end, |token| token.span.end);
        Ok(SelectStatement {
            items,
            from,
            where_clause,
            order_by,
            span: Span::new(select.span.start, end).expect("consumed tokens preserve order"),
        })
    }

    pub(super) fn parse_name(&mut self, description: &str) -> Option<Name> {
        let first = self.current();
        if first.kind != tsql_model::TokenKind::Identifier {
            self.expected_token(description, first.span);
            return None;
        }

        let mut parts = Vec::new();
        loop {
            let token = self.current();
            parts.push(Identifier {
                text: token.text.clone(),
                span: token.span,
            });
            self.advance();
            if self.take_punctuation(".").is_none() {
                break;
            }
            if self.current().kind != tsql_model::TokenKind::Identifier {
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
            && !self.at_keyword("ORDER")
            && !self.at_punctuation(")")
            && !self.is_go_separator()
        {
            self.advance();
        }
    }

    pub(super) fn expected_token(&mut self, expected: &str, span: Span) {
        self.error(EXPECTED_TOKEN, format!("expected {expected}"), span);
    }
}
