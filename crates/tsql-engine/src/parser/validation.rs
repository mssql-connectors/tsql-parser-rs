use tsql_api::EngineError;
use tsql_model::{Source, Span, Token, TokenKind};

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
