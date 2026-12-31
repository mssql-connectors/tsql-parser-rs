use tsql_api::EngineError;
use tsql_model::{
    BinaryOperator, CaseWhen, CastExpression, DataType, Expression, FullTextPredicate,
    FullTextPredicateKind, FullTextTarget, FunctionCall, InValues, JsonConstructor,
    JsonConstructorValues, JsonNullClause, Literal, LiteralKind, Name, Span, SpecializedToken,
    SpecializedTokenKind, Token, TokenKind, UnaryOperator, WindowFrame, WindowFrameBound,
    WindowFrameDirection, WindowFrameUnit, WindowSpecification,
};

use super::validation::{
    expression_context_error, function_children_context_error, function_contract_error,
    sql_server_2025_function, ExpressionContext, FunctionContext,
};
use super::{
    ParserState, EXPECTED_EXPRESSION, EXPRESSION_STACK_BYTES, EXPRESSION_STACK_SEGMENT,
    INLINE_VALIDATION_TOKENS, MAX_EXPRESSION_NESTING, VALIDATION_STACK_BYTES_PER_TOKEN,
};

// Validation recurses once per AST level and an AST level consumes at least one
// token, so a stack proportional to the token count always suffices.
fn run_with_stack_for_tokens<T: Send>(
    tokens: usize,
    work: impl FnOnce() -> T + Send,
) -> Result<T, EngineError> {
    if tokens < INLINE_VALIDATION_TOKENS {
        return Ok(work());
    }
    let stack = tokens
        .saturating_mul(VALIDATION_STACK_BYTES_PER_TOKEN)
        .max(EXPRESSION_STACK_BYTES);
    std::thread::scope(|scope| {
        match std::thread::Builder::new()
            .name("tsql-expression-validation".to_owned())
            .stack_size(stack)
            .spawn_scoped(scope, move || {
                let result = work();
                #[cfg(test)]
                let visits = super::validation::context_validation_visits();
                #[cfg(not(test))]
                let visits = 0;
                (result, visits)
            }) {
            Ok(worker) => {
                let (result, visits) = worker
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
                #[cfg(test)]
                super::validation::add_context_validation_visits(visits);
                #[cfg(not(test))]
                let _ = visits;
                Ok(result)
            }
            Err(error) => Err(EngineError::InvalidInput(format!(
                "cannot allocate validation stack for large expression: {error}"
            ))),
        }
    })
}

