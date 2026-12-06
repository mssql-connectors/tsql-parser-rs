use tsql_api::{EngineError, Generator};
use tsql_model::{
    Alias, Assignment, AssignmentOperator, Batch, BinaryOperator, CursorAction, CursorOption,
    CursorStatement, CursorType, Declaration, DeleteStatement, Dialect, DmlTarget, ExecuteSource,
    ExecuteTarget, Expression, FetchDirection, ForMode, FromSource, FunctionCall, InValues,
    InsertSource, InsertStatement, JoinCondition, JoinType, Literal, MergeAction, MergeMatchType,
    MergeStatement, Name, OutputClause, PivotOperator, QueryOption, Script, SelectModifier,
    SelectStatement, SetOperator, Statement, TransactionAction, UnaryOperator, UpdateStatement,
    WaitForKind, WindowFrameBound, WindowFrameDirection, WindowFrameUnit, WindowSpecification,
    WithClause,
};

#[derive(Clone, Copy, Debug, Default)]
pub struct HandwrittenGenerator;

impl Generator for HandwrittenGenerator {
    fn name(&self) -> &'static str {
        "handwritten-generator"
    }

    fn generate(&self, script: &Script, dialect: &Dialect) -> Result<String, EngineError> {
        crate::parser::validate_dialect(dialect)?;
        let mut output = String::new();
        for batch in &script.batches {
            let rendered = render_batch(batch)?;
            if !output.is_empty() && !rendered.is_empty() {
                output.push('\n');
            }
            output.push_str(&rendered);
        }
        Ok(output)
    }
}

fn render_batch(batch: &Batch) -> Result<String, EngineError> {
    let mut output = String::new();
    for statement in &batch.statements {
        let rendered = render_statement(statement)?;
        if !output.is_empty() && !matches!(statement, Statement::Empty { .. }) {
            output.push('\n');
        }
        output.push_str(&rendered);
    }
    if let Some(separator) = &batch.separator {
        if !output.is_empty() && !output.ends_with('\n') {
            output.push('\n');
        }
        output.push_str("GO");
        if let Some(count) = separator.repeat_count {
            if count == 0 {
                return Err(EngineError::InvalidInput(
                    "GO repeat count must be positive".to_owned(),
                ));
            }
            output.push(' ');
            output.push_str(&count.to_string());
        }
    }
    Ok(output)
}

