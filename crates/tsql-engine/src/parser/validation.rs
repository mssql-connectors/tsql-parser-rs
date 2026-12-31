use tsql_api::EngineError;
use tsql_model::{
    BinaryOperator, Expression, FunctionCall, LiteralKind, Name, Source, Span, Token, TokenKind,
    UnaryOperator, VectorSearchTable,
};

/// A `TABLE` object name has one to four parts and ends in a real identifier;
/// leading and interior parts may be empty (`db..items`), as in `ScriptDom`.
pub(crate) fn valid_vector_search_table_name(name: &Name) -> bool {
    (1..=4).contains(&name.parts.len())
        && name.parts.last().is_some_and(|part| !part.text.is_empty())
}

pub(crate) fn valid_vector_search_table(table: &VectorSearchTable) -> bool {
    match table {
        VectorSearchTable::Named { name, .. } => valid_vector_search_table_name(name),
        VectorSearchTable::Variable { text, .. } => text.starts_with('@'),
        VectorSearchTable::Function(function) => {
            (1..=4).contains(&function.name.parts.len())
                && function
                    .name
                    .parts
                    .last()
                    .is_some_and(|part| !part.text.is_empty())
        }
    }
}

pub(crate) fn is_ai_generate_embeddings(name: &Name) -> bool {
    name.parts.len() == 1
        && name.parts[0]
            .text
            .eq_ignore_ascii_case("AI_GENERATE_EMBEDDINGS")
}

/// `AI_GENERATE_EMBEDDINGS(input USE MODEL model [PARAMETERS (parameters)])` is
/// stored as a function whose arguments are `[input, model, parameters?]` and
/// whose specialized tokens are the `USE MODEL [PARAMETERS]` keywords. Returns
/// `Some(has_parameters)` for that form and `None` for an ordinary call.
pub(crate) fn ai_generate_embeddings_form(function: &FunctionCall) -> Option<bool> {
    (is_ai_generate_embeddings(&function.name) && !function.specialized_tokens.is_empty())
        .then_some(function.specialized_tokens.len() == 3)
}

/// Checks the shape of an `AI_GENERATE_EMBEDDINGS ... USE MODEL` call.
pub(crate) fn ai_generate_embeddings_error(function: &FunctionCall) -> Option<String> {
    let has_parameters = ai_generate_embeddings_form(function)?;
    let words: Vec<&str> = function
        .specialized_tokens
        .iter()
        .map(|token| token.text.as_str())
        .collect();
    let model_is_name = matches!(
        function.arguments.get(1),
        Some(Expression::Name(name)) if name.parts.len() == 1 && !name.parts[0].text.is_empty()
    );
    let shape_is_valid = words.len() <= 3
        && words
            .first()
            .is_some_and(|word| word.eq_ignore_ascii_case("USE"))
        && words
            .get(1)
            .is_some_and(|word| word.eq_ignore_ascii_case("MODEL"))
        && (!has_parameters || words[2].eq_ignore_ascii_case("PARAMETERS"))
        && function.arguments.len() == 2 + usize::from(has_parameters)
        && model_is_name
        && !function.all
        && !function.distinct
        && function.over.is_none();
    (!shape_is_valid).then(|| {
        "AI_GENERATE_EMBEDDINGS requires `input USE MODEL model [PARAMETERS (parameters)]`"
            .to_owned()
    })
}

/// `SIMILAR_TO` takes any scalar expression except a bare scalar subquery or a
/// wildcard; a parenthesized subquery is accepted, matching `ScriptDom`.
pub(crate) fn valid_vector_search_similar_to(expression: &Expression) -> bool {
    if matches!(expression, Expression::Subquery { .. }) {
        return false;
    }
    let mut inner = expression;
    while let Expression::Parenthesized { expression, .. } = inner {
        inner = expression;
    }
    !matches!(inner, Expression::Wildcard { .. })
        && expression_context_error(expression, ExpressionContext::Scalar).is_none()
}

/// `TOP_N` is an unsigned integer literal that fits in `int` (zero allowed), a
/// variable, or a one-to-four-part column reference. Everything else, including
/// a sign, parentheses, or arithmetic, is a syntax error in `ScriptDom` and SQL Server.
pub(crate) fn valid_vector_search_top_n(expression: &Expression) -> bool {
    match expression {
        Expression::Literal(literal) => {
            literal.kind == LiteralKind::Number
                && !literal.text.is_empty()
                && literal.text.bytes().all(|byte| byte.is_ascii_digit())
                && literal.text.trim_start_matches('0').len() <= 10
                && literal
                    .text
                    .trim_start_matches('0')
                    .parse::<u64>()
                    .unwrap_or(0)
                    <= u64::from(i32::MAX.unsigned_abs())
        }
        Expression::Variable { .. } => true,
        Expression::Name(name) => {
            (1..=4).contains(&name.parts.len())
                && name.parts.iter().all(|part| !part.text.is_empty())
        }
        _ => false,
    }
}

