use tsql_api::{EngineError, LexOutput, ParseOutput, Parser};
use tsql_model::{
    BinaryOperator, Diagnostic, DiagnosticSeverity, Dialect, Expression, Identifier, Literal,
    LiteralKind, Name, OrderByItem, Script, SelectItem, SelectStatement, Source, Span, Statement,
    Token, TokenKind, UnaryOperator,
};

const EXPECTED_EXPRESSION: &str = "PARSER_EXPECTED_EXPRESSION";
const EXPECTED_TOKEN: &str = "PARSER_EXPECTED_TOKEN";
const UNCONSUMED_INPUT: &str = "PARSER_UNCONSUMED_INPUT";

#[derive(Clone, Copy, Debug, Default)]
pub struct HandwrittenParser;

impl Parser for HandwrittenParser {
    fn name(&self) -> &'static str {
        "handwritten-pratt"
    }

    fn parse(
        &self,
        source: &Source,
        _dialect: &Dialect,
        lexed: LexOutput,
    ) -> Result<ParseOutput, EngineError> {
        validate_tokens(source, &lexed.tokens)?;
        let mut state = ParserState::new(source, lexed.tokens);

        if state.at_end() {
            return Ok(ParseOutput {
                script: Script {
                    statements: Vec::new(),
                    span: Span::empty(source.text.len()),
                },
                diagnostics: lexed.diagnostics,
            });
        }

        if !state.at_keyword("SELECT") {
            return Err(EngineError::Unsupported("statement syntax"));
        }

        let mut statement = state.parse_select()?;
        if let Some(semicolon) = state.consume_semicolon() {
            statement.span = Span::new(statement.span.start, semicolon.span.end)
                .expect("semicolon follows the SELECT statement");
        }

        if !state.at_end() {
            let token = state.current();
            state.error(
                UNCONSUMED_INPUT,
                format!("unconsumed input `{}`", token.text),
                token.span,
            );
            state.position = state.tokens.len();
        }

        let mut diagnostics = lexed.diagnostics;
        diagnostics.append(&mut state.diagnostics);
        diagnostics.sort_by_key(|diagnostic| {
            (
                diagnostic.span.map_or(usize::MAX, |span| span.start),
                diagnostic.code.clone(),
            )
        });

        Ok(ParseOutput {
            script: Script {
                statements: vec![Statement::Select(statement)],
                span: Span::new(0, source.text.len()).expect("source length forms a valid span"),
            },
            diagnostics,
        })
    }
}

fn validate_tokens(source: &Source, tokens: &[Token]) -> Result<(), EngineError> {
    if tokens.is_empty() {
        return Err(EngineError::InvalidInput(
            "lex output has no EOF token".to_owned(),
        ));
    }
    if tokens
        .iter()
        .enumerate()
        .any(|(index, token)| token.kind == TokenKind::Eof && index + 1 != tokens.len())
        || tokens
            .last()
            .is_some_and(|token| token.kind != TokenKind::Eof)
    {
        return Err(EngineError::InvalidInput(
            "lex output must end with an EOF token".to_owned(),
        ));
    }

    let mut cursor = 0;
    for token in tokens {
        for trivia in &token.leading_trivia {
            validate_source_piece(source, "trivia", cursor, &trivia.text, trivia.span)?;
            cursor = trivia.span.end;
        }
        validate_source_piece(source, "token", cursor, &token.text, token.span)?;
        cursor = token.span.end;
        if (token.kind == TokenKind::Eof
            && (token.span != Span::empty(source.text.len()) || !token.text.is_empty()))
            || (token.kind != TokenKind::Eof && token.span.is_empty())
        {
            return Err(EngineError::InvalidInput(format!(
                "token `{}` does not match its source span",
                token.text
            )));
        }
    }
    if cursor != source.text.len() {
        return Err(EngineError::InvalidInput(
            "token stream does not cover the complete source".to_owned(),
        ));
    }
    Ok(())
}

fn validate_source_piece(
    source: &Source,
    label: &str,
    expected_start: usize,
    text: &str,
    span: Span,
) -> Result<(), EngineError> {
    if span.start != expected_start
        || span.end > source.text.len()
        || !source.text.is_char_boundary(span.start)
        || !source.text.is_char_boundary(span.end)
        || source.text.as_bytes().get(span.start..span.end) != Some(text.as_bytes())
    {
        return Err(EngineError::InvalidInput(format!(
            "{label} `{text}` does not match its source span"
        )));
    }
    Ok(())
}

struct ParserState<'a> {
    source: &'a Source,
    tokens: Vec<Token>,
    position: usize,
    diagnostics: Vec<Diagnostic>,
}

impl<'a> ParserState<'a> {
    fn new(source: &'a Source, tokens: Vec<Token>) -> Self {
        Self {
            source,
            tokens,
            position: 0,
            diagnostics: Vec::new(),
        }
    }

    fn parse_select(&mut self) -> Result<SelectStatement, EngineError> {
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
            let name = self.parse_name("table name");
            if name.is_none() {
                self.synchronize_after_expression();
            }
            name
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
            .get(self.position.wrapping_sub(1))
            .filter(|token| token.kind != TokenKind::Eof)
            .map_or(select.span.end, |token| token.span.end);
        Ok(SelectStatement {
            items,
            from,
            where_clause,
            order_by,
            span: Span::new(select.span.start, end).expect("consumed tokens preserve order"),
        })
    }