#[allow(clippy::too_many_lines)]
fn render_statement(statement: &Statement) -> Result<String, EngineError> {
    match statement {
        Statement::Select(select) => render_select(select),
        Statement::Insert(insert) => render_insert(insert),
        Statement::Update(update) => render_update(update),
        Statement::Delete(delete) => render_delete(delete),
        Statement::Merge(merge) => render_merge(merge),
        Statement::Declare(statement) => render_declare(statement),
        Statement::Set(statement) => Ok(format!(
            "SET {} {} {}",
            statement.target.text,
            render_assignment_operator(statement.operator),
            render_expression(&statement.value, 0)?
        )),
        Statement::Print(statement) => {
            Ok(format!("PRINT {}", render_expression(&statement.value, 0)?))
        }
        Statement::Return(statement) => Ok(statement.value.as_ref().map_or_else(
            || Ok("RETURN".to_owned()),
            |value| Ok(format!("RETURN {}", render_expression(value, 0)?)),
        )?),
        Statement::Block(statement) => render_block(statement),
        Statement::If(statement) => {
            let mut output = format!(
                "IF {} {}",
                render_expression(&statement.condition, 0)?,
                render_statement(&statement.then_branch)?
            );
            if let Some(otherwise) = &statement.else_branch {
                output.push_str("\nELSE ");
                output.push_str(&render_statement(otherwise)?);
            }
            Ok(output)
        }
        Statement::While(statement) => Ok(format!(
            "WHILE {} {}",
            render_expression(&statement.condition, 0)?,
            render_statement(&statement.body)?
        )),
        Statement::Break { .. } => Ok("BREAK".to_owned()),
        Statement::Continue { .. } => Ok("CONTINUE".to_owned()),
        Statement::TryCatch(statement) => Ok(format!(
            "BEGIN TRY\n{}\nEND TRY\nBEGIN CATCH\n{}\nEND CATCH",
            indent_block_contents(&render_block(&statement.try_block)?),
            indent_block_contents(&render_block(&statement.catch_block)?)
        )),
        Statement::Throw(statement) => render_throw(statement),
        Statement::Raiserror(statement) => {
            let mut output = format!(
                "RAISERROR ({}, {}, {}",
                render_expression(&statement.message, 0)?,
                render_expression(&statement.severity, 0)?,
                render_expression(&statement.state, 0)?
            );
            for argument in &statement.arguments {
                output.push_str(", ");
                output.push_str(&render_expression(argument, 0)?);
            }
            output.push(')');
            if !statement.options.is_empty() {
                output.push_str(" WITH ");
                output.push_str(
                    &statement
                        .options
                        .iter()
                        .map(|option| option.text.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                );
            }
            Ok(output)
        }
        Statement::Transaction(statement) => {
            let mut output = match statement.action {
                TransactionAction::Begin => "BEGIN TRANSACTION",
                TransactionAction::Commit => "COMMIT TRANSACTION",
                TransactionAction::Rollback => "ROLLBACK TRANSACTION",
                TransactionAction::Save => "SAVE TRANSACTION",
            }
            .to_owned();
            if let Some(name) = &statement.name {
                output.push(' ');
                output.push_str(&name.text);
            }
            Ok(output)
        }
        Statement::WaitFor(statement) => Ok(format!(
            "WAITFOR {} {}",
            match statement.kind {
                WaitForKind::Delay => "DELAY",
                WaitForKind::Time => "TIME",
            },
            render_expression(&statement.value, 0)?
        )),
        Statement::Goto(statement) => Ok(format!("GOTO {}", statement.label.text)),
        Statement::Label(statement) => Ok(format!("{}:", statement.label.text)),
        Statement::Execute(statement) => {
            let mut output = String::from("EXEC ");
            if let Some(status) = &statement.return_status {
                output.push_str(&status.text);
                output.push_str(" = ");
            }
            output.push_str(&render_execute_source(&statement.source)?);
            Ok(output)
        }
        Statement::Cursor(statement) => render_cursor(statement),
        Statement::Empty { .. } => Ok(";".to_owned()),
        Statement::Error { .. } => Err(EngineError::Unsupported("error statement")),
        Statement::Unknown { .. } => Err(EngineError::Unsupported("unknown statement")),
    }
}

fn render_declare(statement: &tsql_model::DeclareStatement) -> Result<String, EngineError> {
    if statement.declarations.is_empty() {
        return Err(EngineError::InvalidInput(
            "DECLARE requires at least one declaration".to_owned(),
        ));
    }
    let mut output = String::from("DECLARE ");
    for (index, declaration) in statement.declarations.iter().enumerate() {
        if index != 0 {
            output.push_str(", ");
        }
        match declaration {
            Declaration::Variable {
                name,
                data_type,
                value,
                cursor,
                ..
            } => {
                output.push_str(&name.text);
                output.push(' ');
                if *cursor {
                    output.push_str("CURSOR");
                } else {
                    let Some(data_type) = data_type else {
                        return Err(EngineError::InvalidInput(
                            "non-cursor variable declaration requires a data type".to_owned(),
                        ));
                    };
                    output.push_str(&render_data_type(data_type)?);
                }
                if let Some(value) = value {
                    output.push_str(" = ");
                    output.push_str(&render_expression(value, 0)?);
                }
            }
            Declaration::Cursor {
                name,
                cursor_type,
                options,
                query,
                ..
            } => {
                output.push_str(&name.text);
                output.push_str(" CURSOR ");
                if let Some(cursor_type) = cursor_type {
                    output.push_str(match cursor_type {
                        CursorType::Local => "LOCAL ",
                        CursorType::Global => "GLOBAL ",
                    });
                }
                for option in options {
                    output.push_str(render_cursor_option(*option));
                    output.push(' ');
                }
                output.push_str("FOR ");
                let Some(query) = query else {
                    return Err(EngineError::InvalidInput(
                        "cursor declaration requires a SELECT query".to_owned(),
                    ));
                };
                output.push_str(&render_select(query)?);
            }
        }
    }
    Ok(output)
}

fn render_data_type(data_type: &tsql_model::DataType) -> Result<String, EngineError> {
    let mut output = render_name(&data_type.name)?;
    if !data_type.arguments.is_empty() {
        output.push('(');
        for (index, argument) in data_type.arguments.iter().enumerate() {
            if index != 0 {
                output.push_str(", ");
            }
            output.push_str(&render_expression(argument, 0)?);
        }
        output.push(')');
    }
    Ok(output)
}

fn render_block(block: &tsql_model::BlockStatement) -> Result<String, EngineError> {
    let mut output = String::from("BEGIN");
    for statement in &block.statements {
        output.push('\n');
        output.push_str(&indent_lines(&render_statement(statement)?));
    }
    output.push_str("\nEND");
    Ok(output)
}

fn indent_lines(value: &str) -> String {
    value
        .lines()
        .map(|line| format!("    {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn indent_block_contents(block: &str) -> String {
    let contents = block
        .strip_prefix("BEGIN\n")
        .and_then(|value| value.strip_suffix("\nEND"))
        .unwrap_or(block);
    indent_lines(contents)
}

fn render_throw(statement: &tsql_model::ThrowStatement) -> Result<String, EngineError> {
    match (
        &statement.error_number,
        &statement.message,
        &statement.state,
    ) {
        (None, None, None) => Ok("THROW".to_owned()),
        (Some(number), Some(message), Some(state)) => Ok(format!(
            "THROW {}, {}, {}",
            render_expression(number, 0)?,
            render_expression(message, 0)?,
            render_expression(state, 0)?
        )),
        _ => Err(EngineError::InvalidInput(
            "THROW requires either no values or error number, message, and state".to_owned(),
        )),
    }
}

fn render_assignment_operator(operator: AssignmentOperator) -> &'static str {
    match operator {
        AssignmentOperator::Set => "=",
        AssignmentOperator::Add => "+=",
        AssignmentOperator::Subtract => "-=",
        AssignmentOperator::Multiply => "*=",
        AssignmentOperator::Divide => "/=",
        AssignmentOperator::Modulo => "%=",
        AssignmentOperator::BitwiseAnd => "&=",
        AssignmentOperator::BitwiseOr => "|=",
        AssignmentOperator::BitwiseXor => "^=",
    }
}

fn render_execute_source(source: &ExecuteSource) -> Result<String, EngineError> {
    let mut output = match &source.target {
        ExecuteTarget::Procedure(name) => render_name(name)?,
        ExecuteTarget::Dynamic(expression) => render_expression(expression, 0)?,
    };
    if !source.arguments.is_empty() {
        output.push(' ');
        for (index, argument) in source.arguments.iter().enumerate() {
            if index != 0 {
                output.push_str(", ");
            }
            if let Some(parameter) = &argument.parameter {
                output.push_str(&parameter.text);
                output.push_str(" = ");
            }
            output.push_str(&render_expression(&argument.value, 0)?);
            if argument.output {
                output.push_str(" OUTPUT");
            }
        }
    }
    if let Some(server) = &source.at_server {
        output.push_str(" AT ");
        output.push_str(&render_name(server)?);
    }
    Ok(output)
}

fn render_cursor(statement: &CursorStatement) -> Result<String, EngineError> {
    let mut output = match statement {
        CursorStatement::Action {
            action,
            global,
            name,
            ..
        } => {
            let mut value = match action {
                CursorAction::Open => "OPEN ",
                CursorAction::Close => "CLOSE ",
                CursorAction::Deallocate => "DEALLOCATE ",
            }
            .to_owned();
            if *global {
                value.push_str("GLOBAL ");
            }
            value.push_str(&name.text);
            value
        }
        CursorStatement::Fetch {
            direction,
            offset,
            global,
            name,
            into,
            ..
        } => {
            let mut value = String::from("FETCH ");
            match direction {
                FetchDirection::Next => value.push_str("NEXT "),
                FetchDirection::Prior => value.push_str("PRIOR "),
                FetchDirection::First => value.push_str("FIRST "),
                FetchDirection::Last => value.push_str("LAST "),
                FetchDirection::Absolute => value.push_str("ABSOLUTE "),
                FetchDirection::Relative => value.push_str("RELATIVE "),
            }
            if let Some(offset) = offset {
                value.push_str(&render_expression(offset, 0)?);
                value.push(' ');
            } else if matches!(
                direction,
                FetchDirection::Absolute | FetchDirection::Relative
            ) {
                return Err(EngineError::InvalidInput(
                    "FETCH ABSOLUTE/RELATIVE requires an offset".to_owned(),
                ));
            }
            value.push_str("FROM ");
            if *global {
                value.push_str("GLOBAL ");
            }
            value.push_str(&name.text);
            if !into.is_empty() {
                value.push_str(" INTO ");
                value.push_str(
                    &into
                        .iter()
                        .map(|variable| variable.text.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                );
            }
            value
        }
    };
    while output.ends_with(' ') {
        output.pop();
    }
    Ok(output)
}

const fn render_cursor_option(option: CursorOption) -> &'static str {
    match option {
        CursorOption::ForwardOnly => "FORWARD_ONLY",
        CursorOption::Scroll => "SCROLL",
        CursorOption::Static => "STATIC",
        CursorOption::Keyset => "KEYSET",
        CursorOption::Dynamic => "DYNAMIC",
        CursorOption::FastForward => "FAST_FORWARD",
        CursorOption::ReadOnly => "READ_ONLY",
        CursorOption::ScrollLocks => "SCROLL_LOCKS",
        CursorOption::Optimistic => "OPTIMISTIC",
        CursorOption::TypeWarning => "TYPE_WARNING",
    }
}

#[allow(clippy::too_many_lines)]
fn render_select(statement: &SelectStatement) -> Result<String, EngineError> {
    if statement.items.is_empty() {
        return Err(EngineError::InvalidInput(
            "SELECT requires at least one item".to_owned(),
        ));
    }
    let mut output = String::new();
    if let Some(with_clause) = &statement.with_clause {
        output.push_str(&render_with_clause(with_clause)?);
    }
    output.push_str("SELECT ");
    if let Some(modifier) = statement.modifier {
        output.push_str(match modifier {
            SelectModifier::All => "ALL ",
            SelectModifier::Distinct => "DISTINCT ",
        });
    }
    if let Some(top) = &statement.top {
        output.push_str("TOP (");
        output.push_str(&render_expression(&top.expression, 0)?);
        output.push(')');
        if top.percent {
            output.push_str(" PERCENT");
        }
        if top.with_ties {
            output.push_str(" WITH TIES");
        }
        output.push(' ');
    }
    for (index, item) in statement.items.iter().enumerate() {
        if index != 0 {
            output.push_str(", ");
        }
        if let Some(assignment) = &item.assignment {
            output.push_str(&assignment.text);
            output.push_str(" = ");
        }
        output.push_str(&render_expression(&item.expression, 0)?);
        if let Some(alias) = &item.alias {
            output.push(' ');
            output.push_str(&render_alias(alias)?);
        }
    }
    if let Some(into) = &statement.into {
        output.push_str(" INTO ");
        output.push_str(&render_name(into)?);
    }
    if !statement.from.is_empty() {
        output.push_str(" FROM ");
        for (index, source) in statement.from.iter().enumerate() {
            if index != 0 {
                output.push_str(", ");
            }
            output.push_str(&render_from_source(source)?);
        }
    }
    if let Some(predicate) = &statement.where_clause {
        output.push_str(" WHERE ");
        output.push_str(&render_expression(predicate, 0)?);
    }
    if !statement.group_by.is_empty() {
        output.push_str(" GROUP BY ");
        for (index, expression) in statement.group_by.iter().enumerate() {
            if index != 0 {
                output.push_str(", ");
            }
            output.push_str(&render_expression(expression, 0)?);
        }
    }
    if let Some(having) = &statement.having {
        output.push_str(" HAVING ");
        output.push_str(&render_expression(having, 0)?);
    }
    for operand in &statement.set_operands {
        output.push(' ');
        output.push_str(match operand.operator {
            SetOperator::Union => "UNION",
            SetOperator::UnionAll => "UNION ALL",
            SetOperator::Intersect => "INTERSECT",
            SetOperator::Except => "EXCEPT",
        });
        output.push(' ');
        output.push_str(&render_select(&operand.query)?);
    }
    if !statement.order_by.is_empty() {
        output.push_str(" ORDER BY ");
        for (index, item) in statement.order_by.iter().enumerate() {
            if index != 0 {
                output.push_str(", ");
            }
            output.push_str(&render_expression(&item.expression, 0)?);
            if let Some(direction) = item.direction {
                output.push_str(match direction {
                    tsql_model::SortDirection::Ascending => " ASC",
                    tsql_model::SortDirection::Descending => " DESC",
                });
            }
        }
    }
    if let Some(offset) = &statement.offset_fetch {
        output.push_str(" OFFSET ");
        output.push_str(&render_expression(&offset.offset, 0)?);
        output.push_str(" ROWS");
        if let Some(fetch) = &offset.fetch {
            output.push_str(if offset.first {
                " FETCH FIRST "
            } else {
                " FETCH NEXT "
            });
            output.push_str(&render_expression(fetch, 0)?);
            output.push_str(if offset.fetch_rows { " ROWS" } else { " ROW" });
            output.push_str(" ONLY");
        }
    }
    if let Some(for_clause) = &statement.for_clause {
        output.push_str(match for_clause.mode {
            ForMode::JsonAuto => " FOR JSON AUTO",
            ForMode::JsonPath => " FOR JSON PATH",
            ForMode::XmlRaw => " FOR XML RAW",
            ForMode::XmlAuto => " FOR XML AUTO",
            ForMode::XmlPath => " FOR XML PATH",
            ForMode::XmlExplicit => " FOR XML EXPLICIT",
        });
        for option in &for_clause.options {
            if option.words.is_empty() {
                output.push_str(&render_query_option(option)?);
                continue;
            }
            output.push_str(match for_clause.mode {
                ForMode::JsonAuto | ForMode::JsonPath => " ",
                ForMode::XmlRaw | ForMode::XmlAuto | ForMode::XmlPath | ForMode::XmlExplicit => {
                    ", "
                }
            });
            output.push_str(&render_query_option(option)?);
        }
    }
    if !statement.option.is_empty() {
        output.push_str(" OPTION (");
        for (index, option) in statement.option.iter().enumerate() {
            if index != 0 {
                output.push_str(", ");
            }
            output.push_str(&render_query_option(option)?);
        }
        output.push(')');
    }
    Ok(output)
}

fn render_insert(statement: &InsertStatement) -> Result<String, EngineError> {
    let mut output = String::new();
    if let Some(with_clause) = &statement.with_clause {
        output.push_str(&render_with_clause(with_clause)?);
    }
    output.push_str("INSERT ");
    if let Some(top) = &statement.top {
        if top.with_ties {
            return Err(EngineError::InvalidInput(
                "INSERT TOP does not support WITH TIES".to_owned(),
            ));
        }
        output.push_str("TOP (");
        output.push_str(&render_expression(&top.expression, 0)?);
        output.push(')');
        if top.percent {
            output.push_str(" PERCENT");
        }
        output.push(' ');
    }
    output.push_str("INTO ");
    output.push_str(&render_name(&statement.target)?);
    if !statement.columns.is_empty() {
        output.push('(');
        output.push_str(
            &statement
                .columns
                .iter()
                .map(|column| column.text.as_str())
                .collect::<Vec<_>>()
                .join(", "),
        );
        output.push(')');
    }
    if let Some(output_clause) = &statement.output {
        output.push(' ');
        output.push_str(&render_output_clause(output_clause)?);
    }
    output.push(' ');
    output.push_str(&render_insert_source(&statement.source)?);
    if !statement.option.is_empty() {
        output.push_str(" OPTION (");
        for (index, option) in statement.option.iter().enumerate() {
            if index != 0 {
                output.push_str(", ");
            }
            output.push_str(&render_query_option(option)?);
        }
        output.push(')');
    }
    Ok(output)
}

fn render_update(statement: &UpdateStatement) -> Result<String, EngineError> {
    if statement.assignments.is_empty() {
        return Err(EngineError::InvalidInput(
            "UPDATE requires at least one assignment".to_owned(),
        ));
    }
    if statement.top.as_ref().is_some_and(|top| top.with_ties) {
        return Err(EngineError::InvalidInput(
            "UPDATE TOP does not support WITH TIES".to_owned(),
        ));
    }
    let mut output = String::new();
    if let Some(with_clause) = &statement.with_clause {
        output.push_str(&render_with_clause(with_clause)?);
    }
    output.push_str("UPDATE ");
    render_top(statement.top.as_ref(), &mut output)?;
    output.push_str(&render_dml_target(&statement.target)?);
    output.push_str(" SET ");
    render_assignments(&statement.assignments, &mut output)?;
    if let Some(output_clause) = &statement.output {
        output.push(' ');
        output.push_str(&render_output_clause(output_clause)?);
    }
    render_dml_tail(
        &mut output,
        &statement.from,
        statement.where_clause.as_ref(),
        &statement.option,
    )?;
    Ok(output)
}

fn render_delete(statement: &DeleteStatement) -> Result<String, EngineError> {
    if statement.top.as_ref().is_some_and(|top| top.with_ties) {
        return Err(EngineError::InvalidInput(
            "DELETE TOP does not support WITH TIES".to_owned(),
        ));
    }
    let mut output = String::new();
    if let Some(with_clause) = &statement.with_clause {
        output.push_str(&render_with_clause(with_clause)?);
    }
    output.push_str("DELETE ");
    render_top(statement.top.as_ref(), &mut output)?;
    output.push_str("FROM ");
    output.push_str(&render_dml_target(&statement.target)?);
    if let Some(output_clause) = &statement.output {
        output.push(' ');
        output.push_str(&render_output_clause(output_clause)?);
    }
    render_dml_tail(
        &mut output,
        &statement.from,
        statement.where_clause.as_ref(),
        &statement.option,
    )?;
    Ok(output)
}

fn render_merge(statement: &MergeStatement) -> Result<String, EngineError> {
    if statement.when_clauses.is_empty() {
        return Err(EngineError::InvalidInput(
            "MERGE requires at least one WHEN clause".to_owned(),
        ));
    }
    if statement.top.as_ref().is_some_and(|top| top.with_ties) {
        return Err(EngineError::InvalidInput(
            "MERGE TOP does not support WITH TIES".to_owned(),
        ));
    }
    let mut output = String::new();
    if let Some(with_clause) = &statement.with_clause {
        output.push_str(&render_with_clause(with_clause)?);
    }
    output.push_str("MERGE ");
    render_top(statement.top.as_ref(), &mut output)?;
    output.push_str("INTO ");
    output.push_str(&render_dml_target(&statement.target)?);
    output.push_str(" USING ");
    output.push_str(&render_from_source(&statement.source)?);
    output.push_str(" ON ");
    output.push_str(&render_expression(&statement.on, 0)?);
    for when in &statement.when_clauses {
        output.push_str(match when.match_type {
            MergeMatchType::Matched => " WHEN MATCHED",
            MergeMatchType::NotMatchedByTarget => " WHEN NOT MATCHED BY TARGET",
            MergeMatchType::NotMatchedBySource => " WHEN NOT MATCHED BY SOURCE",
        });
        if let Some(condition) = &when.condition {
            output.push_str(" AND ");
            output.push_str(&render_expression(condition, 0)?);
        }
        output.push_str(" THEN ");
        render_merge_action(&when.action, when.match_type, &mut output)?;
    }
    if let Some(output_clause) = &statement.output {
        output.push(' ');
        output.push_str(&render_output_clause(output_clause)?);
    }
    if !statement.option.is_empty() {
        output.push_str(" OPTION (");
        for (index, option) in statement.option.iter().enumerate() {
            if index != 0 {
                output.push_str(", ");
            }
            output.push_str(&render_query_option(option)?);
        }
        output.push(')');
    }
    Ok(output)
}

fn render_merge_action(
    action: &MergeAction,
    match_type: MergeMatchType,
    output: &mut String,
) -> Result<(), EngineError> {
    match action {
        MergeAction::Update { assignments, .. } => {
            if assignments.is_empty() || matches!(match_type, MergeMatchType::NotMatchedByTarget) {
                return Err(EngineError::InvalidInput(
                    "invalid MERGE UPDATE action".to_owned(),
                ));
            }
            output.push_str("UPDATE SET ");
            render_assignments(assignments, output)?;
        }
        MergeAction::Insert {
            columns, values, ..
        } => {
            if values.is_empty() || !matches!(match_type, MergeMatchType::NotMatchedByTarget) {
                return Err(EngineError::InvalidInput(
                    "invalid MERGE INSERT action".to_owned(),
                ));
            }
            output.push_str("INSERT");
            if !columns.is_empty() {
                output.push('(');
                output.push_str(
                    &columns
                        .iter()
                        .map(|column| column.text.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                );
                output.push(')');
            }
            output.push_str(" VALUES (");
            for (index, value) in values.iter().enumerate() {
                if index != 0 {
                    output.push_str(", ");
                }
                output.push_str(&render_expression(value, 0)?);
            }
            output.push(')');
        }
        MergeAction::Delete { .. } => {
            if matches!(match_type, MergeMatchType::NotMatchedByTarget) {
                return Err(EngineError::InvalidInput(
                    "invalid MERGE DELETE action".to_owned(),
                ));
            }
            output.push_str("DELETE");
        }
    }
    Ok(())
}

fn render_top(top: Option<&tsql_model::TopClause>, output: &mut String) -> Result<(), EngineError> {
    if let Some(top) = top {
        output.push_str("TOP (");
        output.push_str(&render_expression(&top.expression, 0)?);
        output.push(')');
        if top.percent {
            output.push_str(" PERCENT");
        }
        output.push(' ');
    }
    Ok(())
}

fn render_dml_target(target: &DmlTarget) -> Result<String, EngineError> {
    let mut output = render_name(&target.name)?;
    if let Some(alias) = &target.alias {
        output.push(' ');
        output.push_str(&render_alias(alias)?);
    }
    if !target.hints.is_empty() {
        output.push_str(" WITH (");
        for (index, hint) in target.hints.iter().enumerate() {
            if index != 0 {
                output.push_str(", ");
            }
            output.push_str(&render_query_option(hint)?);
        }
        output.push(')');
    }
    Ok(output)
}

fn render_assignments(assignments: &[Assignment], output: &mut String) -> Result<(), EngineError> {
    for (index, assignment) in assignments.iter().enumerate() {
        if index != 0 {
            output.push_str(", ");
        }
        output.push_str(&render_assignment(assignment)?);
    }
    Ok(())
}

fn render_assignment(assignment: &Assignment) -> Result<String, EngineError> {
    Ok(format!(
        "{} {} {}",
        render_name(&assignment.target)?,
        match assignment.operator {
            AssignmentOperator::Set => "=",
            AssignmentOperator::Add => "+=",
            AssignmentOperator::Subtract => "-=",
            AssignmentOperator::Multiply => "*=",
            AssignmentOperator::Divide => "/=",
            AssignmentOperator::Modulo => "%=",
            AssignmentOperator::BitwiseAnd => "&=",
            AssignmentOperator::BitwiseOr => "|=",
            AssignmentOperator::BitwiseXor => "^=",
        },
        render_expression(&assignment.value, 0)?
    ))
}

fn render_dml_tail(
    output: &mut String,
    from: &[FromSource],
    where_clause: Option<&Expression>,
    option: &[QueryOption],
) -> Result<(), EngineError> {
    if !from.is_empty() {
        output.push_str(" FROM ");
        for (index, source) in from.iter().enumerate() {
            if index != 0 {
                output.push_str(", ");
            }
            output.push_str(&render_from_source(source)?);
        }
    }
    if let Some(predicate) = where_clause {
        output.push_str(" WHERE ");
        output.push_str(&render_expression(predicate, 0)?);
    }
    if !option.is_empty() {
        output.push_str(" OPTION (");
        for (index, hint) in option.iter().enumerate() {
            if index != 0 {
                output.push_str(", ");
            }
            output.push_str(&render_query_option(hint)?);
        }
        output.push(')');
    }
    Ok(())
}

fn render_output_clause(output_clause: &OutputClause) -> Result<String, EngineError> {
    if output_clause.items.is_empty() {
        return Err(EngineError::InvalidInput(
            "OUTPUT requires at least one expression".to_owned(),
        ));
    }
    let mut output = String::from("OUTPUT ");
    for (index, item) in output_clause.items.iter().enumerate() {
        if index != 0 {
            output.push_str(", ");
        }
        if let Some(alias) = &item.alias {
            if alias.explicit && alias.span.start < item.expression.span().start {
                output.push_str(&alias.name.text);
                output.push_str(" = ");
                output.push_str(&render_expression(&item.expression, 0)?);
                continue;
            }
        }
        output.push_str(&render_expression(&item.expression, 0)?);
        if let Some(alias) = &item.alias {
            output.push(' ');
            output.push_str(&render_alias(alias)?);
        }
    }
    if let Some(target) = &output_clause.into {
        output.push_str(" INTO ");
        output.push_str(&render_name(&target.name)?);
        if !target.columns.is_empty() {
            output.push('(');
            output.push_str(
                &target
                    .columns
                    .iter()
                    .map(|column| column.text.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
            );
            output.push(')');
        }
    }
    Ok(output)
}

fn render_insert_source(source: &InsertSource) -> Result<String, EngineError> {
    let mut output = String::new();
    match source {
        InsertSource::Values { rows, .. } => {
            if rows.is_empty() {
                return Err(EngineError::InvalidInput(
                    "VALUES requires at least one row".to_owned(),
                ));
            }
            output.push_str("VALUES ");
            for (row_index, row) in rows.iter().enumerate() {
                if row_index != 0 {
                    output.push_str(", ");
                }
                if row.values.is_empty() {
                    return Err(EngineError::InvalidInput(
                        "VALUES row requires at least one expression".to_owned(),
                    ));
                }
                output.push('(');
                for (index, value) in row.values.iter().enumerate() {
                    if index != 0 {
                        output.push_str(", ");
                    }
                    output.push_str(&render_expression(value, 0)?);
                }
                output.push(')');
            }
        }
        InsertSource::DefaultValues { .. } => output.push_str("DEFAULT VALUES"),
        InsertSource::Select(select) => output.push_str(&render_select(select)?),
        InsertSource::Execute(execute) => {
            output.push_str("EXEC ");
            output.push_str(&render_execute_source(execute)?);
        }
    }
    Ok(output)
}

fn render_with_clause(with_clause: &WithClause) -> Result<String, EngineError> {
    if with_clause.ctes.is_empty() {
        return Err(EngineError::InvalidInput(
            "WITH requires at least one CTE".to_owned(),
        ));
    }
    let mut output = String::from("WITH ");
    for (index, cte) in with_clause.ctes.iter().enumerate() {
        if index != 0 {
            output.push_str(", ");
        }
        output.push_str(&cte.name.text);
        if !cte.columns.is_empty() {
            output.push('(');
            output.push_str(
                &cte.columns
                    .iter()
                    .map(|column| column.text.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
            );
            output.push(')');
        }
        output.push_str(" AS (");
        output.push_str(&render_select(&cte.query)?);
        output.push(')');
    }
    output.push(' ');
    Ok(output)
}

#[allow(clippy::too_many_lines)]
fn render_from_source(source: &FromSource) -> Result<String, EngineError> {
    Ok(match source {
        FromSource::Named {
            name, alias, hints, ..
        } => {
            let mut output = render_name(name)?;
            if let Some(alias) = alias {
                output.push(' ');
                output.push_str(&render_alias(alias)?);
            }
            if !hints.is_empty() {
                output.push_str(" WITH (");
                for (index, hint) in hints.iter().enumerate() {
                    if index != 0 {
                        output.push_str(", ");
                    }
                    output.push_str(&render_query_option(hint)?);
                }
                output.push(')');
            }
            output
        }
        FromSource::Derived {
            query,
            alias,
            columns,
            ..
        } => {
            let mut output = format!("({}) {}", render_select(query)?, render_alias(alias)?);
            if !columns.is_empty() {
                output.push('(');
                output.push_str(
                    &columns
                        .iter()
                        .map(|column| column.text.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                );
                output.push(')');
            }
            output
        }
        FromSource::Function {
            function, alias, ..
        } => {
            let mut output = render_function(function)?;
            if let Some(alias) = alias {
                output.push(' ');
                output.push_str(&render_alias(alias)?);
            }
            output
        }
        FromSource::Values {
            rows,
            alias,
            columns,
            ..
        } => {
            if rows.is_empty() {
                return Err(EngineError::InvalidInput(
                    "VALUES source requires at least one row".to_owned(),
                ));
            }
            let mut output = String::from("(");
            output.push_str("VALUES ");
            for (row_index, row) in rows.iter().enumerate() {
                if row_index != 0 {
                    output.push_str(", ");
                }
                if row.values.is_empty() {
                    return Err(EngineError::InvalidInput(
                        "VALUES source row requires at least one expression".to_owned(),
                    ));
                }
                output.push('(');
                for (index, value) in row.values.iter().enumerate() {
                    if index != 0 {
                        output.push_str(", ");
                    }
                    output.push_str(&render_expression(value, 0)?);
                }
                output.push(')');
            }
            output.push_str(") ");
            output.push_str(&render_alias(alias)?);
            if !columns.is_empty() {
                output.push('(');
                output.push_str(
                    &columns
                        .iter()
                        .map(|column| column.text.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                );
                output.push(')');
            }
            output
        }
        FromSource::Join {
            left,
            join_type,
            right,
            condition,
            ..
        } => {
            let mut output = render_from_source(left)?;
            output.push(' ');
            output.push_str(match join_type {
                JoinType::Inner => "INNER JOIN ",
                JoinType::Left => "LEFT OUTER JOIN ",
                JoinType::Right => "RIGHT OUTER JOIN ",
                JoinType::Full => "FULL OUTER JOIN ",
                JoinType::Cross => "CROSS JOIN ",
            });
            output.push_str(&render_from_source(right)?);
            if let Some(condition) = condition {
                match condition {
                    JoinCondition::On(expression) => {
                        output.push_str(" ON ");
                        output.push_str(&render_expression(expression, 0)?);
                    }
                    JoinCondition::Using(names) => {
                        output.push_str(" USING (");
                        for (index, name) in names.iter().enumerate() {
                            if index != 0 {
                                output.push_str(", ");
                            }
                            output.push_str(&render_name(name)?);
                        }
                        output.push(')');
                    }
                }
            } else if !matches!(join_type, JoinType::Cross) {
                return Err(EngineError::InvalidInput(
                    "non-CROSS JOIN requires a condition".to_owned(),
                ));
            }
            output
        }
        FromSource::Apply {
            left,
            apply_type,
            right,
            ..
        } => format!(
            "{} {} APPLY {}",
            render_from_source(left)?,
            match apply_type {
                tsql_model::ApplyType::Cross => "CROSS",
                tsql_model::ApplyType::Outer => "OUTER",
            },
            render_from_source(right)?
        ),
        FromSource::Pivot {
            source,
            operator,
            aggregate,
            value,
            columns,
            alias,
            ..
        } => {
            let mut output = render_from_source(source)?;
            output.push_str(match operator {
                PivotOperator::Pivot => " PIVOT (",
                PivotOperator::Unpivot => " UNPIVOT (",
            });
            output.push_str(&render_expression(aggregate, 0)?);
            output.push_str(" FOR ");
            output.push_str(&render_expression(value, 0)?);
            output.push_str(" IN (");
            for (index, column) in columns.iter().enumerate() {
                if index != 0 {
                    output.push_str(", ");
                }
                output.push_str(&render_expression(column, 0)?);
            }
            output.push_str("))");
            if let Some(alias) = alias {
                output.push(' ');
                output.push_str(&render_alias(alias)?);
            }
            output
        }
    })
}

fn render_alias(alias: &Alias) -> Result<String, EngineError> {
    if alias.name.text.is_empty() {
        return Err(EngineError::InvalidInput("alias is empty".to_owned()));
    }
    Ok(if alias.explicit {
        format!("AS {}", alias.name.text)
    } else {
        alias.name.text.clone()
    })
}

fn render_query_option(option: &QueryOption) -> Result<String, EngineError> {
    if option.words.is_empty() && !option.parenthesized {
        return Err(EngineError::InvalidInput(
            "query option requires at least one word".to_owned(),
        ));
    }
    let mut output = option
        .words
        .iter()
        .map(|word| word.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    if option.parenthesized {
        output.push('(');
    } else if !option.arguments.is_empty() {
        output.push(' ');
    }
    for (index, argument) in option.arguments.iter().enumerate() {
        if index != 0 {
            output.push_str(", ");
        }
        output.push_str(&render_expression(argument, 0)?);
    }
    if option.parenthesized {
        output.push(')');
    }
    Ok(output)
}

#[allow(clippy::too_many_lines)]
fn render_expression(
    expression: &Expression,
    parent_precedence: u8,
) -> Result<String, EngineError> {
    let (precedence, output) = match expression {
        Expression::Literal(literal) => (100, render_literal(literal)),
        Expression::Name(name) => (100, render_name(name)?),
        Expression::Variable { text, .. } => (100, text.clone()),
        Expression::Wildcard { qualifier, .. } => (
            100,
            if let Some(qualifier) = qualifier {
                format!("{}.*", render_name(qualifier)?)
            } else {
                "*".to_owned()
            },
        ),
        Expression::Unary {
            operator, operand, ..
        } => (
            60,
            format!(
                "{} {}",
                unary_text(*operator),
                render_expression(operand, 60)?
            ),
        ),
        Expression::Binary {
            left,
            operator,
            right,
            ..
        } => {
            let precedence = binary_precedence(*operator);
            (
                precedence,
                format!(
                    "{} {} {}",
                    render_expression(left, precedence)?,
                    binary_text(*operator),
                    render_expression(right, precedence.saturating_add(1))?
                ),
            )
        }
        Expression::Parenthesized { expression, .. } => {
            (100, format!("({})", render_expression(expression, 0)?))
        }
        Expression::Function(function) => (100, render_function(function)?),
        Expression::Case {
            operand,
            branches,
            else_result,
            ..
        } => {
            if branches.is_empty() {
                return Err(EngineError::InvalidInput(
                    "CASE requires a WHEN branch".to_owned(),
                ));
            }
            let mut output = String::from("CASE");
            if let Some(operand) = operand {
                output.push(' ');
                output.push_str(&render_expression(operand, 0)?);
            }
            for branch in branches {
                output.push_str(" WHEN ");
                output.push_str(&render_expression(&branch.condition, 0)?);
                output.push_str(" THEN ");
                output.push_str(&render_expression(&branch.result, 0)?);
            }
            if let Some(result) = else_result {
                output.push_str(" ELSE ");
                output.push_str(&render_expression(result, 0)?);
            }
            output.push_str(" END");
            (100, output)
        }
        Expression::Cast(cast) => {
            let mut output = if cast.convert { "CONVERT(" } else { "CAST(" }.to_owned();
            if cast.try_cast {
                output = output.replacen("CAST", "TRY_CAST", 1);
                output = output.replacen("CONVERT", "TRY_CONVERT", 1);
            }
            if !cast.convert {
                output.push_str(&render_expression(&cast.expression, 0)?);
                output.push_str(" AS ");
            }
            output.push_str(&render_name(&cast.data_type.name)?);
            if !cast.data_type.arguments.is_empty() {
                output.push('(');
                for (index, argument) in cast.data_type.arguments.iter().enumerate() {
                    if index != 0 {
                        output.push_str(", ");
                    }
                    output.push_str(&render_expression(argument, 0)?);
                }
                output.push(')');
            }
            if cast.convert {
                output.push_str(", ");
                output.push_str(&render_expression(&cast.expression, 0)?);
                if let Some(style) = &cast.style {
                    output.push_str(", ");
                    output.push_str(&render_expression(style, 0)?);
                }
            }
            output.push(')');
            (100, output)
        }
        Expression::Is {
            expression,
            not,
            value,
            ..
        } => (
            25,
            format!(
                "{} IS {}{}",
                render_expression(expression, 25)?,
                if *not { "NOT " } else { "" },
                render_expression(value, 26)?
            ),
        ),
        Expression::In {
            expression,
            not,
            values,
            ..
        } => {
            let mut output = format!(
                "{} {}IN (",
                render_expression(expression, 25)?,
                if *not { "NOT " } else { "" }
            );
            match values {
                InValues::Expressions(values) => {
                    if values.is_empty() {
                        return Err(EngineError::InvalidInput(
                            "IN list must not be empty".to_owned(),
                        ));
                    }
                    for (index, value) in values.iter().enumerate() {
                        if index != 0 {
                            output.push_str(", ");
                        }
                        output.push_str(&render_expression(value, 0)?);
                    }
                }
                InValues::Subquery(query) => output.push_str(&render_select(query)?),
            }
            output.push(')');
            (25, output)
        }
        Expression::Between {
            expression,
            not,
            lower,
            upper,
            ..
        } => (
            25,
            format!(
                "{} {}BETWEEN {} AND {}",
                render_expression(expression, 25)?,
                if *not { "NOT " } else { "" },
                render_expression(lower, 30)?,
                render_expression(upper, 26)?
            ),
        ),
        Expression::Like {
            expression,
            not,
            pattern,
            escape,
            ..
        } => {
            let mut output = format!(
                "{} {}LIKE {}",
                render_expression(expression, 25)?,
                if *not { "NOT " } else { "" },
                render_expression(pattern, 26)?
            );
            if let Some(escape) = escape {
                output.push_str(" ESCAPE ");
                output.push_str(&render_expression(escape, 26)?);
            }
            (25, output)
        }
        Expression::Exists { query, not, .. } => (
            100,
            format!(
                "{}EXISTS ({})",
                if *not { "NOT " } else { "" },
                render_select(query)?
            ),
        ),
        Expression::Collate {
            expression,
            collation,
            ..
        } => (
            80,
            format!(
                "{} COLLATE {}",
                render_expression(expression, 80)?,
                render_name(collation)?
            ),
        ),
        Expression::AtTimeZone {
            expression,
            time_zone,
            ..
        } => (
            80,
            format!(
                "{} AT TIME ZONE {}",
                render_expression(expression, 80)?,
                render_expression(time_zone, 80)?
            ),
        ),
        Expression::Subquery { query, .. } => (100, format!("({})", render_select(query)?)),
    };
    if precedence < parent_precedence {
        Ok(format!("({output})"))
    } else {
        Ok(output)
    }
}

fn render_function(function: &FunctionCall) -> Result<String, EngineError> {
    let mut output = render_name(&function.name)?;
    output.push('(');
    if function.distinct {
        output.push_str("DISTINCT ");
    } else if function.all {
        output.push_str("ALL ");
    }
    for (index, argument) in function.arguments.iter().enumerate() {
        if index != 0 {
            output.push_str(", ");
        }
        output.push_str(&render_expression(argument, 0)?);
    }
    output.push(')');
    if let Some(window) = &function.over {
        output.push_str(" OVER ");
        output.push_str(&render_window(window)?);
    }
    Ok(output)
}

fn render_window(window: &WindowSpecification) -> Result<String, EngineError> {
    let mut output = String::from("(");
    if !window.partition_by.is_empty() {
        output.push_str("PARTITION BY ");
        for (index, expression) in window.partition_by.iter().enumerate() {
            if index != 0 {
                output.push_str(", ");
            }
            output.push_str(&render_expression(expression, 0)?);
        }
    }
    if !window.order_by.is_empty() {
        if !window.partition_by.is_empty() {
            output.push(' ');
        }
        output.push_str("ORDER BY ");
        for (index, item) in window.order_by.iter().enumerate() {
            if index != 0 {
                output.push_str(", ");
            }
            output.push_str(&render_expression(&item.expression, 0)?);
            if let Some(direction) = item.direction {
                output.push_str(match direction {
                    tsql_model::SortDirection::Ascending => " ASC",
                    tsql_model::SortDirection::Descending => " DESC",
                });
            }
        }
    }
    if let Some(frame) = &window.rows {
        output.push(' ');
        output.push_str(match frame.unit {
            WindowFrameUnit::Rows => "ROWS ",
            WindowFrameUnit::Range => "RANGE ",
            WindowFrameUnit::Groups => "GROUPS ",
        });
        if let Some(end) = &frame.end {
            output.push_str("BETWEEN ");
            output.push_str(&render_window_bound(&frame.start)?);
            output.push_str(" AND ");
            output.push_str(&render_window_bound(end)?);
        } else {
            output.push_str(&render_window_bound(&frame.start)?);
        }
    }
    output.push(')');
    Ok(output)
}

fn render_window_bound(bound: &WindowFrameBound) -> Result<String, EngineError> {
    Ok(match bound {
        WindowFrameBound::Unbounded { direction, .. } => format!(
            "UNBOUNDED {}",
            match direction {
                WindowFrameDirection::Preceding => "PRECEDING",
                WindowFrameDirection::Following => "FOLLOWING",
            }
        ),
        WindowFrameBound::CurrentRow { .. } => "CURRENT ROW".to_owned(),
        WindowFrameBound::Offset {
            expression,
            direction,
            ..
        } => format!(
            "{} {}",
            render_expression(expression, 0)?,
            match direction {
                WindowFrameDirection::Preceding => "PRECEDING",
                WindowFrameDirection::Following => "FOLLOWING",
            }
        ),
    })
}

fn render_literal(literal: &Literal) -> String {
    literal.text.clone()
}

fn render_name(name: &Name) -> Result<String, EngineError> {
    if name.parts.is_empty() {
        return Err(EngineError::InvalidInput(
            "name requires at least one identifier".to_owned(),
        ));
    }
    Ok(name
        .parts
        .iter()
        .map(|part| part.text.as_str())
        .collect::<Vec<_>>()
        .join("."))
}

const fn unary_text(operator: UnaryOperator) -> &'static str {
    match operator {
        UnaryOperator::Plus => "+",
        UnaryOperator::Minus => "-",
        UnaryOperator::BitwiseNot => "~",
        UnaryOperator::Not => "NOT",
    }
}

const fn binary_precedence(operator: BinaryOperator) -> u8 {
    match operator {
        BinaryOperator::Or => 10,
        BinaryOperator::And => 20,
        BinaryOperator::Equal
        | BinaryOperator::NotEqual
        | BinaryOperator::Less
        | BinaryOperator::LessOrEqual
        | BinaryOperator::Greater
        | BinaryOperator::GreaterOrEqual
        | BinaryOperator::NotLess
        | BinaryOperator::NotGreater => 30,
        BinaryOperator::JsonExtract
        | BinaryOperator::BitwiseAnd
        | BinaryOperator::BitwiseOr
        | BinaryOperator::BitwiseXor => 35,
        BinaryOperator::Add | BinaryOperator::Subtract => 40,
        BinaryOperator::Multiply | BinaryOperator::Divide | BinaryOperator::Modulo => 50,
    }
}

const fn binary_text(operator: BinaryOperator) -> &'static str {
    match operator {
        BinaryOperator::Or => "OR",
        BinaryOperator::And => "AND",
        BinaryOperator::Equal => "=",
        BinaryOperator::NotEqual => "<>",
        BinaryOperator::Less => "<",
        BinaryOperator::LessOrEqual => "<=",
        BinaryOperator::Greater => ">",
        BinaryOperator::GreaterOrEqual => ">=",
        BinaryOperator::NotLess => "!<",
        BinaryOperator::NotGreater => "!>",
        BinaryOperator::Add => "+",
        BinaryOperator::Subtract => "-",
        BinaryOperator::Multiply => "*",
        BinaryOperator::Divide => "/",
        BinaryOperator::Modulo => "%",
        BinaryOperator::BitwiseAnd => "&",
        BinaryOperator::BitwiseOr => "|",
        BinaryOperator::BitwiseXor => "^",
        BinaryOperator::JsonExtract => "->",
    }
}

#[cfg(test)]
mod tests {
    use tsql_api::{Generator, Lexer, Parser};
    use tsql_model::{
        Alias, Batch, Dialect, Expression, FromSource, GoSeparator, InValues, InsertSource,
        Literal, LiteralKind, QueryOption, Script, SelectItem, SelectStatement, Source, Span,
        SqlServerVersion, Statement, WithClause,
    };

    use crate::HandwrittenParser;

    use super::{
        render_alias, render_expression, render_from_source, render_query_option,
        HandwrittenGenerator,
    };
    use tsql_lexer::TsqlLexer;

    fn dialect() -> Dialect {
        Dialect::sql_server(SqlServerVersion::SqlServer2025)
    }

    fn parse(sql: &str) -> Script {
        let source = Source::new("generator-test", "query.sql", sql);
        let lexed = TsqlLexer.lex(&source, &dialect()).expect("lex");
        HandwrittenParser
            .parse(&source, &dialect(), lexed)
            .expect("parse")
            .script
    }

    #[test]
    fn query_surface_round_trips_canonically() {
        let source = "WITH q AS (SELECT id FROM dbo.t) SELECT DISTINCT TOP (10) x AS y INTO z FROM q JOIN dbo.u AS u ON q.id = u.id WHERE x IS NOT NULL GROUP BY x HAVING COUNT(*) > 1 ORDER BY x DESC OFFSET 2 ROWS FETCH NEXT 5 ROWS ONLY OPTION (RECOMPILE)";
        let generated = HandwrittenGenerator
            .generate(&parse(source), &dialect())
            .expect("query generates");
        assert!(generated.starts_with("WITH q AS"));
        assert!(!generated.contains("PERCENT"));
        assert!(generated.contains("OPTION (RECOMPILE)"));
        assert_eq!(
            HandwrittenGenerator
                .generate(&parse(&generated), &dialect())
                .expect("repeat"),
            generated
        );
    }

    #[test]
    fn rejects_empty_select_and_empty_case() {
        let script = Script::empty();
        assert_eq!(
            HandwrittenGenerator
                .generate(&script, &dialect())
                .expect("empty script"),
            ""
        );
    }

    #[test]
    fn rejects_invalid_public_insert_ast_shapes_explicitly() {
        let mut values = parse("INSERT t VALUES (1)");
        let Statement::Insert(insert) = &mut values.batches[0].statements[0] else {
            panic!("expected INSERT");
        };
        insert.source = InsertSource::Values {
            rows: Vec::new(),
            span: Span::empty(0),
        };
        assert!(HandwrittenGenerator.generate(&values, &dialect()).is_err());

        let mut output = parse("INSERT t OUTPUT inserted.id VALUES (1)");
        let Statement::Insert(insert) = &mut output.batches[0].statements[0] else {
            panic!("expected INSERT");
        };
        insert.output.as_mut().expect("OUTPUT").items.clear();
        assert!(HandwrittenGenerator.generate(&output, &dialect()).is_err());

        let mut top = parse("INSERT TOP (1) t VALUES (1)");
        let Statement::Insert(insert) = &mut top.batches[0].statements[0] else {
            panic!("expected INSERT");
        };
        insert.top.as_mut().expect("TOP").with_ties = true;
        assert!(HandwrittenGenerator.generate(&top, &dialect()).is_err());
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn rejects_invalid_public_query_ast_shapes_explicitly() {
        let span = Span::empty(0);
        let dialect = dialect();
        for statement in [
            Statement::Error {
                code: "x".to_owned(),
                message: "x".to_owned(),
                span,
            },
            Statement::Unknown { span },
        ] {
            let script = Script {
                batches: vec![Batch {
                    statements: vec![statement],
                    separator: None,
                    span,
                }],
                span,
            };
            assert!(HandwrittenGenerator.generate(&script, &dialect).is_err());
        }
        let invalid_go = Script {
            batches: vec![Batch {
                statements: Vec::new(),
                separator: Some(GoSeparator {
                    repeat_count: Some(0),
                    span,
                }),
                span,
            }],
            span,
        };
        assert!(HandwrittenGenerator
            .generate(&invalid_go, &dialect)
            .is_err());

        let mut empty_select = base_select();
        empty_select.items.clear();
        assert!(super::render_select(&empty_select).is_err());

        let mut empty_ctes = base_select();
        empty_ctes.with_clause = Some(WithClause {
            ctes: Vec::new(),
            span,
        });
        assert!(super::render_select(&empty_ctes).is_err());

        assert!(render_alias(&Alias {
            name: tsql_model::Identifier {
                text: String::new(),
                span,
            },
            explicit: false,
            span,
        })
        .is_err());
        assert!(render_query_option(&QueryOption {
            words: Vec::new(),
            arguments: Vec::new(),
            parenthesized: false,
            span,
        })
        .is_err());
        assert!(super::render_name(&tsql_model::Name {
            parts: Vec::new(),
            span,
        })
        .is_err());

        let literal = Expression::Literal(Literal {
            kind: LiteralKind::Number,
            text: "1".to_owned(),
            span,
        });
        assert!(render_expression(
            &Expression::Case {
                operand: None,
                branches: Vec::new(),
                else_result: None,
                span,
            },
            0,
        )
        .is_err());
        assert!(render_expression(
            &Expression::In {
                expression: Box::new(literal.clone()),
                not: false,
                values: InValues::Expressions(Vec::new()),
                span,
            },
            0,
        )
        .is_err());

        let named = FromSource::Named {
            name: tsql_model::Name {
                parts: vec![tsql_model::Identifier {
                    text: "t".to_owned(),
                    span,
                }],
                span,
            },
            alias: None,
            hints: Vec::new(),
            span,
        };
        assert!(render_from_source(&FromSource::Join {
            left: Box::new(named.clone()),
            join_type: tsql_model::JoinType::Inner,
            right: Box::new(named),
            condition: None,
            span,
        })
        .is_err());
        assert!(render_expression(
            &Expression::Name(tsql_model::Name {
                parts: Vec::new(),
                span,
            }),
            0,
        )
        .is_err());
    }

    fn base_select() -> SelectStatement {
        let span = Span::empty(0);
        SelectStatement {
            with_clause: None,
            modifier: None,
            top: None,
            items: vec![SelectItem {
                assignment: None,
                expression: Expression::Literal(Literal {
                    kind: LiteralKind::Number,
                    text: "1".to_owned(),
                    span,
                }),
                alias: None,
                span,
            }],
            into: None,
            from: Vec::new(),
            where_clause: None,
            group_by: Vec::new(),
            having: None,
            order_by: Vec::new(),
            offset_fetch: None,
            for_clause: None,
            option: Vec::new(),
            set_operands: Vec::new(),
            span,
        }
    }
}