#[cfg(test)]
use std::cell::Cell;

#[cfg(test)]
thread_local! {
    static CONTEXT_VALIDATION_VISITS: Cell<usize> = const { Cell::new(0) };
}

#[derive(Clone, Copy)]
pub(crate) struct FunctionContract {
    pub(crate) display_name: &'static str,
    pub(crate) min_arguments: usize,
    pub(crate) max_arguments: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FunctionContext {
    Scalar,
    Table,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ExpressionContext {
    Scalar,
    Predicate,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ExpressionValidationError {
    pub(crate) code: &'static str,
    pub(crate) message: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FullTextOperandRole {
    Property,
    Search,
    Language,
}

impl FunctionContract {
    pub(crate) fn context(&self) -> FunctionContext {
        if matches!(
            self.display_name,
            "REGEXP_MATCHES" | "REGEXP_SPLIT_TO_TABLE"
        ) {
            FunctionContext::Table
        } else {
            FunctionContext::Scalar
        }
    }
}

pub(crate) fn sql_server_2025_function(name: &Name) -> Option<FunctionContract> {
    if name.parts.len() != 1 {
        return None;
    }
    let contract = match name.parts[0].text.to_ascii_uppercase().as_str() {
        "REGEXP_LIKE" | "REGEXP_MATCHES" | "REGEXP_SPLIT_TO_TABLE" => (2, 3),
        "REGEXP_REPLACE" | "REGEXP_SUBSTR" => (2, 6),
        "REGEXP_INSTR" => (2, 7),
        "REGEXP_COUNT" => (2, 4),
        "VECTOR_DISTANCE" => (3, 3),
        "VECTOR_NORM" | "VECTOR_NORMALIZE" | "VECTORPROPERTY" => (2, 2),
        _ => return None,
    };
    Some(FunctionContract {
        display_name: match name.parts[0].text.to_ascii_uppercase().as_str() {
            "REGEXP_LIKE" => "REGEXP_LIKE",
            "REGEXP_REPLACE" => "REGEXP_REPLACE",
            "REGEXP_SUBSTR" => "REGEXP_SUBSTR",
            "REGEXP_INSTR" => "REGEXP_INSTR",
            "REGEXP_COUNT" => "REGEXP_COUNT",
            "REGEXP_MATCHES" => "REGEXP_MATCHES",
            "REGEXP_SPLIT_TO_TABLE" => "REGEXP_SPLIT_TO_TABLE",
            "VECTOR_DISTANCE" => "VECTOR_DISTANCE",
            "VECTOR_NORM" => "VECTOR_NORM",
            "VECTOR_NORMALIZE" => "VECTOR_NORMALIZE",
            "VECTORPROPERTY" => "VECTORPROPERTY",
            _ => unreachable!("contract was matched"),
        },
        min_arguments: contract.0,
        max_arguments: contract.1,
    })
}

pub(crate) fn function_contract_error(
    function: &FunctionCall,
    context: Option<FunctionContext>,
) -> Option<String> {
    if function.name.parts.len() == 1
        && (function.name.parts[0].text.eq_ignore_ascii_case("CONTAINS")
            || function.name.parts[0].text.eq_ignore_ascii_case("FREETEXT"))
    {
        return Some("full-text predicates require typed full-text syntax".to_owned());
    }
    if let Some(message) = ai_generate_embeddings_error(function) {
        return Some(message);
    }
    let contract = sql_server_2025_function(&function.name)?;
    if context.is_some_and(|context| context != contract.context()) {
        return Some(format!(
            "{} is a {} function and cannot be used as a {} function",
            contract.display_name,
            match contract.context() {
                FunctionContext::Scalar => "scalar",
                FunctionContext::Table => "table-valued",
            },
            match context {
                Some(FunctionContext::Scalar) => "scalar",
                Some(FunctionContext::Table) | None => "table-valued",
            }
        ));
    }
    if function.all || function.distinct {
        return Some(format!(
            "{} does not accept ALL or DISTINCT",
            contract.display_name
        ));
    }
    if function.over.is_some() {
        return Some(format!(
            "{} does not accept an OVER clause",
            contract.display_name
        ));
    }
    let count = function.arguments.len();
    if !(contract.min_arguments..=contract.max_arguments).contains(&count) {
        let expected = if contract.max_arguments == usize::MAX {
            format!("at least {}", contract.min_arguments)
        } else if contract.min_arguments == contract.max_arguments {
            contract.min_arguments.to_string()
        } else {
            format!(
                "{} through {}",
                contract.min_arguments, contract.max_arguments
            )
        };
        return Some(format!(
            "{} requires {expected} arguments; found {count}",
            contract.display_name
        ));
    }
    None
}

fn is_predicate_atom(expression: &Expression) -> bool {
    match expression {
        Expression::Unary {
            operator: UnaryOperator::Not,
            ..
        }
        | Expression::Is { .. }
        | Expression::IsDistinctFrom { .. }
        | Expression::In { .. }
        | Expression::Between { .. }
        | Expression::Like { .. }
        | Expression::Exists { .. }
        | Expression::Match { .. }
        | Expression::FullTextPredicate(_) => true,
        Expression::Binary { operator, .. } => matches!(
            operator,
            BinaryOperator::Or
                | BinaryOperator::And
                | BinaryOperator::Equal
                | BinaryOperator::NotEqual
                | BinaryOperator::Less
                | BinaryOperator::LessOrEqual
                | BinaryOperator::Greater
                | BinaryOperator::GreaterOrEqual
                | BinaryOperator::NotLess
                | BinaryOperator::NotGreater
        ),
        Expression::Function(function) => {
            function.name.parts.len().eq(&1)
                && function.name.parts[0]
                    .text
                    .eq_ignore_ascii_case("REGEXP_LIKE")
        }
        _ => false,
    }
}

pub(crate) fn expression_context_error(
    expression: &Expression,
    context: ExpressionContext,
) -> Option<ExpressionValidationError> {
    tsql_model::stack::guarded(|| expression_context_error_inner(expression, context))
}

fn expression_context_error_inner(
    expression: &Expression,
    context: ExpressionContext,
) -> Option<ExpressionValidationError> {
    #[cfg(test)]
    CONTEXT_VALIDATION_VISITS.with(|visits| visits.set(visits.get().saturating_add(1)));
    if let Expression::Parenthesized { expression, .. } = expression {
        return expression_context_error(expression, context);
    }
    if context == ExpressionContext::Scalar {
        if is_predicate_atom(expression) {
            return Some(ExpressionValidationError {
                code: super::INVALID_EXPRESSION_CONTEXT,
                message: "predicate expression is not valid in scalar context".to_owned(),
            });
        }
        return validate_scalar_children(expression);
    }
    if !is_predicate_atom(expression) {
        return Some(ExpressionValidationError {
            code: super::INVALID_EXPRESSION_CONTEXT,
            message: "scalar expression is not valid in predicate context".to_owned(),
        });
    }
    validate_predicate_children(expression)
}

#[cfg(test)]
pub(crate) fn reset_context_validation_visits() {
    CONTEXT_VALIDATION_VISITS.with(|visits| visits.set(0));
}

#[cfg(test)]
pub(crate) fn context_validation_visits() -> usize {
    CONTEXT_VALIDATION_VISITS.with(Cell::get)
}

pub(crate) fn function_argument_context(name: &Name, index: usize) -> ExpressionContext {
    if index == 0 && name.parts.len() == 1 && name.parts[0].text.eq_ignore_ascii_case("IIF") {
        ExpressionContext::Predicate
    } else {
        ExpressionContext::Scalar
    }
}

pub(crate) fn function_children_context_error(
    function: &FunctionCall,
) -> Option<ExpressionValidationError> {
    function
        .arguments
        .iter()
        .enumerate()
        .find_map(|(index, argument)| {
            expression_context_error(argument, function_argument_context(&function.name, index))
        })
        .or_else(|| {
            function.over.as_ref().and_then(|window| {
                window
                    .partition_by
                    .iter()
                    .chain(window.order_by.iter().map(|item| &item.expression))
                    .find_map(|expression| {
                        expression_context_error(expression, ExpressionContext::Scalar)
                    })
                    .or_else(|| {
                        window.rows.as_ref().and_then(|frame| {
                            [&frame.start]
                                .into_iter()
                                .chain(frame.end.iter())
                                .find_map(|bound| match bound {
                                    tsql_model::WindowFrameBound::Offset { expression, .. } => {
                                        expression_context_error(
                                            expression,
                                            ExpressionContext::Scalar,
                                        )
                                    }
                                    _ => None,
                                })
                        })
                    })
            })
        })
}

fn full_text_children_context_error(
    predicate: &tsql_model::FullTextPredicate,
) -> Option<ExpressionValidationError> {
    let target_error = match &predicate.target {
        tsql_model::FullTextTarget::Property { property, .. } => {
            full_text_operand_error(property, FullTextOperandRole::Property)
        }
        _ => None,
    };
    target_error
        .or_else(|| full_text_operand_error(&predicate.search, FullTextOperandRole::Search))
        .or_else(|| {
            predicate.language.as_deref().and_then(|language| {
                full_text_operand_error(language, FullTextOperandRole::Language)
            })
        })
}

fn full_text_operand_error(
    expression: &Expression,
    role: FullTextOperandRole,
) -> Option<ExpressionValidationError> {
    let valid = match role {
        FullTextOperandRole::Property => matches!(
            expression,
            Expression::Literal(tsql_model::Literal {
                kind: LiteralKind::String,
                ..
            })
        ),
        FullTextOperandRole::Search => matches!(
            expression,
            Expression::Literal(tsql_model::Literal {
                kind: LiteralKind::String,
                ..
            }) | Expression::Variable { .. }
        ),
        FullTextOperandRole::Language => match expression {
            Expression::Literal(tsql_model::Literal {
                kind: LiteralKind::Number,
                text,
                ..
            }) => !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()),
            Expression::Literal(tsql_model::Literal {
                kind: LiteralKind::Binary | LiteralKind::String,
                ..
            })
            | Expression::Variable { .. } => true,
            _ => false,
        },
    };
    (!valid).then(|| ExpressionValidationError {
        code: super::INVALID_FULL_TEXT_OPERAND,
        message: match role {
            FullTextOperandRole::Property => {
                "full-text PROPERTY requires a string literal".to_owned()
            }
            FullTextOperandRole::Search => {
                "full-text search text requires a string literal or variable".to_owned()
            }
            FullTextOperandRole::Language => {
                "full-text LANGUAGE requires a string, integer, hexadecimal literal, or variable"
                    .to_owned()
            }
        },
    })
}

fn validate_scalar_children(expression: &Expression) -> Option<ExpressionValidationError> {
    match expression {
        Expression::Literal(_)
        | Expression::Name(_)
        | Expression::Variable { .. }
        | Expression::Wildcard { .. }
        | Expression::Subquery { .. } => None,
        Expression::Unary { operand, .. }
        | Expression::Parenthesized {
            expression: operand,
            ..
        } => expression_context_error(operand, ExpressionContext::Scalar),
        Expression::Binary { left, right, .. }
        | Expression::AtTimeZone {
            expression: left,
            time_zone: right,
            ..
        } => expression_context_error(left, ExpressionContext::Scalar)
            .or_else(|| expression_context_error(right, ExpressionContext::Scalar)),
        Expression::Function(function) => function_children_context_error(function),
        Expression::JsonConstructor(constructor) => match &constructor.values {
            tsql_model::JsonConstructorValues::Array(values) => values
                .iter()
                .find_map(|value| expression_context_error(value, ExpressionContext::Scalar)),
            tsql_model::JsonConstructorValues::Object(pairs) => {
                pairs.iter().find_map(|(key, value)| {
                    expression_context_error(key, ExpressionContext::Scalar)
                        .or_else(|| expression_context_error(value, ExpressionContext::Scalar))
                })
            }
        },
        Expression::FullTextPredicate(predicate) => full_text_children_context_error(predicate),
        Expression::Case {
            operand,
            branches,
            else_result,
            ..
        } => operand
            .as_deref()
            .and_then(|operand| expression_context_error(operand, ExpressionContext::Scalar))
            .or_else(|| {
                branches.iter().find_map(|branch| {
                    expression_context_error(
                        &branch.condition,
                        if operand.is_some() {
                            ExpressionContext::Scalar
                        } else {
                            ExpressionContext::Predicate
                        },
                    )
                    .or_else(|| expression_context_error(&branch.result, ExpressionContext::Scalar))
                })
            })
            .or_else(|| {
                else_result
                    .as_deref()
                    .and_then(|result| expression_context_error(result, ExpressionContext::Scalar))
            }),
        Expression::Cast(cast) => {
            expression_context_error(&cast.expression, ExpressionContext::Scalar)
                .or_else(|| {
                    cast.data_type.arguments.iter().find_map(|argument| {
                        expression_context_error(argument, ExpressionContext::Scalar)
                    })
                })
                .or_else(|| {
                    cast.style.as_deref().and_then(|style| {
                        expression_context_error(style, ExpressionContext::Scalar)
                    })
                })
        }
        Expression::Collate { expression, .. } => {
            expression_context_error(expression, ExpressionContext::Scalar)
        }
        Expression::Is { .. }
        | Expression::IsDistinctFrom { .. }
        | Expression::In { .. }
        | Expression::Between { .. }
        | Expression::Like { .. }
        | Expression::Exists { .. }
        | Expression::Match { .. } => unreachable!("predicate root was rejected"),
    }
}

fn validate_predicate_children(expression: &Expression) -> Option<ExpressionValidationError> {
    match expression {
        Expression::Parenthesized { expression, .. } => {
            expression_context_error(expression, ExpressionContext::Predicate)
        }
        Expression::Unary {
            operator: UnaryOperator::Not,
            operand,
            ..
        } => expression_context_error(operand, ExpressionContext::Predicate),
        Expression::Binary {
            operator: BinaryOperator::Or | BinaryOperator::And,
            left,
            right,
            ..
        } => expression_context_error(left, ExpressionContext::Predicate)
            .or_else(|| expression_context_error(right, ExpressionContext::Predicate)),
        Expression::Binary { left, right, .. } => {
            expression_context_error(left, ExpressionContext::Scalar)
                .or_else(|| expression_context_error(right, ExpressionContext::Scalar))
        }
        Expression::Is {
            expression, value, ..
        } => expression_context_error(expression, ExpressionContext::Scalar)
            .or_else(|| expression_context_error(value, ExpressionContext::Scalar)),
        Expression::IsDistinctFrom { left, right, .. } => {
            expression_context_error(left, ExpressionContext::Scalar)
                .or_else(|| expression_context_error(right, ExpressionContext::Scalar))
        }
        Expression::In {
            expression, values, ..
        } => {
            expression_context_error(expression, ExpressionContext::Scalar).or_else(|| match values
            {
                tsql_model::InValues::Expressions(values) => values
                    .iter()
                    .find_map(|value| expression_context_error(value, ExpressionContext::Scalar)),
                tsql_model::InValues::Subquery(_) => None,
            })
        }
        Expression::Between {
            expression,
            lower,
            upper,
            ..
        } => expression_context_error(expression, ExpressionContext::Scalar)
            .or_else(|| expression_context_error(lower, ExpressionContext::Scalar))
            .or_else(|| expression_context_error(upper, ExpressionContext::Scalar)),
        Expression::Like {
            expression,
            pattern,
            escape,
            ..
        } => expression_context_error(expression, ExpressionContext::Scalar)
            .or_else(|| expression_context_error(pattern, ExpressionContext::Scalar))
            .or_else(|| {
                escape
                    .as_deref()
                    .and_then(|escape| expression_context_error(escape, ExpressionContext::Scalar))
            }),
        Expression::Function(function) => {
            function
                .arguments
                .iter()
                .enumerate()
                .find_map(|(index, argument)| {
                    expression_context_error(
                        argument,
                        function_argument_context(&function.name, index),
                    )
                })
        }
        Expression::FullTextPredicate(predicate) => full_text_children_context_error(predicate),
        Expression::Exists { .. } | Expression::Match { .. } => None,
        _ => unreachable!("predicate classification is exhaustive"),
    }
}

pub(super) fn validate_tokens(source: &Source, tokens: &[Token]) -> Result<(), EngineError> {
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

#[cfg(test)]
mod tests {
    use tsql_model::{BinaryOperator, Expression, Literal, LiteralKind, Span};

    use super::{
        context_validation_visits, expression_context_error, reset_context_validation_visits,
        ExpressionContext,
    };

    fn literal(text: &str) -> Expression {
        Expression::Literal(Literal {
            kind: LiteralKind::Number,
            text: text.to_owned(),
            span: Span::new(0, text.len()).expect("literal span"),
        })
    }

    #[test]
    fn context_validation_visits_nested_parentheses_once() {
        for depth in [4, 16, 32] {
            let mut expression = literal("1");
            for _ in 0..depth {
                expression = Expression::Parenthesized {
                    span: expression.span(),
                    expression: Box::new(expression),
                };
            }

            reset_context_validation_visits();
            assert_eq!(
                expression_context_error(&expression, ExpressionContext::Scalar),
                None
            );
            assert_eq!(context_validation_visits(), depth + 1);
        }
    }

    #[test]
    fn context_validation_visits_skewed_trees_linearly() {
        for operations in [4, 16, 32] {
            let mut expression = literal("1");
            for _ in 0..operations {
                expression = Expression::Binary {
                    span: expression.span(),
                    left: Box::new(expression),
                    operator: BinaryOperator::Add,
                    right: Box::new(literal("1")),
                };
            }

            reset_context_validation_visits();
            assert_eq!(
                expression_context_error(&expression, ExpressionContext::Scalar),
                None
            );
            assert_eq!(context_validation_visits(), operations * 2 + 1);
        }
    }
}