    fn parse_expression(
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
                .expect("expression tokens are ordered");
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
        if token.kind == TokenKind::Eof {
            self.expected_expression(token.span);
            return Ok(None);
        }

        if token.kind == TokenKind::Number {
            self.advance();
            return Ok(Some(Expression::Literal(Literal {
                kind: LiteralKind::Number,
                text: token.text,
                span: token.span,
            })));
        }
        if token.kind == TokenKind::BinaryLiteral {
            self.advance();
            return Ok(Some(Expression::Literal(Literal {
                kind: LiteralKind::Binary,
                text: token.text,
                span: token.span,
            })));
        }
        if token.kind == TokenKind::StringLiteral {
            self.advance();
            return Ok(Some(Expression::Literal(Literal {
                kind: LiteralKind::String,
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

    fn parse_name(&mut self, description: &str) -> Option<Name> {
        let first = self.current();
        if first.kind != TokenKind::Identifier {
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

    fn binary_operator(&self) -> Option<(BinaryOperator, u8)> {
        let token = self.current();
        if Self::is_keyword(&token, "OR") {
            Some((BinaryOperator::Or, 10))
        } else if Self::is_keyword(&token, "AND") {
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
                BinaryOperator::Equal
                | BinaryOperator::NotEqual
                | BinaryOperator::Less
                | BinaryOperator::LessOrEqual
                | BinaryOperator::Greater
                | BinaryOperator::GreaterOrEqual => 30,
                BinaryOperator::Add | BinaryOperator::Subtract => 40,
                BinaryOperator::Multiply | BinaryOperator::Divide | BinaryOperator::Modulo => 50,
                BinaryOperator::Or | BinaryOperator::And => 0,
            };
            Some((operator, precedence))
        }
    }

    fn unary_operator(token: &Token) -> Option<UnaryOperator> {
        if token.kind != TokenKind::Operator && !Self::is_keyword(token, "NOT") {
            return None;
        }
        match token.text.as_str() {
            "+" => Some(UnaryOperator::Plus),
            "-" => Some(UnaryOperator::Minus),
            "~" => Some(UnaryOperator::BitwiseNot),
            _ if Self::is_keyword(token, "NOT") => Some(UnaryOperator::Not),
            _ => None,
        }
    }

    fn synchronize_after_expression(&mut self) {
        while !self.at_end()
            && !self.at_punctuation(",")
            && !self.at_punctuation(";")
            && !self.at_keyword("FROM")
            && !self.at_keyword("WHERE")
            && !self.at_keyword("ORDER")
            && !self.at_punctuation(")")
        {
            self.advance();
        }
    }

    fn expected_expression(&mut self, span: Span) {
        self.error(EXPECTED_EXPRESSION, "expected expression".to_owned(), span);
    }

    fn expected_token(&mut self, expected: &str, span: Span) {
        self.error(EXPECTED_TOKEN, format!("expected {expected}"), span);
    }

    fn error(&mut self, code: &str, message: String, span: Span) {
        self.diagnostics.push(Diagnostic {
            severity: DiagnosticSeverity::Error,
            code: code.to_owned(),
            message,
            span: Some(span),
        });
    }

    fn starts_clause(token: &Token) -> bool {
        ["FROM", "WHERE", "ORDER", "BY"]
            .iter()
            .any(|keyword| Self::is_keyword(token, keyword))
    }

    fn consume_semicolon(&mut self) -> Option<Token> {
        self.take_punctuation(";")
    }

    fn take_keyword(&mut self, keyword: &str) -> Option<Token> {
        if self.at_keyword(keyword) {
            Some(self.advance())
        } else {
            None
        }
    }

    fn take_punctuation(&mut self, text: &str) -> Option<Token> {
        if self.at_punctuation(text) {
            Some(self.advance())
        } else {
            None
        }
    }

    fn at_keyword(&self, keyword: &str) -> bool {
        Self::is_keyword(&self.current(), keyword)
    }

    fn is_keyword(token: &Token, keyword: &str) -> bool {
        token.kind == TokenKind::Keyword && token.text.eq_ignore_ascii_case(keyword)
    }

    fn at_punctuation(&self, text: &str) -> bool {
        let token = self.current();
        token.kind == TokenKind::Punctuation && token.text == text
    }

    fn at_end(&self) -> bool {
        self.tokens
            .get(self.position)
            .map_or(true, |token| token.kind == TokenKind::Eof)
    }

    fn current(&self) -> Token {
        self.tokens
            .get(self.position)
            .cloned()
            .unwrap_or_else(|| Token {
                kind: TokenKind::Eof,
                span: Span::empty(self.source.text.len()),
                text: String::new(),
                leading_trivia: Vec::new(),
            })
    }

    fn advance(&mut self) -> Token {
        let token = self.current();
        if self.position < self.tokens.len() {
            self.position += 1;
        }
        token
    }

    fn previous_span(&self) -> Span {
        self.tokens
            .get(self.position.saturating_sub(1))
            .map_or_else(|| Span::empty(self.source.text.len()), |token| token.span)
    }
}

#[cfg(test)]
#[path = "parser_tests.rs"]
mod tests;
