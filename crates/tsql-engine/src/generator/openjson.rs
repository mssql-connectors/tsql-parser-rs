use tsql_api::EngineError;
use tsql_model::{FunctionCall, LiteralKind, OpenJsonSource};

use super::{render_alias, render_data_type, render_expression, render_name};

pub(super) fn render_openjson_source(source: &OpenJsonSource) -> Result<String, EngineError> {
    if !source.name.text.eq_ignore_ascii_case("OPENJSON")
        || source.name.text.starts_with(['[', '"'])
    {
        return Err(EngineError::InvalidInput(
            "OPENJSON source requires the unquoted OPENJSON name".to_owned(),
        ));
    }

    let mut output = format!("OPENJSON({}", render_expression(&source.json, 0)?);
    if let Some(path) = &source.path {
        output.push_str(", ");
        output.push_str(&render_expression(path, 0)?);
    }
    output.push(')');
    if !source.columns.is_empty() {
        output.push_str(" WITH (");
        for (index, column) in source.columns.iter().enumerate() {
            if column.name.text.is_empty() {
                return Err(EngineError::InvalidInput(
                    "OPENJSON column requires a name".to_owned(),
                ));
            }
            if column.path.as_ref().is_some_and(|path| {
                path.kind != LiteralKind::String || !is_string_literal(&path.text)
            }) {
                return Err(EngineError::InvalidInput(
                    "OPENJSON column path must be a string literal".to_owned(),
                ));
            }
            if index != 0 {
                output.push_str(", ");
            }
            output.push_str(&column.name.text);
            output.push(' ');
            output.push_str(&render_data_type(&column.data_type)?);
            if let Some(collation) = &column.collation {
                output.push_str(" COLLATE ");
                output.push_str(&render_name(collation)?);
            }
            if let Some(path) = &column.path {
                output.push(' ');
                output.push_str(&path.text);
            }
            if column.as_json {
                output.push_str(" AS JSON");
            }
        }
        output.push(')');
    }
    if let Some(alias) = &source.alias {
        output.push(' ');
        output.push_str(&render_alias(alias)?);
    }
    Ok(output)
}

/// A generic `OPENJSON(...)` function source is what the parser keeps after
/// reporting a malformed typed source, so it must not be generated.
pub(super) fn reject_recovered_openjson(function: &FunctionCall) -> Result<(), EngineError> {
    if let [part] = function.name.parts.as_slice() {
        if part.text.eq_ignore_ascii_case("OPENJSON") {
            return Err(EngineError::InvalidInput(
                "cannot generate a malformed OPENJSON source".to_owned(),
            ));
        }
    }
    Ok(())
}

fn is_string_literal(text: &str) -> bool {
    let body = text.strip_prefix(['N', 'n']).unwrap_or(text);
    body.len() >= 2 && body.starts_with('\'') && body.ends_with('\'')
}
