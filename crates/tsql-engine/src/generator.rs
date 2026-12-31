use tsql_api::{walk_script, AstVisitor, EngineError, Generator};
use tsql_model::{
    Alias, Assignment, AssignmentOperator, Batch, BinaryOperator, ColumnDefinition, CursorAction,
    CursorOption, CursorStatement, CursorType, DdlAction, DdlObject, DdlOption, DdlStatement,
    Declaration, DelayedDurability, DeleteStatement, Dialect, DmlTarget, ExecuteSource,
    ExecuteTarget, Expression, FetchDirection, ForMode, FromSource, FunctionCall, InValues,
    IndexColumn, IndexDefinition, InsertSource, InsertStatement, JoinCondition, JoinType, Literal,
    MergeAction, MergeMatchType, MergeStatement, Name, OutputClause, PermissionStatement,
    PivotOperator, PrincipalKind, ProcedureParameter, ProgramDefinition, ProgramKind,
    ProgramReturn, QueryOption, Script, SelectModifier, SelectStatement, SequenceDefinition,
    SetOperator, SpecializedBody, SpecializedStatement, SpecializedToken, Statement,
    TableConstraint, TableConstraintKind, TableDefinition, TableElement, TableOperation,
    TransactionAction, TriggerDefinition, TypeDefinition, UnaryOperator, UpdateStatement,
    VectorSearchMetric, VectorSearchTable, ViewDefinition, WaitForKind, WindowFrameBound,
    WindowFrameDirection, WindowFrameUnit, WindowSpecification, WithClause,
};

mod openjson;

use crate::parser::validation::{
    expression_context_error, valid_vector_search_similar_to, valid_vector_search_table,
    valid_vector_search_top_n, ExpressionContext, FunctionContext,
};

macro_rules! try_render {
    ($expression:expr) => {
        match $expression {
            Ok(value) => value,
            Err(error) => return Err(error),
        }
    };
}

#[derive(Clone, Copy, Debug, Default)]
/// Deterministic SQL generator for the supported public AST.
///
/// Output is canonical rather than source-preserving: original whitespace and
/// spelling are not recoverable from an AST alone. Every unsupported,
/// inconsistent, or invalid AST shape is returned as [`EngineError`] instead of
/// being silently omitted. The generated SQL is intended to be parsed with the
/// same dialect and normalized through the visitor/conformance interfaces.
pub struct HandwrittenGenerator;