impl ParserState<'_> {
    pub(super) fn parse_expression(
        &mut self,
        minimum_precedence: u8,
    ) -> Result<Option<Expression>, EngineError> {
        if self.expression_depth > MAX_EXPRESSION_NESTING {
            return Err(EngineError::InvalidInput(format!(
                "expression nesting limit exceeded (maximum depth {MAX_EXPRESSION_NESTING}) at byte {}",
                self.current().span.start
            )));
        }

        self.expression_depth += 1;
        let result = if self.expression_depth & (EXPRESSION_STACK_SEGMENT - 1) == 0 {
            self.parse_expression_on_new_stack(minimum_precedence)
        } else {
            self.parse_expression_inner(minimum_precedence)
        };
        self.expression_depth -= 1;
        result
    }

    // Continue on a fresh stack so nesting depth is bounded by the explicit
    // limit rather than by the caller's thread stack size.
    fn parse_expression_on_new_stack(
        &mut self,
        minimum_precedence: u8,
    ) -> Result<Option<Expression>, EngineError> {
        std::thread::scope(|scope| {
            let worker = std::thread::Builder::new()
                .name("tsql-expression-parser".to_owned())
                .stack_size(EXPRESSION_STACK_BYTES)
                .spawn_scoped(scope, || self.parse_expression_inner(minimum_precedence));
            match worker {
                Ok(worker) => worker
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
                Err(error) => Err(EngineError::InvalidInput(format!(
                    "cannot allocate parser stack for nested expression: {error}"
                ))),
            }
        })
    }

    fn parse_expression_inner(
        &mut self,
        minimum_precedence: u8,
    ) -> Result<Option<Expression>, EngineError> {
        let Some(mut left) = self.parse_prefix()? else {
            return Ok(None);
        };

        loop {
            if let Some(precedence) = self.postfix_precedence(&left) {
                if precedence < minimum_precedence {
                    break;
                }
                left = self.parse_postfix(left)?;
                continue;
            }
            if self.current().kind == TokenKind::Operator
                && matches!(self.current().text.as_str(), "->" | "->>")
            {
                return Err(EngineError::Unsupported(
                    "JSON extraction operators are not part of the SQL Server profile",
                ));
            }
            let Some((operator, precedence)) = self.binary_operator() else {
                break;
            };
            if precedence < minimum_precedence {
                break;
            }
            self.advance();
            let Some(right) = self.parse_expression(precedence.saturating_add(1))? else {
                break;
            };
            let span = span_between(left.span(), right.span());
            left = Expression::Binary {
                left: Box::new(left),
                operator,
                right: Box::new(right),
                span,
            };
        }

        Ok(Some(left))
    }

    pub(super) fn parse_scalar_expression(
        &mut self,
        minimum_precedence: u8,
    ) -> Result<Option<Expression>, EngineError> {
        self.parse_expression_in_context(minimum_precedence, ExpressionContext::Scalar)
    }

    pub(super) fn parse_predicate_expression(&mut self) -> Result<Option<Expression>, EngineError> {
        self.parse_expression_in_context(0, ExpressionContext::Predicate)
    }

    fn parse_expression_in_context(
        &mut self,
        minimum_precedence: u8,
        context: ExpressionContext,
    ) -> Result<Option<Expression>, EngineError> {
        let first_token = self.position;
        let expression = self.parse_expression(minimum_precedence)?;
        if let Some(expression) = &expression {
            let tokens = self.position.saturating_sub(first_token);
            let error = run_with_stack_for_tokens(tokens, || {
                expression_context_error(expression, context)
            })?;
            if let Some(error) = error {
                self.error(error.code, error.message, expression.span());
            }
        }
        Ok(expression)
    }

    #[allow(clippy::too_many_lines)]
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
        if token.kind == TokenKind::Variable {
            self.advance();
            return Ok(Some(Expression::Variable {
                text: token.text,
                span: token.span,
            }));
        }
        if Self::is_keyword(&token, "NULL") {
            self.advance();
            return Ok(Some(Expression::Literal(Literal {
                kind: LiteralKind::Null,
                text: token.text,
                span: token.span,
            })));
        }
        if token.text == "*" {
            self.advance();
            return Ok(Some(Expression::Wildcard {
                qualifier: None,
                span: token.span,
            }));
        }
        if self.at_punctuation("(") {
            let open = self.advance();
            if self.at_keyword("SELECT") || self.at_keyword("WITH") {
                let query = self.parse_subquery_select(Some(open.span))?;
                let close = self.expect_punctuation(")");
                return Ok(Some(Expression::Subquery {
                    query: Box::new(query),
                    span: Span::new(open.span.start, close.map_or(open.span.end, |t| t.span.end))
                        .expect("subquery tokens preserve order"),
                }));
            }
            let expression = self.parse_expression(0)?;
            let Some(close) = self.expect_punctuation(")") else {
                return Ok(expression);
            };
            return Ok(expression.map(|expression| Expression::Parenthesized {
                expression: Box::new(expression),
                span: Span::new(open.span.start, close.span.end)
                    .expect("parenthesis tokens preserve order"),
            }));
        }
        if Self::is_keyword(&token, "CASE") {
            return self.parse_case();
        }
        if Self::is_keyword(&token, "CAST") || Self::is_keyword(&token, "TRY_CAST") {
            return self.parse_cast(Self::is_keyword(&token, "TRY_CAST"), false);
        }
        if Self::is_keyword(&token, "CONVERT") || Self::is_keyword(&token, "TRY_CONVERT") {
            return self.parse_cast(Self::is_keyword(&token, "TRY_CONVERT"), true);
        }
        if Self::is_keyword(&token, "EXISTS") {
            let exists = self.advance();
            let _ = self.expect_punctuation("(");
            let query = self.parse_subquery_select(None)?;
            let close = self.expect_punctuation(")");
            let query_end = query.span.end;
            return Ok(Some(Expression::Exists {
                query: Box::new(query),
                not: false,
                span: Span::new(exists.span.start, close.map_or(query_end, |t| t.span.end))
                    .expect("EXISTS tokens preserve order"),
            }));
        }
        if token.kind == TokenKind::Identifier
            && token.text.eq_ignore_ascii_case("MATCH")
            && self
                .tokens
                .get(self.position + 1)
                .is_some_and(|token| token.kind == TokenKind::Punctuation && token.text == "(")
        {
            return Ok(Some(self.parse_match_expression()));
        }
        if token.kind == TokenKind::Identifier {
            let name = self
                .parse_name("identifier")
                .expect("identifier token guarantees a name");
            if self.take_punctuation(".").is_some() {
                if self.current().text == "*" {
                    let wildcard = self.advance();
                    return Ok(Some(Expression::Wildcard {
                        qualifier: Some(name),
                        span: Span::new(token.span.start, wildcard.span.end)
                            .expect("qualified wildcard tokens preserve order"),
                    }));
                }

                self.expected_token("*", self.current().span);
            }
            if self.at_punctuation("(") {
                if name.parts.len() == 1
                    && (name.parts[0].text.eq_ignore_ascii_case("CONTAINS")
                        || name.parts[0].text.eq_ignore_ascii_case("FREETEXT"))
                {
                    return self.parse_full_text_predicate(&name);
                }
                return self.parse_function(name, FunctionContext::Scalar);
            }

            return Ok(Some(Expression::Name(name)));
        }
        if let Some(operator) = Self::unary_operator(&token) {
            self.advance();
            let precedence = if operator == UnaryOperator::Not {
                25
            } else {
                60
            };
            let Some(operand) = self.parse_expression(precedence)? else {
                return Ok(None);
            };
            let end = operand.span().end;
            return Ok(Some(Expression::Unary {
                operator,
                operand: Box::new(operand),
                span: Span::new(token.span.start, end).expect("unary tokens preserve order"),
            }));
        }

        self.expected_expression(token.span);
        if !Self::starts_clause(&token) && token.text != "," && token.text != ";" {
            self.advance();
        }
        Ok(None)
    }

    fn parse_full_text_predicate(
        &mut self,
        name: &Name,
    ) -> Result<Option<Expression>, EngineError> {
        let kind = if name.parts[0].text.eq_ignore_ascii_case("CONTAINS") {
            FullTextPredicateKind::Contains
        } else {
            FullTextPredicateKind::FreeText
        };
        let open = self.advance();
        let target = if self.at_punctuation("(") {
            self.advance();
            let mut columns = Vec::new();
            while let Some(column) = self.parse_name("full-text column") {
                columns.push(column);
                if self.take_punctuation(",").is_none() {
                    break;
                }
            }
            let close = self.expect_punctuation(")");
            if columns.len() < 2 {
                self.error(
                    super::EXPECTED_TOKEN,
                    "full-text column list requires at least two columns".to_owned(),
                    close.map_or(self.current().span, |token| token.span),
                );
            }
            FullTextTarget::Columns(columns)
        } else if self.at_word("PROPERTY") && self.peek_punctuation(1, "(") {
            if kind == FullTextPredicateKind::FreeText {
                self.error(
                    super::EXPECTED_TOKEN,
                    "full-text PROPERTY target is only valid for CONTAINS".to_owned(),
                    self.current().span,
                );
            }
            self.advance();
            self.expect_punctuation("(");
            let column = self
                .parse_name("full-text PROPERTY column")
                .unwrap_or_else(|| self.missing_full_text_name());
            self.expect_punctuation(",");
            let Some(property) = self.parse_expression(0)? else {
                return Ok(None);
            };
            self.expect_punctuation(")");
            FullTextTarget::Property {
                column,
                property: Box::new(property),
            }
        } else if self.current().text == "*" {
            self.advance();
            FullTextTarget::Wildcard(None)
        } else {
            let column = self
                .parse_name("full-text column")
                .unwrap_or_else(|| self.missing_full_text_name());
            if self.take_punctuation(".").is_some() {
                if self.current().text == "*" {
                    self.advance();
                    FullTextTarget::Wildcard(Some(column))
                } else {
                    self.expected_token("*", self.current().span);
                    FullTextTarget::Column(column)
                }
            } else {
                FullTextTarget::Column(column)
            }
        };

        self.expect_punctuation(",");
        let Some(search) = self.parse_expression(0)? else {
            return Ok(None);
        };
        let language = if self.take_punctuation(",").is_some() {
            if self.take_word("LANGUAGE").is_none() {
                self.expected_token("LANGUAGE", self.current().span);
            }
            self.parse_expression(0)?.map(Box::new)
        } else {
            None
        };
        let close = self.expect_punctuation(")");
        let end = if self.take_keyword("OVER").is_some() {
            self.error(
                super::EXPECTED_TOKEN,
                format!("{kind:?} does not accept an OVER clause"),
                self.previous_span(),
            );
            let window = self.parse_window_specification()?;
            window.span.end
        } else {
            close.map_or(open.span.end, |token| token.span.end)
        };
        Ok(Some(Expression::FullTextPredicate(FullTextPredicate {
            kind,
            target,
            search: Box::new(search),
            language,
            span: Span::new(name.span.start, end)
                .expect("full-text predicate tokens preserve order"),
        })))
    }

    fn missing_full_text_name(&mut self) -> Name {
        self.expected_token("full-text column name", self.current().span);
        Name {
            parts: Vec::new(),
            span: self.current().span,
        }
    }

    fn parse_match_expression(&mut self) -> Expression {
        let start = self.advance().span.start;
        let mut tokens = Vec::new();
        let mut depth = 0_u32;
        while !self.at_end() {
            let token = self.advance();
            match token.text.as_str() {
                "(" => depth = depth.saturating_add(1),
                ")" => depth = depth.saturating_sub(1),
                _ => {}
            }
            let done = token.text == ")" && depth == 0;
            tokens.push(SpecializedToken {
                kind: match token.kind {
                    TokenKind::Keyword | TokenKind::Identifier => SpecializedTokenKind::Word,
                    TokenKind::Number | TokenKind::BinaryLiteral | TokenKind::StringLiteral => {
                        SpecializedTokenKind::Literal
                    }
                    TokenKind::Variable => SpecializedTokenKind::Variable,
                    TokenKind::Operator => SpecializedTokenKind::Operator,
                    TokenKind::Punctuation | TokenKind::Eof | TokenKind::Unknown => {
                        SpecializedTokenKind::Punctuation
                    }
                },
                text: token.text,
                span: token.span,
            });
            if done {
                break;
            }
        }
        let end = tokens.last().map_or(start, |token| token.span.end);
        if depth != 0 {
            self.error(
                super::EXPECTED_TOKEN,
                "MATCH requires balanced parentheses".to_owned(),
                Span::new(start, end).expect("MATCH offsets preserve order"),
            );
        }
        Expression::Match {
            tokens: Box::new(tokens),
            span: Span::new(start, end).expect("MATCH tokens preserve order"),
        }
    }

    fn parse_case(&mut self) -> Result<Option<Expression>, EngineError> {
        let start = self.advance().span.start;
        let operand = if self.at_keyword("WHEN") {
            None
        } else {
            self.parse_expression(0)?.map(Box::new)
        };
        let mut branches = Vec::new();
        while self.take_keyword("WHEN").is_some() {
            let condition = self.parse_expression(0)?;
            let Some(condition) = condition else {
                continue;
            };
            let _ = self.expect_keyword("THEN");
            let Some(result) = self.parse_expression(0)? else {
                continue;
            };
            branches.push(CaseWhen {
                span: span_between(condition.span(), result.span()),
                condition,
                result,
            });
        }
        if branches.is_empty() {
            self.error(
                super::EXPECTED_TOKEN,
                "CASE requires at least one WHEN branch".to_owned(),
                self.current().span,
            );
        }
        let else_result = if self.take_keyword("ELSE").is_some() {
            self.parse_expression(0)?.map(Box::new)
        } else {
            None
        };
        let end = self
            .expect_keyword("END")
            .map_or(self.previous_span().end, |token| token.span.end);
        Ok(Some(Expression::Case {
            operand,
            branches,
            else_result,
            span: Span::new(start, end).expect("CASE tokens preserve order"),
        }))
    }

    fn parse_cast(
        &mut self,
        try_cast: bool,
        convert: bool,
    ) -> Result<Option<Expression>, EngineError> {
        let start = self.advance().span.start;
        let _ = self.expect_punctuation("(");
        let (expression, data_type, style) = if convert {
            let data_type = self.parse_data_type_child()?;
            let _ = self.expect_punctuation(",");
            let Some(expression) = self.parse_expression(0)? else {
                return Ok(None);
            };
            let style = if self.take_punctuation(",").is_some() {
                self.parse_expression(0)?.map(Box::new)
            } else {
                None
            };
            (expression, data_type, style)
        } else {
            let Some(expression) = self.parse_expression(0)? else {
                return Ok(None);
            };
            let _ = self.expect_keyword("AS");
            let data_type = self.parse_data_type_child()?;
            (expression, data_type, None)
        };
        let end = self
            .expect_punctuation(")")
            .map_or(self.previous_span().end, |token| token.span.end);
        Ok(Some(Expression::Cast(CastExpression {
            expression: Box::new(expression),
            data_type: Box::new(data_type),
            try_cast,
            style,
            convert,
            span: Span::new(start, end).expect("cast tokens preserve order"),
        })))
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn parse_data_type(&mut self) -> Result<DataType, EngineError> {
        let data_type = self.parse_data_type_child()?;
        for argument in &data_type.arguments {
            if let Some(error) = expression_context_error(argument, ExpressionContext::Scalar) {
                self.error(error.code, error.message, argument.span());
            }
        }
        Ok(data_type)
    }

    #[allow(clippy::too_many_lines)]
    fn parse_data_type_child(&mut self) -> Result<DataType, EngineError> {
        let Some(name) = self.parse_type_name() else {
            return Ok(DataType {
                name: Name {
                    parts: Vec::new(),
                    span: self.current().span,
                },
                arguments: Vec::new(),
                modifiers: Box::new(Vec::new()),
                span: self.current().span,
            });
        };
        if self.sql_server_version == tsql_model::SqlServerVersion::SqlServer2022 {
            if name
                .parts
                .last()
                .is_some_and(|part| part.text.eq_ignore_ascii_case("JSON"))
            {
                return Err(EngineError::Unsupported(
                    "native JSON data type in SQL Server 2022",
                ));
            }
            if name
                .parts
                .last()
                .is_some_and(|part| part.text.eq_ignore_ascii_case("VECTOR"))
            {
                return Err(EngineError::Unsupported(
                    "VECTOR data type in SQL Server 2022",
                ));
            }
        }
        let start = name.span.start;
        let mut arguments = Vec::new();
        let mut modifiers = Vec::new();
        let mut end = name.span.end;
        let compound_modifier = (name
            .parts
            .last()
            .is_some_and(|part| part.text.eq_ignore_ascii_case("DOUBLE"))
            && self.at_word("PRECISION"))
            || (name
                .parts
                .last()
                .is_some_and(|part| part.text.eq_ignore_ascii_case("CHARACTER"))
                && self.at_word("VARYING"));
        if compound_modifier {
            modifiers.push(self.word_as_name());
            end = modifiers.last().expect("modifier exists").span.end;
        } else if name.parts.last().is_some_and(|part| {
            part.text.eq_ignore_ascii_case("NATIONAL")
                || part.text.eq_ignore_ascii_case("CHAR")
                || part.text.eq_ignore_ascii_case("VARCHAR")
        }) && (self.at_word("CHAR")
            || self.at_word("CHARACTER")
            || self.at_word("VARCHAR")
            || self.at_word("VARYING"))
        {
            while self.at_word("CHAR")
                || self.at_word("CHARACTER")
                || self.at_word("VARCHAR")
                || self.at_word("VARYING")
            {
                modifiers.push(self.word_as_name());
            }
            end = modifiers.last().expect("modifier exists").span.end;
        }
        if self.take_punctuation("(").is_some() {
            if !self.at_punctuation(")") {
                if name
                    .parts
                    .last()
                    .is_some_and(|part| part.text.eq_ignore_ascii_case("XML"))
                    && (self.at_word("CONTENT") || self.at_word("DOCUMENT"))
                {
                    modifiers.push(self.word_as_name());
                    if !self.at_punctuation(")") {
                        if let Some(schema) = self.parse_ddl_name("XML schema collection") {
                            modifiers.push(schema);
                        }
                    }
                } else {
                    while !self.at_punctuation(")") {
                        if self.at_word("MAX") {
                            let max = self.word_as_name();
                            arguments.push(tsql_model::Expression::Name(max));
                        } else if let Some(argument) = self.parse_expression(0)? {
                            arguments.push(argument);
                        } else {
                            break;
                        }
                        if self.take_punctuation(",").is_none() {
                            break;
                        }
                    }
                }
            }
            end = self
                .expect_punctuation(")")
                .map_or(end, |token| token.span.end);
        }
        Ok(DataType {
            name,
            arguments,
            modifiers: Box::new(modifiers),
            span: Span::new(start, end).expect("data type tokens preserve order"),
        })
    }

    fn word_as_name(&mut self) -> Name {
        let token = self.advance();
        Name {
            parts: vec![tsql_model::Identifier {
                text: token.text,
                span: token.span,
            }],
            span: token.span,
        }
    }

    fn parse_type_name(&mut self) -> Option<Name> {
        let first = self.current();
        if !matches!(first.kind, TokenKind::Identifier | TokenKind::Keyword) {
            self.expected_token("data type", first.span);
            return None;
        }
        let mut parts = Vec::new();
        loop {
            let token = self.advance();
            parts.push(tsql_model::Identifier {
                text: token.text,
                span: token.span,
            });
            if self.take_punctuation(".").is_none() {
                break;
            }
            if !matches!(
                self.current().kind,
                TokenKind::Identifier | TokenKind::Keyword
            ) {
                self.expected_token("data type identifier after `.`", self.current().span);
                break;
            }
        }
        Some(Name {
            span: Span::new(
                parts[0].span.start,
                parts.last().expect("type name has a first part").span.end,
            )
            .expect("type name tokens preserve order"),
            parts,
        })
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn parse_function(
        &mut self,
        name: Name,
        context: FunctionContext,
    ) -> Result<Option<Expression>, EngineError> {
        if context == FunctionContext::Scalar && name.parts.len() == 1 {
            if name.parts[0].text.eq_ignore_ascii_case("JSON_ARRAY") {
                return self.parse_json_constructor(name.span.start, false);
            }
            if name.parts[0].text.eq_ignore_ascii_case("JSON_OBJECT") {
                return self.parse_json_constructor(name.span.start, true);
            }
        }
        if self.sql_server_version == tsql_model::SqlServerVersion::SqlServer2022 {
            if let Some(contract) = sql_server_2025_function(&name) {
                return Err(EngineError::Unsupported(match contract.display_name {
                    "REGEXP_LIKE"
                    | "REGEXP_REPLACE"
                    | "REGEXP_SUBSTR"
                    | "REGEXP_INSTR"
                    | "REGEXP_COUNT"
                    | "REGEXP_MATCHES"
                    | "REGEXP_SPLIT_TO_TABLE" => "regular-expression function in SQL Server 2022",
                    _ => "vector function in SQL Server 2022",
                }));
            }
        }
        if name.parts.len() == 1 && name.parts[0].text.eq_ignore_ascii_case("VECTOR_SEARCH") {
            return Err(EngineError::Unsupported(
                if self.sql_server_version == tsql_model::SqlServerVersion::SqlServer2022 {
                    "vector function in SQL Server 2022"
                } else {
                    "VECTOR_SEARCH named-argument table-valued function"
                },
            ));
        }
        let open = self.advance();
        let distinct = self.take_keyword("DISTINCT").is_some();
        let all = !distinct && self.take_keyword("ALL").is_some();
        let mut arguments = Vec::new();
        let mut specialized_tokens = Vec::new();
        let specialized = name
            .parts
            .last()
            .is_some_and(|part| part.text.eq_ignore_ascii_case("OPENROWSET"))
            && self.at_word("BULK");
        if specialized {
            let mut depth = 0_u32;
            while !(self.at_end() || depth == 0 && self.at_punctuation(")")) {
                let token = self.advance();
                match token.text.as_str() {
                    "(" => depth = depth.saturating_add(1),
                    ")" => depth = depth.saturating_sub(1),
                    _ => {}
                }
                specialized_tokens.push(SpecializedToken {
                    kind: match token.kind {
                        TokenKind::Keyword | TokenKind::Identifier => SpecializedTokenKind::Word,
                        TokenKind::Number | TokenKind::BinaryLiteral | TokenKind::StringLiteral => {
                            SpecializedTokenKind::Literal
                        }
                        TokenKind::Variable => SpecializedTokenKind::Variable,
                        TokenKind::Operator => SpecializedTokenKind::Operator,
                        TokenKind::Punctuation | TokenKind::Eof | TokenKind::Unknown => {
                            SpecializedTokenKind::Punctuation
                        }
                    },
                    text: token.text,
                    span: token.span,
                });
            }
        } else if !self.at_punctuation(")") {
            loop {
                let argument = self.parse_expression(0)?;
                let Some(argument) = argument else {
                    break;
                };
                arguments.push(argument);
                if self.take_punctuation(",").is_none() {
                    break;
                }
            }
        } else if distinct || all {
            self.expected_expression(self.current().span);
        }
        let close = self.expect_punctuation(")");
        let mut function = FunctionCall {
            name,
            arguments,
            all,
            distinct,
            over: None,
            specialized_tokens: Box::new(specialized_tokens),
            span: Span::new(
                name_span_start(&open, &self.tokens),
                close.map_or(open.span.end, |token| token.span.end),
            )
            .expect("function tokens preserve order"),
        };
        if self.take_keyword("OVER").is_some() {
            function.over = Some(Box::new(self.parse_window_specification()?));
            function.span.end = function.over.as_ref().expect("OVER parsed").span.end;
        }
        self.validate_function_children(&function, context)?;
        if function.span.start > function.name.span.start {
            function.span.start = function.name.span.start;
        }
        Ok(Some(Expression::Function(function)))
    }

    fn parse_json_constructor(
        &mut self,
        start: usize,
        object: bool,
    ) -> Result<Option<Expression>, EngineError> {
        self.advance();
        let mut array = Vec::new();
        let mut pairs = Vec::new();
        if !(self.at_punctuation(")")
            || self.at_word("NULL") && self.peek_keyword(1, "ON")
            || self.at_word("ABSENT") && self.peek_keyword(1, "ON")
            || self.at_word("RETURNING") && self.peek_keyword(1, "JSON"))
        {
            loop {
                let Some(value) = self.parse_expression(0)? else {
                    return Ok(None);
                };
                if object {
                    if self.expect_punctuation(":").is_none() {
                        return Ok(None);
                    }
                    let Some(right) = self.parse_expression(0)? else {
                        return Ok(None);
                    };
                    pairs.push((value, right));
                } else {
                    array.push(value);
                }
                if self.take_punctuation(",").is_none() {
                    break;
                }
            }
        }
        let null_clause = if (self.at_word("NULL") && self.peek_keyword(1, "ON"))
            || (self.at_word("ABSENT") && self.peek_keyword(1, "ON"))
        {
            let absent = self.at_word("ABSENT");
            self.advance();
            if self.expect_keyword("ON").is_none() || self.expect_keyword("NULL").is_none() {
                return Ok(None);
            }
            Some(if absent {
                JsonNullClause::AbsentOnNull
            } else {
                JsonNullClause::NullOnNull
            })
        } else {
            None
        };
        let returning_json = self.take_word("RETURNING").is_some();
        if returning_json {
            if self.take_word("JSON").is_none() {
                self.expected_token("JSON", self.current().span);
                return Ok(None);
            }
            if self.sql_server_version == tsql_model::SqlServerVersion::SqlServer2022 {
                self.error(
                    super::EXPECTED_TOKEN,
                    "RETURNING JSON is unavailable in SQL Server 2022".to_owned(),
                    self.previous_span(),
                );
            }
        }
        let Some(close) = self.expect_punctuation(")") else {
            return Ok(None);
        };
        Ok(Some(Expression::JsonConstructor(JsonConstructor {
            values: if object {
                JsonConstructorValues::Object(pairs)
            } else {
                JsonConstructorValues::Array(array)
            },
            null_clause,
            returning_json,
            span: Span::new(start, close.span.end).expect("constructor tokens preserve order"),
        })))
    }

    fn validate_function_children(
        &mut self,
        function: &FunctionCall,
        context: FunctionContext,
    ) -> Result<(), EngineError> {
        if let Some(message) = function_contract_error(function, Some(context)) {
            self.error(super::EXPECTED_TOKEN, message, function.span);
        }
        if context == FunctionContext::Table {
            let tokens = self
                .tokens
                .partition_point(|token| token.span.start < function.span.end)
                - self
                    .tokens
                    .partition_point(|token| token.span.start < function.span.start);
            let error =
                run_with_stack_for_tokens(tokens, || function_children_context_error(function))?;
            if let Some(error) = error {
                self.error(error.code, error.message, function.span);
            }
        }
        Ok(())
    }

    fn parse_window_specification(&mut self) -> Result<WindowSpecification, EngineError> {
        let open = self.expect_punctuation("(");
        let mut partition_by = Vec::new();
        if self.take_keyword("PARTITION").is_some() {
            let _ = self.expect_keyword("BY");
            self.parse_child_expression_list(&mut partition_by)?;
        }
        let mut order_by = Vec::new();
        if self.take_keyword("ORDER").is_some() {
            let _ = self.expect_keyword("BY");
            self.parse_child_order_by_list(&mut order_by)?;
        }
        let rows = if self.at_keyword("ROWS") || self.at_keyword("RANGE") {
            self.parse_window_frame()?
        } else if self.take_keyword("GROUPS").is_some() {
            return Err(EngineError::Unsupported(
                "GROUPS window frames in SQL Server",
            ));
        } else {
            None
        };
        let close = self.expect_punctuation(")");
        let start = open.map_or(self.current().span.start, |token| token.span.start);
        let end = close
            .map_or(self.previous_span().end, |token| token.span.end)
            .max(start);
        Ok(WindowSpecification {
            partition_by,
            order_by,
            rows,
            span: Span::new(start, end).expect("window tokens preserve order"),
        })
    }

    fn parse_window_frame(&mut self) -> Result<Option<WindowFrame>, EngineError> {
        let unit_token = self.advance();
        let unit = if Self::is_keyword(&unit_token, "ROWS") {
            WindowFrameUnit::Rows
        } else if Self::is_keyword(&unit_token, "RANGE") {
            WindowFrameUnit::Range
        } else {
            WindowFrameUnit::Groups
        };
        let end = if self.take_keyword("BETWEEN").is_some() {
            let Some(lower) = self.parse_window_bound()? else {
                return Ok(None);
            };
            let _ = self.expect_keyword("AND");
            let Some(upper) = self.parse_window_bound()? else {
                return Ok(None);
            };
            Some((lower, upper))
        } else {
            None
        };
        let (start, end) = if let Some((lower, upper)) = end {
            (lower, Some(upper))
        } else {
            let Some(bound) = self.parse_window_bound()? else {
                return Ok(None);
            };
            (bound, None)
        };
        let end_span = end.as_ref().map_or(start.span(), WindowFrameBound::span);
        Ok(Some(WindowFrame {
            unit,
            start,
            end,
            span: Span::new(unit_token.span.start, end_span.end)
                .expect("window frame tokens preserve order"),
        }))
    }

    fn parse_window_bound(&mut self) -> Result<Option<WindowFrameBound>, EngineError> {
        if self.take_keyword("UNBOUNDED").is_some() {
            let start = self.previous_span();
            let direction = if self.take_keyword("PRECEDING").is_some() {
                WindowFrameDirection::Preceding
            } else if self.take_keyword("FOLLOWING").is_some() {
                WindowFrameDirection::Following
            } else {
                let _ = self.expect_keyword("FOLLOWING");
                return Ok(None);
            };
            return Ok(Some(WindowFrameBound::Unbounded {
                direction,
                span: span_between(start, self.previous_span()),
            }));
        }
        if self.take_keyword("CURRENT").is_some() {
            let start = self.previous_span();
            let Some(_) = self.expect_keyword("ROW") else {
                return Ok(None);
            };
            return Ok(Some(WindowFrameBound::CurrentRow {
                span: span_between(start, self.previous_span()),
            }));
        }
        let Some(expression) = self.parse_expression(0)? else {
            return Ok(None);
        };
        let direction = if self.take_keyword("PRECEDING").is_some() {
            WindowFrameDirection::Preceding
        } else if self.take_keyword("FOLLOWING").is_some() {
            WindowFrameDirection::Following
        } else {
            let _ = self.expect_keyword("FOLLOWING");
            return Ok(None);
        };
        let end = self.previous_span();
        let expression_start = expression.span().start;
        Ok(Some(WindowFrameBound::Offset {
            expression: Box::new(expression),
            direction,
            span: Span::new(expression_start, end.end).expect("bound tokens preserve order"),
        }))
    }

    fn postfix_precedence(&self, _left: &Expression) -> Option<u8> {
        if self.at_keyword("COLLATE") || (self.at_keyword("AT") && self.peek_keyword(1, "TIME")) {
            Some(80)
        } else if self.at_keyword("IS")
            || self.at_keyword("IN")
            || self.at_keyword("LIKE")
            || self.at_keyword("BETWEEN")
            || (self.at_keyword("NOT")
                && ["IN", "LIKE", "BETWEEN"]
                    .iter()
                    .any(|keyword| self.peek_keyword(1, keyword)))
        {
            Some(25)
        } else {
            None
        }
    }

    #[allow(clippy::too_many_lines)]
    fn parse_postfix(&mut self, left: Expression) -> Result<Expression, EngineError> {
        if self.take_keyword("COLLATE").is_some() {
            let collation = self.parse_name("collation name").unwrap_or_else(|| Name {
                parts: Vec::new(),
                span: self.current().span,
            });
            return Ok(Expression::Collate {
                span: span_between(left.span(), collation.span),
                expression: Box::new(left),
                collation,
            });
        }
        if self.take_keyword("AT").is_some() {
            let _ = self.expect_keyword("TIME");
            let _ = self.expect_keyword("ZONE");
            let Some(time_zone) = self.parse_expression(80)? else {
                return Ok(left);
            };
            return Ok(Expression::AtTimeZone {
                span: span_between(left.span(), time_zone.span()),
                expression: Box::new(left),
                time_zone: Box::new(time_zone),
            });
        }

        let start = left.span();
        if self.take_keyword("IS").is_some() {
            let not = self.take_keyword("NOT").is_some();
            if self.take_keyword("DISTINCT").is_some() {
                let _ = self.expect_keyword("FROM");
                let Some(right) = self.parse_expression(26)? else {
                    return Ok(left);
                };
                return Ok(Expression::IsDistinctFrom {
                    span: span_between(start, right.span()),
                    left: Box::new(left),
                    not,
                    right: Box::new(right),
                });
            }
            let Some(value) = self.parse_expression(26)? else {
                return Ok(left);
            };
            return Ok(Expression::Is {
                span: span_between(start, value.span()),
                expression: Box::new(left),
                not,
                value: Box::new(value),
            });
        }
        let not = self.take_keyword("NOT").is_some();
        if self.take_keyword("IN").is_some() {
            let _ = self.expect_punctuation("(");
            let open = self.previous_span();
            let values = if self.at_keyword("SELECT") || self.at_keyword("WITH") {
                InValues::Subquery(Box::new(self.parse_subquery_select(Some(open))?))
            } else {
                let mut values = Vec::new();
                self.parse_child_expression_list(&mut values)?;
                InValues::Expressions(values)
            };
            let close = self.expect_punctuation(")");
            return Ok(Expression::In {
                span: Span::new(
                    start.start,
                    close.map_or(self.previous_span().end, |t| t.span.end),
                )
                .expect("IN tokens preserve order"),
                expression: Box::new(left),
                not,
                values,
            });
        }
        if self.take_keyword("BETWEEN").is_some() {
            let Some(lower) = self.parse_expression(30)? else {
                return Ok(left);
            };
            let _ = self.expect_keyword("AND");
            let Some(upper) = self.parse_expression(26)? else {
                return Ok(left);
            };
            return Ok(Expression::Between {
                span: span_between(start, upper.span()),
                expression: Box::new(left),
                not,
                lower: Box::new(lower),
                upper: Box::new(upper),
            });
        }
        if self.take_keyword("LIKE").is_some() {
            let Some(pattern) = self.parse_expression(26)? else {
                return Ok(left);
            };
            let escape = if self.take_keyword("ESCAPE").is_some() {
                self.parse_expression(26)?
            } else {
                None
            };
            let end = escape.as_ref().map_or(pattern.span(), Expression::span);
            return Ok(Expression::Like {
                span: span_between(start, end),
                expression: Box::new(left),
                not,
                pattern: Box::new(pattern),
                escape: escape.map(Box::new),
            });
        }
        unreachable!("postfix precedence checked operator")
    }

    fn binary_operator(&self) -> Option<(BinaryOperator, u8)> {
        let token = self.current();
        if Self::is_keyword(token, "OR") {
            Some((BinaryOperator::Or, 10))
        } else if Self::is_keyword(token, "AND") {
            Some((BinaryOperator::And, 20))
        } else if token.kind == TokenKind::Operator {
            let operator = match token.text.as_str() {
                "=" => BinaryOperator::Equal,
                "<>" | "!=" => BinaryOperator::NotEqual,
                "!<" => BinaryOperator::NotLess,
                "!>" => BinaryOperator::NotGreater,
                "<" => BinaryOperator::Less,
                "<=" => BinaryOperator::LessOrEqual,
                ">" => BinaryOperator::Greater,
                ">=" => BinaryOperator::GreaterOrEqual,
                "+" => BinaryOperator::Add,
                "-" => BinaryOperator::Subtract,
                "*" => BinaryOperator::Multiply,
                "/" => BinaryOperator::Divide,
                "%" => BinaryOperator::Modulo,
                "&" => BinaryOperator::BitwiseAnd,
                "|" => BinaryOperator::BitwiseOr,
                "^" => BinaryOperator::BitwiseXor,
                _ => return None,
            };
            let precedence = match operator {
                BinaryOperator::Or | BinaryOperator::And => unreachable!("handled above"),
                BinaryOperator::Equal
                | BinaryOperator::NotEqual
                | BinaryOperator::Less
                | BinaryOperator::LessOrEqual
                | BinaryOperator::Greater
                | BinaryOperator::GreaterOrEqual
                | BinaryOperator::NotLess
                | BinaryOperator::NotGreater => 30,
                BinaryOperator::Add
                | BinaryOperator::Subtract
                | BinaryOperator::BitwiseAnd
                | BinaryOperator::BitwiseOr
                | BinaryOperator::BitwiseXor => 40,
                BinaryOperator::Multiply | BinaryOperator::Divide | BinaryOperator::Modulo => 50,
            };
            Some((operator, precedence))
        } else {
            None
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
        [
            "FROM",
            "WHERE",
            "GROUP",
            "HAVING",
            "ORDER",
            "OFFSET",
            "FETCH",
            "FOR",
            "OPTION",
            "UNION",
            "INTERSECT",
            "EXCEPT",
            "JOIN",
            "ON",
            "WHEN",
            "THEN",
            "ELSE",
            "END",
        ]
        .iter()
        .any(|keyword| Self::is_keyword(token, keyword))
    }

    pub(super) fn parse_expression_list(
        &mut self,
        destination: &mut Vec<Expression>,
    ) -> Result<(), EngineError> {
        while let Some(expression) = self.parse_scalar_expression(0)? {
            destination.push(expression);
            if self.take_punctuation(",").is_none() {
                break;
            }
        }
        Ok(())
    }

    pub(super) fn parse_child_expression_list(
        &mut self,
        destination: &mut Vec<Expression>,
    ) -> Result<(), EngineError> {
        while let Some(expression) = self.parse_expression(0)? {
            destination.push(expression);
            if self.take_punctuation(",").is_none() {
                break;
            }
        }
        Ok(())
    }

    pub(super) fn expected_expression(&mut self, span: Span) {
        self.error(EXPECTED_EXPRESSION, "expected expression".to_owned(), span);
    }
}

fn span_between(left: Span, right: Span) -> Span {
    Span::new(left.start, right.end).expect("expression tokens preserve order")
}

fn name_span_start(open: &Token, tokens: &[Token]) -> usize {
    tokens
        .iter()
        .take_while(|token| token.span.end <= open.span.start)
        .last()
        .map_or(open.span.start, |token| token.span.start)
}
