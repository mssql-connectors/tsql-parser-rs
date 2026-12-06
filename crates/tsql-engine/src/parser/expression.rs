use tsql_api::EngineError;
use tsql_model::{
    BinaryOperator, Expression, Literal, LiteralKind, Span, Token, TokenKind, UnaryOperator,
};

use super::{ParserState, EXPECTED_EXPRESSION};

impl ParserState<'_> {
    pub(super) fn parse_expression(
        &mut self,
        minimum_precedence: u8,
    ) -> Result<Option<Expression>, EngineError> {
        let Some(mut left) = self.parse_prefix()? else {
            return Ok(None);
        };

        while let Some((operator, precedence)) = self.binary_operator() {
            if precedence < minimum_precedence {
                break;
            }
            self.advance();
            let Some(right) = self.parse_expression(precedence.saturating_add(1))? else {
                break;
            };
            let span = Span::new(left.span().start, right.span().end)
                .expect("expression tokens preserve order");
            left = Expression::Binary {
                left: Box::new(left),
                operator,
                right: Box::new(right),
                span,
            };
        }

        Ok(Some(left))
    }

    fn parse_prefix(&mut self) -> Result<Option<Expression>, EngineError> {
        let token = self.current().clone();
        if token.kind == TokenKind::Eof || self.is_go_separator() {
            self.expected_expression(token.span);
            return Ok(None);
        }

        if matches!(
            token.kind,
            TokenKind::Number | TokenKind::BinaryLiteral | TokenKind::StringLiteral
        ) {
            self.advance();
            return Ok(Some(Expression::Literal(Literal {
                kind: match token.kind {
                    TokenKind::Number => LiteralKind::Number,
                    TokenKind::BinaryLiteral => LiteralKind::Binary,
                    TokenKind::StringLiteral => LiteralKind::String,
                    _ => unreachable!("literal kind was matched"),
                },
                text: token.text,
                span: token.span,
            })));
        }
        if Self::is_keyword(&token, "NULL") {
            self.advance();
            return Ok(Some(Expression::Literal(Literal {
                kind: LiteralKind::Null,
                text: token.text,
                span: token.span,
            })));
        }
        if token.kind == TokenKind::Identifier {
            return Ok(Some(Expression::Name(
                self.parse_name("identifier")
                    .expect("identifier token guarantees a name"),
            )));
        }
        if self.at_punctuation("(") {
            let open = self.advance();
            let expression = self.parse_expression(0)?;
            let Some(close) = self.take_punctuation(")") else {
                self.expected_token(")", self.current().span);
                return Ok(expression);
            };
            return Ok(expression.map(|expression| Expression::Parenthesized {
                expression: Box::new(expression),
                span: Span::new(open.span.start, close.span.end)
                    .expect("parenthesis tokens preserve order"),
            }));
        }

        if let Some(operator) = Self::unary_operator(&token) {
            self.advance();
            let Some(operand) = self.parse_expression(60)? else {
                return Ok(None);
            };
            return Ok(Some(Expression::Unary {
                operator,
                operand: Box::new(operand),
                span: Span::new(token.span.start, self.previous_span().end)
                    .expect("unary tokens preserve order"),
            }));
        }

        if token.text == "*" {
            return Err(EngineError::Unsupported("wildcard select items"));
        }

        self.expected_expression(token.span);
        if !Self::starts_clause(&token) && token.text != "," && token.text != ";" {
            self.advance();
        }
        Ok(None)
    }

    fn binary_operator(&self) -> Option<(BinaryOperator, u8)> {
        let token = self.current();
        if Self::is_keyword(token, "OR") {
            Some((BinaryOperator::Or, 10))
        } else if Self::is_keyword(token, "AND") {
            Some((BinaryOperator::And, 20))
        } else {
            if token.kind != TokenKind::Operator {
                return None;
            }
            let operator = match token.text.as_str() {
                "=" => BinaryOperator::Equal,
                "<>" | "!=" => BinaryOperator::NotEqual,
                "<" => BinaryOperator::Less,
                "<=" => BinaryOperator::LessOrEqual,
                ">" => BinaryOperator::Greater,
                ">=" => BinaryOperator::GreaterOrEqual,
                "+" => BinaryOperator::Add,
                "-" => BinaryOperator::Subtract,
                "*" => BinaryOperator::Multiply,
                "/" => BinaryOperator::Divide,
                "%" => BinaryOperator::Modulo,
                _ => return None,
            };
            let precedence = match operator {
                BinaryOperator::Or => unreachable!("handled above"),
                BinaryOperator::And => unreachable!("handled above"),
                BinaryOperator::Equal
                | BinaryOperator::NotEqual
                | BinaryOperator::Less
                | BinaryOperator::LessOrEqual
                | BinaryOperator::Greater
                | BinaryOperator::GreaterOrEqual => 30,
                BinaryOperator::Add | BinaryOperator::Subtract => 40,
                BinaryOperator::Multiply | BinaryOperator::Divide | BinaryOperator::Modulo => 50,
            };
            Some((operator, precedence))
        }
    }

    fn unary_operator(token: &Token) -> Option<UnaryOperator> {
        match token.text.as_str() {
            "+" => Some(UnaryOperator::Plus),
            "-" => Some(UnaryOperator::Minus),
            "~" => Some(UnaryOperator::BitwiseNot),
            _ if Self::is_keyword(token, "NOT") => Some(UnaryOperator::Not),
            _ => None,
        }
    }

    fn starts_clause(token: &Token) -> bool {
        ["FROM", "WHERE", "ORDER", "BY"]
            .iter()
            .any(|keyword| Self::is_keyword(token, keyword))
    }

    pub(super) fn expected_expression(&mut self, span: Span) {
        self.error(EXPECTED_EXPRESSION, "expected expression".to_owned(), span);
    }
}
