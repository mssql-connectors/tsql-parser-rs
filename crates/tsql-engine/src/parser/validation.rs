use tsql_api::EngineError;
use tsql_model::{FunctionCall, Name, Source, Span, Token, TokenKind};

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