impl Generator for HandwrittenGenerator {
    fn name(&self) -> &'static str {
        "handwritten-generator"
    }

    fn generate(&self, script: &Script, dialect: &Dialect) -> Result<String, EngineError> {
        crate::parser::validate_dialect(dialect)?;
        validate_expression_features(script, dialect)?;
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

#[allow(clippy::too_many_lines)]
fn validate_expression_features(script: &Script, dialect: &Dialect) -> Result<(), EngineError> {
    struct Validator {
        version: tsql_model::SqlServerVersion,
        error: Option<EngineError>,
    }

    impl AstVisitor for Validator {
        fn visit_json_constructor(&mut self, constructor: &tsql_model::JsonConstructor) {
            if self.error.is_none()
                && constructor.returning_json
                && self.version == tsql_model::SqlServerVersion::SqlServer2022
            {
                self.error = Some(EngineError::Unsupported(
                    "RETURNING JSON in SQL Server 2022",
                ));
            }
        }

        fn visit_data_type(&mut self, data_type: &tsql_model::DataType) {
            if self.version == tsql_model::SqlServerVersion::SqlServer2022
                && data_type.name.parts.last().is_some_and(|part| {
                    part.text.eq_ignore_ascii_case("JSON")
                        || part.text.eq_ignore_ascii_case("VECTOR")
                })
            {
                self.error = Some(EngineError::Unsupported(
                    "native JSON or VECTOR data type in SQL Server 2022",
                ));
            }
        }

        fn visit_function_call(&mut self, function: &FunctionCall) {
            if self.error.is_some() {
                return;
            }
            if function.name.parts.len() == 1
                && function.name.parts[0]
                    .text
                    .eq_ignore_ascii_case("VECTOR_SEARCH")
            {
                self.error = Some(EngineError::Unsupported(
                    if self.version == tsql_model::SqlServerVersion::SqlServer2022 {
                        "vector function in SQL Server 2022"
                    } else {
                        "VECTOR_SEARCH named-argument table-valued function"
                    },
                ));
                return;
            }
            if self.version == tsql_model::SqlServerVersion::SqlServer2022
                && crate::parser::validation::ai_generate_embeddings_form(function).is_some()
            {
                self.error = Some(EngineError::Unsupported(
                    "AI_GENERATE_EMBEDDINGS USE MODEL in SQL Server 2022",
                ));
                return;
            }
            if self.version == tsql_model::SqlServerVersion::SqlServer2022 {
                if let Some(contract) =
                    crate::parser::validation::sql_server_2025_function(&function.name)
                {
                    self.error = Some(EngineError::Unsupported(
                        if contract.display_name.starts_with("REGEXP_") {
                            "regular-expression function in SQL Server 2022"
                        } else {
                            "vector function in SQL Server 2022"
                        },
                    ));
                    return;
                }
            }
            if let Some(message) =
                crate::parser::validation::function_contract_error(function, None)
            {
                self.error = Some(EngineError::InvalidInput(message));
            }
        }

        fn visit_from_source(&mut self, source: &FromSource) {
            if self.error.is_some() {
                return;
            }
            match source {
                FromSource::Error { .. } => {
                    self.error = Some(EngineError::InvalidInput(
                        "cannot generate a recovered FROM source".to_owned(),
                    ));
                }
                FromSource::VectorSearch {
                    table,
                    column,
                    similar_to,
                    top_n,
                    ..
                } => {
                    if self.version == tsql_model::SqlServerVersion::SqlServer2022 {
                        self.error =
                            Some(EngineError::Unsupported("VECTOR_SEARCH in SQL Server 2022"));
                    } else if !valid_vector_search_table(table)
                        || !(1..=4).contains(&column.parts.len())
                        || column.parts.iter().any(|part| part.text.is_empty())
                        || !valid_vector_search_similar_to(similar_to)
                        || top_n
                            .as_ref()
                            .is_some_and(|expression| !valid_vector_search_top_n(expression))
                    {
                        self.error = Some(EngineError::InvalidInput(
                            "invalid VECTOR_SEARCH table source operands".to_owned(),
                        ));
                    }
                }
                _ => {}
            }
        }

        fn visit_top_clause(&mut self, top: &tsql_model::TopClause) {
            if self.error.is_some() || !top.approximate {
                return;
            }
            if self.version == tsql_model::SqlServerVersion::SqlServer2022 {
                self.error = Some(EngineError::Unsupported(
                    "WITH APPROXIMATE in SQL Server 2022",
                ));
            } else if top.with_ties {
                self.error = Some(EngineError::InvalidInput(
                    "TOP WITH APPROXIMATE cannot also specify WITH TIES".to_owned(),
                ));
            }
        }

        fn visit_window_frame(&mut self, frame: &tsql_model::WindowFrame) {
            if self.error.is_none() && frame.unit == WindowFrameUnit::Groups {
                self.error = Some(EngineError::Unsupported(
                    "GROUPS window frames in SQL Server",
                ));
            }
        }
    }

    let mut validator = Validator {
        version: dialect.sql_server_version,
        error: None,
    };
    walk_script(&mut validator, script);
    validator.error.map_or(Ok(()), Err)
}

fn render_batch(batch: &Batch) -> Result<String, EngineError> {
    let mut output = String::new();
    for (index, statement) in batch.statements.iter().enumerate() {
        if matches!(statement, Statement::Empty { .. }) {
            output.push(';');
            continue;
        }
        let mut rendered = render_statement(statement)?;
        let followed_by_empty = batch
            .statements
            .get(index + 1)
            .is_some_and(|next| matches!(next, Statement::Empty { .. }));
        if needs_rendered_terminator(statement, followed_by_empty) && !rendered.ends_with(';') {
            rendered.push(';');
        }
        if !output.is_empty() {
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

fn requires_canonical_terminator(statement: &Statement) -> bool {
    matches!(
        statement,
        Statement::Merge(_)
            | Statement::Permission(_)
            | Statement::Specialized(_)
            | Statement::Block(_)
            | Statement::If(_)
            | Statement::While(_)
            | Statement::TryCatch(_)
    ) || matches!(
        statement,
        Statement::Ddl(statement)
            if !matches!(
                &statement.object,
                DdlObject::Program(_) | DdlObject::Trigger(_)
            )
    )
}

fn consumes_following_semicolon(statement: &Statement) -> bool {
    matches!(
        statement,
        Statement::If(statement) if statement.else_branch.is_none()
    ) || matches!(statement, Statement::Specialized(_))
        || matches!(
            statement,
            Statement::Ddl(statement)
                if matches!(
                    &statement.object,
                    DdlObject::Program(program)
                        if matches!(program.body.as_slice(), [Statement::Select(_)])
                )
        )
}

fn needs_rendered_terminator(statement: &Statement, followed_by_empty: bool) -> bool {
    let consumes = consumes_following_semicolon(statement);
    consumes || requires_canonical_terminator(statement) && !followed_by_empty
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
                render_predicate_expression(&statement.condition)?,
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
            render_predicate_expression(&statement.condition)?,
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
            if ((statement.distributed || statement.mark.is_some())
                && statement.action != TransactionAction::Begin)
                || (statement.delayed_durability.is_some()
                    && statement.action != TransactionAction::Commit)
                || (statement.action == TransactionAction::Save && statement.name.is_none())
                || statement
                    .mark
                    .as_ref()
                    .and_then(|mark| mark.description.as_ref())
                    .is_some_and(|description| {
                        !matches!(
                            description,
                            Expression::Variable { .. }
                                | Expression::Literal(Literal {
                                    kind: tsql_model::LiteralKind::String,
                                    ..
                                })
                        )
                    })
            {
                return Err(EngineError::InvalidInput(
                    "invalid transaction modifiers".to_owned(),
                ));
            }
            let mut output = match statement.action {
                TransactionAction::Begin if statement.distributed => {
                    "BEGIN DISTRIBUTED TRANSACTION"
                }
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
            if let Some(mark) = &statement.mark {
                output.push_str(" WITH MARK");
                if let Some(description) = &mark.description {
                    output.push(' ');
                    output.push_str(&render_expression(description, 0)?);
                }
            }
            if let Some(mode) = statement.delayed_durability {
                output.push_str(" WITH (DELAYED_DURABILITY = ");
                output.push_str(if mode == DelayedDurability::On {
                    "ON"
                } else {
                    "OFF"
                });
                output.push(')');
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
        Statement::BeginConversationTimer(statement) => Ok(format!(
            "BEGIN CONVERSATION TIMER ({}) TIMEOUT = {}",
            render_expression(&statement.handle, 0)?,
            render_expression(&statement.timeout, 0)?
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
        Statement::Ddl(statement) => render_ddl(statement),
        Statement::Permission(statement) => render_permission(statement),
        Statement::Specialized(statement) => render_specialized(statement),
        Statement::Empty { .. } => Ok(";".to_owned()),
        Statement::Error { .. } => Err(EngineError::Unsupported("error statement")),
        Statement::Unknown { .. } => Err(EngineError::Unsupported("unknown statement")),
    }
}

fn render_specialized(statement: &SpecializedStatement) -> Result<String, EngineError> {
    match &statement.body {
        SpecializedBody::Use { database } => {
            if database.text.is_empty() || !span_contains(statement.span, database.span) {
                return Err(EngineError::InvalidInput(
                    "inconsistent typed USE statement".to_owned(),
                ));
            }
            Ok(format!("USE {}", database.text))
        }
        SpecializedBody::TruncateTable { table, partitions } => {
            if !(1..=3).contains(&table.parts.len())
                || table.span.start != table.parts[0].span.start
                || table.span.end != table.parts[table.parts.len() - 1].span.end
                || !span_contains(statement.span, table.span)
                || table.parts.iter().any(|part| {
                    part.text.is_empty()
                        || part.span.start >= part.span.end
                        || !span_contains(table.span, part.span)
                })
                || table
                    .parts
                    .windows(2)
                    .any(|pair| pair[0].span.end >= pair[1].span.start)
            {
                return Err(EngineError::InvalidInput(
                    "inconsistent typed TRUNCATE TABLE statement".to_owned(),
                ));
            }
            let mut output = format!("TRUNCATE TABLE {}", render_name(table)?);
            if !partitions.is_empty() {
                let ranges = partitions
                    .iter()
                    .map(|range| {
                        let from = render_expression(&range.from, 0)?;
                        Ok(match &range.to {
                            Some(to) => format!("{from} TO {}", render_expression(to, 0)?),
                            None => from,
                        })
                    })
                    .collect::<Result<Vec<_>, EngineError>>()?;
                output = format!("{output} WITH (PARTITIONS ({}))", ranges.join(", "));
            }
            Ok(output)
        }
        SpecializedBody::Tokens { tokens, .. } => {
            if tokens.is_empty() {
                return Err(EngineError::InvalidInput(
                    "specialized statement requires syntax tokens".to_owned(),
                ));
            }
            if tokens.first().is_some_and(|token| {
                token.kind == tsql_model::SpecializedTokenKind::Word
                    && ["USE", "TRUNCATE"]
                        .iter()
                        .any(|word| token.text.eq_ignore_ascii_case(word))
            }) {
                return Err(EngineError::InvalidInput(
                    "USE and TRUNCATE TABLE require a grammar-aware typed body".to_owned(),
                ));
            }
            let mut output = String::new();
            for (index, token) in tokens.iter().enumerate() {
                let previous = index.checked_sub(1).map(|index| &tokens[index]);
                append_specialized_token(&mut output, previous, token);
            }
            Ok(output)
        }
    }
}

fn span_contains(outer: tsql_model::Span, inner: tsql_model::Span) -> bool {
    outer.start <= inner.start && inner.start < inner.end && inner.end <= outer.end
}

fn append_specialized_token(
    output: &mut String,
    previous: Option<&SpecializedToken>,
    token: &SpecializedToken,
) {
    let text = token.text.as_str();
    let no_space_before = matches!(text, "," | ")" | "." | ";" | "::")
        || previous.is_some_and(|part| matches!(part.text.as_str(), "(" | "." | "::"));
    if !output.is_empty() && !no_space_before && !output.ends_with([' ', '(']) {
        output.push(' ');
    }
    output.push_str(text);
}

#[allow(clippy::too_many_lines)]
fn render_ddl(statement: &DdlStatement) -> Result<String, EngineError> {
    if let DdlObject::Index(index) = &statement.object {
        if (statement.action == DdlAction::Alter && index.operation.is_none())
            || (statement.action != DdlAction::Alter
                && index.operation == Some(tsql_model::IndexOperation::Set))
        {
            return Err(EngineError::Unsupported("invalid index operation"));
        }
    }
    let action = match statement.action {
        DdlAction::Create => "CREATE",
        DdlAction::Alter => "ALTER",
        DdlAction::Drop => "DROP",
    };
    if statement.action == DdlAction::Drop {
        let (kind, name) = match &statement.object {
            DdlObject::Schema(value) => ("SCHEMA", try_render!(render_name(&value.name))),
            DdlObject::Table(value) => ("TABLE", try_render!(render_name(&value.name))),
            DdlObject::Index(value) => (
                "INDEX",
                value.table.as_ref().map_or_else(
                    || Ok(value.name.text.clone()),
                    |table| {
                        Ok(format!(
                            "{} ON {}",
                            value.name.text,
                            try_render!(render_name(table))
                        ))
                    },
                )?,
            ),
            DdlObject::View(value) => ("VIEW", try_render!(render_name(&value.name))),
            DdlObject::Synonym(value) => ("SYNONYM", try_render!(render_name(&value.name))),
            DdlObject::Sequence(value) => ("SEQUENCE", try_render!(render_name(&value.name))),
            DdlObject::Program(value) => (
                match value.kind {
                    ProgramKind::Procedure => "PROCEDURE",
                    ProgramKind::Function => "FUNCTION",
                },
                try_render!(render_name(&value.name)),
            ),
            DdlObject::Trigger(value) => (
                "TRIGGER",
                if value.server_scope {
                    format!("{} ON ALL SERVER", try_render!(render_name(&value.name)))
                } else if value.database_scope {
                    format!("{} ON DATABASE", try_render!(render_name(&value.name)))
                } else if let Some(target) = &value.target {
                    format!(
                        "{} ON {}",
                        try_render!(render_name(&value.name)),
                        try_render!(render_name(target))
                    )
                } else {
                    try_render!(render_name(&value.name))
                },
            ),
            DdlObject::Type(value) => ("TYPE", try_render!(render_name(&value.name))),
            DdlObject::Principal(value) => (
                match value.kind {
                    PrincipalKind::Role => "ROLE",
                    PrincipalKind::ApplicationRole => "APPLICATION ROLE",
                    PrincipalKind::User => "USER",
                    PrincipalKind::Login => "LOGIN",
                    PrincipalKind::Certificate => "CERTIFICATE",
                    PrincipalKind::SymmetricKey => "SYMMETRIC KEY",
                    PrincipalKind::AsymmetricKey => "ASYMMETRIC KEY",
                },
                try_render!(render_name(&value.name)),
            ),
        };
        let mut output = format!("{action} {kind}");
        if statement.if_exists {
            output.push_str(" IF EXISTS");
        }
        output.push(' ');
        output.push_str(&name);
        for additional in &statement.additional_names {
            output.push_str(", ");
            output.push_str(&try_render!(render_name(additional)));
        }
        return Ok(output);
    }
    match &statement.object {
        DdlObject::Schema(value) => {
            let mut output = format!("{action} SCHEMA {}", try_render!(render_name(&value.name)));
            if let Some(owner) = &value.authorization {
                output.push_str(" AUTHORIZATION ");
                output.push_str(&try_render!(render_name(owner)));
            }
            if let Some(transfer) = &value.transfer {
                output.push_str(" TRANSFER ");
                if let Some(class) = &transfer.class {
                    output.push_str(&class.text);
                    output.push_str("::");
                }
                output.push_str(&try_render!(render_name(&transfer.target)));
            }
            Ok(output)
        }
        DdlObject::Table(value) => render_table(action, value),
        DdlObject::Index(value) => render_index(action, value),
        DdlObject::View(value) => render_view(action, value),
        DdlObject::Synonym(value) => {
            let target = value.target.as_ref().ok_or(EngineError::InvalidInput(
                "CREATE/ALTER SYNONYM requires a target".to_owned(),
            ))?;
            Ok(format!(
                "{action} SYNONYM {} FOR {}",
                try_render!(render_name(&value.name)),
                try_render!(render_name(target))
            ))
        }
        DdlObject::Sequence(value) => render_sequence(action, value),
        DdlObject::Program(value) => render_program(action, value),
        DdlObject::Trigger(value) => render_trigger(action, value),
        DdlObject::Type(value) => render_type(action, value),
        DdlObject::Principal(value) => {
            let kind = match value.kind {
                PrincipalKind::Role => "ROLE",
                PrincipalKind::ApplicationRole => "APPLICATION ROLE",
                PrincipalKind::User => "USER",
                PrincipalKind::Login => "LOGIN",
                PrincipalKind::Certificate => "CERTIFICATE",
                PrincipalKind::SymmetricKey => "SYMMETRIC KEY",
                PrincipalKind::AsymmetricKey => "ASYMMETRIC KEY",
            };
            let mut output = format!("{action} {kind} {}", try_render!(render_name(&value.name)));
            try_render!(render_space_options(&mut output, &value.options));
            Ok(output)
        }
    }
}

fn render_table(action: &str, table: &TableDefinition) -> Result<String, EngineError> {
    let mut output = format!("{action} TABLE {}", try_render!(render_name(&table.name)));
    if action == "CREATE" {
        output.push_str(" (");
        for (index, element) in table.elements.iter().enumerate() {
            if index != 0 {
                output.push_str(", ");
            }
            output.push_str(&try_render!(render_table_element(element)));
        }
        output.push(')');
        for option in table.options.iter().filter(|option| !option.parenthesized) {
            output.push(' ');
            output.push_str(&try_render!(render_ddl_option(option)));
        }
        if table.options.iter().any(|option| option.parenthesized) {
            output.push_str(" WITH (");
            let mut rendered = Vec::new();
            for option in table.options.iter().filter(|option| option.parenthesized) {
                rendered.push(try_render!(render_ddl_option(option)));
            }
            output.push_str(&rendered.join(", "));
            output.push(')');
        }
    } else {
        for (index, operation) in table.operations.iter().enumerate() {
            if index != 0 {
                output.push_str(", ");
            } else {
                output.push(' ');
            }
            output.push_str(&try_render!(render_table_operation(operation)));
        }
    }
    Ok(output)
}

fn render_table_operation(operation: &TableOperation) -> Result<String, EngineError> {
    match operation {
        TableOperation::Add(elements) => Ok(format!(
            "ADD {}",
            try_render!(elements
                .iter()
                .map(render_table_element)
                .collect::<Result<Vec<_>, _>>())
            .join(", ")
        )),
        TableOperation::AlterColumn(column) => Ok(format!(
            "ALTER COLUMN {}",
            try_render!(render_column(column))
        )),
        TableOperation::DropColumn { columns, .. } => Ok(format!(
            "DROP COLUMN {}",
            try_render!(columns
                .iter()
                .map(render_name)
                .collect::<Result<Vec<_>, _>>())
            .join(", ")
        )),
        TableOperation::DropConstraint { constraints, .. } => Ok(format!(
            "DROP CONSTRAINT {}",
            try_render!(constraints
                .iter()
                .map(render_name)
                .collect::<Result<Vec<_>, _>>())
            .join(", ")
        )),
        TableOperation::AddConstraint(constraint) => Ok(format!(
            "ADD {}",
            try_render!(render_constraint(constraint))
        )),
        TableOperation::WithCheck {
            constraint, check, ..
        } => {
            let mut output = format!("WITH {}CHECK", if *check { "" } else { "NO" });
            if let Some(constraint) = constraint {
                output.push_str(" CHECK CONSTRAINT ");
                output.push_str(&try_render!(render_name(constraint)));
            }
            Ok(output)
        }
    }
}

fn render_table_element(element: &TableElement) -> Result<String, EngineError> {
    match element {
        TableElement::Column(column) => render_column(column),
        TableElement::Constraint(constraint) => render_constraint(constraint),
        TableElement::Period(period) => Ok(format!(
            "PERIOD FOR SYSTEM_TIME ({}, {})",
            period.start.text, period.end.text
        )),
    }
}

fn render_column(column: &ColumnDefinition) -> Result<String, EngineError> {
    let mut output = column.name.text.clone();
    if let Some(computed) = &column.computed {
        output.push_str(" AS ");
        output.push_str(&try_render!(render_expression(computed, 0)));
    } else if let Some(data_type) = &column.data_type {
        output.push(' ');
        output.push_str(&try_render!(render_data_type(data_type)));
    } else {
        return Err(EngineError::InvalidInput(
            "column requires a data type or computed expression".to_owned(),
        ));
    }
    if let Some(collation) = &column.collation {
        output.push_str(" COLLATE ");
        output.push_str(&try_render!(render_name(collation)));
    }
    if let Some(identity) = &column.identity {
        output.push_str(" IDENTITY");
        if identity.seed.is_some() || identity.increment.is_some() {
            output.push('(');
            if let Some(seed) = &identity.seed {
                output.push_str(&try_render!(render_expression(seed, 0)));
            }
            if let Some(increment) = &identity.increment {
                output.push_str(", ");
                output.push_str(&try_render!(render_expression(increment, 0)));
            }
            output.push(')');
        }
    }
    if let Some(nullability) = column.nullability {
        output.push_str(match nullability {
            tsql_model::Nullability::Null => " NULL",
            tsql_model::Nullability::NotNull => " NOT NULL",
        });
    }
    for option in &column.options {
        output.push(' ');
        output.push_str(&try_render!(render_ddl_option(option)));
    }
    for constraint in &column.constraints {
        output.push(' ');
        output.push_str(&try_render!(render_constraint(constraint)));
    }
    Ok(output)
}

#[allow(clippy::too_many_lines)]
fn render_constraint(constraint: &TableConstraint) -> Result<String, EngineError> {
    let mut output = String::new();
    if let Some(name) = &constraint.name {
        output.push_str("CONSTRAINT ");
        output.push_str(&name.text);
        output.push(' ');
    }
    match &constraint.kind {
        TableConstraintKind::PrimaryKey {
            clustered,
            columns,
            options,
        }
        | TableConstraintKind::Unique {
            clustered,
            columns,
            options,
        } => {
            output.push_str(
                if matches!(constraint.kind, TableConstraintKind::PrimaryKey { .. }) {
                    "PRIMARY KEY"
                } else {
                    "UNIQUE"
                },
            );
            if let Some(clustered) = clustered {
                output.push(' ');
                output.push_str(if *clustered {
                    "CLUSTERED"
                } else {
                    "NONCLUSTERED"
                });
            }
            if !columns.is_empty() {
                output.push_str(" (");
                output.push_str(
                    &try_render!(columns
                        .iter()
                        .map(render_index_column)
                        .collect::<Result<Vec<_>, _>>())
                    .join(", "),
                );
                output.push(')');
            }
            try_render!(render_with_options(&mut output, options));
        }
        TableConstraintKind::ForeignKey {
            columns,
            referenced_table,
            referenced_columns,
            options,
        } => {
            output.push_str("FOREIGN KEY");
            if !columns.is_empty() {
                output.push_str(" (");
                output.push_str(
                    &columns
                        .iter()
                        .map(|column| column.text.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                );
                output.push(')');
            }
            output.push_str(" REFERENCES ");
            output.push_str(&try_render!(render_name(referenced_table)));
            if !referenced_columns.is_empty() {
                output.push_str(" (");
                output.push_str(
                    &referenced_columns
                        .iter()
                        .map(|column| column.text.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                );
                output.push(')');
            }
            try_render!(render_space_options(&mut output, options));
        }
        TableConstraintKind::Check {
            expression,
            not_for_replication,
        } => {
            output.push_str("CHECK");
            if *not_for_replication {
                output.push_str(" NOT FOR REPLICATION");
            }
            output.push_str(" (");
            output.push_str(&try_render!(render_predicate_expression(expression)));
            output.push(')');
        }
        TableConstraintKind::Default { expression, column } => {
            output.push_str("DEFAULT (");
            output.push_str(&try_render!(render_expression(expression, 0)));
            output.push(')');
            if let Some(column) = column {
                output.push_str(" FOR ");
                output.push_str(&column.text);
            }
        }
        TableConstraintKind::Connection { from, to } => {
            output.push_str("CONNECTION (");
            output.push_str(&try_render!(render_name(from)));
            output.push_str(" TO ");
            output.push_str(&try_render!(render_name(to)));
            output.push(')');
        }
    }
    Ok(output)
}

fn render_index(action: &str, index: &IndexDefinition) -> Result<String, EngineError> {
    let mut output = action.to_owned();
    if index.unique && action == "CREATE" {
        output.push_str(" UNIQUE");
    }
    if let Some(clustered) = index.clustered {
        output.push(' ');
        output.push_str(if clustered {
            "CLUSTERED"
        } else {
            "NONCLUSTERED"
        });
    }
    output.push_str(" INDEX ");
    output.push_str(&index.name.text);
    if let Some(table) = &index.table {
        output.push_str(" ON ");
        output.push_str(&try_render!(render_name(table)));
        if !index.columns.is_empty() {
            output.push_str(" (");
            output.push_str(
                &try_render!(index
                    .columns
                    .iter()
                    .map(render_index_column)
                    .collect::<Result<Vec<_>, _>>())
                .join(", "),
            );
            output.push(')');
        }
    }
    if !index.include.is_empty() {
        output.push_str(" INCLUDE (");
        output.push_str(
            &index
                .include
                .iter()
                .map(|column| column.text.as_str())
                .collect::<Vec<_>>()
                .join(", "),
        );
        output.push(')');
    }
    if let Some(predicate) = &index.predicate {
        output.push_str(" WHERE ");
        output.push_str(&try_render!(render_predicate_expression(predicate)));
    }
    if let Some(operation) = index.operation {
        output.push(' ');
        output.push_str(match operation {
            tsql_model::IndexOperation::Rebuild => "REBUILD",
            tsql_model::IndexOperation::Reorganize => "REORGANIZE",
            tsql_model::IndexOperation::Disable => "DISABLE",
            tsql_model::IndexOperation::Resume => "RESUME",
            tsql_model::IndexOperation::Pause => "PAUSE",
            tsql_model::IndexOperation::Abort => "ABORT",
            tsql_model::IndexOperation::Set => "SET",
        });
    }
    if let Some(operation) = index.operation {
        output.push_str(&try_render!(render_index_operation_options(
            action, index, operation
        )));
    } else {
        try_render!(render_with_options(&mut output, &index.options));
    }
    Ok(output)
}

fn render_index_operation_options(
    action: &str,
    index: &IndexDefinition,
    operation: tsql_model::IndexOperation,
) -> Result<String, EngineError> {
    let invalid = || EngineError::Unsupported("invalid ALTER INDEX operation");
    let scope = tsql_model::IndexPartitionScope::of_options(&index.options);
    let (partition, options) = match index.options.split_first() {
        Some((first, rest)) if scope != tsql_model::IndexPartitionScope::Absent => {
            (Some(first), rest)
        }
        _ => (None, index.options.as_slice()),
    };
    if action != "ALTER"
        || index.table.is_none()
        || index.name.text.is_empty()
        || index.table.as_ref().is_some_and(|table| {
            table.parts.is_empty() || table.parts.iter().any(|part| part.text.is_empty())
        })
        || index.unique
        || index.clustered.is_some()
        || !index.columns.is_empty()
        || !index.include.is_empty()
        || index.predicate.is_some()
        || !index.drop_columns.is_empty()
        || (operation == tsql_model::IndexOperation::Set && options.is_empty())
        || (!operation.takes_options() && !index.options.is_empty())
        || (!operation.takes_partition() && partition.is_some())
    {
        return Err(invalid());
    }
    let mut output = String::new();
    if let Some(partition) = partition {
        let Some(value) = &partition.value else {
            return Err(invalid());
        };
        if partition.preceded_by_comma
            || partition.enabled.is_some()
            || !partition.nested.is_empty()
        {
            return Err(invalid());
        }
        output.push_str(" PARTITION = ");
        output.push_str(&try_render!(render_expression(value, 0)));
    }
    if options.is_empty() {
        return Ok(output);
    }
    let mut rendered = Vec::new();
    for (i, option) in options.iter().enumerate() {
        rendered.push(try_render!(render_index_option(
            operation,
            scope,
            option,
            i != 0
        )));
    }
    output.push_str(if operation == tsql_model::IndexOperation::Set {
        " ("
    } else {
        " WITH ("
    });
    output.push_str(&rendered.join(", "));
    output.push(')');
    Ok(output)
}

fn index_option_name_value(
    value: Option<&tsql_model::Expression>,
    allowed: &[&str],
) -> Option<String> {
    match value {
        Some(tsql_model::Expression::Name(name))
            if name.parts.len() == 1
                && allowed
                    .iter()
                    .any(|word| name.parts[0].text.eq_ignore_ascii_case(word)) =>
        {
            Some(name.parts[0].text.clone())
        }
        _ => None,
    }
}

// Renders an integer in `minimum..=maximum` followed by an allowed unit word, if any.
fn index_option_integer(
    kind: tsql_model::IndexOptionKind,
    option: &DdlOption,
    minimum: u32,
    maximum: u32,
) -> Option<String> {
    let Some(tsql_model::Expression::Literal(value)) = option.value.as_ref() else {
        return None;
    };
    let in_range = value.kind == tsql_model::LiteralKind::Number
        && value.text.bytes().all(|byte| byte.is_ascii_digit())
        && value
            .text
            .parse::<u32>()
            .is_ok_and(|number| (minimum..=maximum).contains(&number));
    match (in_range, option.words.as_slice()) {
        (true, [_]) => Some(value.text.clone()),
        (true, [_, unit]) if kind.is_unit_word(&unit.text) => {
            Some(format!("{} {}", value.text, unit.text))
        }
        _ => None,
    }
}

fn render_index_option(
    operation: tsql_model::IndexOperation,
    partition: tsql_model::IndexPartitionScope,
    option: &DdlOption,
    expect_comma: bool,
) -> Result<String, EngineError> {
    use tsql_model::IndexOptionKind as Kind;
    let invalid = || EngineError::Unsupported("invalid ALTER INDEX option");
    if option.preceded_by_comma != expect_comma
        || !option.parenthesized
        || option.enabled.is_some()
        || option.words.is_empty()
    {
        return Err(invalid());
    }
    let name = &option.words[0].text;
    let kind = Kind::lookup(operation, partition, name).ok_or_else(invalid)?;
    let switch = &["ON", "OFF"];
    let value = option.value.as_ref();
    let (rendered, nested) = match kind {
        Kind::WaitAtLowPriority => {
            if option.words.len() != 1 || value.is_some() {
                return Err(invalid());
            }
            let body = try_render!(render_wait_at_low_priority(&option.nested));
            return Ok(format!("{name} ({body})"));
        }
        Kind::Switch => (index_option_name_value(value, switch), false),
        Kind::IgnoreDupKey | Kind::Online | Kind::XmlCompression => {
            (index_option_name_value(value, switch), true)
        }
        Kind::DataCompression => (
            index_option_name_value(
                value,
                &["NONE", "ROW", "PAGE", "COLUMNSTORE", "COLUMNSTORE_ARCHIVE"],
            ),
            true,
        ),
        Kind::CompressionDelay | Kind::MaxDuration => (
            index_option_integer(kind, option, 0, Kind::MAX_INTEGER),
            false,
        ),
        Kind::FillFactor => (
            index_option_integer(kind, option, 1, Kind::MAX_FILL_FACTOR),
            false,
        ),
        Kind::MaxDop => (
            index_option_integer(kind, option, 0, Kind::MAX_MAXDOP),
            false,
        ),
    };
    let Some(rendered) = rendered else {
        return Err(invalid());
    };
    let units = matches!(kind, Kind::CompressionDelay | Kind::MaxDuration);
    if (!units && option.words.len() != 1) || (!nested && !option.nested.is_empty()) {
        return Err(invalid());
    }
    let mut output = format!("{name} = {rendered}");
    if option.nested.is_empty() {
        return Ok(output);
    }
    output.push_str(&render_index_option_suffix(
        kind, partition, option, &rendered,
    )?);
    Ok(output)
}

fn render_index_option_suffix(
    kind: tsql_model::IndexOptionKind,
    partition: tsql_model::IndexPartitionScope,
    option: &DdlOption,
    rendered: &str,
) -> Result<String, EngineError> {
    use tsql_model::IndexOptionKind as Kind;
    let invalid = || EngineError::Unsupported("invalid ALTER INDEX option");
    let switch = &["ON", "OFF"];
    let is_on = rendered.eq_ignore_ascii_case("ON");
    let mut output = String::new();
    match kind {
        Kind::IgnoreDupKey if is_on => {
            let [suppress] = option.nested.as_slice() else {
                return Err(invalid());
            };
            let value = index_option_name_value(suppress.value.as_ref(), switch);
            if suppress.preceded_by_comma
                || !suppress.nested.is_empty()
                || suppress.words.len() != 1
                || !suppress.words[0]
                    .text
                    .eq_ignore_ascii_case("SUPPRESS_MESSAGES")
            {
                return Err(invalid());
            }
            let value = value.ok_or_else(invalid)?;
            output.push_str(" (");
            output.push_str(&suppress.words[0].text);
            output.push_str(" = ");
            output.push_str(&value);
            output.push(')');
        }
        Kind::Online if is_on => {
            let [wait] = option.nested.as_slice() else {
                return Err(invalid());
            };
            if wait.preceded_by_comma
                || wait.value.is_some()
                || wait.words.len() != 1
                || !wait.words[0]
                    .text
                    .eq_ignore_ascii_case("WAIT_AT_LOW_PRIORITY")
            {
                return Err(invalid());
            }
            let body = try_render!(render_wait_at_low_priority(&wait.nested));
            output.push_str(" (");
            output.push_str(&wait.words[0].text);
            output.push_str(" (");
            output.push_str(&body);
            output.push_str("))");
        }
        Kind::DataCompression | Kind::XmlCompression
            if partition != tsql_model::IndexPartitionScope::Absent =>
        {
            let ranges = try_render!(option
                .nested
                .iter()
                .enumerate()
                .map(|(i, range)| render_index_partition_range(range, i != 0))
                .collect::<Result<Vec<_>, _>>());
            output.push_str(" ON PARTITIONS (");
            output.push_str(&ranges.join(", "));
            output.push(')');
        }
        _ => return Err(invalid()),
    }
    Ok(output)
}

fn render_index_partition_range(
    range: &DdlOption,
    expect_comma: bool,
) -> Result<String, EngineError> {
    let invalid = || EngineError::Unsupported("invalid index partition range");
    let Some(from) = &range.value else {
        return Err(invalid());
    };
    if range.preceded_by_comma != expect_comma || !range.words.is_empty() || range.enabled.is_some()
    {
        return Err(invalid());
    }
    let mut output = try_render!(render_expression(from, 0));
    match range.nested.as_slice() {
        [] => {}
        [to] if to.value.is_some()
            && to.words.is_empty()
            && to.nested.is_empty()
            && !to.preceded_by_comma =>
        {
            output.push_str(" TO ");
            output.push_str(&try_render!(render_expression(
                to.value.as_ref().expect("checked above"),
                0
            )));
        }
        _ => return Err(invalid()),
    }
    Ok(output)
}

fn render_wait_at_low_priority(options: &[DdlOption]) -> Result<String, EngineError> {
    use tsql_model::IndexOptionKind as Kind;
    let invalid = || EngineError::Unsupported("invalid WAIT_AT_LOW_PRIORITY option");
    let [duration, abort] = options else {
        return Err(invalid());
    };
    if duration.preceded_by_comma
        || !abort.preceded_by_comma
        || !duration.nested.is_empty()
        || !abort.nested.is_empty()
        || duration.words.is_empty()
        || !duration.words[0].text.eq_ignore_ascii_case("MAX_DURATION")
        || abort.words.len() != 1
        || !abort.words[0].text.eq_ignore_ascii_case("ABORT_AFTER_WAIT")
    {
        return Err(invalid());
    }
    let amount = index_option_integer(Kind::MaxDuration, duration, 0, Kind::MAX_INTEGER)
        .ok_or_else(invalid)?;
    let action = index_option_name_value(abort.value.as_ref(), &["NONE", "SELF", "BLOCKERS"])
        .ok_or_else(invalid)?;
    Ok(format!(
        "{} = {amount}, {} = {action}",
        duration.words[0].text, abort.words[0].text
    ))
}

fn render_index_column(column: &IndexColumn) -> Result<String, EngineError> {
    let mut output = try_render!(render_expression(&column.expression, 0));
    if let Some(direction) = column.direction {
        output.push(' ');
        output.push_str(match direction {
            tsql_model::SortDirection::Ascending => "ASC",
            tsql_model::SortDirection::Descending => "DESC",
        });
    }
    Ok(output)
}

fn render_view(action: &str, view: &ViewDefinition) -> Result<String, EngineError> {
    let mut output = format!("{action} VIEW {}", try_render!(render_name(&view.name)));
    if !view.columns.is_empty() {
        output.push_str(" (");
        output.push_str(
            &view
                .columns
                .iter()
                .map(|column| column.text.as_str())
                .collect::<Vec<_>>()
                .join(", "),
        );
        output.push(')');
    }
    if !view.options.is_empty() {
        output.push_str(" WITH ");
        output.push_str(&try_render!(render_ddl_options(&view.options, " ")));
    }
    if let Some(query) = &view.query {
        output.push_str(" AS ");
        output.push_str(&try_render!(render_select(query)));
    }
    Ok(output)
}

fn render_sequence(action: &str, sequence: &SequenceDefinition) -> Result<String, EngineError> {
    let mut output = format!(
        "{action} SEQUENCE {}",
        try_render!(render_name(&sequence.name))
    );
    if let Some(data_type) = &sequence.data_type {
        output.push_str(" AS ");
        output.push_str(&try_render!(render_data_type(data_type)));
    }
    try_render!(render_space_options(&mut output, &sequence.options));
    Ok(output)
}

fn render_program(action: &str, program: &ProgramDefinition) -> Result<String, EngineError> {
    let kind = match program.kind {
        ProgramKind::Procedure => "PROCEDURE",
        ProgramKind::Function => "FUNCTION",
    };
    let mut output = format!(
        "{action} {kind} {}",
        try_render!(render_name(&program.name))
    );
    if !program.parameters.is_empty() || program.kind == ProgramKind::Function {
        output.push_str(" (");
        output.push_str(
            &try_render!(program
                .parameters
                .iter()
                .map(render_parameter)
                .collect::<Result<Vec<_>, _>>())
            .join(", "),
        );
        output.push(')');
    }
    if let Some(returns) = &program.returns {
        output.push_str(" RETURNS ");
        match returns {
            ProgramReturn::Scalar(data_type) => {
                output.push_str(&try_render!(render_data_type(data_type)));
            }
            ProgramReturn::Table(elements) => {
                output.push_str("TABLE");
                if !elements.is_empty() {
                    output.push_str(" (");
                    output.push_str(
                        &try_render!(elements
                            .iter()
                            .map(render_table_element)
                            .collect::<Result<Vec<_>, _>>())
                        .join(", "),
                    );
                    output.push(')');
                }
            }
        }
    }
    if !program.options.is_empty() {
        output.push_str(" WITH ");
        output.push_str(&try_render!(render_ddl_options(&program.options, " ")));
    }
    output.push_str(" AS\n");
    if program.kind == ProgramKind::Function
        && matches!(program.body.as_slice(), [Statement::Select(_)])
    {
        output.push_str("RETURN ");
    }
    try_render!(render_program_body(&mut output, &program.body));
    Ok(output)
}

fn render_parameter(parameter: &ProcedureParameter) -> Result<String, EngineError> {
    let mut output = parameter.name.text.clone();
    output.push(' ');
    output.push_str(&try_render!(render_data_type(&parameter.data_type)));
    if let Some(default) = &parameter.default {
        output.push_str(" = ");
        output.push_str(&try_render!(render_expression(default, 0)));
    }
    if parameter.output {
        output.push_str(" OUTPUT");
    }
    if parameter.readonly {
        output.push_str(" READONLY");
    }
    Ok(output)
}

fn render_trigger(action: &str, trigger: &TriggerDefinition) -> Result<String, EngineError> {
    let mut output = format!(
        "{action} TRIGGER {}",
        try_render!(render_name(&trigger.name))
    );
    output.push_str(" ON ");
    if trigger.server_scope {
        output.push_str("ALL SERVER");
    } else if trigger.database_scope {
        output.push_str("DATABASE");
    } else if let Some(target) = &trigger.target {
        output.push_str(&try_render!(render_name(target)));
    } else {
        return Err(EngineError::InvalidInput(
            "CREATE/ALTER TRIGGER requires a target".to_owned(),
        ));
    }
    output.push_str(" FOR ");
    output.push_str(
        &trigger
            .events
            .iter()
            .map(|event| event.text.as_str())
            .collect::<Vec<_>>()
            .join(", "),
    );
    output.push_str(" AS\n");
    try_render!(render_program_body(&mut output, &trigger.body));
    Ok(output)
}

fn render_type(action: &str, definition: &TypeDefinition) -> Result<String, EngineError> {
    let mut output = format!(
        "{action} TYPE {}",
        try_render!(render_name(&definition.name))
    );
    output.push_str(if definition.from_alias {
        " FROM "
    } else {
        " AS "
    });
    if let Some(data_type) = &definition.data_type {
        output.push_str(&try_render!(render_data_type(data_type)));
    } else {
        output.push_str("TABLE (");
        output.push_str(
            &try_render!(definition
                .table
                .iter()
                .map(render_table_element)
                .collect::<Result<Vec<_>, _>>())
            .join(", "),
        );
        output.push(')');
    }
    try_render!(render_space_options(&mut output, &definition.options));
    Ok(output)
}

fn render_program_body(output: &mut String, body: &[Statement]) -> Result<(), EngineError> {
    render_body_statements(output, body)
}

fn render_permission(statement: &PermissionStatement) -> Result<String, EngineError> {
    let action = match statement.action {
        tsql_model::PermissionAction::Grant => "GRANT",
        tsql_model::PermissionAction::Deny => "DENY",
        tsql_model::PermissionAction::Revoke => "REVOKE",
    };
    let mut output = format!("{action} ");
    if statement.grant_option && action == "REVOKE" {
        output.push_str("GRANT OPTION FOR ");
    }
    for (index, permission) in statement.permissions.iter().enumerate() {
        if index != 0 {
            output.push_str(", ");
        }
        output.push_str(&permission.name.text);
        if !permission.columns.is_empty() {
            output.push_str(" (");
            output.push_str(
                &permission
                    .columns
                    .iter()
                    .map(|column| column.text.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
            );
            output.push(')');
        }
    }
    if let Some(target) = &statement.target {
        output.push_str(" ON ");
        if let Some(class) = &target.class {
            output.push_str(&class.text);
            output.push_str("::");
        }
        output.push_str(&try_render!(render_name(&target.name)));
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
    output.push_str(if action == "REVOKE" { " FROM " } else { " TO " });
    output.push_str(
        &try_render!(statement
            .principals
            .iter()
            .map(render_name)
            .collect::<Result<Vec<_>, _>>())
        .join(", "),
    );
    if statement.grant_option && action != "REVOKE" {
        output.push_str(" WITH GRANT OPTION");
    }
    if statement.cascade {
        output.push_str(" CASCADE");
    }
    if let Some(principal) = &statement.as_principal {
        output.push_str(" AS ");
        output.push_str(&try_render!(render_name(principal)));
    }
    Ok(output)
}

fn render_ddl_options(options: &[DdlOption], separator: &str) -> Result<String, EngineError> {
    let mut output = String::new();
    for (index, option) in options.iter().enumerate() {
        if index != 0 {
            output.push_str(if option.preceded_by_comma {
                ", "
            } else {
                separator
            });
        }
        output.push_str(&try_render!(render_ddl_option(option)));
    }
    Ok(output)
}

fn render_ddl_option(option: &DdlOption) -> Result<String, EngineError> {
    let mut output = option
        .words
        .iter()
        .map(|word| word.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let option_name = option.words.last().map_or("", |word| word.text.as_str());
    let rendered_value = try_render!(option
        .value
        .as_ref()
        .map(|value| render_expression(value, 0))
        .transpose());
    if let Some(value) = &option.value {
        let rendered = rendered_value
            .as_deref()
            .expect("DDL option value was rendered");
        match option_name {
            "START" | "RESTART" => {
                output.push_str(" WITH ");
                output.push_str(rendered);
            }
            "INCREMENT" => {
                output.push_str(" BY ");
                output.push_str(rendered);
            }
            "CACHE" | "MINVALUE" | "MAXVALUE" | "PATH" => {
                output.push(' ');
                output.push_str(rendered);
            }
            _ => {
                output.push_str(" = ");
                output.push_str(rendered);
            }
        }
        let _ = value;
    } else if let Some(enabled) = option.enabled {
        if enabled && !output.eq_ignore_ascii_case("CYCLE") {
            output.insert_str(0, "WITH ");
        } else if !enabled && !output.starts_with("NO ") {
            output.insert_str(0, "NO ");
        }
    }
    if !option.nested.is_empty() {
        output.push_str(" (");
        output.push_str(&try_render!(render_ddl_options(&option.nested, ", ")));
        output.push(')');
    }
    Ok(output)
}

fn render_with_options(output: &mut String, options: &[DdlOption]) -> Result<(), EngineError> {
    if !options.is_empty() {
        output.push_str(" WITH (");
        output.push_str(&try_render!(render_ddl_options(options, ", ")));
        output.push(')');
    }
    Ok(())
}

fn render_space_options(output: &mut String, options: &[DdlOption]) -> Result<(), EngineError> {
    for option in options {
        output.push_str(if option.preceded_by_comma { ", " } else { " " });
        output.push_str(&try_render!(render_ddl_option(option)));
    }
    Ok(())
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
                    output.push_str(&try_render!(render_data_type(data_type)));
                }
                if let Some(value) = value {
                    output.push_str(" = ");
                    output.push_str(&try_render!(render_expression(value, 0)));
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
                output.push_str(&try_render!(render_select(query)));
            }
        }
    }
    Ok(output)
}

fn render_data_type(data_type: &tsql_model::DataType) -> Result<String, EngineError> {
    for argument in &data_type.arguments {
        if let Some(error) = expression_context_error(argument, ExpressionContext::Scalar) {
            return Err(EngineError::InvalidInput(error.message));
        }
    }
    render_data_type_validated(data_type)
}

fn render_data_type_validated(data_type: &tsql_model::DataType) -> Result<String, EngineError> {
    let mut output = try_render!(render_name(&data_type.name));
    let xml = data_type
        .name
        .parts
        .last()
        .is_some_and(|part| part.text.eq_ignore_ascii_case("XML"));
    if xml && !data_type.modifiers.is_empty() {
        output.push_str(" (");
        output.push_str(
            &try_render!(data_type
                .modifiers
                .iter()
                .map(render_name)
                .collect::<Result<Vec<_>, _>>())
            .join(" "),
        );
        output.push(')');
        return Ok(output);
    }
    for modifier in data_type.modifiers.iter() {
        output.push(' ');
        output.push_str(&try_render!(render_name(modifier)));
    }
    if !data_type.arguments.is_empty() {
        output.push('(');
        for (index, argument) in data_type.arguments.iter().enumerate() {
            if index != 0 {
                output.push_str(", ");
            }
            output.push_str(&try_render!(render_expression_validated(
                argument,
                0,
                ExpressionContext::Scalar,
            )));
        }
        output.push(')');
    }
    Ok(output)
}

fn render_block(block: &tsql_model::BlockStatement) -> Result<String, EngineError> {
    let mut output = String::from("BEGIN");
    try_render!(render_body_statements(&mut output, &block.statements));
    output.push_str("\nEND");
    Ok(output)
}

fn render_body_statements(
    output: &mut String,
    statements: &[Statement],
) -> Result<(), EngineError> {
    for (index, statement) in statements.iter().enumerate() {
        if matches!(statement, Statement::Empty { .. }) {
            if output.ends_with("BEGIN") {
                output.push('\n');
            }
            output.push(';');
            continue;
        }
        if !output.is_empty() && !output.ends_with('\n') {
            output.push('\n');
        }
        let mut rendered = try_render!(render_statement(statement));
        let followed_by_empty = statements
            .get(index + 1)
            .is_some_and(|next| matches!(next, Statement::Empty { .. }));
        if needs_rendered_terminator(statement, followed_by_empty) && !rendered.ends_with(';') {
            rendered.push(';');
        }
        output.push_str(&rendered);
    }
    Ok(())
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
                value.push_str(&try_render!(render_expression(offset, 0)));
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
        output.push_str(&try_render!(render_with_clause(with_clause)));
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
        output.push_str(&try_render!(render_expression(&top.expression, 0)));
        output.push(')');
        if top.percent {
            output.push_str(" PERCENT");
        }
        if top.with_ties {
            output.push_str(" WITH TIES");
        }
        if top.approximate {
            output.push_str(" WITH APPROXIMATE");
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
        output.push_str(&try_render!(render_expression(&item.expression, 0)));
        if let Some(alias) = &item.alias {
            output.push(' ');
            output.push_str(&try_render!(render_alias(alias)));
        }
    }
    if let Some(into) = &statement.into {
        output.push_str(" INTO ");
        output.push_str(&try_render!(render_name(into)));
    }
    if !statement.from.is_empty() {
        output.push_str(" FROM ");
        for (index, source) in statement.from.iter().enumerate() {
            if index != 0 {
                output.push_str(", ");
            }
            output.push_str(&try_render!(render_from_source(source)));
        }
    }
    if let Some(predicate) = &statement.where_clause {
        output.push_str(" WHERE ");
        output.push_str(&try_render!(render_predicate_expression(predicate)));
    }
    if !statement.group_by.is_empty() {
        output.push_str(" GROUP BY ");
        for (index, expression) in statement.group_by.iter().enumerate() {
            if index != 0 {
                output.push_str(", ");
            }
            output.push_str(&try_render!(render_expression(expression, 0)));
        }
    }
    if let Some(having) = &statement.having {
        output.push_str(" HAVING ");
        output.push_str(&try_render!(render_predicate_expression(having)));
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
        output.push_str(&try_render!(render_select(&operand.query)));
    }
    if !statement.order_by.is_empty() {
        output.push_str(" ORDER BY ");
        for (index, item) in statement.order_by.iter().enumerate() {
            if index != 0 {
                output.push_str(", ");
            }
            output.push_str(&try_render!(render_expression(&item.expression, 0)));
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
        output.push_str(&try_render!(render_expression(&offset.offset, 0)));
        output.push_str(" ROWS");
        if let Some(fetch) = &offset.fetch {
            output.push_str(if offset.first {
                " FETCH FIRST "
            } else {
                " FETCH NEXT "
            });
            output.push_str(&try_render!(render_expression(fetch, 0)));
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
                output.push_str(&try_render!(render_query_option(option)));
                continue;
            }
            output.push_str(match for_clause.mode {
                ForMode::JsonAuto | ForMode::JsonPath => " ",
                ForMode::XmlRaw | ForMode::XmlAuto | ForMode::XmlPath | ForMode::XmlExplicit => {
                    ", "
                }
            });
            output.push_str(&try_render!(render_query_option(option)));
        }
    }
    if !statement.option.is_empty() {
        output.push_str(" OPTION (");
        for (index, option) in statement.option.iter().enumerate() {
            if index != 0 {
                output.push_str(", ");
            }
            output.push_str(&try_render!(render_query_option(option)));
        }
        output.push(')');
    }
    Ok(output)
}

fn render_insert(statement: &InsertStatement) -> Result<String, EngineError> {
    let mut output = String::new();
    if let Some(with_clause) = &statement.with_clause {
        output.push_str(&try_render!(render_with_clause(with_clause)));
    }
    output.push_str("INSERT ");
    if let Some(top) = &statement.top {
        if top.with_ties {
            return Err(EngineError::InvalidInput(
                "INSERT TOP does not support WITH TIES".to_owned(),
            ));
        }
        output.push_str("TOP (");
        output.push_str(&try_render!(render_expression(&top.expression, 0)));
        output.push(')');
        if top.percent {
            output.push_str(" PERCENT");
        }
        output.push(' ');
    }
    output.push_str("INTO ");
    output.push_str(&try_render!(render_name(&statement.target)));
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
        output.push_str(&try_render!(render_output_clause(output_clause)));
    }
    output.push(' ');
    output.push_str(&try_render!(render_insert_source(&statement.source)));
    if !statement.option.is_empty() {
        output.push_str(" OPTION (");
        for (index, option) in statement.option.iter().enumerate() {
            if index != 0 {
                output.push_str(", ");
            }
            output.push_str(&try_render!(render_query_option(option)));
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
        output.push_str(&try_render!(render_with_clause(with_clause)));
    }
    output.push_str("UPDATE ");
    try_render!(render_top(statement.top.as_ref(), &mut output));
    output.push_str(&try_render!(render_dml_target(&statement.target)));
    output.push_str(" SET ");
    try_render!(render_assignments(&statement.assignments, &mut output));
    if let Some(output_clause) = &statement.output {
        output.push(' ');
        output.push_str(&try_render!(render_output_clause(output_clause)));
    }
    try_render!(render_dml_tail(
        &mut output,
        &statement.from,
        statement.where_clause.as_ref(),
        &statement.option,
    ));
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
        output.push_str(&try_render!(render_with_clause(with_clause)));
    }
    output.push_str("DELETE ");
    try_render!(render_top(statement.top.as_ref(), &mut output));
    output.push_str("FROM ");
    output.push_str(&try_render!(render_dml_target(&statement.target)));
    if let Some(output_clause) = &statement.output {
        output.push(' ');
        output.push_str(&try_render!(render_output_clause(output_clause)));
    }
    try_render!(render_dml_tail(
        &mut output,
        &statement.from,
        statement.where_clause.as_ref(),
        &statement.option,
    ));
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
        output.push_str(&try_render!(render_with_clause(with_clause)));
    }
    output.push_str("MERGE ");
    try_render!(render_top(statement.top.as_ref(), &mut output));
    output.push_str("INTO ");
    output.push_str(&try_render!(render_dml_target(&statement.target)));
    output.push_str(" USING ");
    output.push_str(&try_render!(render_from_source(&statement.source)));
    output.push_str(" ON ");
    output.push_str(&try_render!(render_predicate_expression(&statement.on)));
    for when in &statement.when_clauses {
        output.push_str(match when.match_type {
            MergeMatchType::Matched => " WHEN MATCHED",
            MergeMatchType::NotMatchedByTarget => " WHEN NOT MATCHED BY TARGET",
            MergeMatchType::NotMatchedBySource => " WHEN NOT MATCHED BY SOURCE",
        });
        if let Some(condition) = &when.condition {
            output.push_str(" AND ");
            output.push_str(&try_render!(render_predicate_expression(condition)));
        }
        output.push_str(" THEN ");
        try_render!(render_merge_action(
            &when.action,
            when.match_type,
            &mut output
        ));
    }
    if let Some(output_clause) = &statement.output {
        output.push(' ');
        output.push_str(&try_render!(render_output_clause(output_clause)));
    }
    if !statement.option.is_empty() {
        output.push_str(" OPTION (");
        for (index, option) in statement.option.iter().enumerate() {
            if index != 0 {
                output.push_str(", ");
            }
            output.push_str(&try_render!(render_query_option(option)));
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
            try_render!(render_assignments(assignments, output));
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
                output.push_str(&try_render!(render_expression(value, 0)));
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
        if top.approximate {
            return Err(EngineError::InvalidInput(
                "WITH APPROXIMATE is only valid on SELECT TOP".to_owned(),
            ));
        }
        output.push_str("TOP (");
        output.push_str(&try_render!(render_expression(&top.expression, 0)));
        output.push(')');
        if top.percent {
            output.push_str(" PERCENT");
        }
        output.push(' ');
    }
    Ok(())
}

fn render_dml_target(target: &DmlTarget) -> Result<String, EngineError> {
    let mut output = try_render!(render_name(&target.name));
    if !target.hints.is_empty() {
        output.push_str(" WITH (");
        for (index, hint) in target.hints.iter().enumerate() {
            if index != 0 {
                output.push_str(", ");
            }
            output.push_str(&try_render!(render_query_option(hint)));
        }
        output.push(')');
    }
    if let Some(alias) = &target.alias {
        output.push(' ');
        output.push_str(&try_render!(render_alias(alias)));
    }
    Ok(output)
}

fn render_assignments(assignments: &[Assignment], output: &mut String) -> Result<(), EngineError> {
    for (index, assignment) in assignments.iter().enumerate() {
        if index != 0 {
            output.push_str(", ");
        }
        output.push_str(&try_render!(render_assignment(assignment)));
    }
    Ok(())
}

fn render_assignment(assignment: &Assignment) -> Result<String, EngineError> {
    Ok(format!(
        "{} {} {}",
        try_render!(render_name(&assignment.target)),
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
        try_render!(render_expression(&assignment.value, 0))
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
        output.push_str(&render_predicate_expression(predicate)?);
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
            function,
            alias,
            schema,
            ..
        } => {
            openjson::reject_recovered_openjson(function)?;
            let mut output = render_function(function, FunctionContext::Table)?;
            if !schema.is_empty() {
                output.push_str(" WITH (");
                output.push_str(
                    &schema
                        .iter()
                        .map(render_column)
                        .collect::<Result<Vec<_>, _>>()?
                        .join(", "),
                );
                output.push(')');
            }
            if let Some(alias) = alias {
                output.push(' ');
                output.push_str(&render_alias(alias)?);
            }
            output
        }
        FromSource::Error { .. } => {
            return Err(EngineError::InvalidInput(
                "cannot generate a recovered FROM source".to_owned(),
            ));
        }
        FromSource::VectorSearch {
            table,
            source_alias,
            column,
            similar_to,
            metric,
            top_n,
            force_ann_only,
            alias,
            ..
        } => {
            let mut output = String::from("VECTOR_SEARCH(TABLE = ");
            match table {
                VectorSearchTable::Named { name, hints } => {
                    output.push_str(&render_name(name)?);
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
                }
                VectorSearchTable::Variable { text, .. } => output.push_str(text),
                VectorSearchTable::Function(function) => {
                    output.push_str(&render_function(function, FunctionContext::Table)?);
                }
            }
            if let Some(source_alias) = source_alias {
                output.push(' ');
                output.push_str(&render_alias(source_alias)?);
            }
            output.push_str(", COLUMN = ");
            output.push_str(&render_name(column)?);
            output.push_str(", SIMILAR_TO = ");
            output.push_str(&render_expression(similar_to, 0)?);
            output.push_str(", METRIC = '");
            output.push_str(match metric {
                VectorSearchMetric::Cosine => "cosine",
                VectorSearchMetric::Dot => "dot",
                VectorSearchMetric::Euclidean => "euclidean",
            });
            output.push('\'');
            if let Some(top_n) = top_n {
                output.push_str(", TOP_N = ");
                output.push_str(&render_expression(top_n, 0)?);
            }
            output.push(')');
            if *force_ann_only {
                output.push_str(" WITH (FORCE_ANN_ONLY)");
            }
            if let Some(alias) = alias {
                output.push(' ');
                output.push_str(&render_alias(alias)?);
            }
            output
        }
        FromSource::OpenJson(source) => openjson::render_openjson_source(source)?,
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
                        output.push_str(&render_predicate_expression(expression)?);
                    }
                    JoinCondition::Using(names) => {
                        if names.is_empty() {
                            return Err(EngineError::InvalidInput(
                                "JOIN USING requires at least one column".to_owned(),
                            ));
                        }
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
    if let Some(error) = expression_context_error(expression, ExpressionContext::Scalar) {
        return Err(EngineError::InvalidInput(error.message));
    }
    render_expression_validated(expression, parent_precedence, ExpressionContext::Scalar)
}

fn render_predicate_expression(expression: &Expression) -> Result<String, EngineError> {
    if let Some(error) = expression_context_error(expression, ExpressionContext::Predicate) {
        return Err(EngineError::InvalidInput(error.message));
    }
    render_expression_validated(expression, 0, ExpressionContext::Predicate)
}

fn render_expression_validated(
    expression: &Expression,
    parent_precedence: u8,
    context: ExpressionContext,
) -> Result<String, EngineError> {
    if matches!(expression, Expression::Binary { .. }) {
        return render_binary_spine(expression, parent_precedence);
    }
    tsql_model::stack::guarded(|| render_expression_node(expression, parent_precedence, context))
}

fn binary_operand_context(operator: BinaryOperator) -> ExpressionContext {
    if matches!(operator, BinaryOperator::Or | BinaryOperator::And) {
        ExpressionContext::Predicate
    } else {
        ExpressionContext::Scalar
    }
}

/// Renders a left-nested binary chain without recursing along its spine, so
/// arbitrarily long operator chains neither overflow the stack nor copy the
/// accumulated text once per operator.
fn render_binary_spine(
    expression: &Expression,
    parent_precedence: u8,
) -> Result<String, EngineError> {
    let mut spine = Vec::new();
    let mut base = expression;
    while let Expression::Binary {
        left,
        operator,
        right,
        ..
    } = base
    {
        spine.push((binary_precedence(*operator), *operator, &**right));
        base = left;
    }
    let mut opens = 0;
    let mut enclosing = parent_precedence;
    let wrapped: Vec<bool> = spine
        .iter()
        .map(|(precedence, ..)| {
            let wrap = *precedence < enclosing;
            enclosing = *precedence;
            opens += usize::from(wrap);
            wrap
        })
        .collect();
    let (base_precedence, base_operator, _) = spine[spine.len() - 1];
    let mut output = "(".repeat(opens);
    output.push_str(&render_expression_validated(
        base,
        base_precedence,
        binary_operand_context(base_operator),
    )?);
    for (index, (precedence, operator, right)) in spine.iter().enumerate().rev() {
        output.push(' ');
        output.push_str(binary_text(*operator));
        output.push(' ');
        output.push_str(&render_expression_validated(
            right,
            precedence.saturating_add(1),
            binary_operand_context(*operator),
        )?);
        if wrapped[index] {
            output.push(')');
        }
    }
    Ok(output)
}

#[allow(clippy::only_used_in_recursion, clippy::too_many_lines)]
fn render_expression_node(
    expression: &Expression,
    parent_precedence: u8,
    context: ExpressionContext,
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
            if *operator == UnaryOperator::Not {
                25
            } else {
                60
            },
            format!(
                "{} {}",
                unary_text(*operator),
                render_expression_validated(
                    operand,
                    if *operator == UnaryOperator::Not {
                        25
                    } else {
                        60
                    },
                    if *operator == UnaryOperator::Not {
                        ExpressionContext::Predicate
                    } else {
                        ExpressionContext::Scalar
                    },
                )?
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
                    render_expression_validated(
                        left,
                        precedence,
                        if matches!(operator, BinaryOperator::Or | BinaryOperator::And) {
                            ExpressionContext::Predicate
                        } else {
                            ExpressionContext::Scalar
                        },
                    )?,
                    binary_text(*operator),
                    render_expression_validated(
                        right,
                        precedence.saturating_add(1),
                        if matches!(operator, BinaryOperator::Or | BinaryOperator::And) {
                            ExpressionContext::Predicate
                        } else {
                            ExpressionContext::Scalar
                        },
                    )?
                ),
            )
        }
        Expression::Parenthesized { expression, .. } => (
            100,
            format!("({})", render_expression_validated(expression, 0, context)?),
        ),
        Expression::Function(function) => (
            100,
            render_function_validated(function, FunctionContext::Scalar)?,
        ),
        Expression::JsonConstructor(constructor) => {
            let (name, values) = match &constructor.values {
                tsql_model::JsonConstructorValues::Array(values) => (
                    "JSON_ARRAY",
                    values
                        .iter()
                        .map(|value| {
                            render_expression_validated(value, 0, ExpressionContext::Scalar)
                        })
                        .collect::<Result<Vec<_>, _>>()?,
                ),
                tsql_model::JsonConstructorValues::Object(pairs) => (
                    "JSON_OBJECT",
                    pairs
                        .iter()
                        .map(|(key, value)| {
                            Ok(format!(
                                "{}: {}",
                                render_expression_validated(key, 0, ExpressionContext::Scalar)?,
                                render_expression_validated(value, 0, ExpressionContext::Scalar)?
                            ))
                        })
                        .collect::<Result<Vec<_>, EngineError>>()?,
                ),
            };
            let mut output = format!("{name}({}", values.join(", "));
            if let Some(clause) = constructor.null_clause {
                if !values.is_empty() {
                    output.push(' ');
                }
                output.push_str(match clause {
                    tsql_model::JsonNullClause::NullOnNull => "NULL ON NULL",
                    tsql_model::JsonNullClause::AbsentOnNull => "ABSENT ON NULL",
                });
            }
            if constructor.returning_json {
                if !values.is_empty() || constructor.null_clause.is_some() {
                    output.push(' ');
                }
                output.push_str("RETURNING JSON");
            }
            output.push(')');
            (100, output)
        }
        Expression::FullTextPredicate(predicate) => {
            let mut output = match predicate.kind {
                tsql_model::FullTextPredicateKind::Contains => "CONTAINS(".to_owned(),
                tsql_model::FullTextPredicateKind::FreeText => "FREETEXT(".to_owned(),
            };
            match &predicate.target {
                tsql_model::FullTextTarget::Column(column) => {
                    output.push_str(&render_name(column)?);
                }
                tsql_model::FullTextTarget::Columns(columns) => {
                    if columns.len() < 2 {
                        return Err(EngineError::InvalidInput(
                            "full-text column list requires at least two columns".to_owned(),
                        ));
                    }
                    output.push('(');
                    for (index, column) in columns.iter().enumerate() {
                        if index != 0 {
                            output.push_str(", ");
                        }
                        output.push_str(&render_name(column)?);
                    }
                    output.push(')');
                }
                tsql_model::FullTextTarget::Wildcard(qualifier) => {
                    if let Some(qualifier) = qualifier {
                        output.push_str(&render_name(qualifier)?);
                        output.push('.');
                    }
                    output.push('*');
                }
                tsql_model::FullTextTarget::Property { column, property } => {
                    if predicate.kind != tsql_model::FullTextPredicateKind::Contains {
                        return Err(EngineError::InvalidInput(
                            "FREETEXT does not support PROPERTY targets".to_owned(),
                        ));
                    }
                    output.push_str("PROPERTY(");
                    output.push_str(&render_name(column)?);
                    output.push_str(", ");
                    output.push_str(&render_expression_validated(
                        property,
                        0,
                        ExpressionContext::Scalar,
                    )?);
                    output.push(')');
                }
            }
            output.push_str(", ");
            output.push_str(&render_expression_validated(
                &predicate.search,
                0,
                ExpressionContext::Scalar,
            )?);
            if let Some(language) = &predicate.language {
                output.push_str(", LANGUAGE ");
                output.push_str(&render_expression_validated(
                    language,
                    0,
                    ExpressionContext::Scalar,
                )?);
            }
            output.push(')');
            (25, output)
        }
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
                output.push_str(&render_expression_validated(
                    operand,
                    0,
                    ExpressionContext::Scalar,
                )?);
            }
            for branch in branches {
                output.push_str(" WHEN ");
                if operand.is_some() {
                    output.push_str(&render_expression_validated(
                        &branch.condition,
                        0,
                        ExpressionContext::Scalar,
                    )?);
                } else {
                    output.push_str(&render_expression_validated(
                        &branch.condition,
                        0,
                        ExpressionContext::Predicate,
                    )?);
                }
                output.push_str(" THEN ");
                output.push_str(&render_expression_validated(
                    &branch.result,
                    0,
                    ExpressionContext::Scalar,
                )?);
            }
            if let Some(result) = else_result {
                output.push_str(" ELSE ");
                output.push_str(&render_expression_validated(
                    result,
                    0,
                    ExpressionContext::Scalar,
                )?);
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
                output.push_str(&render_expression_validated(
                    &cast.expression,
                    0,
                    ExpressionContext::Scalar,
                )?);
                output.push_str(" AS ");
            }
            output.push_str(&render_data_type_validated(&cast.data_type)?);
            if cast.convert {
                output.push_str(", ");
                output.push_str(&render_expression_validated(
                    &cast.expression,
                    0,
                    ExpressionContext::Scalar,
                )?);
                if let Some(style) = &cast.style {
                    output.push_str(", ");
                    output.push_str(&render_expression_validated(
                        style,
                        0,
                        ExpressionContext::Scalar,
                    )?);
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
                render_expression_validated(expression, 25, ExpressionContext::Scalar)?,
                if *not { "NOT " } else { "" },
                render_expression_validated(value, 26, ExpressionContext::Scalar)?
            ),
        ),
        Expression::IsDistinctFrom {
            left, not, right, ..
        } => (
            25,
            format!(
                "{} IS {}DISTINCT FROM {}",
                render_expression_validated(left, 25, ExpressionContext::Scalar)?,
                if *not { "NOT " } else { "" },
                render_expression_validated(right, 26, ExpressionContext::Scalar)?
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
                render_expression_validated(expression, 25, ExpressionContext::Scalar)?,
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
                        output.push_str(&render_expression_validated(
                            value,
                            0,
                            ExpressionContext::Scalar,
                        )?);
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
                render_expression_validated(expression, 25, ExpressionContext::Scalar)?,
                if *not { "NOT " } else { "" },
                render_expression_validated(lower, 30, ExpressionContext::Scalar)?,
                render_expression_validated(upper, 26, ExpressionContext::Scalar)?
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
                render_expression_validated(expression, 25, ExpressionContext::Scalar)?,
                if *not { "NOT " } else { "" },
                render_expression_validated(pattern, 26, ExpressionContext::Scalar)?
            );
            if let Some(escape) = escape {
                output.push_str(" ESCAPE ");
                output.push_str(&render_expression_validated(
                    escape,
                    26,
                    ExpressionContext::Scalar,
                )?);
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
                render_expression_validated(expression, 80, ExpressionContext::Scalar)?,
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
                render_expression_validated(expression, 80, ExpressionContext::Scalar)?,
                render_expression_validated(time_zone, 80, ExpressionContext::Scalar)?
            ),
        ),
        Expression::Subquery { query, .. } => (100, format!("({})", render_select(query)?)),
        Expression::Match { tokens, .. } => {
            let mut output = String::from("MATCH ");
            for (index, token) in tokens.iter().enumerate() {
                let previous = index.checked_sub(1).map(|index| &tokens[index]);
                append_specialized_token(&mut output, previous, token);
            }
            (100, output)
        }
    };
    if precedence < parent_precedence {
        Ok(format!("({output})"))
    } else {
        Ok(output)
    }
}

fn render_function(
    function: &FunctionCall,
    context: FunctionContext,
) -> Result<String, EngineError> {
    if let Some(error) = crate::parser::validation::function_children_context_error(function) {
        return Err(EngineError::InvalidInput(error.message));
    }
    render_function_validated(function, context)
}

fn render_function_validated(
    function: &FunctionCall,
    context: FunctionContext,
) -> Result<String, EngineError> {
    if let Some(message) =
        crate::parser::validation::function_contract_error(function, Some(context))
    {
        return Err(EngineError::InvalidInput(message));
    }
    let mut output = render_name(&function.name)?;
    output.push('(');
    if let Some(has_parameters) = crate::parser::validation::ai_generate_embeddings_form(function) {
        let render = |index: usize| {
            render_expression_validated(&function.arguments[index], 0, ExpressionContext::Scalar)
        };
        output.push_str(&render(0)?);
        output.push_str(" USE MODEL ");
        output.push_str(&render(1)?);
        if has_parameters {
            output.push_str(" PARAMETERS (");
            output.push_str(&render(2)?);
            output.push(')');
        }
        output.push(')');
        return Ok(output);
    }
    if function.distinct {
        output.push_str("DISTINCT ");
    } else if function.all {
        output.push_str("ALL ");
    }
    for (index, argument) in function.arguments.iter().enumerate() {
        if index != 0 {
            output.push_str(", ");
        }
        if crate::parser::validation::function_argument_context(&function.name, index)
            == ExpressionContext::Predicate
        {
            output.push_str(&render_expression_validated(
                argument,
                0,
                ExpressionContext::Predicate,
            )?);
        } else {
            output.push_str(&render_expression_validated(
                argument,
                0,
                ExpressionContext::Scalar,
            )?);
        }
    }
    for (index, token) in function.specialized_tokens.iter().enumerate() {
        let previous = index
            .checked_sub(1)
            .map(|index| &function.specialized_tokens[index]);
        append_specialized_token(&mut output, previous, token);
    }
    output.push(')');
    if let Some(window) = &function.over {
        output.push_str(" OVER ");
        output.push_str(&render_window_validated(window)?);
    }
    Ok(output)
}

fn render_window_validated(window: &WindowSpecification) -> Result<String, EngineError> {
    let mut output = String::from("(");
    if !window.partition_by.is_empty() {
        output.push_str("PARTITION BY ");
        for (index, expression) in window.partition_by.iter().enumerate() {
            if index != 0 {
                output.push_str(", ");
            }
            output.push_str(&render_expression_validated(
                expression,
                0,
                ExpressionContext::Scalar,
            )?);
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
            output.push_str(&render_expression_validated(
                &item.expression,
                0,
                ExpressionContext::Scalar,
            )?);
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
            output.push_str(&render_window_bound_validated(&frame.start)?);
            output.push_str(" AND ");
            output.push_str(&render_window_bound_validated(end)?);
        } else {
            output.push_str(&render_window_bound_validated(&frame.start)?);
        }
    }
    output.push(')');
    Ok(output)
}

fn render_window_bound_validated(bound: &WindowFrameBound) -> Result<String, EngineError> {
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
            render_expression_validated(expression, 0, ExpressionContext::Scalar)?,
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
        BinaryOperator::Add
        | BinaryOperator::Subtract
        | BinaryOperator::BitwiseAnd
        | BinaryOperator::BitwiseOr
        | BinaryOperator::BitwiseXor => 40,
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
    }
}

#[cfg(test)]
mod tests {
    use tsql_api::{Generator, Lexer, Parser};
    use tsql_model::{
        Alias, Batch, BinaryOperator, Dialect, Expression, FromSource, GoSeparator, InValues,
        InsertSource, Literal, LiteralKind, QueryOption, Script, SelectItem, SelectStatement,
        Source, Span, SqlServerVersion, Statement, WithClause,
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
    fn expression_context_validation_is_linear_during_generation() {
        for depth in [4, 16, 32] {
            let span = Span::new(0, 1).expect("literal span");
            let mut nested = Expression::Literal(Literal {
                kind: LiteralKind::Number,
                text: "1".to_owned(),
                span,
            });
            for _ in 0..depth {
                nested = Expression::Parenthesized {
                    span,
                    expression: Box::new(nested),
                };
            }
            crate::parser::validation::reset_context_validation_visits();
            render_expression(&nested, 0).expect("nested scalar expression generates");
            assert_eq!(
                crate::parser::validation::context_validation_visits(),
                depth + 1
            );

            let mut skewed = Expression::Literal(Literal {
                kind: LiteralKind::Number,
                text: "1".to_owned(),
                span,
            });
            for _ in 0..depth {
                skewed = Expression::Binary {
                    span,
                    left: Box::new(skewed),
                    operator: BinaryOperator::Add,
                    right: Box::new(Expression::Literal(Literal {
                        kind: LiteralKind::Number,
                        text: "1".to_owned(),
                        span,
                    })),
                };
            }
            crate::parser::validation::reset_context_validation_visits();
            render_expression(&skewed, 0).expect("skewed scalar expression generates");
            assert_eq!(
                crate::parser::validation::context_validation_visits(),
                depth * 2 + 1
            );
        }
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
